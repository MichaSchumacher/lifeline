//! Lifeline-App: Fenster mit ID/Passwort + Menüleisten-Icon.
//! Die eigentliche Arbeit macht der Hintergrunddienst; die App ist nur Oberfläche.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod capture;
mod clip;
mod desk;
mod helper;
mod input;
mod local;
mod perm;
mod stream;
mod viewer;

use std::{process::Command, time::Duration};

use lifeline_protocol::local::{Request, Status};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Manager, WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

// ---------------------------------------------------------------------------
// Befehle für die Oberfläche
// ---------------------------------------------------------------------------

#[tauri::command]
async fn status() -> Result<Status, String> {
    local::request(Request::Status).await
}

#[derive(serde::Serialize)]
struct SessionView {
    session: Option<lifeline_protocol::local::SessionInfo>,
    chat: Vec<lifeline_protocol::local::ChatLine>,
}

#[tauri::command]
async fn connect(target: String, password: Option<String>, direct: Option<bool>) -> Result<SessionView, String> {
    let r = local::call(Request::Connect { target, password, direct: direct.unwrap_or(false) }).await?;
    Ok(SessionView { session: r.session, chat: r.chat })
}

#[tauri::command]
async fn session_poll(session_id: String, since: u64) -> Result<SessionView, String> {
    let r = local::call(Request::SessionPoll { session_id, since }).await?;
    Ok(SessionView { session: r.session, chat: r.chat })
}

#[tauri::command]
async fn session_send(session_id: String, text: String) -> Result<(), String> {
    local::call(Request::SessionSend { session_id, text }).await.map(|_| ())
}

#[tauri::command]
async fn session_close(session_id: String) -> Result<(), String> {
    local::call(Request::SessionClose { session_id }).await.map(|_| ())
}

#[tauri::command]
async fn approve(session_id: String, accept: bool) -> Result<Status, String> {
    local::call(Request::Approve { session_id, accept }).await?;
    local::request(Request::Status).await
}

#[tauri::command]
async fn login(username: String, password: String, totp: Option<String>) -> Result<Status, String> {
    local::request(Request::Login { username, password, totp }).await
}

#[tauri::command]
async fn logout() -> Result<Status, String> {
    local::request(Request::Logout).await
}

#[tauri::command]
async fn address_book(op: lifeline_protocol::AddressOp) -> Result<Vec<lifeline_protocol::AddressEntry>, String> {
    Ok(local::call(Request::AddressBook { op }).await?.address_book.unwrap_or_default())
}

#[tauri::command]
async fn list_devices() -> Result<Vec<lifeline_protocol::RemoteDevice>, String> {
    Ok(local::call(Request::ListDevices).await?.devices)
}

/// Badge ein-/ausklappen
#[tauri::command]
fn badge_resize(app: AppHandle, expanded: bool, rows: Option<u32>) {
    if let Some(w) = app.get_webview_window("badge") {
        let h = if expanded { 58.0 + 44.0 * rows.unwrap_or(1).max(1) as f64 } else { 40.0 };
        let wdt = if expanded { 320.0 } else { 190.0 };
        let _ = w.set_size(tauri::LogicalSize::new(wdt, h));
    }
}

/// Badge am Host: zeigt, wer verbunden ist (immer im Vordergrund).
fn update_badge(app: &AppHandle, host_sessions: usize) {
    let existing = app.get_webview_window("badge");
    match (host_sessions > 0, existing) {
        (true, None) => {
            let builder = tauri::WebviewWindowBuilder::new(app, "badge", tauri::WebviewUrl::App("badge.html".into()))
                .title("Lifeline – Sitzung aktiv")
                .inner_size(320.0, 102.0)
                .resizable(false)
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(false)
                .visible_on_all_workspaces(true);
            if let Ok(w) = builder.build() {
                // Oben mittig auf dem Hauptbildschirm
                if let Ok(Some(m)) = w.primary_monitor() {
                    let scale = m.scale_factor();
                    let size = m.size().to_logical::<f64>(scale);
                    let _ = w.set_position(tauri::LogicalPosition::new((size.width - 320.0) / 2.0, 36.0));
                }
            }
        }
        (true, Some(w)) => {
            // Falls das Badge nur versteckt wurde: wieder einblenden
            if !w.is_visible().unwrap_or(true) {
                let _ = w.show();
                let _ = w.set_always_on_top(true);
            }
        }
        (false, Some(w)) => {
            let _ = w.destroy();
        }
        _ => {}
    }
}

#[tauri::command]
async fn set_support_name(name: String) -> Result<Status, String> {
    local::request(Request::SetSupportName { name }).await
}

#[tauri::command]
async fn rotate_password() -> Result<Status, String> {
    local::request(Request::RotatePassword).await
}

#[tauri::command]
async fn set_lan(enabled: bool) -> Result<Status, String> {
    let st = local::request(Request::Status).await?;
    run_cli(&st, &["lan", if enabled { "on" } else { "off" }])?;
    local::request(Request::Status).await
}

#[tauri::command]
async fn set_lock_after(enabled: bool) -> Result<Status, String> {
    let st = local::request(Request::Status).await?;
    run_cli(&st, &["lock-after", if enabled { "on" } else { "off" }])?;
    local::request(Request::Status).await
}

#[tauri::command]
async fn set_fixed_password(password: String) -> Result<Status, String> {
    if password.chars().count() < 10 {
        return Err("Das feste Passwort muss mindestens 10 Zeichen haben".into());
    }
    let st = local::request(Request::Status).await?;

    // Passwort nicht auf der Kommandozeile übergeben (wäre in der Prozessliste sichtbar),
    // sondern über eine nur für uns lesbare Datei, die die CLI danach löscht.
    let path = std::env::temp_dir().join(format!("lifeline-pw-{}", std::process::id()));
    write_private(&path, &password).map_err(|e| format!("Temporäre Datei: {e}"))?;
    let path_str = path.display().to_string();
    let result = run_cli(&st, &["password", "set", "--from-file", &path_str]);
    let _ = std::fs::remove_file(&path);
    result?;
    local::request(Request::Status).await
}

#[tauri::command]
async fn clear_fixed_password() -> Result<Status, String> {
    let st = local::request(Request::Status).await?;
    run_cli(&st, &["password", "clear"])?;
    local::request(Request::Status).await
}

#[tauri::command]
async fn enroll(server: String, token: String) -> Result<Status, String> {
    // Erstregistrierung macht der Dienst selbst – ohne Admin-Abfrage,
    // mit Zeitlimit und verständlicher Fehlermeldung.
    local::request(Request::Enroll { server: server.trim().into(), token: token.trim().into() }).await
}

/// Server wechseln: Gerät beim neuen Server registrieren (Admin-Abfrage)
#[tauri::command]
async fn change_server(server: String, token: String) -> Result<Status, String> {
    let server = server.trim().trim_end_matches('/').to_string();
    if !(server.starts_with("https://") || server.starts_with("http://")) {
        return Err("Server-Adresse muss mit https:// (oder http:// im LAN) beginnen".into());
    }
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err("Bitte den Registrierungs-Token eintragen".into());
    }
    let st = local::request(Request::Status).await?;
    run_cli(&st, &["enroll", "--server", &server, "--token", &token])?;
    // Dienst verbindet sich neu – kurz warten, bis die neue ID da ist
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Ok(st) = local::request(Request::Status).await {
            if st.server_url.as_deref().map(|u| u.trim_end_matches('/')) == Some(server.as_str()) {
                return Ok(st);
            }
        }
    }
    local::request(Request::Status).await
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let al = app.autolaunch();
    let result = if enabled { al.enable() } else { al.disable() };
    result.map_err(|e| e.to_string())?;
    al.is_enabled().map_err(|e| e.to_string())
}

fn write_private(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(content.as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

// ---------------------------------------------------------------------------
// Admin-Aktionen über die Lifeline-Kommandozeile
// ---------------------------------------------------------------------------

/// Führt die Lifeline-CLI aus. Läuft der Dienst mit Systemrechten, wird vorher
/// nach dem Admin-Passwort gefragt (macOS-Dialog, polkit bzw. UAC).
fn run_cli(st: &Status, args: &[&str]) -> Result<(), String> {
    let mut full: Vec<String> = vec!["--config-dir".into(), st.config_dir.clone()];
    full.extend(args.iter().map(|s| s.to_string()));

    // Ergebnisdatei: bei Admin-Aufrufen kommt die Ausgabe sonst nicht zurück (v. a. Windows/UAC)
    let result_file = std::env::temp_dir().join(format!("lifeline-result-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&result_file);
    full.push("--result-file".into());
    full.push(result_file.display().to_string());

    let output = if st.privileged {
        elevated(&st.cli_path, &full)?
    } else {
        let mut cmd = Command::new(&st.cli_path);
        cmd.args(&full);
        hide_console(&mut cmd);
        cmd.output().map_err(|e| format!("Lifeline-Kommandozeile nicht startbar: {e}"))?
    };

    let result = std::fs::read_to_string(&result_file).ok();
    let _ = std::fs::remove_file(&result_file);
    if let Some(r) = result {
        let r = r.trim();
        return if r == "ok" { Ok(()) } else { Err(r.to_string()) };
    }

    if output.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        let msg = err
            .lines()
            .rev()
            .find(|l| l.contains("Error") || l.contains("Fehler") || !l.trim().is_empty())
            .unwrap_or("Aktion fehlgeschlagen")
            .trim()
            .trim_start_matches("Error: ")
            .to_string();
        if msg.contains("User canceled") || msg.contains("(-128)") {
            Err("Abgebrochen".into())
        } else {
            Err(msg)
        }
    }
}

/// Unter Windows kein Konsolenfenster aufblitzen lassen.
#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

#[cfg(target_os = "macos")]
fn elevated(cli: &str, args: &[String]) -> Result<std::process::Output, String> {
    fn sh_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
    let cmd = std::iter::once(sh_quote(cli))
        .chain(args.iter().map(|a| sh_quote(a)))
        .collect::<Vec<_>>()
        .join(" ");
    let script = format!(
        "do shell script \"{}\" with prompt \"Lifeline möchte eine Einstellung ändern.\" with administrator privileges",
        cmd.replace('\\', "\\\\").replace('"', "\\\"")
    );
    Command::new("osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| e.to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn elevated(cli: &str, args: &[String]) -> Result<std::process::Output, String> {
    Command::new("pkexec").arg(cli).args(args).output().map_err(|e| e.to_string())
}

#[cfg(windows)]
fn elevated(cli: &str, args: &[String]) -> Result<std::process::Output, String> {
    let quoted = args
        .iter()
        .map(|a| format!("'\"{}\"'", a.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    let ps = format!(
        "$p = Start-Process -FilePath '{}' -ArgumentList {} -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode",
        cli.replace('\'', "''"),
        quoted
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps]);
    hide_console(&mut cmd);
    cmd.output().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Fenster und Menüleiste
// ---------------------------------------------------------------------------

fn show_main(app: &AppHandle) {
    // macOS: App ohne Dock-Symbol muss aktiviert werden, sonst geht der erste Klick ins Leere
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    // Windows: vom Dienst als SYSTEM gestarteter Bildschirm-Helfer (ohne Fenster)
    if std::env::args().any(|a| a == "--desktop-helper") {
        helper::run_standalone();
        return;
    }
    // Die Oberfläche nie als SYSTEM-Konto öffnen (z. B. versehentlich vom Dienst gestartet)
    if running_as_system() {
        return;
    }
    tauri::Builder::default()
        // Nur eine Instanz: ein zweiter Start holt das vorhandene Fenster nach vorne
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_autostart,
            set_autostart,
            connect,
            session_poll,
            session_send,
            session_close,
            approve,
            address_book,
            viewer::viewer_open,
            viewer::monitor_window,
            viewer::view_attach,
            viewer::view_send,
            viewer::view_detach,
            viewer::save_screenshot,
            viewer::default_screenshot_dir,
            viewer::permissions,
            viewer::open_permission,
            set_support_name,
            login,
            logout,
            list_devices,
            badge_resize,
            status,
            rotate_password,
            set_lan,
            set_lock_after,
            set_fixed_password,
            clear_fixed_password,
            enroll,
            change_server
        ])
        .setup(|app| {
            // Start als Menüleisten-App; der Full-Client bekommt gleich danach
            // sein Dock-Symbol (sobald der Gerätetyp bekannt ist)
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // macOS: knappes deutsches App-Menü statt des englischen Standardmenüs
            #[cfg(target_os = "macos")]
            {
                use tauri::menu::Submenu;
                let app_menu = Submenu::with_items(
                    app,
                    "Lifeline",
                    true,
                    &[
                        &PredefinedMenuItem::about(app, Some("Über Lifeline"), None)?,
                        &PredefinedMenuItem::separator(app)?,
                        &PredefinedMenuItem::hide(app, Some("Lifeline ausblenden"))?,
                        &PredefinedMenuItem::hide_others(app, Some("Andere ausblenden"))?,
                        &PredefinedMenuItem::separator(app)?,
                        &PredefinedMenuItem::quit(app, Some("Lifeline beenden"))?,
                    ],
                )?;
                let edit_menu = Submenu::with_items(
                    app,
                    "Bearbeiten",
                    true,
                    &[
                        &PredefinedMenuItem::undo(app, Some("Widerrufen"))?,
                        &PredefinedMenuItem::redo(app, Some("Wiederholen"))?,
                        &PredefinedMenuItem::separator(app)?,
                        &PredefinedMenuItem::cut(app, Some("Ausschneiden"))?,
                        &PredefinedMenuItem::copy(app, Some("Kopieren"))?,
                        &PredefinedMenuItem::paste(app, Some("Einsetzen"))?,
                        &PredefinedMenuItem::select_all(app, Some("Alles auswählen"))?,
                    ],
                )?;
                let window_menu = Submenu::with_items(
                    app,
                    "Fenster",
                    true,
                    &[
                        &PredefinedMenuItem::minimize(app, Some("Im Dock ablegen"))?,
                        &PredefinedMenuItem::close_window(app, Some("Schließen"))?,
                    ],
                )?;
                app.set_menu(Menu::with_items(app, &[&app_menu, &edit_menu, &window_menu])?)?;
            }

            // Bildschirm & Eingaben für Fernwartung bereitstellen
            helper::spawn();

            // Beim allerersten Start der installierten App: Autostart beim Login einschalten.
            // (Nicht bei Entwicklungs-Builds, sonst landet die Test-Binary im Login.)
            if !cfg!(debug_assertions) {
                if let Ok(dir) = app.path().app_config_dir() {
                    let marker = dir.join("autostart-initialized");
                    if !marker.exists() {
                        let _ = std::fs::create_dir_all(&dir);
                        let _ = app.autolaunch().enable();
                        let _ = std::fs::write(&marker, "1");
                    }
                }
            }

            let open = MenuItem::with_id(app, "open", "Lifeline öffnen", true, None::<&str>)?;
            let id_item = MenuItem::with_id(app, "id", "ID: –", false, None::<&str>)?;
            let state_item = MenuItem::with_id(app, "state", "Verbinde …", false, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let quit = MenuItem::with_id(app, "quit", "Fenster beenden (Dienst läuft weiter)", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &sep, &id_item, &state_item, &sep2, &quit])?;

            let tray = TrayIconBuilder::with_id("main")
                .icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
                .icon_as_template(true)
                                .tooltip("Lifeline")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            // Menüleisten-Einträge regelmäßig aktualisieren
            let id_item_c = id_item.clone();
            let state_item_c = state_item.clone();
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut shown_request: Option<String> = None;
                let mut opened_viewers: std::collections::HashSet<String> = Default::default();
                let mut tick: u32 = 0;
                #[cfg(target_os = "macos")]
                let mut dock_set = false;
                loop {
                    let status = local::request(Request::Status).await;
                    // macOS: Full-Client mit Dock-Symbol, reiner Host nur in der Menüleiste
                    #[cfg(target_os = "macos")]
                    if let Ok(st) = &status {
                        let host_only = st.client_kind == Some(lifeline_protocol::ClientKind::Host)
                            || (st.client_kind.is_none() && st.build_kind == lifeline_protocol::ClientKind::Host);
                        if !dock_set {
                            dock_set = true;
                            if !host_only {
                                let h = app_handle.clone();
                                let _ = app_handle.run_on_main_thread(move || {
                                    let _ = h.set_activation_policy(tauri::ActivationPolicy::Regular);
                                });
                            }
                        }
                    }
                    // Badge für laufende Host-Sitzungen
                    if let Ok(st) = &status {
                        let hosts = st.sessions.iter().filter(|s| {
                            s.role == lifeline_protocol::local::SessionRole::Host
                                && s.state == lifeline_protocol::local::SessionState::Connected
                        }).count();
                        update_badge(&app_handle, hosts);
                        // Neue eigene Fernwartung → Bildschirmfenster öffnen
                        for s in st.sessions.iter().filter(|s| {
                            s.role == lifeline_protocol::local::SessionRole::Viewer
                                && s.state == lifeline_protocol::local::SessionState::Connected
                        }) {
                            if opened_viewers.insert(s.id.clone()) {
                                viewer::open(&app_handle, &s.id);
                            }
                        }
                    }
                    // Neue Verbindungsanfrage → Fenster sofort zeigen
                    if let Ok(st) = &status {
                        match &st.pending {
                            Some(p) if shown_request.as_deref() != Some(p.session_id.as_str()) => {
                                shown_request = Some(p.session_id.clone());
                                show_main(&app_handle);
                                if let Some(w) = app_handle.get_webview_window("main") {
                                    let _ = w.set_always_on_top(true);
                                    let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
                                }
                            }
                            None if shown_request.is_some() => {
                                shown_request = None;
                                if let Some(w) = app_handle.get_webview_window("main") {
                                    let _ = w.set_always_on_top(false);
                                }
                            }
                            _ => {}
                        }
                    }
                    tick += 1;
                    if tick % 5 != 1 {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                    let (id_text, state_text) = match status {
                        Ok(st) => (
                            format!("ID: {}", st.device_id.map(|i| i.to_string()).unwrap_or_else(|| "nicht registriert".into())),
                            match st.connection {
                                lifeline_protocol::local::Connection::Online => "● Online",
                                lifeline_protocol::local::Connection::Connecting => "Verbinde …",
                                lifeline_protocol::local::Connection::Offline => "○ Offline",
                                lifeline_protocol::local::Connection::Rejected => "Vom Server abgelehnt",
                                lifeline_protocol::local::Connection::NotEnrolled => "Nicht registriert",
                            }
                            .to_string(),
                        ),
                        Err(_) => ("ID: –".into(), "Dienst läuft nicht".into()),
                    };
                    let _ = id_item_c.set_text(&id_text);
                    let _ = state_item_c.set_text(&state_text);
                    let _ = tray.set_tooltip(Some(format!("Lifeline – {id_text}")));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });

            show_main(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Schließen versteckt nur das Fenster; das Menüleisten-Icon bleibt.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let _ = window.hide();
                    api.prevent_close();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Lifeline-App konnte nicht starten")
        .run(|_app, _event| {
            // macOS: Klick aufs Dock-Symbol öffnet das Fenster wieder
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { has_visible_windows, .. } = _event {
                if !has_visible_windows {
                    show_main(_app);
                }
            }
        });
}

/// Läuft dieser Prozess als SYSTEM (Windows-Dienstkonto)?
fn running_as_system() -> bool {
    #[cfg(windows)]
    {
        let profile = std::env::var("USERPROFILE").unwrap_or_default().to_lowercase();
        let user = std::env::var("USERNAME").unwrap_or_default();
        return profile.contains("systemprofile") || user.ends_with('$');
    }
    #[cfg(not(windows))]
    false
}
