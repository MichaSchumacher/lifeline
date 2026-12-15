//! Relay für Sitzungen: verbindet die WebSockets von Supporter und Host und
//! reicht Frames unverändert durch. Der Inhalt ist Ende-zu-Ende-verschlüsselt –
//! der Server sieht nur Bytes.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use dashmap::DashMap;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;

use crate::state::AppState;

/// Wie lange ein vermittelter Slot auf beide Seiten wartet.
const SLOT_TTL: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Viewer,
    Host,
}

struct Slot {
    viewer_token: String,
    host_token: String,
    created: Instant,
    waiting: Mutex<Option<(Side, WebSocket)>>,
}

#[derive(Default)]
pub struct Relay {
    slots: DashMap<String, Slot>,
}

impl Relay {
    pub fn create(&self, session_id: &str, viewer_token: &str, host_token: &str) {
        self.cleanup();
        self.slots.insert(
            session_id.to_string(),
            Slot {
                viewer_token: viewer_token.to_string(),
                host_token: host_token.to_string(),
                created: Instant::now(),
                waiting: Mutex::new(None),
            },
        );
    }

    fn cleanup(&self) {
        self.slots.retain(|_, s| s.created.elapsed() < SLOT_TTL);
    }

    fn side_for(&self, session_id: &str, token: &str) -> Option<Side> {
        let slot = self.slots.get(session_id)?;
        if slot.created.elapsed() > SLOT_TTL {
            return None;
        }
        if ct_eq(token, &slot.viewer_token) {
            Some(Side::Viewer)
        } else if ct_eq(token, &slot.host_token) {
            Some(Side::Host)
        } else {
            None
        }
    }
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Deserialize)]
pub struct RelayQuery {
    token: String,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
    Path(session_id): Path<String>,
    Query(q): Query<RelayQuery>,
) -> Response {
    let Some(side) = st.relay.side_for(&session_id, &q.token) else {
        return (StatusCode::FORBIDDEN, "Sitzung unbekannt oder abgelaufen").into_response();
    };
    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| async move { join(st, session_id, side, socket).await })
}

async fn join(st: AppState, session_id: String, side: Side, socket: WebSocket) {
    let partner = {
        let Some(slot) = st.relay.slots.get(&session_id) else { return };
        let mut waiting = slot.waiting.lock().expect("lock");
        match waiting.take() {
            Some((other, sock)) if other != side => Some(sock),
            Some(same) => {
                // Dieselbe Seite verbindet sich erneut – alte Verbindung ersetzen
                drop(same);
                *waiting = Some((side, socket));
                return;
            }
            None => {
                *waiting = Some((side, socket));
                return;
            }
        }
    };
    let Some(other) = partner else { return };
    // Gepaart: Slot wird nicht mehr gebraucht (Tokens sind damit verbraucht)
    st.relay.slots.remove(&session_id);
    tracing::info!("Relay {session_id}: verbunden");
    pipe(socket, other).await;
    tracing::info!("Relay {session_id}: beendet");
}

async fn pipe(a: WebSocket, b: WebSocket) {
    let (mut a_tx, mut a_rx) = a.split();
    let (mut b_tx, mut b_rx) = b.split();
    let a_to_b = async {
        while let Some(Ok(msg)) = a_rx.next().await {
            if matches!(msg, Message::Close(_)) || b_tx.send(msg).await.is_err() {
                break;
            }
        }
        let _ = b_tx.close().await;
    };
    let b_to_a = async {
        while let Some(Ok(msg)) = b_rx.next().await {
            if matches!(msg, Message::Close(_)) || a_tx.send(msg).await.is_err() {
                break;
            }
        }
        let _ = a_tx.close().await;
    };
    tokio::select! {
        _ = a_to_b => {}
        _ = b_to_a => {}
    }
}
