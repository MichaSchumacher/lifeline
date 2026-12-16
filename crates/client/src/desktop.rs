//! Bildschirm & Fernsteuerung im Dienst: reicht Pakete weiter zwischen
//! - der laufenden Sitzung (verschlüsselt, zum anderen Gerät),
//! - dem Bildschirm-Helfer (Lifeline-App in der Benutzersitzung des Hosts) und
//! - den Bildschirmfenstern des Supporters (Lifeline-App auf dem Viewer).
//!
//! Lokales Format: 4-Byte-Längenpräfix, danach JSON (`{`…) oder ein Binärpaket.

use std::sync::Arc;

use lifeline_protocol::{
    local::{decode_helper_media, HelperOut, STREAM_MAX},
    session::{self, Msg},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};

use crate::state::AgentState;

pub async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.ok()?;
    let len = u32::from_be_bytes(len) as usize;
    if len > STREAM_MAX {
        return None;
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

/// Liest Pakete in einer eigenen Aufgabe (Lesen ist nicht abbruchsicher und
/// darf deshalb nicht direkt in `select!` stehen)
fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(mut r: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        while let Some(p) = read_packet(&mut r).await {
            if tx.send(p).await.is_err() {
                break;
            }
        }
    });
    rx
}

pub async fn write_packet<W: AsyncWrite + Unpin>(w: &mut W, data: &[u8]) -> std::io::Result<()> {
    w.write_all(&(data.len() as u32).to_be_bytes()).await?;
    w.write_all(data).await?;
    w.flush().await
}

/// Lifeline-App am Host stellt Bildschirm und Eingaben bereit
pub async fn serve_helper<R, W>(
    state: Arc<AgentState>,
    token: u64,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    reader: R,
    mut writer: W,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let mut incoming = spawn_reader(reader);
    tracing::info!("Bildschirm-Helfer verbunden");
    loop {
        tokio::select! {
            out = rx.recv() => {
                let Some(out) = out else { break };
                if write_packet(&mut writer, &out).await.is_err() {
                    break;
                }
            }
            pkt = incoming.recv() => {
                let Some(pkt) = pkt else { break };
                if session::is_binary(&pkt) {
                    if let Some((sid, frame)) = decode_helper_media(&pkt) {
                        state.sessions.from_helper_media(sid, frame.to_vec());
                    }
                } else if let Ok(HelperOut { session, msg }) = serde_json::from_slice::<HelperOut>(&pkt) {
                    state.sessions.from_helper(&session, msg);
                }
            }
        }
    }
    state.sessions.detach_helper(token);
    tracing::info!("Bildschirm-Helfer getrennt");
}

/// Bildschirmfenster des Supporters an einer Sitzung
pub async fn serve_view<R, W>(
    state: Arc<AgentState>,
    session_id: String,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    reader: R,
    mut writer: W,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let mut incoming = spawn_reader(reader);
    loop {
        tokio::select! {
            out = rx.recv() => {
                // None = Sitzung beendet
                let Some(out) = out else { break };
                if write_packet(&mut writer, &out).await.is_err() {
                    break;
                }
            }
            pkt = incoming.recv() => {
                let Some(pkt) = pkt else { break };
                match serde_json::from_slice::<Msg>(&pkt) {
                    Ok(msg) => {
                        if state.sessions.from_view(&session_id, msg).is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::debug!("Ungültige Nachricht vom Bildschirmfenster: {e}"),
                }
            }
        }
    }
}
