//! Windows: Der SYSTEM-Helfer folgt dem aktiven Eingabe-Desktop (normaler
//! Desktop, UAC-Abfrage, Anmelde- oder Sperrbildschirm). Muss in jedem Thread
//! aufgerufen werden, der aufnimmt oder Eingaben einspielt.

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;

    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
    };

    const GENERIC_ALL: u32 = 0x1000_0000;

    thread_local! {
        static CURRENT: RefCell<(isize, Vec<u16>)> = const { RefCell::new((0, Vec::new())) };
    }

    fn name(h: isize) -> Vec<u16> {
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        // SAFETY: Puffer mit passender Größe
        let ok = unsafe {
            GetUserObjectInformationW(h as _, UOI_NAME, buf.as_mut_ptr().cast(), (buf.len() * 2) as u32, &mut needed)
        };
        if ok == 0 {
            return Vec::new();
        }
        buf.iter().take_while(|c| **c != 0).copied().collect()
    }

    pub fn follow() {
        // SAFETY: Desktop-Handles werden genau einmal geschlossen
        unsafe {
            let h = OpenInputDesktop(0, 0, GENERIC_ALL) as isize;
            if h == 0 {
                return;
            }
            let n = name(h);
            CURRENT.with(|c| {
                let mut cur = c.borrow_mut();
                if cur.0 != 0 && cur.1 == n {
                    CloseDesktop(h as _);
                } else if SetThreadDesktop(h as _) != 0 {
                    if cur.0 != 0 {
                        CloseDesktop(cur.0 as _);
                    }
                    *cur = (h, n);
                } else {
                    CloseDesktop(h as _);
                }
            });
        }
    }

    /// Koordinaten in echten Pixeln (sonst skaliert Windows bei 125 %/150 %)
    pub fn dpi_aware() {
        use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        // SAFETY: einfache Prozesseinstellung
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }
}

#[cfg(windows)]
pub use imp::{dpi_aware, follow};

#[cfg(not(windows))]
pub fn follow() {}

#[cfg(not(windows))]
pub fn dpi_aware() {}

/// Bildschirm sperren (Benutzersitzung)
pub fn lock_screen() {
    #[cfg(windows)]
    // SAFETY: einfache Systemfunktion
    unsafe {
        windows_sys::Win32::System::Shutdown::LockWorkStation();
    }
    #[cfg(target_os = "macos")]
    // SAFETY: private, aber seit Jahren stabile Funktion aus login.framework; vorher geprüft
    unsafe {
        let path = c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
        let lib = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY);
        if !lib.is_null() {
            let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
            if !f.is_null() {
                let lock: extern "C" fn() -> i32 = std::mem::transmute(f);
                lock();
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("loginctl").arg("lock-session").status();
    }
}
