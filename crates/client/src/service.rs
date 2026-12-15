//! Installation als Hintergrunddienst:
//! macOS LaunchDaemon, Linux systemd, Windows-Dienst.

use std::{path::PathBuf, process::Command};

use anyhow::{bail, Context};

#[allow(dead_code)]
pub const LABEL: &str = "de.lifeline.agent";
#[allow(dead_code)]
pub const SERVICE_NAME: &str = "Lifeline";

fn run(cmd: &str, args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new(cmd)
        .args(args)
        .status()
        .with_context(|| format!("{cmd} konnte nicht gestartet werden"))?;
    if !status.success() {
        bail!("{cmd} {} fehlgeschlagen ({status})", args.join(" "));
    }
    Ok(())
}

fn require_privileged() -> anyhow::Result<()> {
    if !crate::state::is_privileged() {
        bail!("Dafür sind Admin-Rechte nötig (macOS/Linux: mit sudo ausführen, Windows: als Administrator)");
    }
    Ok(())
}

fn copy_self(dest: &PathBuf) -> anyhow::Result<()> {
    let me = std::env::current_exe()?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if me != *dest {
        // Erst unter temporärem Namen kopieren, dann ersetzen (laufende Binary bleibt gültig)
        let tmp = dest.with_extension("new");
        std::fs::copy(&me, &tmp).with_context(|| format!("Kopieren nach {} fehlgeschlagen", tmp.display()))?;
        std::fs::rename(&tmp, dest)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
const BIN: &str = "/Library/Application Support/Lifeline/bin/lifeline";
#[cfg(target_os = "macos")]
const PLIST: &str = "/Library/LaunchDaemons/de.lifeline.agent.plist";

#[cfg(target_os = "macos")]
pub fn install() -> anyhow::Result<()> {
    require_privileged()?;
    let bin = PathBuf::from(BIN);
    copy_self(&bin)?;
    std::fs::create_dir_all("/Library/Logs/Lifeline")?;
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{BIN}</string><string>run</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>/Library/Logs/Lifeline/agent.log</string>
  <key>StandardErrorPath</key><string>/Library/Logs/Lifeline/agent.log</string>
</dict>
</plist>
"#
    );
    std::fs::write(PLIST, plist)?;
    // `lifeline` als Befehl im Terminal verfügbar machen
    let _ = std::fs::create_dir_all("/usr/local/bin");
    let _ = std::fs::remove_file("/usr/local/bin/lifeline");
    if std::os::unix::fs::symlink(BIN, "/usr/local/bin/lifeline").is_ok() {
        println!("Befehl `lifeline` ist jetzt im Terminal verfügbar.");
    }
    let _ = run("launchctl", &["bootout", &format!("system/{LABEL}")]);
    run("launchctl", &["bootstrap", "system", PLIST])?;
    println!("Dienst installiert und gestartet ({LABEL}).");
    println!("Log: /Library/Logs/Lifeline/agent.log");
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn uninstall(purge: bool) -> anyhow::Result<()> {
    require_privileged()?;
    let _ = run("launchctl", &["bootout", &format!("system/{LABEL}")]);
    let _ = std::fs::remove_file(PLIST);
    let _ = std::fs::remove_file(BIN);
    if std::fs::read_link("/usr/local/bin/lifeline").map(|t| t == PathBuf::from(BIN)).unwrap_or(false) {
        let _ = std::fs::remove_file("/usr/local/bin/lifeline");
    }
    if purge {
        let _ = std::fs::remove_dir_all(crate::config::default_dir());
        println!("Konfiguration, Geräteschlüssel und Passwörter gelöscht.");
    }
    println!("Dienst entfernt.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Linux
// ---------------------------------------------------------------------------

#[cfg(all(unix, not(target_os = "macos")))]
const BIN: &str = "/usr/local/bin/lifeline";
#[cfg(all(unix, not(target_os = "macos")))]
const UNIT: &str = "/etc/systemd/system/lifeline.service";

#[cfg(all(unix, not(target_os = "macos")))]
pub fn install() -> anyhow::Result<()> {
    require_privileged()?;
    copy_self(&PathBuf::from(BIN))?;
    std::fs::write(
        UNIT,
        format!(
            "[Unit]\nDescription=Lifeline Remote-Support-Agent\nAfter=network-online.target\nWants=network-online.target\n\n\
             [Service]\nExecStart={BIN} run\nRestart=always\nRestartSec=5\n\n[Install]\nWantedBy=multi-user.target\n"
        ),
    )?;
    run("systemctl", &["daemon-reload"])?;
    run("systemctl", &["enable", "--now", "lifeline.service"])?;
    println!("Dienst installiert und gestartet (lifeline.service). Log: journalctl -u lifeline");
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn uninstall(purge: bool) -> anyhow::Result<()> {
    require_privileged()?;
    let _ = run("systemctl", &["disable", "--now", "lifeline.service"]);
    let _ = std::fs::remove_file(UNIT);
    let _ = run("systemctl", &["daemon-reload"]);
    let _ = std::fs::remove_file(BIN);
    if purge {
        let _ = std::fs::remove_dir_all(crate::config::default_dir());
        println!("Konfiguration, Geräteschlüssel und Passwörter gelöscht.");
    }
    println!("Dienst entfernt.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn win_bin() -> PathBuf {
    let base = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(base).join("Lifeline").join("lifeline.exe")
}

#[cfg(windows)]
pub fn install() -> anyhow::Result<()> {
    let bin = win_bin();
    copy_self(&bin)?;
    let bin_path = format!("\"{}\" service-run", bin.display());
    let _ = run("sc.exe", &["stop", SERVICE_NAME]);
    let _ = run("sc.exe", &["delete", SERVICE_NAME]);
    run("sc.exe", &["create", SERVICE_NAME, "binPath=", &bin_path, "start=", "auto", "DisplayName=", "Lifeline Agent"])
        .context("Dienst anlegen fehlgeschlagen – als Administrator ausführen")?;
    let _ = run("sc.exe", &["description", SERVICE_NAME, "Lifeline Remote-Support-Agent"]);
    let _ = run("sc.exe", &["failure", SERVICE_NAME, "reset=", "86400", "actions=", "restart/5000/restart/5000/restart/30000"]);
    run("sc.exe", &["start", SERVICE_NAME])?;
    println!("Dienst installiert und gestartet ({SERVICE_NAME}).");
    Ok(())
}

#[cfg(windows)]
pub fn uninstall(purge: bool) -> anyhow::Result<()> {
    let _ = run("sc.exe", &["stop", SERVICE_NAME]);
    run("sc.exe", &["delete", SERVICE_NAME]).context("Als Administrator ausführen")?;
    let _ = std::fs::remove_file(win_bin());
    if purge {
        let _ = std::fs::remove_dir_all(crate::config::default_dir());
    }
    println!("Dienst entfernt.");
    Ok(())
}

/// Einstiegspunkt, wenn Windows den Dienst startet.
#[cfg(windows)]
pub mod windows_entry {
    use std::{ffi::OsString, time::Duration};

    use windows_service::{
        define_windows_service,
        service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType},
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
    };

    define_windows_service!(ffi_service_main, service_main);

    pub fn run() -> anyhow::Result<()> {
        service_dispatcher::start(super::SERVICE_NAME, ffi_service_main)?;
        Ok(())
    }

    fn status(state: ServiceState, accept: ServiceControlAccept) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        }
    }

    fn service_main(_args: Vec<OsString>) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = std::sync::Mutex::new(Some(tx));
        let handler = move |event| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(handle) = service_control_handler::register(super::SERVICE_NAME, handler) else {
            return;
        };
        let _ = handle.set_service_status(status(
            ServiceState::Running,
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        ));

        if let Ok(rt) = tokio::runtime::Runtime::new() {
            rt.block_on(async {
                tokio::select! {
                    r = crate::run_agent(crate::config::default_dir()) => {
                        if let Err(e) = r { tracing::error!("Agent beendet: {e:#}"); }
                    }
                    _ = rx => {}
                }
            });
        }
        let _ = handle.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty()));
    }
}
