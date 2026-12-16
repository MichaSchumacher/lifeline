//! WAN-Modus: dauerhafte Verbindung zum zentralen Server
//! (über Nginx Proxy Manager, wss:// auf Port 443).

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ed25519_dalek::Signer;
use futures_util::{SinkExt, StreamExt};
use lifeline_protocol::{auth_payload, local::Connection, AgentMessage, ServerMessage, PROTOCOL_VERSION};
use sysinfo::System;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::{state::AgentState, sysinfo_collect};

const HEARTBEAT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

enum Outcome {
    Disconnected,
    /// Gerät wurde gelöscht oder ist unbekannt – nicht endlos weiterversuchen.
    Revoked(String),
}

fn ws_url(server: &str) -> String {
    let base = server.trim_end_matches('/');
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}/api/agent/ws")
}

/// Wartet die angegebene Zeit – oder kürzer, wenn die Konfiguration sich ändert.
async fn wait(state: &AgentState, d: Duration) {
    tokio::select! {
        _ = tokio::time::sleep(d) => {}
        _ = state.restart.notified() => {}
    }
}

pub async fn run_forever(state: Arc<AgentState>) -> anyhow::Result<()> {
    let mut backoff = Duration::from_secs(2);
    loop {
        let cfg = state.config();
        let (Some(server), Some(_)) = (cfg.server_url.clone(), cfg.device_id) else {
            state.set_connection(Connection::NotEnrolled, None);
            tracing::info!("Noch nicht registriert – warte auf `lifeline enroll`");
            state.restart.notified().await;
            continue;
        };

        state.set_connection(Connection::Connecting, None);
        let started = Instant::now();
        let result = connect_once(&state, &server).await;
        state.set_wan_tx(None);
        state.set_account(None);
        match result {
            Ok(Outcome::Disconnected) => {
                tracing::warn!("Verbindung zum Server getrennt");
                state.set_connection(Connection::Offline, Some("Verbindung getrennt".into()));
            }
            Ok(Outcome::Revoked(reason)) => {
                tracing::error!("Server hat das Gerät abgelehnt: {reason}");
                state.set_connection(Connection::Rejected, Some(reason));
                wait(&state, Duration::from_secs(15 * 60)).await;
                continue;
            }
            Err(e) => {
                tracing::warn!("Verbindungsfehler: {e:#}");
                state.set_connection(Connection::Offline, Some(format!("{e:#}")));
            }
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(2);
        }
        let jitter = Duration::from_millis(rand::random::<u64>() % 1000);
        tracing::info!("Neuer Versuch in {}s", backoff.as_secs());
        wait(&state, backoff + jitter).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

fn encode(msg: &AgentMessage) -> Message {
    Message::Text(serde_json::to_string(msg).unwrap_or_default().into())
}

async fn connect_once(state: &Arc<AgentState>, server: &str) -> anyhow::Result<Outcome> {
    let cfg = state.config();
    let device_id = cfg.device_id.context("Keine Geräte-ID")?;
    let key = cfg.signing_key()?;

    let (ws, _) = connect_async(ws_url(server))
        .await
        .context("Server nicht erreichbar")?;
    let (mut sink, mut stream) = ws.split();

    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    let mut last_rx = Instant::now();
    let mut authed = false;
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<AgentMessage>();

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let Some(msg) = incoming else { return Ok(Outcome::Disconnected) };
                last_rx = Instant::now();
                let text = match msg? {
                    Message::Text(t) => t,
                    Message::Close(_) => return Ok(Outcome::Disconnected),
                    _ => continue,
                };
                let msg: ServerMessage = match serde_json::from_str(text.as_str()) {
                    Ok(m) => m,
                    Err(e) => { tracing::warn!("Unbekannte Server-Nachricht: {e}"); continue; }
                };
                // Antworten auf eigene Sitzungsanfragen an die Sitzungsverwaltung geben
                if let ServerMessage::SessionReady { request_id, .. }
                    | ServerMessage::SessionFailed { request_id, .. }
                    | ServerMessage::LoginResult { request_id, .. }
                    | ServerMessage::DeviceList { request_id, .. }
                    | ServerMessage::AddressBook { request_id, .. } = &msg
                {
                    let rid = request_id.clone();
                    state.sessions.deliver(&rid, msg.clone());
                    continue;
                }
                match msg {
                    ServerMessage::Challenge { nonce } => {
                        let sig = key.sign(&auth_payload(&nonce, device_id));
                        sink.send(encode(&AgentMessage::Auth {
                            device_id,
                            signature: B64.encode(sig.to_bytes()),
                            protocol_version: PROTOCOL_VERSION,
                        })).await?;
                    }
                    ServerMessage::AuthOk { client_kind, .. } => {
                        authed = true;
                        state.set_wan_tx(Some(out_tx.clone()));
                        state.set_server_kind(client_kind);
                        state.set_connection(Connection::Online, None);
                        tracing::info!("Mit Server verbunden (Typ: {})", client_kind.as_str());
                    }
                    ServerMessage::AuthFailed { reason } => return Ok(Outcome::Revoked(reason)),
                    ServerMessage::RequestInfo => {
                        let info = sysinfo_collect::collect(&state.config());
                        sink.send(encode(&AgentMessage::Info { info })).await?;
                    }
                    ServerMessage::Ping { nonce } => {
                        sink.send(encode(&AgentMessage::Pong { nonce })).await?;
                    }
                    ServerMessage::Revoked => return Ok(Outcome::Revoked("Gerät wurde in der Verwaltung entfernt".into())),
                    offer @ ServerMessage::SessionOffer { .. } => {
                        crate::session::host_from_offer(state.clone(), offer);
                    }
                    ServerMessage::AccountState { account } => {
                        if let Some(a) = &account {
                            tracing::info!("Angemeldet als {} ({})", a.display_name, a.username);
                        }
                        state.set_account(account);
                    }
                    ServerMessage::SessionReady { .. } | ServerMessage::SessionFailed { .. }
                    | ServerMessage::LoginResult { .. } | ServerMessage::DeviceList { .. }
                    | ServerMessage::AddressBook { .. } => {}
                }
            }
            Some(out) = out_rx.recv() => {
                sink.send(encode(&out)).await?;
            }
            _ = heartbeat.tick() => {
                if last_rx.elapsed() > IDLE_TIMEOUT {
                    anyhow::bail!("Server antwortet nicht mehr");
                }
                if authed {
                    sink.send(encode(&AgentMessage::Heartbeat { uptime_secs: System::uptime() })).await?;
                }
            }
            _ = state.restart.notified() => {
                // Konfiguration geändert (z. B. LAN an/aus) → Inventar neu senden,
                // bei neuem Server/Gerät neu verbinden.
                let now = state.config();
                if now.server_url.as_deref() != Some(server) || now.device_id != Some(device_id) {
                    let _ = sink.close().await;
                    return Ok(Outcome::Disconnected);
                }
                if authed {
                    sink.send(encode(&AgentMessage::Info { info: sysinfo_collect::collect(&now) })).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ws_url;

    #[test]
    fn builds_ws_url() {
        assert_eq!(ws_url("https://remote.example.de/"), "wss://remote.example.de/api/agent/ws");
        assert_eq!(ws_url("http://10.0.0.5:8080"), "ws://10.0.0.5:8080/api/agent/ws");
    }
}
