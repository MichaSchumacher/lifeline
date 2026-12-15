//! LAN-Modus: TCP-Listener für direkte Verbindungen im lokalen Netz und
//! Ankündigung per mDNS/Bonjour (`_lifeline._tcp`), damit Full-Clients das
//! Gerät ohne Server finden.
//!
//! Phase 2b: Listener beantwortet „Hello“ (Geräteerkennung). Sessions mit
//! Passwortprüfung und Verschlüsselung kommen in Phase 4 auf dieselbe Verbindung.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use lifeline_protocol::{LanHello, LanRequest, MDNS_SERVICE, PROTOCOL_VERSION};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::state::AgentState;

const MAX_LINE: u64 = 4096;

pub fn hello(state: &AgentState) -> LanHello {
    let cfg = state.config();
    let (device_id, id_is_local) = state.identity();
    let st = state.status();
    LanHello {
        protocol_version: PROTOCOL_VERSION,
        device_id,
        id_is_local,
        name: sysinfo::System::host_name().unwrap_or_default(),
        client_kind: st.client_kind.unwrap_or(st.build_kind),
        agent_version: env!("CARGO_PKG_VERSION").to_string(),
        public_key: cfg
            .signing_key()
            .map(|k| B64.encode(k.verifying_key().to_bytes()))
            .unwrap_or_default(),
    }
}

/// Läuft dauerhaft und schaltet Listener + mDNS je nach Einstellung an/aus.
pub async fn run(state: Arc<AgentState>) -> anyhow::Result<()> {
    loop {
        let cfg = state.config();
        if !cfg.lan.enabled {
            state.lan_changed.notified().await;
            continue;
        }
        let port = cfg.lan.port;
        let listener = match TcpListener::bind(("0.0.0.0", port)).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!("LAN-Port {port} nicht verfügbar: {e}");
                tokio::select! {
                    _ = state.lan_changed.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                continue;
            }
        };
        tracing::info!("LAN-Modus aktiv auf Port {port}");

        let mdns = match advertise(&state, port) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::warn!("mDNS-Ankündigung fehlgeschlagen: {e:#}");
                None
            }
        };

        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    if let Ok((stream, addr)) = accepted {
                        tokio::spawn(handle(state.clone(), stream, addr));
                    }
                }
                _ = state.lan_changed.notified() => {
                    let now = state.config();
                    if now.lan.enabled && now.lan.port == port && now.device_id == cfg.device_id {
                        continue;
                    }
                    break;
                }
            }
        }

        if let Some((daemon, fullname)) = mdns {
            let _ = daemon.unregister(&fullname);
            let _ = daemon.shutdown();
        }
        tracing::info!("LAN-Modus beendet bzw. neu gestartet");
    }
}

async fn handle(state: Arc<AgentState>, stream: TcpStream, addr: SocketAddr) {
    let _ = stream.set_nodelay(true);
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read.take(MAX_LINE)).lines();
    let line = match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
        Ok(Ok(Some(l))) => l,
        _ => return,
    };
    let reply = match serde_json::from_str::<LanRequest>(&line) {
        Ok(LanRequest::Hello { .. }) => serde_json::to_string(&hello(&state)),
        Ok(LanRequest::Session { .. }) => {
            // Nur annehmen, wenn keine ungelesenen Bytes im Puffer stecken
            let buffered = lines.get_ref().buffer().len();
            let read = lines.into_inner().into_inner().into_inner();
            if buffered > 0 {
                return;
            }
            if write.write_all(b"{\"ok\":true}\n").await.is_err() {
                return;
            }
            tracing::info!("LAN-Sitzungsanfrage von {addr}");
            crate::session::host_from_lan(state, read, write);
            return;
        }
        Err(_) => return,
    };
    if let Ok(mut out) = reply {
        tracing::debug!("LAN-Hello an {addr}");
        out.push('\n');
        let _ = write.write_all(out.as_bytes()).await;
    }
}

fn mdns_host() -> String {
    let raw = sysinfo::System::host_name().unwrap_or_else(|| "lifeline".into());
    let clean: String = raw
        .split('.')
        .next()
        .unwrap_or("lifeline")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    format!("{clean}.local.")
}

fn advertise(state: &AgentState, port: u16) -> anyhow::Result<(ServiceDaemon, String)> {
    let daemon = ServiceDaemon::new()?;
    let h = hello(state);
    let id = h.device_id.0.to_string();
    let mut props = BTreeMap::new();
    props.insert("id".to_string(), id.clone());
    props.insert("name".to_string(), h.name.clone());
    props.insert("kind".to_string(), h.client_kind.as_str().to_string());
    props.insert("v".to_string(), h.agent_version.clone());
    props.insert("local".to_string(), if h.id_is_local { "1" } else { "0" }.to_string());

    let info = ServiceInfo::new(
        MDNS_SERVICE,
        &format!("Lifeline {id}"),
        &mdns_host(),
        "",
        port,
        Some(props.into_iter().collect::<std::collections::HashMap<_, _>>()),
    )?
    .enable_addr_auto();
    let fullname = info.get_fullname().to_string();
    daemon.register(info)?;
    Ok((daemon, fullname))
}

// ---------------------------------------------------------------------------
// Geräte im LAN finden (`lifeline discover`)
// ---------------------------------------------------------------------------

pub struct Found {
    pub hello: Option<LanHello>,
    pub id: String,
    pub name: String,
    pub kind: String,
    pub addrs: Vec<String>,
    pub port: u16,
}

pub async fn discover(seconds: u64) -> anyhow::Result<Vec<Found>> {
    let daemon = ServiceDaemon::new()?;
    let rx = daemon.browse(MDNS_SERVICE)?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut found: BTreeMap<String, Found> = BTreeMap::new();

    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let event = match tokio::time::timeout(left, rx.recv_async()).await {
            Ok(Ok(ev)) => ev,
            _ => break,
        };
        if let ServiceEvent::ServiceResolved(info) = event {
            let mut addrs: Vec<String> = info.get_addresses().iter().map(|a| a.to_string()).collect();
            addrs.sort();
            let id = info.get_property_val_str("id").unwrap_or("?").to_string();
            found.insert(id.clone(), Found {
                hello: None,
                name: info.get_property_val_str("name").unwrap_or("").to_string(),
                kind: info.get_property_val_str("kind").unwrap_or("").to_string(),
                port: info.get_port(),
                addrs,
                id,
            });
        }
    }
    let _ = daemon.shutdown();

    // Jedes gefundene Gerät direkt fragen – bestätigt, dass es erreichbar ist.
    for f in found.values_mut() {
        for addr in &f.addrs {
            if let Ok(h) = ask_hello(addr, f.port).await {
                f.hello = Some(h);
                break;
            }
        }
    }
    Ok(found.into_values().collect())
}

pub async fn ask_hello(addr: &str, port: u16) -> anyhow::Result<LanHello> {
    let target = if addr.contains(':') { format!("[{addr}]:{port}") } else { format!("{addr}:{port}") };
    let stream = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(&target)).await??;
    let (read, mut write) = stream.into_split();
    let mut req = serde_json::to_string(&LanRequest::Hello { protocol_version: PROTOCOL_VERSION })?;
    req.push('\n');
    write.write_all(req.as_bytes()).await?;
    let mut lines = BufReader::new(read.take(MAX_LINE)).lines();
    let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
        .await??
        .ok_or_else(|| anyhow::anyhow!("keine Antwort"))?;
    Ok(serde_json::from_str(&line)?)
}
