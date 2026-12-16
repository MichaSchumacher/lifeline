//! Bildschirm-Helfer: Die Lifeline-App in der Benutzersitzung stellt dem
//! Dienst Bildschirm und Eingaben zur Verfügung (der Dienst selbst läuft als
//! root/SYSTEM ohne Zugriff auf den Bildschirm des Benutzers).

use std::{collections::HashMap, time::Duration};

use lifeline_protocol::{
    local::{HelperIn, HelperOut, StreamKind},
    session::{MonitorInfo, Msg},
};
use tokio::sync::mpsc;

use crate::{capture, input::Input, perm, stream};

/// Stream-Nummer, die der Viewer für Screenshots in voller Auflösung nutzt
pub const SCREENSHOT_STREAM: u8 = 250;

pub fn spawn() {
    tauri::async_runtime::spawn(async {
        loop {
            if let Ok((reader, writer)) = stream::open(StreamKind::DesktopHelper).await {
                run(reader, writer).await;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

fn reply(out: &mpsc::UnboundedSender<Vec<u8>>, session: &str, msg: Msg) {
    if let Ok(bytes) = serde_json::to_vec(&HelperOut { session: session.to_string(), msg }) {
        let _ = out.send(bytes);
    }
}

async fn run(mut reader: stream::Reader, mut writer: stream::Writer) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer_task = tauri::async_runtime::spawn(async move {
        while let Some(p) = out_rx.recv().await {
            if stream::write_packet(&mut writer, &p).await.is_err() {
                break;
            }
        }
    });

    let mut captures: HashMap<(String, u8), capture::Capture> = HashMap::new();
    let mut input: Option<Input> = None;
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let mut input_warned: HashMap<String, bool> = HashMap::new();

    while let Some(pkt) = stream::read_packet(&mut reader).await {
        let Ok(cmd) = serde_json::from_slice::<HelperIn>(&pkt) else { continue };
        match cmd {
            HelperIn::Ended { session } => {
                captures.retain(|(s, _), _| s != &session);
                input_warned.remove(&session);
            }
            HelperIn::Session { session, msg, control } => match msg {
                Msg::MonitorsRequest => {
                    monitors = tokio::task::spawn_blocking(capture::monitors).await.unwrap_or_default();
                    reply(&out_tx, &session, Msg::Monitors { os: std::env::consts::OS.into(), list: monitors.clone() });
                    if !perm::screen_allowed() {
                        perm::request_screen();
                        reply(&out_tx, &session, Msg::ScreenError { stream: None, reason: perm::SCREEN_HINT.into() });
                    }
                }
                Msg::ScreenStart { stream, monitor, max_width, quality } => {
                    let params = capture::Params { monitor, max_width, quality };
                    let key = (session.clone(), stream);
                    if stream == SCREENSHOT_STREAM {
                        // Einzelbild in voller Auflösung, danach von selbst fertig
                        let _ = capture::start(session.clone(), stream, params, out_tx.clone(), true);
                    } else if let Some(c) = captures.get(&key) {
                        c.update(params);
                    } else {
                        captures.insert(key, capture::start(session.clone(), stream, params, out_tx.clone(), false));
                    }
                }
                Msg::ScreenStop { stream } => {
                    captures.remove(&(session, stream));
                }
                Msg::FrameAck { stream, seq } => {
                    if let Some(c) = captures.get(&(session, stream)) {
                        c.ack(seq);
                    }
                }
                Msg::Input { ev } if control => {
                    if !perm::input_allowed() {
                        if !input_warned.insert(session.clone(), true).unwrap_or(false) {
                            perm::request_input();
                            reply(&out_tx, &session, Msg::Notice { text: perm::INPUT_HINT.into() });
                        }
                        continue;
                    }
                    if monitors.is_empty() {
                        monitors = tokio::task::spawn_blocking(capture::monitors).await.unwrap_or_default();
                    }
                    input.get_or_insert_with(Input::start).send(ev, monitors.clone());
                }
                _ => {}
            },
        }
    }
    drop(captures);
    writer_task.abort();
}
