//! Bildschirm-Helfer, Strg+Alt+Entf und Sperren – je nach System.
//!
//! Windows: Der Dienst startet die Lifeline-App mit `--desktop-helper` als
//! SYSTEM in der aktiven Konsolensitzung. Nur so sind UAC-Abfragen, der
//! Anmeldebildschirm und Fenster mit Admin-Rechten sichtbar und steuerbar.
//! macOS/Linux: Die App in der Benutzersitzung übernimmt das selbst.

use std::sync::Arc;

use crate::state::AgentState;

/// Strg+Alt+Entf auslösen (nur Windows-Dienst)
pub fn send_sas() -> bool {
    #[cfg(windows)]
    return win::send_sas();
    #[cfg(not(windows))]
    false
}

/// Rechner sperren, wenn die letzte Fernwartung beendet ist
pub fn lock_screen(state: &AgentState) {
    #[cfg(windows)]
    {
        let _ = state;
        win::lock();
    }
    #[cfg(target_os = "macos")]
    {
        if !state.sessions.helper_lock() {
            tracing::warn!("Sperren nicht möglich: Lifeline-App läuft nicht in der Benutzersitzung");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Als root alle grafischen Sitzungen sperren; sonst über die App
        let ok = std::process::Command::new("loginctl")
            .arg("lock-sessions")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            state.sessions.helper_lock();
        }
    }
}

/// Hält unter Windows den SYSTEM-Helfer in der aktiven Konsolensitzung am Laufen
pub async fn run(state: Arc<AgentState>) -> anyhow::Result<()> {
    #[cfg(windows)]
    if crate::state::is_privileged() {
        win::allow_software_sas();
        let mut child: Option<win::Child> = None;
        let mut started = std::time::Instant::now();
        let mut quick_exits = 0u32;
        loop {
            let session = win::console_session();
            let alive = child.as_ref().is_some_and(|c| c.session == session && c.running());
            if !alive {
                let same_session = child.as_ref().is_some_and(|c| c.session == session);
                if let Some(c) = child.take() {
                    // Sofort wieder beendet? Dann nicht im Sekundentakt neu starten
                    if same_session && started.elapsed() < std::time::Duration::from_secs(20) {
                        quick_exits += 1;
                    } else {
                        quick_exits = 0;
                    }
                    c.kill();
                }
                if quick_exits >= 3 {
                    tracing::warn!("Bildschirm-Helfer beendet sich sofort wieder – neuer Versuch in 60 s");
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    quick_exits = 0;
                }
                if let Some(sid) = session {
                    started = std::time::Instant::now();
                    match win::spawn_helper(sid) {
                        Ok(c) => {
                            tracing::info!("Bildschirm-Helfer in Sitzung {sid} gestartet");
                            child = Some(c);
                        }
                        Err(e) => tracing::warn!("Bildschirm-Helfer nicht startbar: {e}"),
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }
    let _ = state;
    std::future::pending::<()>().await;
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT},
        Security::{
            DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TokenPrimary, TokenSessionId,
            TOKEN_ALL_ACCESS,
        },
        System::{
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Registry::{RegSetKeyValueW, HKEY_LOCAL_MACHINE, REG_DWORD},
            RemoteDesktop::{WTSDisconnectSession, WTSGetActiveConsoleSessionId, WTS_CURRENT_SERVER_HANDLE},
            Threading::{
                CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken, TerminateProcess,
                WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
            },
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub struct Child {
        pub session: Option<u32>,
        process: HANDLE,
    }

    // SAFETY: Prozess-Handle darf zwischen Threads wandern
    unsafe impl Send for Child {}

    impl Child {
        pub fn running(&self) -> bool {
            // SAFETY: gültiges Prozess-Handle
            unsafe { WaitForSingleObject(self.process, 0) == WAIT_TIMEOUT }
        }

        pub fn kill(self) {
            // SAFETY: gültiges Prozess-Handle, danach geschlossen
            unsafe {
                TerminateProcess(self.process, 0);
                CloseHandle(self.process);
            }
        }
    }

    pub fn console_session() -> Option<u32> {
        // SAFETY: einfache Abfrage
        let id = unsafe { WTSGetActiveConsoleSessionId() };
        (id != u32::MAX).then_some(id)
    }

    /// Pfad der Lifeline-App (liegt neben dem Dienst im Programmordner)
    fn app_path() -> Option<std::path::PathBuf> {
        let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        ["Lifeline.exe", "lifeline-app.exe"].iter().map(|n| dir.join(n)).find(|p| p.exists())
    }

    pub fn spawn_helper(session: u32) -> Result<Child, String> {
        let app = app_path().ok_or("Lifeline.exe nicht gefunden")?;
        let app_s = app.display().to_string();
        // SAFETY: Windows-API mit gültigen, lokal gehaltenen Puffern; Handles werden geschlossen
        unsafe {
            let mut own: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) == 0 {
                return Err("Dienst-Token nicht lesbar".into());
            }
            let mut token: HANDLE = ptr::null_mut();
            let ok = DuplicateTokenEx(own, TOKEN_ALL_ACCESS, ptr::null(), SecurityImpersonation, TokenPrimary, &mut token);
            CloseHandle(own);
            if ok == 0 {
                return Err("Token nicht kopierbar".into());
            }
            let sid = session;
            if SetTokenInformation(token, TokenSessionId, &sid as *const u32 as *const c_void, 4) == 0 {
                CloseHandle(token);
                return Err("Sitzung nicht setzbar".into());
            }
            let mut desktop = wide("winsta0\\default");
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = desktop.as_mut_ptr();
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let app_w = wide(&app_s);
            let mut cmd = wide(&format!("\"{app_s}\" --desktop-helper"));
            let created = CreateProcessAsUserW(
                token,
                app_w.as_ptr(),
                cmd.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_NO_WINDOW,
                ptr::null(),
                ptr::null(),
                &si,
                &mut pi,
            );
            CloseHandle(token);
            if created == 0 {
                return Err(format!("Start fehlgeschlagen ({})", std::io::Error::last_os_error()));
            }
            CloseHandle(pi.hThread);
            Ok(Child { session: Some(session), process: pi.hProcess })
        }
    }

    /// Erlaubt Diensten, Strg+Alt+Entf auszulösen (Richtlinie SoftwareSASGeneration = 1)
    pub fn allow_software_sas() {
        let key = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
        let name = wide("SoftwareSASGeneration");
        let value: u32 = 1;
        // SAFETY: gültige Zeichenketten und 4-Byte-Wert
        unsafe {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                REG_DWORD,
                &value as *const u32 as *const c_void,
                4,
            );
        }
    }

    pub fn send_sas() -> bool {
        let lib = wide("sas.dll");
        // SAFETY: Funktion aus sas.dll mit dokumentierter Signatur `void SendSAS(BOOL AsUser)`
        unsafe {
            let h = LoadLibraryW(lib.as_ptr());
            if h.is_null() {
                return false;
            }
            let Some(f) = GetProcAddress(h, c"SendSAS".as_ptr() as *const u8) else { return false };
            let send: unsafe extern "system" fn(i32) = std::mem::transmute(f);
            send(0);
        }
        true
    }

    /// Konsolensitzung trennen → Windows zeigt den Sperrbildschirm
    pub fn lock() {
        if let Some(sid) = console_session() {
            // SAFETY: einfache Abfrage
            unsafe {
                WTSDisconnectSession(WTS_CURRENT_SERVER_HANDLE, sid, 0);
            }
        }
    }
}
