//! Sitzungen zwischen Supporter (Viewer, Full-Client) und Host.
//!
//! Ablauf:
//! 1. Vermittlung: WAN über den Server (Relay-WebSocket) oder LAN direkt (TCP).
//! 2. Handshake: ephemere X25519-Schlüssel, beide Seiten signieren mit ihrem
//!    Ed25519-Geräteschlüssel → ChaCha20-Poly1305 in jede Richtung.
//!    Server bzw. Netzwerk sehen danach nur noch verschlüsselte Bytes.
//! 3. Anmeldung beim Host: Passwort (rotierend/fest) oder Anfrage, die der
//!    Benutzer mit Ja/Nein beantwortet.
//! 4. Sitzung: Chat, Bildschirm und Fernsteuerung. Bild und Eingaben laufen am
//!    Host über die Lifeline-App in der Benutzersitzung (Bildschirm-Helfer),
//!    weil der Dienst selbst (root/SYSTEM) keinen Bildschirm sieht.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{anyhow, bail, Context};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
use futures_util::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use hkdf::Hkdf;
use lifeline_protocol::{
    local::{ChatLine, HelperIn, PendingApproval, SessionInfo, SessionRole, SessionState},
    session::{self, Hello, HelloAck, Msg, HANDSHAKE_VERSION},
    AccountInfo, AgentMessage, ClientKind, DeviceId, LanRequest, Rights, ServerMessage,
    SessionEventKind, SessionKind, PROTOCOL_VERSION,
};
use rand::RngCore;
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        tcp::{OwnedReadHalf, OwnedWriteHalf},
        TcpStream,
    },
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use x25519_dalek::{EphemeralSecret, PublicKey};

use crate::{lan, secrets::PasswordKind, state::AgentState};

const MAX_FRAME: usize = 16 * 1024 * 1024;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const KEEPALIVE: Duration = Duration::from_secs(15);
/// Passwort-Fehlversuche (alle Sitzungen zusammen), bevor gesperrt wird
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(10 * 60);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Transport: WebSocket (Relay) oder TCP (LAN) – beide liefern ganze Frames
// ---------------------------------------------------------------------------

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum FrameReader {
    Ws(SplitStream<Ws>),
    Tcp(OwnedReadHalf),
}

enum FrameWriter {
    Ws(SplitSink<Ws, Message>),
    Tcp(OwnedWriteHalf),
}

impl FrameReader {
    async fn recv(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        match self {
            FrameReader::Ws(s) => loop {
                match s.next().await {
                    None => return Ok(None),
                    Some(msg) => match msg? {
                        Message::Binary(b) => return Ok(Some(b.to_vec())),
                        Message::Close(_) => return Ok(None),
                        _ => continue,
                    },
                }
            },
            FrameReader::Tcp(r) => {
                let mut len = [0u8; 4];
                if r.read_exact(&mut len).await.is_err() {
                    return Ok(None);
                }
                let len = u32::from_be_bytes(len) as usize;
                if len > MAX_FRAME {
                    bail!("Frame zu groß");
                }
                let mut buf = vec![0u8; len];
                r.read_exact(&mut buf).await?;
                Ok(Some(buf))
            }
        }
    }
}

impl FrameWriter {
    async fn send(&mut self, data: Vec<u8>) -> anyhow::Result<()> {
        match self {
            FrameWriter::Ws(s) => s.send(Message::Binary(data.into())).await?,
            FrameWriter::Tcp(w) => {
                w.write_all(&(data.len() as u32).to_be_bytes()).await?;
                w.write_all(&data).await?;
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        match self {
            FrameWriter::Ws(s) => {
                let _ = s.close().await;
            }
            FrameWriter::Tcp(w) => {
                let _ = w.shutdown().await;
            }
        }
    }
}

struct Link {
    reader: FrameReader,
    writer: FrameWriter,
    via: &'static str,
}

// ---------------------------------------------------------------------------
// Verschlüsselung
// ---------------------------------------------------------------------------

struct SecureChannel {
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    send_ctr: u64,
    recv_ctr: u64,
}

fn nonce(ctr: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&ctr.to_be_bytes());
    n
}

impl SecureChannel {
    fn seal(&mut self, msg: &Msg) -> anyhow::Result<Vec<u8>> {
        let plain = serde_json::to_vec(msg)?;
        self.seal_bytes(&plain)
    }

    fn seal_bytes(&mut self, plain: &[u8]) -> anyhow::Result<Vec<u8>> {
        let n = nonce(self.send_ctr);
        self.send_ctr += 1;
        self.send
            .encrypt(Nonce::from_slice(&n), plain)
            .map_err(|_| anyhow!("Verschlüsselung fehlgeschlagen"))
    }

    fn open_bytes(&mut self, data: &[u8]) -> anyhow::Result<Vec<u8>> {
        let n = nonce(self.recv_ctr);
        let plain = self
            .recv
            .decrypt(Nonce::from_slice(&n), data)
            .map_err(|_| anyhow!("Nachricht manipuliert oder falscher Schlüssel"))?;
        self.recv_ctr += 1;
        Ok(plain)
    }

    fn open(&mut self, data: &[u8]) -> anyhow::Result<Msg> {
        let plain = self.open_bytes(data)?;
        Ok(serde_json::from_slice(&plain)?)
    }
}

/// Verbundener Bildschirm-Helfer
struct Helper {
    token: u64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    /// Unter Windows vom Dienst als SYSTEM gestartet (Vorrang)
    system: bool,
}

/// Was in eine laufende Sitzung geschickt wird
enum Out {
    Msg(Msg),
    /// Fertiges Binärpaket (Bild)
    Raw(Vec<u8>),
}

fn derive(shared: &[u8], transcript_id: &str, viewer_eph: &[u8], host_eph: &[u8]) -> ([u8; 32], [u8; 32]) {
    let hk = Hkdf::<Sha256>::new(Some(transcript_id.as_bytes()), shared);
    let mut info = Vec::new();
    info.extend_from_slice(viewer_eph);
    info.extend_from_slice(host_eph);
    let mut v2h = [0u8; 32];
    let mut h2v = [0u8; 32];
    let mut i1 = b"lifeline v1 viewer->host|".to_vec();
    i1.extend_from_slice(&info);
    let mut i2 = b"lifeline v1 host->viewer|".to_vec();
    i2.extend_from_slice(&info);
    hk.expand(&i1, &mut v2h).expect("hkdf");
    hk.expand(&i2, &mut h2v).expect("hkdf");
    (v2h, h2v)
}

fn decode_key(b64: &str) -> anyhow::Result<VerifyingKey> {
    let bytes: [u8; 32] = B64
        .decode(b64)?
        .try_into()
        .map_err(|_| anyhow!("Schlüssel hat falsche Länge"))?;
    Ok(VerifyingKey::from_bytes(&bytes)?)
}

fn decode_eph(b64: &str) -> anyhow::Result<[u8; 32]> {
    B64.decode(b64)?.try_into().map_err(|_| anyhow!("Ungültiger Sitzungsschlüssel"))
}

fn verify(key: &VerifyingKey, msg: &[u8], sig_b64: &str) -> anyhow::Result<()> {
    let sig = Signature::from_slice(&B64.decode(sig_b64)?)?;
    key.verify(msg, &sig).map_err(|_| anyhow!("Signatur ungültig – Gegenstelle nicht vertrauenswürdig"))
}

async fn handshake_viewer(
    state: &AgentState,
    link: &mut Link,
    transcript_id: &str,
    expected_host_key: Option<&str>,
) -> anyhow::Result<(SecureChannel, HelloAck)> {
    let cfg = state.config();
    let key = cfg.signing_key()?;
    let (my_id, _) = state.identity();

    let eph = EphemeralSecret::random_from_rng(rand::rngs::OsRng);
    let eph_pub = PublicKey::from(&eph);
    let hello = Hello {
        v: HANDSHAKE_VERSION,
        eph: B64.encode(eph_pub.as_bytes()),
        key: B64.encode(key.verifying_key().to_bytes()),
        id: my_id,
        name: state.support_name(),
        sig: B64.encode(key.sign(&session::viewer_transcript(transcript_id, eph_pub.as_bytes())).to_bytes()),
    };
    link.writer.send(serde_json::to_vec(&hello)?).await?;

    let raw = tokio::time::timeout(Duration::from_secs(20), link.reader.recv())
        .await
        .context("Das Zielgerät hat die Verbindung nicht angenommen (Lifeline dort aktuell und mit dem Server verbunden?)")??
        .ok_or_else(|| anyhow!("Verbindung geschlossen"))?;
    let ack: HelloAck = serde_json::from_slice(&raw).context("Ungültige Antwort der Gegenstelle")?;

    if let Some(expected) = expected_host_key {
        if ack.key != expected {
            bail!("Geräteschlüssel des Ziels passt nicht – Verbindung abgebrochen");
        }
    }
    let host_key = decode_key(&ack.key)?;
    let host_eph = decode_eph(&ack.eph)?;
    verify(&host_key, &session::host_transcript(transcript_id, eph_pub.as_bytes(), &host_eph), &ack.sig)?;

    let shared = eph.diffie_hellman(&PublicKey::from(host_eph));
    let (v2h, h2v) = derive(shared.as_bytes(), transcript_id, eph_pub.as_bytes(), &host_eph);
    Ok((
        SecureChannel {
            send: ChaCha20Poly1305::new_from_slice(&v2h).expect("32 Byte"),
            recv: ChaCha20Poly1305::new_from_slice(&h2v).expect("32 Byte"),
            send_ctr: 0,
            recv_ctr: 0,
        },
        ack,
    ))
}

async fn handshake_host(
    state: &AgentState,
    link: &mut Link,
    transcript_id: &str,
    expected_viewer_key: Option<&str>,
) -> anyhow::Result<(SecureChannel, Hello)> {
    let raw = tokio::time::timeout(Duration::from_secs(20), link.reader.recv())
        .await
        .context("Supporter antwortet nicht")??
        .ok_or_else(|| anyhow!("Verbindung geschlossen"))?;
    let hello: Hello = serde_json::from_slice(&raw).context("Ungültiger Handshake")?;
    if hello.v != HANDSHAKE_VERSION {
        bail!("Handshake-Version {} nicht unterstützt", hello.v);
    }
    if let Some(expected) = expected_viewer_key {
        if hello.key != expected {
            bail!("Geräteschlüssel des Supporters passt nicht");
        }
    }
    let viewer_key = decode_key(&hello.key)?;
    let viewer_eph = decode_eph(&hello.eph)?;
    verify(&viewer_key, &session::viewer_transcript(transcript_id, &viewer_eph), &hello.sig)?;

    let cfg = state.config();
    let key = cfg.signing_key()?;
    let (my_id, _) = state.identity();
    let eph = EphemeralSecret::random_from_rng(rand::rngs::OsRng);
    let eph_pub = PublicKey::from(&eph);
    let ack = HelloAck {
        eph: B64.encode(eph_pub.as_bytes()),
        key: B64.encode(key.verifying_key().to_bytes()),
        id: my_id,
        name: sysinfo::System::host_name().unwrap_or_default(),
        sig: B64.encode(
            key.sign(&session::host_transcript(transcript_id, &viewer_eph, eph_pub.as_bytes()))
                .to_bytes(),
        ),
    };
    link.writer.send(serde_json::to_vec(&ack)?).await?;

    let shared = eph.diffie_hellman(&PublicKey::from(viewer_eph));
    let (v2h, h2v) = derive(shared.as_bytes(), transcript_id, &viewer_eph, eph_pub.as_bytes());
    Ok((
        SecureChannel {
            send: ChaCha20Poly1305::new_from_slice(&h2v).expect("32 Byte"),
            recv: ChaCha20Poly1305::new_from_slice(&v2h).expect("32 Byte"),
            send_ctr: 0,
            recv_ctr: 0,
        },
        hello,
    ))
}

// ---------------------------------------------------------------------------
// Sitzungsverwaltung
// ---------------------------------------------------------------------------

struct Entry {
    info: SessionInfo,
    chat: Vec<ChatLine>,
    next_seq: u64,
    tx: Option<mpsc::UnboundedSender<Out>>,
    closed_at: Option<Instant>,
    /// Bildschirmfenster des Supporters (Viewer-Seite)
    views: Vec<mpsc::UnboundedSender<Vec<u8>>>,
    /// Hinweis „nur ansehen“ schon geschickt
    view_only_noticed: bool,
}

struct Pending {
    info: PendingApproval,
    deadline: Instant,
    answer: Option<oneshot::Sender<bool>>,
}

#[derive(Default)]
pub struct Sessions {
    entries: Mutex<HashMap<String, Entry>>,
    pending: Mutex<HashMap<String, Pending>>,
    requests: Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>,
    failures: Mutex<Vec<Instant>>,
    /// Bildschirm-Helfer (Lifeline-App in der Benutzersitzung) – (Kennung, Kanal)
    helper: Mutex<Option<Helper>>,
}

impl Sessions {
    fn add(&self, info: SessionInfo) {
        self.entries.lock().expect("lock").insert(
            info.id.clone(),
            Entry {
                info,
                chat: Vec::new(),
                next_seq: 1,
                tx: None,
                closed_at: None,
                views: Vec::new(),
                view_only_noticed: false,
            },
        );
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut SessionInfo)) {
        if let Some(e) = self.entries.lock().expect("lock").get_mut(id) {
            f(&mut e.info);
        }
    }

    fn set_tx(&self, id: &str, tx: mpsc::UnboundedSender<Out>) {
        if let Some(e) = self.entries.lock().expect("lock").get_mut(id) {
            e.tx = Some(tx);
        }
    }

    fn push_chat(&self, id: &str, from_me: bool, text: String, ts: u64) {
        if let Some(e) = self.entries.lock().expect("lock").get_mut(id) {
            let seq = e.next_seq;
            e.next_seq += 1;
            e.chat.push(ChatLine { seq, from_me, text, ts });
        }
    }

    fn close(&self, id: &str, reason: &str) {
        if let Some(e) = self.entries.lock().expect("lock").get_mut(id) {
            if e.info.state != SessionState::Closed {
                e.info.state = SessionState::Closed;
                e.info.reason = Some(reason.to_string());
            }
            e.tx = None;
            e.views.clear();
            e.closed_at.get_or_insert_with(Instant::now);
            if e.info.role == SessionRole::Host {
                self.to_helper(&HelperIn::Ended { session: id.to_string() });
            }
        }
        self.pending.lock().expect("lock").remove(id);
    }

    // --- Bildschirm: Viewer-Seite -------------------------------------------------

    /// Bildschirmfenster an eine eigene (Supporter-)Sitzung hängen
    pub fn attach_view(&self, id: &str) -> anyhow::Result<mpsc::UnboundedReceiver<Vec<u8>>> {
        let mut map = self.entries.lock().expect("lock");
        let e = map.get_mut(id).ok_or_else(|| anyhow!("Sitzung unbekannt"))?;
        if e.info.role != SessionRole::Viewer {
            bail!("Nur für eigene Fernwartungs-Sitzungen");
        }
        if e.tx.is_none() || e.info.state != SessionState::Connected {
            bail!("Sitzung ist nicht verbunden");
        }
        let (tx, rx) = mpsc::unbounded_channel();
        e.views.push(tx);
        Ok(rx)
    }

    /// Nachricht eines Bildschirmfensters in die Sitzung geben
    pub fn from_view(&self, id: &str, msg: Msg) -> anyhow::Result<()> {
        if !msg.is_desktop_request() {
            bail!("Nachricht nicht erlaubt");
        }
        let map = self.entries.lock().expect("lock");
        let e = map.get(id).ok_or_else(|| anyhow!("Sitzung unbekannt"))?;
        let tx = e.tx.as_ref().ok_or_else(|| anyhow!("Sitzung beendet"))?;
        tx.send(Out::Msg(msg)).map_err(|_| anyhow!("Sitzung beendet"))
    }

    fn to_views(&self, id: &str, plain: Vec<u8>) {
        if let Some(e) = self.entries.lock().expect("lock").get_mut(id) {
            e.views.retain(|v| v.send(plain.clone()).is_ok());
        }
    }

    // --- Bildschirm: Host-Seite ---------------------------------------------------

    /// Helfer anmelden. Ein SYSTEM-Helfer (Windows) hat Vorrang vor der App
    /// in der Benutzersitzung → `None`, solange er läuft.
    pub fn attach_helper(&self, system: bool) -> Option<(u64, mpsc::UnboundedReceiver<Vec<u8>>)> {
        let mut h = self.helper.lock().expect("lock");
        if !system && h.as_ref().is_some_and(|x| x.system && !x.tx.is_closed()) {
            return None;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let token = rand::random::<u64>();
        *h = Some(Helper { token, tx, system });
        Some((token, rx))
    }

    pub fn detach_helper(&self, token: u64) {
        let mut h = self.helper.lock().expect("lock");
        if h.as_ref().is_some_and(|x| x.token == token) {
            *h = None;
        }
    }

    /// Läuft ein SYSTEM-Helfer?
    pub fn system_helper_active(&self) -> bool {
        self.helper.lock().expect("lock").as_ref().is_some_and(|x| x.system && !x.tx.is_closed())
    }

    fn to_helper(&self, msg: &HelperIn) -> bool {
        let Ok(bytes) = serde_json::to_vec(msg) else { return false };
        match self.helper.lock().expect("lock").as_ref() {
            Some(x) => x.tx.send(bytes).is_ok(),
            None => false,
        }
    }

    /// Bildschirm sperren lassen (über den Helfer in der Benutzersitzung)
    pub fn helper_lock(&self) -> bool {
        self.to_helper(&HelperIn::Lock)
    }

    /// Läuft noch eine verbundene Host-Sitzung (außer `except`)?
    pub fn other_host_sessions(&self, except: &str) -> bool {
        self.entries.lock().expect("lock").iter().any(|(id, e)| {
            id != except && e.info.role == SessionRole::Host && e.info.state == SessionState::Connected
        })
    }

    /// Antwort des Helfers (JSON) an den Supporter einer Host-Sitzung
    pub fn from_helper(&self, session: &str, msg: Msg) {
        if !msg.is_desktop_reply() {
            return;
        }
        self.send_host(session, Out::Msg(msg));
    }

    /// Bild des Helfers an den Supporter einer Host-Sitzung
    pub fn from_helper_media(&self, session: &str, frame: Vec<u8>) {
        if matches!(frame.first(), Some(&session::MEDIA_FRAME) | Some(&session::MEDIA_AUDIO)) {
            self.send_host(session, Out::Raw(frame));
        }
    }

    fn send_host(&self, session: &str, out: Out) {
        let map = self.entries.lock().expect("lock");
        if let Some(e) = map.get(session) {
            if e.info.role == SessionRole::Host && e.info.state == SessionState::Connected {
                if let Some(tx) = &e.tx {
                    let _ = tx.send(out);
                }
            }
        }
    }

    /// Wunsch des Supporters an den Bildschirm dieses Hosts – mit Rechteprüfung
    fn host_desktop_request(&self, id: &str, msg: Msg) {
        let (rights, notice_view_only) = {
            let mut map = self.entries.lock().expect("lock");
            let Some(e) = map.get_mut(id) else { return };
            let rights = e.info.rights.unwrap_or_default();
            let first = matches!(msg, Msg::Input { .. } | Msg::Clipboard { .. }) && !rights.control && !e.view_only_noticed;
            if first {
                e.view_only_noticed = true;
            }
            (rights, first)
        };
        match &msg {
            Msg::AudioStart if !rights.view => return,
            Msg::ScreenStart { stream, .. } if !rights.view => {
                self.send_host(id, Out::Msg(Msg::ScreenError {
                    stream: Some(*stream),
                    reason: "Dein Konto darf den Bildschirm dieses Geräts nicht sehen".into(),
                }));
                return;
            }
            Msg::Input { .. } | Msg::Clipboard { .. } if !rights.control => {
                if notice_view_only {
                    self.send_host(id, Out::Msg(Msg::Notice {
                        text: "Nur ansehen – Maus und Tastatur werden nicht übertragen".into(),
                    }));
                }
                return;
            }
            // Strg+Alt+Entf kann unter Windows nur der Dienst auslösen
            Msg::Input { ev: session::InputEvent::Special { name } } if name == "ctrl_alt_del" => {
                if !crate::winsession::send_sas() {
                    self.send_host(id, Out::Msg(Msg::Notice {
                        text: "Strg+Alt+Entf ist auf diesem Gerät nicht möglich".into(),
                    }));
                }
                return;
            }
            _ => {}
        }
        let stream = match &msg {
            Msg::ScreenStart { stream, .. } => Some(*stream),
            _ => None,
        };
        let sent = self.to_helper(&HelperIn::Session { session: id.to_string(), msg, control: rights.control });
        if !sent {
            self.send_host(id, Out::Msg(Msg::ScreenError {
                stream,
                reason: "Auf dem Gerät läuft die Lifeline-App nicht – der Bildschirm ist erst sichtbar, \
                         wenn dort jemand angemeldet ist und Lifeline läuft"
                    .into(),
            }));
        }
    }

    /// Sitzungen für die Statusanzeige (beendete noch 60 s, damit die App den Grund zeigen kann)
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut map = self.entries.lock().expect("lock");
        map.retain(|_, e| e.closed_at.map(|t| t.elapsed() < Duration::from_secs(300)).unwrap_or(true));
        map.values()
            .filter(|e| e.closed_at.map(|t| t.elapsed() < Duration::from_secs(60)).unwrap_or(true))
            .map(|e| e.info.clone())
            .collect()
    }

    pub fn pending(&self) -> Option<PendingApproval> {
        let map = self.pending.lock().expect("lock");
        map.values().min_by_key(|p| p.deadline).map(|p| {
            let mut info = p.info.clone();
            info.expires_in = p.deadline.saturating_duration_since(Instant::now()).as_secs();
            info
        })
    }

    pub fn poll(&self, id: &str, since: u64) -> Option<(SessionInfo, Vec<ChatLine>)> {
        let map = self.entries.lock().expect("lock");
        let e = map.get(id)?;
        Some((e.info.clone(), e.chat.iter().filter(|c| c.seq > since).cloned().collect()))
    }

    pub fn send_chat(&self, id: &str, text: String) -> anyhow::Result<()> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Ok(());
        }
        let ts = now();
        let tx = {
            let map = self.entries.lock().expect("lock");
            let e = map.get(id).ok_or_else(|| anyhow!("Sitzung unbekannt"))?;
            if e.info.state != SessionState::Connected {
                bail!("Sitzung ist nicht verbunden");
            }
            e.tx.clone().ok_or_else(|| anyhow!("Sitzung beendet"))?
        };
        tx.send(Out::Msg(Msg::Chat { text: text.chars().take(4000).collect(), ts }))
            .map_err(|_| anyhow!("Sitzung beendet"))?;
        self.push_chat(id, true, text, ts);
        Ok(())
    }

    pub fn request_close(&self, id: &str) {
        let tx = self.entries.lock().expect("lock").get(id).and_then(|e| e.tx.clone());
        match tx {
            Some(tx) => {
                let _ = tx.send(Out::Msg(Msg::Bye { reason: "Sitzung beendet".into() }));
            }
            None => self.close(id, "Sitzung beendet"),
        }
        // Offene Anfrage ggf. ablehnen
        self.answer(id, false);
    }

    pub fn answer(&self, id: &str, accept: bool) -> bool {
        let sender = self.pending.lock().expect("lock").get_mut(id).and_then(|p| p.answer.take());
        match sender {
            Some(s) => s.send(accept).is_ok(),
            None => false,
        }
    }

    /// Antwort des Servers auf eine Sitzungsanfrage zustellen
    pub fn deliver(&self, request_id: &str, msg: ServerMessage) {
        if let Some(tx) = self.requests.lock().expect("lock").remove(request_id) {
            let _ = tx.send(msg);
        }
    }

    /// Nachricht an den Server schicken und auf die Antwort mit derselben request_id warten
    pub async fn server_call(
        &self,
        state: &AgentState,
        request_id: String,
        msg: AgentMessage,
        timeout: Duration,
    ) -> anyhow::Result<ServerMessage> {
        let (tx, rx) = oneshot::channel();
        self.requests.lock().expect("lock").insert(request_id.clone(), tx);
        if !state.wan_send(msg) {
            self.requests.lock().expect("lock").remove(&request_id);
            bail!("offline");
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => Ok(reply),
            _ => {
                self.requests.lock().expect("lock").remove(&request_id);
                bail!("Server antwortet nicht")
            }
        }
    }

    fn too_many_failures(&self) -> bool {
        let mut f = self.failures.lock().expect("lock");
        f.retain(|t| t.elapsed() < FAILURE_WINDOW);
        f.len() >= MAX_FAILURES
    }

    fn record_failure(&self) {
        self.failures.lock().expect("lock").push(Instant::now());
    }
}

// ---------------------------------------------------------------------------
// Supporter-Seite (Viewer)
// ---------------------------------------------------------------------------

/// Startet eine Verbindung. Kehrt sofort zurück; der Aufbau läuft im Hintergrund.
pub fn connect(state: Arc<AgentState>, target: &str, password: Option<String>, direct: bool) -> anyhow::Result<SessionInfo> {
    let st = state.status();
    if st.client_kind.unwrap_or(st.build_kind) != ClientKind::Full && st.build_kind != ClientKind::Full {
        bail!("Support geben ist nur mit dem Full-Client möglich");
    }
    let target = DeviceId::parse(target).ok_or_else(|| anyhow!("Die ID muss 9 Ziffern haben"))?;
    if Some(target) == st.device_id {
        bail!("Das ist die eigene ID");
    }
    let password = if direct { None } else { password.filter(|p| !p.is_empty()) };
    let kind = if direct {
        SessionKind::Account
    } else if password.is_some() {
        SessionKind::Password
    } else {
        SessionKind::Request
    };
    let info = SessionInfo {
        id: random_hex(12),
        role: SessionRole::Viewer,
        peer_id: Some(target),
        peer_name: target.to_string(),
        state: SessionState::Connecting,
        reason: None,
        method: Some(match kind { SessionKind::Account => "account", SessionKind::Password => "password", SessionKind::Request => "request" }.into()),
        via: String::new(),
        started_at: now(),
        verified: false,
        rights: None,
    };
    state.sessions.add(info.clone());
    let id = info.id.clone();
    tokio::spawn(async move {
        if let Err(e) = run_viewer(state.clone(), &id, target, password, kind).await {
            tracing::info!("Sitzung {id}: {e:#}");
            state.sessions.close(&id, &format!("{e:#}"));
        }
    });
    Ok(info)
}

async fn open_wan_viewer(
    state: &Arc<AgentState>,
    target: DeviceId,
    kind: SessionKind,
) -> anyhow::Result<(Link, String, String, String)> {
    let server = state.config().server_url.ok_or_else(|| anyhow!("offline"))?;
    let request_id = random_hex(8);
    let msg = AgentMessage::SessionRequest {
        request_id: request_id.clone(),
        target,
        kind,
        requester_name: state.support_name(),
    };
    let reply = state.sessions.server_call(state, request_id, msg, Duration::from_secs(15)).await?;
    match reply {
        ServerMessage::SessionReady { session_id, relay_token, peer_name, peer_public_key, .. } => {
            let link = connect_relay(&server, &session_id, &relay_token).await?;
            Ok((link, session_id, peer_name, peer_public_key))
        }
        ServerMessage::SessionFailed { reason, .. } => bail!("{reason}"),
        _ => bail!("Unerwartete Antwort des Servers"),
    }
}

async fn open_lan_viewer(target: DeviceId) -> anyhow::Result<(Link, String, String)> {
    let found = lan::discover(3).await?;
    let f = found
        .into_iter()
        .find(|f| f.id == target.0.to_string())
        .ok_or_else(|| anyhow!("Gerät ist weder über den Server noch im LAN erreichbar"))?;
    let hello = f.hello.ok_or_else(|| anyhow!("Gerät im LAN gefunden, antwortet aber nicht (Firewall?)"))?;
    let mut last_err = anyhow!("keine Adresse");
    for addr in &f.addrs {
        let target_addr = if addr.contains(':') { format!("[{addr}]:{}", f.port) } else { format!("{addr}:{}", f.port) };
        match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&target_addr)).await {
            Ok(Ok(mut stream)) => {
                let _ = stream.set_nodelay(true);
                let mut req = serde_json::to_string(&LanRequest::Session { protocol_version: PROTOCOL_VERSION })?;
                req.push('\n');
                stream.write_all(req.as_bytes()).await?;
                // Bestätigungszeile abwarten, erst dann beginnen die Frames
                let mut line = Vec::new();
                let mut byte = [0u8; 1];
                while line.len() < 256 {
                    stream.read_exact(&mut byte).await?;
                    if byte[0] == b'\n' {
                        break;
                    }
                    line.push(byte[0]);
                }
                if !String::from_utf8_lossy(&line).contains("\"ok\":true") {
                    bail!("Gerät lehnt LAN-Sitzungen ab");
                }
                let (r, w) = stream.into_split();
                return Ok((
                    Link { reader: FrameReader::Tcp(r), writer: FrameWriter::Tcp(w), via: "lan" },
                    hello.public_key,
                    hello.name,
                ));
            }
            Ok(Err(e)) => last_err = e.into(),
            Err(_) => last_err = anyhow!("Zeitüberschreitung"),
        }
    }
    Err(last_err)
}

async fn connect_relay(server: &str, session_id: &str, token: &str) -> anyhow::Result<Link> {
    let base = server.trim_end_matches('/');
    let ws_base = if let Some(r) = base.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = base.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        base.to_string()
    };
    let url = format!("{ws_base}/api/relay/{session_id}?token={token}");
    let (ws, _) = connect_async(url).await.context("Relay nicht erreichbar")?;
    let (w, r) = ws.split();
    Ok(Link { reader: FrameReader::Ws(r), writer: FrameWriter::Ws(w), via: "wan" })
}

async fn run_viewer(
    state: Arc<AgentState>,
    id: &str,
    target: DeviceId,
    password: Option<String>,
    kind: SessionKind,
) -> anyhow::Result<()> {

    // 1. Verbindung herstellen: zuerst über den Server, sonst direkt im LAN
    let (mut link, transcript_id, expected_key, peer_name) =
        match open_wan_viewer(&state, target, kind).await {
            Ok((link, sid, name, key)) => (link, sid, Some(key), name),
            Err(e) => {
                let msg = format!("{e:#}");
                let try_lan = msg == "offline" || msg.contains("nicht online") || msg.contains("Unbekannte ID")
                    || msg.contains("Server antwortet nicht");
                if !try_lan || kind == SessionKind::Account {
                    return Err(e);
                }
                if state.config().lan.enabled || state.config().server_url.is_none() || msg != "offline" {
                    tracing::info!("Sitzung {id}: Server-Weg nicht möglich ({msg}) – versuche LAN");
                }
                let (link, key, name) = open_lan_viewer(target).await?;
                (link, "lan".to_string(), Some(key), name)
            }
        };
    state.sessions.update(id, |i| {
        i.via = link.via.into();
        i.peer_name = peer_name.clone();
        i.state = SessionState::Authenticating;
        i.verified = transcript_id != "lan";
    });

    // 2. Handshake + Anmeldung
    let (mut chan, _ack) = handshake_viewer(&state, &mut link, &transcript_id, expected_key.as_deref()).await?;
    if kind == SessionKind::Request {
        state.sessions.update(id, |i| i.state = SessionState::WaitingApproval);
    }
    link.writer.send(chan.seal(&Msg::Auth { password })?).await?;

    let wait = if kind == SessionKind::Request { APPROVAL_TIMEOUT + Duration::from_secs(10) } else { Duration::from_secs(20) };
    let raw = tokio::time::timeout(wait, link.reader.recv())
        .await
        .map_err(|_| anyhow!("Keine Antwort vom Gerät"))??
        .ok_or_else(|| anyhow!("Verbindung geschlossen"))?;
    match chan.open(&raw)? {
        Msg::AuthResult { ok: true, method, .. } => {
            state.sessions.update(id, |i| {
                i.state = SessionState::Connected;
                i.started_at = now(); // Timer zählt ab Verbindungsbeginn
                if method.is_some() {
                    i.method = method;
                }
            });
        }
        Msg::AuthResult { ok: false, reason, .. } => {
            link.writer.close().await;
            bail!("{}", reason.unwrap_or_else(|| "Abgelehnt".into()));
        }
        _ => bail!("Unerwartete Antwort"),
    }

    // 3. Sitzung
    let reason = run_session(&state, id, link, chan).await;
    state.sessions.close(id, &reason);
    Ok(())
}

// ---------------------------------------------------------------------------
// Host-Seite
// ---------------------------------------------------------------------------

/// Vom Server vermittelte Sitzung annehmen (WAN)
pub fn host_from_offer(state: Arc<AgentState>, offer: ServerMessage) {
    let ServerMessage::SessionOffer { session_id, relay_token, kind, peer_id, peer_name, peer_public_key, account, rights } = offer else {
        return;
    };
    tokio::spawn(async move {
        let Some(server) = state.config().server_url else { return };
        let link = match connect_relay(&server, &session_id, &relay_token).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!("Relay für Sitzung nicht erreichbar: {e:#}");
                return;
            }
        };
        let offer = HostOffer { kind, account, rights };
        run_host(state, link, session_id.clone(), session_id, Some(peer_public_key), Some(peer_id), peer_name, Some(offer)).await;
    });
}

/// Direkte Sitzung im LAN annehmen
pub fn host_from_lan(state: Arc<AgentState>, reader: OwnedReadHalf, writer: OwnedWriteHalf) {
    tokio::spawn(async move {
        let link = Link { reader: FrameReader::Tcp(reader), writer: FrameWriter::Tcp(writer), via: "lan" };
        run_host(state, link, random_hex(12), "lan".into(), None, None, String::new(), None).await;
    });
}

/// Was der Server über die Sitzung zugesichert hat (nur WAN)
struct HostOffer {
    kind: SessionKind,
    account: Option<AccountInfo>,
    rights: Rights,
}

#[allow(clippy::too_many_arguments)]
async fn run_host(
    state: Arc<AgentState>,
    mut link: Link,
    id: String,
    transcript_id: String,
    expected_viewer_key: Option<String>,
    peer_id: Option<DeviceId>,
    peer_name: String,
    offer: Option<HostOffer>,
) {
    let (mut chan, hello) =
        match handshake_host(&state, &mut link, &transcript_id, expected_viewer_key.as_deref()).await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("Sitzungs-Handshake fehlgeschlagen: {e:#}");
                link.writer.close().await;
                return;
            }
        };
    let peer_name = if peer_name.is_empty() { hello.name.clone() } else { peer_name };
    let verified = offer.as_ref().map(|o| o.account.is_some()).unwrap_or(false);
    let rights = offer.as_ref().map(|o| o.rights).unwrap_or_else(Rights::all);
    let offer_kind = offer.as_ref().map(|o| o.kind);
    state.sessions.add(SessionInfo {
        id: id.clone(),
        role: SessionRole::Host,
        peer_id: peer_id.or(Some(hello.id)),
        peer_name: peer_name.clone(),
        state: SessionState::Authenticating,
        reason: None,
        method: None,
        via: link.via.into(),
        started_at: now(),
        verified,
        rights: Some(rights),
    });

    // Anmeldung
    let auth = match tokio::time::timeout(Duration::from_secs(20), link.reader.recv()).await {
        Ok(Ok(Some(raw))) => chan.open(&raw).ok(),
        _ => None,
    };
    let result: Result<&'static str, String> = match auth {
        Some(Msg::Auth { password: Some(pw) }) => {
            if state.sessions.too_many_failures() {
                Err("Zu viele Fehlversuche – bitte später erneut versuchen".into())
            } else {
                match state.verify_password(&pw) {
                    Some(PasswordKind::Rotating) => Ok("rotating"),
                    Some(PasswordKind::Fixed) => Ok("fixed"),
                    None => {
                        state.sessions.record_failure();
                        Err("Falsches Passwort".into())
                    }
                }
            }
        }
        Some(Msg::Auth { password: None }) if offer_kind == Some(SessionKind::Account) => {
            if state.config().allow_account_access {
                Ok("account")
            } else {
                Err("Direktzugriff über Konto-Rechte ist auf diesem Gerät ausgeschaltet".into())
            }
        }
        Some(Msg::Auth { password: None }) => {
            state.sessions.update(&id, |i| i.state = SessionState::WaitingApproval);
            match ask_user(&state, &id, &peer_name, peer_id.or(Some(hello.id)), verified).await {
                true => Ok("approved"),
                false => Err("Der Benutzer hat die Anfrage abgelehnt".into()),
            }
        }
        _ => Err("Keine gültige Anmeldung".into()),
    };

    match result {
        Ok(method) => {
            let reply = Msg::AuthResult { ok: true, reason: None, method: Some(method.into()) };
            if let Ok(frame) = chan.seal(&reply) {
                if link.writer.send(frame).await.is_err() {
                    state.sessions.close(&id, "Verbindung verloren");
                    return;
                }
            }
            state.sessions.update(&id, |i| {
                i.state = SessionState::Connected;
                i.started_at = now();
                i.method = Some(method.into());
            });
            report(&state, &id, SessionEventKind::Started, Some(method), &peer_name);
            tracing::info!("Sitzung mit {peer_name} gestartet ({method})");

            let reason = run_session(&state, &id, link, chan).await;
            state.sessions.close(&id, &reason);
            report(&state, &id, SessionEventKind::Ended, Some(method), &peer_name);

            // Nach jeder erfolgreichen Sitzung (Passwort, Anfrage oder Konto) neues Passwort
            if let Err(e) = state.rotate_password() {
                tracing::warn!("Passwort konnte nach der Sitzung nicht erneuert werden: {e:#}");
            }

            // Letzte Fernwartung beendet → Rechner sperren
            if state.config().lock_after_session && !state.sessions.other_host_sessions(&id) {
                crate::winsession::lock_screen(&state);
            }
        }
        Err(reason) => {
            let reply = Msg::AuthResult { ok: false, reason: Some(reason.clone()), method: None };
            if let Ok(frame) = chan.seal(&reply) {
                let _ = link.writer.send(frame).await;
            }
            link.writer.close().await;
            state.sessions.close(&id, &reason);
            report(&state, &id, SessionEventKind::Rejected, None, &peer_name);
        }
    }
}

/// Fragt den Benutzer am Host (Fenster der Lifeline-App). Ohne Antwort = Nein.
async fn ask_user(state: &AgentState, id: &str, peer_name: &str, peer_id: Option<DeviceId>, verified: bool) -> bool {
    let (tx, rx) = oneshot::channel();
    state.sessions.pending.lock().expect("lock").insert(
        id.to_string(),
        Pending {
            info: PendingApproval {
                session_id: id.to_string(),
                peer_name: peer_name.to_string(),
                verified,
                peer_id,
                expires_in: APPROVAL_TIMEOUT.as_secs(),
            },
            deadline: Instant::now() + APPROVAL_TIMEOUT,
            answer: Some(tx),
        },
    );
    let answer = tokio::time::timeout(APPROVAL_TIMEOUT, rx).await;
    state.sessions.pending.lock().expect("lock").remove(id);
    matches!(answer, Ok(Ok(true)))
}

fn report(state: &AgentState, id: &str, event: SessionEventKind, method: Option<&str>, peer_name: &str) {
    state.wan_send(AgentMessage::SessionEvent {
        session_id: id.to_string(),
        event,
        method: method.map(String::from),
        peer_name: Some(peer_name.to_string()),
    });
}

// ---------------------------------------------------------------------------
// Laufende Sitzung (beide Seiten)
// ---------------------------------------------------------------------------

async fn run_session(state: &AgentState, id: &str, mut link: Link, mut chan: SecureChannel) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    state.sessions.set_tx(id, tx);
    let role = state
        .sessions
        .entries
        .lock()
        .expect("lock")
        .get(id)
        .map(|e| e.info.role)
        .unwrap_or(SessionRole::Viewer);
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    let mut last_rx = Instant::now();

    let reason = loop {
        tokio::select! {
            frame = link.reader.recv() => {
                let raw = match frame {
                    Ok(Some(raw)) => raw,
                    Ok(None) => break "Gegenstelle hat die Verbindung beendet".to_string(),
                    Err(e) => break format!("Verbindung verloren ({e})"),
                };
                last_rx = Instant::now();
                let plain = match chan.open_bytes(&raw) {
                    Ok(p) => p,
                    Err(e) => break format!("{e:#}"),
                };
                if session::is_binary(&plain) {
                    // Bilder kommen nur beim Supporter an
                    if role == SessionRole::Viewer {
                        state.sessions.to_views(id, plain);
                    }
                    continue;
                }
                let msg: Msg = match serde_json::from_slice(&plain) {
                    Ok(m) => m,
                    Err(e) => {
                        // Unbekannte Nachricht (neuere Gegenstelle) – überspringen statt abbrechen
                        tracing::debug!("Unbekannte Sitzungsnachricht: {e}");
                        continue;
                    }
                };
                match msg {
                    Msg::Chat { text, ts } => state.sessions.push_chat(id, false, text, ts),
                    Msg::Bye { reason } => break reason,
                    m if role == SessionRole::Host && m.is_desktop_request() => {
                        state.sessions.host_desktop_request(id, m);
                    }
                    m if role == SessionRole::Viewer && m.is_desktop_reply() => {
                        if let Ok(bytes) = serde_json::to_vec(&m) {
                            state.sessions.to_views(id, bytes);
                        }
                    }
                    _ => {}
                }
            }
            out = rx.recv() => {
                let Some(out) = out else { break "Sitzung beendet".into() };
                let (sealed, bye) = match out {
                    Out::Msg(msg) => (chan.seal(&msg), matches!(msg, Msg::Bye { .. })),
                    Out::Raw(bytes) => (chan.seal_bytes(&bytes), false),
                };
                match sealed {
                    Ok(frame) => {
                        if link.writer.send(frame).await.is_err() {
                            break "Verbindung verloren".into();
                        }
                    }
                    Err(e) => break format!("{e:#}"),
                }
                if bye {
                    break "Sitzung beendet".into();
                }
            }
            _ = keepalive.tick() => {
                if last_rx.elapsed() > IDLE_TIMEOUT {
                    break "Verbindung verloren (Zeitüberschreitung)".into();
                }
                if let Ok(frame) = chan.seal(&Msg::Ping) {
                    if link.writer.send(frame).await.is_err() {
                        break "Verbindung verloren".into();
                    }
                }
            }
        }
    };
    link.writer.close().await;
    reason
}
