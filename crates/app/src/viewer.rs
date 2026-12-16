//! Bildschirmfenster des Supporters: Fenster öffnen, Datenstrom zur Sitzung,
//! Screenshots speichern, Systemberechtigungen.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex, OnceLock,
    },
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use lifeline_protocol::{local::StreamKind, session};
use tauri::{
    ipc::{Channel, InvokeResponseBody},
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder,
};
use tokio::sync::mpsc;

use crate::{perm, stream};

static VIEWS: OnceLock<Mutex<HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>>> = OnceLock::new();
static NEXT_VIEW: AtomicU32 = AtomicU32::new(1);
static NEXT_WINDOW: AtomicU32 = AtomicU32::new(1);

fn views() -> &'static Mutex<HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>> {
    VIEWS.get_or_init(Default::default)
}

fn init_script(session_id: &str, monitor: Option<&str>, solo: bool) -> String {
    let cfg = serde_json::json!({ "sid": session_id, "mon": monitor, "solo": solo });
    format!("window.__LL_VIEW = {cfg};")
}

/// Hauptfenster für Fernwartungen (Reiter je Sitzung) öffnen bzw. nach vorne holen
pub fn open(app: &AppHandle, session_id: &str) {
    if let Some(w) = app.get_webview_window("viewer") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = app.emit_to("viewer", "viewer-focus", session_id.to_string());
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = app.show();
    let built = WebviewWindowBuilder::new(app, "viewer", WebviewUrl::App("viewer.html".into()))
        .title("Lifeline – Fernwartung")
        .inner_size(1280.0, 820.0)
        .min_inner_size(640.0, 420.0)
        .initialization_script(init_script(session_id, None, false))
        .accept_first_mouse(true)
        .build();
    if let Ok(w) = built {
        let _ = w.set_focus();
    }
}

#[tauri::command]
pub fn viewer_open(app: AppHandle, session_id: String) {
    open(&app, &session_id);
}

/// Einen Bildschirm des Geräts in einem eigenen Fenster öffnen
#[tauri::command]
pub fn monitor_window(app: AppHandle, session_id: String, monitor: String, title: String) -> Result<(), String> {
    let label = format!("mon-{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
    WebviewWindowBuilder::new(&app, label, WebviewUrl::App("viewer.html".into()))
        .title(format!("Lifeline – {title}"))
        .inner_size(1100.0, 700.0)
        .min_inner_size(480.0, 320.0)
        .initialization_script(init_script(&session_id, Some(&monitor), true))
        .accept_first_mouse(true)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Bildschirmfenster an die Sitzung hängen. Bilder kommen als Rohdaten,
/// Meldungen als JSON über `on_event`.
#[tauri::command]
pub async fn view_attach(
    session_id: String,
    clipboard: bool,
    on_event: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let (mut reader, mut writer) = stream::open(StreamKind::View { session_id }).await?;
    let id = NEXT_VIEW.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    views().lock().expect("lock").insert(id, tx.clone());

    // Geteilte Zwischenablage: lokale Kopien zum Gerät schicken (nur Hauptfenster)
    let clip = clipboard.then(|| {
        let tx = tx.clone();
        crate::clip::Clip::start(move |text| {
            if let Ok(bytes) = serde_json::to_vec(&session::Msg::Clipboard { text }) {
                let _ = tx.send(bytes);
            }
        })
    });

    tauri::async_runtime::spawn(async move {
        while let Some(p) = rx.recv().await {
            if stream::write_packet(&mut writer, &p).await.is_err() {
                break;
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        while let Some(p) = stream::read_packet(&mut reader).await {
            let body = if session::is_binary(&p) {
                InvokeResponseBody::Raw(p)
            } else {
                if let (Some(c), Ok(session::Msg::Clipboard { text })) = (&clip, serde_json::from_slice::<session::Msg>(&p)) {
                    c.set(text);
                }
                InvokeResponseBody::Json(String::from_utf8_lossy(&p).into_owned())
            };
            if on_event.send(body).is_err() {
                break;
            }
        }
        let _ = on_event.send(InvokeResponseBody::Json(r#"{"t":"stream_closed"}"#.into()));
        views().lock().expect("lock").remove(&id);
    });
    Ok(id)
}

#[tauri::command]
pub fn view_send(view: u32, msg: serde_json::Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
    let map = views().lock().expect("lock");
    let tx = map.get(&view).ok_or("Verbindung zum Bildschirm beendet")?;
    tx.send(bytes).map_err(|_| "Verbindung zum Bildschirm beendet".to_string())
}

#[tauri::command]
pub fn view_detach(view: u32) {
    views().lock().expect("lock").remove(&view);
}

#[tauri::command]
pub fn default_screenshot_dir(app: AppHandle) -> Option<String> {
    let base = app.path().picture_dir().or_else(|_| app.path().desktop_dir()).ok()?;
    Some(base.join("Lifeline").display().to_string())
}

/// Screenshot (JPEG, Base64) im gewählten Ordner speichern → Pfad
#[tauri::command]
pub fn save_screenshot(dir: String, name: String, data: String) -> Result<String, String> {
    let bytes = B64.decode(data).map_err(|_| "Ungültige Bilddaten".to_string())?;
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Ordner nicht anlegbar: {e}"))?;
    let clean: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' })
        .collect();
    let mut path = dir.join(format!("{}.jpg", clean.trim()));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{} ({n}).jpg", clean.trim()));
        n += 1;
    }
    std::fs::write(&path, bytes).map_err(|e| format!("Speichern fehlgeschlagen: {e}"))?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn permissions() -> perm::Permissions {
    perm::status()
}

#[tauri::command]
pub fn open_permission(kind: String) {
    match kind.as_str() {
        "input" => perm::request_input(),
        _ => perm::request_screen(),
    }
    perm::open_settings(&kind);
}
