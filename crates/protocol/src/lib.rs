//! Gemeinsame Nachrichtentypen für Server, Agent und Viewer.
//!
//! Alles, was über die Leitung geht, ist hier definiert. So können Server und
//! Client nie auseinanderlaufen.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Wird bei inkompatiblen Protokolländerungen erhöht.
pub const PROTOCOL_VERSION: u32 = 1;

/// Standard-Port für den LAN-Modus (direkte Verbindung ohne Server).
pub const DEFAULT_LAN_PORT: u16 = 21_480;

/// mDNS-Diensttyp für die Geräte-Erkennung im LAN.
pub const MDNS_SERVICE: &str = "_lifeline._tcp.local.";

// ---------------------------------------------------------------------------
// Geräte-ID
// ---------------------------------------------------------------------------

/// Öffentliche, 9-stellige Geräte-ID (z. B. `482 913 057`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub u32);

impl DeviceId {
    pub const MIN: u32 = 100_000_000;
    pub const MAX: u32 = 999_999_999;

    pub fn is_valid(&self) -> bool {
        (Self::MIN..=Self::MAX).contains(&self.0)
    }

    /// Akzeptiert Eingaben mit oder ohne Leerzeichen/Bindestriche.
    pub fn parse(input: &str) -> Option<Self> {
        let digits: String = input.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() != 9 {
            return None;
        }
        let id = DeviceId(digits.parse().ok()?);
        id.is_valid().then_some(id)
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = format!("{:09}", self.0);
        write!(f, "{} {} {}", &s[0..3], &s[3..6], &s[6..9])
    }
}

// ---------------------------------------------------------------------------
// Grundtypen
// ---------------------------------------------------------------------------

/// Host = kann nur ferngewartet werden. Full = kann zusätzlich Support geben.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Host,
    Full,
}

impl ClientKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClientKind::Host => "host",
            ClientKind::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "host" => Some(ClientKind::Host),
            "full" => Some(ClientKind::Full),
            _ => None,
        }
    }
}

/// Über welchen Weg eine Session zustande kommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionMode {
    /// Über den zentralen Server (Signaling, Rechte, ggf. TURN-Relay).
    Wan,
    /// Direkt im lokalen Netz, ohne Server.
    Lan,
}

/// LAN-Erreichbarkeit eines Geräts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanInfo {
    pub enabled: bool,
    pub port: u16,
    pub addresses: Vec<String>,
}

/// Inventardaten, die der Agent meldet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub hostname: String,
    pub os: String,
    pub os_version: String,
    pub kernel_version: String,
    pub arch: String,
    pub agent_version: String,
    /// Welche Variante gebaut wurde (host/full). Kann vom zugewiesenen Typ abweichen,
    /// bis das Auto-Update die passende Variante nachliefert.
    pub build_kind: Option<ClientKind>,
    pub lan: LanInfo,
    /// Unterstützte Funktionen, z. B. [`CAP_SESSIONS`]. Ältere Agents senden nichts.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Agent kann Sitzungen (Phase 3: Handshake, Passwort/Anfrage, Chat)
pub const CAP_SESSIONS: &str = "sessions-v1";
/// Bildschirmübertragung und Fernsteuerung
pub const CAP_SCREEN: &str = "screen-v1";

// ---------------------------------------------------------------------------
// Registrierung (HTTP)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrollRequest {
    pub token: String,
    /// Ed25519-Public-Key des Geräts, Base64 (Standard-Alphabet).
    pub public_key: String,
    pub info: DeviceInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrollResponse {
    pub device_id: DeviceId,
    pub client_kind: ClientKind,
    pub device_group: Option<String>,
}

// ---------------------------------------------------------------------------
// Laufende Agent-Verbindung (WebSocket, JSON)
// ---------------------------------------------------------------------------

/// Nachrichten vom Agent an den Server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    /// Antwort auf `ServerMessage::Challenge`.
    Auth {
        device_id: DeviceId,
        /// Ed25519-Signatur über [`auth_payload`], Base64.
        signature: String,
        protocol_version: u32,
    },
    Info {
        info: DeviceInfo,
    },
    Heartbeat {
        uptime_secs: u64,
    },
    Pong {
        nonce: String,
    },
    /// Full-Client möchte eine Sitzung zu einem anderen Gerät.
    SessionRequest {
        request_id: String,
        target: DeviceId,
        kind: SessionKind,
        /// Anzeigename des Supporters (z. B. „Micha Schumacher“)
        requester_name: String,
    },
    /// Full-Client: Konto anmelden (Passwort + ggf. 2FA)
    UserLogin {
        request_id: String,
        username: String,
        password: String,
        #[serde(default)]
        totp: Option<String>,
    },
    UserLogout,
    /// Full-Client: Geräte, die das angemeldete Konto sehen darf
    ListDevices { request_id: String },
    /// Full-Client: Adressbuch des angemeldeten Kontos lesen/ändern
    AddressBook { request_id: String, op: AddressOp },
    /// Host meldet Sitzungsereignisse fürs Audit-Log (ohne Inhalte).
    SessionEvent {
        session_id: String,
        event: SessionEventKind,
        #[serde(default)]
        method: Option<String>,
        #[serde(default)]
        peer_name: Option<String>,
    },
}

/// Wie sich der Supporter ausweist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// ID + Passwort
    Password,
    /// Anfrage, die am Host mit Ja/Nein beantwortet wird
    Request,
    /// Direkt über die Rechte des angemeldeten Kontos (ohne Passwort/Rückfrage)
    Account,
}

/// Rechte eines Kontos auf einem Gerät (aus Benutzer-/Gerätegruppen)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rights {
    pub view: bool,
    pub control: bool,
    pub terminal: bool,
    pub files: bool,
}

impl Rights {
    pub fn all() -> Self {
        Self { view: true, control: true, terminal: true, files: true }
    }
    pub fn view_only() -> Self {
        Self { view: true, ..Self::default() }
    }
}

/// Am Server angemeldetes Konto (Name wird vom Server bestätigt)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub username: String,
    pub display_name: String,
    pub role: String,
}

/// Gerät aus Sicht eines Kontos (für die Geräteliste im Full-Client)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDevice {
    pub device_id: DeviceId,
    pub name: String,
    pub group: Option<String>,
    pub online: bool,
    pub os: String,
    pub client_kind: ClientKind,
    pub rights: Rights,
}

/// Eintrag im Adressbuch eines Kontos
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddressEntry {
    pub device_id: DeviceId,
    /// Eigene Bezeichnung (leer = Gerätename)
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub favorite: bool,
    /// Vom Server ergänzt
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub rights: Rights,
    /// Unix-Zeit der letzten Verbindung über dieses Konto
    #[serde(default)]
    pub last_used: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AddressOp {
    List,
    /// Anlegen oder ändern (Schlüssel: device_id)
    Save { device_id: DeviceId, label: String, note: String, favorite: bool },
    Delete { device_id: DeviceId },
    /// Verbindung vermerken („zuletzt verbunden“)
    Touch { device_id: DeviceId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEventKind {
    Started,
    Rejected,
    Ended,
}

/// Nachrichten vom Server an den Agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Challenge {
        nonce: String,
    },
    AuthOk {
        device_id: DeviceId,
        client_kind: ClientKind,
    },
    AuthFailed {
        reason: String,
    },
    Ping {
        nonce: String,
    },
    RequestInfo,
    /// Gerät wurde in der Admin-UI gelöscht – Agent soll sich abmelden.
    Revoked,
    /// An den Host: Ein Supporter möchte sich verbinden.
    SessionOffer {
        session_id: String,
        relay_token: String,
        kind: SessionKind,
        peer_id: DeviceId,
        peer_name: String,
        /// Geräteschlüssel des Supporters (Base64) – der Host prüft den Handshake damit.
        peer_public_key: String,
        /// Vom Server bestätigtes Konto des Supporters
        #[serde(default)]
        account: Option<AccountInfo>,
        /// Was der Supporter in dieser Sitzung darf
        #[serde(default)]
        rights: Rights,
    },
    /// An den Supporter: Sitzung vermittelt, jetzt mit dem Relay verbinden.
    SessionReady {
        request_id: String,
        session_id: String,
        relay_token: String,
        peer_name: String,
        /// Geräteschlüssel des Ziels (Base64) – der Supporter prüft den Handshake damit.
        peer_public_key: String,
    },
    SessionFailed {
        request_id: String,
        reason: String,
    },
    /// Aktuelles Konto dieses Geräts (nach Anmeldung, Abmeldung, Verbindungsaufbau)
    AccountState { account: Option<AccountInfo> },
    LoginResult {
        request_id: String,
        ok: bool,
        error: Option<String>,
        account: Option<AccountInfo>,
    },
    DeviceList {
        request_id: String,
        devices: Vec<RemoteDevice>,
    },
    /// Antwort auf `AgentMessage::AddressBook` (immer die vollständige, aktuelle Liste)
    AddressBook {
        request_id: String,
        #[serde(default)]
        entries: Vec<AddressEntry>,
        #[serde(default)]
        error: Option<String>,
    },
}

/// Bytes, die der Agent bei der Anmeldung signiert.
pub fn auth_payload(nonce: &str, device_id: DeviceId) -> Vec<u8> {
    format!("lifeline-auth-v1:{nonce}:{}", device_id.0).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_roundtrip() {
        let id = DeviceId::parse("482 913 057").unwrap();
        assert_eq!(id.0, 482_913_057);
        assert_eq!(id.to_string(), "482 913 057");
        assert!(DeviceId::parse("12345").is_none());
        assert!(DeviceId::parse("012345678").is_none());
    }

    #[test]
    fn local_id_is_valid_and_stable() {
        let key = [7u8; 32];
        let a = local_device_id(&key);
        assert!(a.is_valid());
        assert_eq!(a, local_device_id(&key));
    }
}

// ---------------------------------------------------------------------------
// Sitzung: Handshake (Klartext, signiert) und danach verschlüsselte Nachrichten.
// Transport: Relay-WebSocket (WAN) oder TCP im LAN – der Inhalt ist identisch.
// ---------------------------------------------------------------------------

pub mod session {
    use super::DeviceId;
    use serde::{Deserialize, Serialize};

    pub const HANDSHAKE_VERSION: u32 = 1;

    /// Supporter → Host (erste Nachricht)
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Hello {
        pub v: u32,
        /// Ephemerer X25519-Schlüssel, Base64
        pub eph: String,
        /// Ed25519-Geräteschlüssel des Supporters, Base64
        pub key: String,
        pub id: DeviceId,
        pub name: String,
        /// Signatur über [`viewer_transcript`]
        pub sig: String,
    }

    /// Host → Supporter
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct HelloAck {
        pub eph: String,
        pub key: String,
        pub id: DeviceId,
        pub name: String,
        /// Signatur über [`host_transcript`]
        pub sig: String,
    }

    pub fn viewer_transcript(session_id: &str, viewer_eph: &[u8]) -> Vec<u8> {
        let mut v = format!("lifeline-hs-v1|viewer|{session_id}|").into_bytes();
        v.extend_from_slice(viewer_eph);
        v
    }

    pub fn host_transcript(session_id: &str, viewer_eph: &[u8], host_eph: &[u8]) -> Vec<u8> {
        let mut v = format!("lifeline-hs-v1|host|{session_id}|").into_bytes();
        v.extend_from_slice(viewer_eph);
        v.push(b'|');
        v.extend_from_slice(host_eph);
        v
    }

    /// Verschlüsselte Nachrichten innerhalb der Sitzung.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "t", rename_all = "snake_case")]
    pub enum Msg {
        /// Mit Passwort, oder `None` = Anfrage an den Benutzer
        Auth { password: Option<String> },
        AuthResult { ok: bool, reason: Option<String>, method: Option<String> },
        Chat { text: String, ts: u64 },
        Ping,
        Bye { reason: String },

        // --- Bildschirm & Steuerung (Phase 4) -------------------------------
        /// Supporter: Liste der Bildschirme anfordern
        MonitorsRequest,
        /// Host: Bildschirme des Geräts
        Monitors { os: String, list: Vec<MonitorInfo> },
        /// Supporter: Bildübertragung starten/ändern. `stream` unterscheidet
        /// mehrere Fenster (z. B. jeder Monitor in einem eigenen Fenster).
        ScreenStart {
            stream: u8,
            #[serde(default)]
            monitor: Option<String>,
            /// Maximale Breite in Pixeln (Fenstergröße × Pixeldichte)
            max_width: u32,
            /// JPEG-Qualität 30–95
            quality: u8,
        },
        ScreenStop { stream: u8 },
        /// Supporter: Bild `seq` ist angekommen und gezeichnet (Flusskontrolle)
        FrameAck { stream: u8, seq: u32 },
        /// Host: Bild kann nicht übertragen werden (z. B. fehlende Berechtigung)
        ScreenError {
            #[serde(default)]
            stream: Option<u8>,
            reason: String,
        },
        /// Supporter: Maus/Tastatur
        Input { ev: InputEvent },
        /// Host: Hinweis an den Supporter (z. B. Steuerung nicht erlaubt)
        Notice { text: String },
        /// Geteilte Zwischenablage (Text, beide Richtungen, nur mit Steuern-Recht)
        Clipboard { text: String },
        /// Supporter: Systemaudio des Geräts mithören / beenden
        AudioStart,
        AudioStop,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct MonitorInfo {
        pub id: String,
        pub name: String,
        pub x: i32,
        pub y: i32,
        pub width: u32,
        pub height: u32,
        pub scale: f32,
        pub primary: bool,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "t", rename_all = "snake_case")]
    pub enum InputEvent {
        /// Position relativ zum Monitor (0.0–1.0)
        MouseMove { monitor: String, x: f32, y: f32 },
        MouseButton { button: MouseButton, down: bool },
        Wheel { dx: i32, dy: i32 },
        /// Physische Taste (`KeyboardEvent.code`, z. B. "KeyA", "ControlLeft", "MetaLeft")
        Key { code: String, down: bool },
        /// Zeichen eingeben (unabhängig vom Tastaturlayout)
        Text { text: String },
        /// Sondertaste der Tastenleiste (z. B. "copilot", "altgr", "ctrl_alt_del")
        Special { name: String },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum MouseButton {
        Left,
        Right,
        Middle,
    }

    impl Msg {
        /// Nachrichten, die der Supporter an den Bildschirm-Helfer des Hosts schickt
        pub fn is_desktop_request(&self) -> bool {
            matches!(
                self,
                Msg::MonitorsRequest
                    | Msg::ScreenStart { .. }
                    | Msg::ScreenStop { .. }
                    | Msg::FrameAck { .. }
                    | Msg::Input { .. }
                    | Msg::Clipboard { .. }
                    | Msg::AudioStart
                    | Msg::AudioStop
            )
        }

        /// Nachrichten des Hosts an das Bildschirmfenster des Supporters
        pub fn is_desktop_reply(&self) -> bool {
            matches!(
                self,
                Msg::Monitors { .. } | Msg::ScreenError { .. } | Msg::Notice { .. } | Msg::Clipboard { .. }
            )
        }
    }

    /// Binäre Bildpakete (statt JSON): erstes Byte `MEDIA_FRAME`, dann
    /// Stream (1), Sequenz (4), Breite (2), Höhe (2), danach JPEG-Daten.
    pub const MEDIA_FRAME: u8 = 0x01;
    pub const MEDIA_HEADER: usize = 10;

    /// Audiopaket: erstes Byte `MEDIA_AUDIO`, Kanäle (1), Abtastrate (4),
    /// Anzahl Frames (2), je Kanal Startwert (2) + Schrittindex (1), danach
    /// IMA-ADPCM (je Frame ein Byte: Kanal 0 im unteren, Kanal 1 im oberen Halbbyte).
    pub const MEDIA_AUDIO: u8 = 0x02;

    pub fn encode_frame(stream: u8, seq: u32, width: u16, height: u16, jpeg: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(MEDIA_HEADER + jpeg.len());
        out.push(MEDIA_FRAME);
        out.push(stream);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(jpeg);
        out
    }

    /// Ein Paket ist entweder JSON (`{` …) oder ein Binärpaket
    pub fn is_binary(plain: &[u8]) -> bool {
        plain.first().is_some_and(|b| *b != b'{')
    }
}

// ---------------------------------------------------------------------------
// LAN-Modus: direkte Verbindung im lokalen Netz (TCP, zeilenweises JSON)
// ---------------------------------------------------------------------------

/// Leitet aus dem Geräteschlüssel eine stabile ID ab – für Geräte, die nur im
/// LAN laufen und nicht am Server registriert sind.
pub fn local_device_id(public_key: &[u8; 32]) -> DeviceId {
    let mut n: u64 = 0;
    for b in &public_key[..8] {
        n = (n << 8) | *b as u64;
    }
    DeviceId(DeviceId::MIN + (n % (DeviceId::MAX - DeviceId::MIN + 1) as u64) as u32)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LanRequest {
    /// Wer bist du? (für Geräteerkennung und Prüfung vor einer Session)
    Hello { protocol_version: u32 },
    /// Danach folgt auf derselben TCP-Verbindung der Sitzungs-Handshake
    /// (Frames mit 4-Byte-Längenpräfix).
    Session { protocol_version: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanHello {
    pub protocol_version: u32,
    pub device_id: DeviceId,
    pub id_is_local: bool,
    pub name: String,
    pub client_kind: ClientKind,
    pub agent_version: String,
    /// Ed25519-Public-Key, Base64 – damit eine spätere Session prüfen kann,
    /// dass sie wirklich mit diesem Gerät spricht.
    pub public_key: String,
}

// ---------------------------------------------------------------------------
// Lokale Schnittstelle: Agent-App (Fenster/Tray) ↔ Hintergrunddienst
// Zeilenweises JSON über Unix-Socket (macOS/Linux) bzw. Named Pipe (Windows).
// ---------------------------------------------------------------------------

pub mod local {
    use super::{ClientKind, DeviceId};
    use serde::{Deserialize, Serialize};

    /// Anfragen der App an den Dienst. Alles, was Zugriff erleichtern würde
    /// (festes Passwort, LAN, Server), geht NICHT hierüber, sondern über die
    /// Kommandozeile mit Admin-Rechten.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "cmd", rename_all = "snake_case")]
    pub enum Request {
        Status,
        /// Neues rotierendes Passwort erzeugen (erschwert Zugriff → ohne Admin erlaubt)
        RotatePassword,
        /// Konfiguration neu einlesen (nach Änderungen per Kommandozeile)
        Reload,
        /// Eigenen Anzeigenamen für Sitzungen festlegen
        SetSupportName { name: String },
        /// Erstregistrierung über den Dienst (nur solange das Gerät noch nicht
        /// registriert ist – danach nur noch per Kommandozeile mit Admin-Rechten)
        Enroll { server: String, token: String },
        /// Full-Client: Verbindung aufbauen (mit Passwort), Anfrage senden (ohne)
        /// oder direkt über Kontorechte (`direct`)
        Connect {
            target: String,
            password: Option<String>,
            #[serde(default)]
            direct: bool,
        },
        Login { username: String, password: String, totp: Option<String> },
        Logout,
        ListDevices,
        AddressBook { op: super::AddressOp },
        /// Sitzungsstatus + neue Chatzeilen ab `since`
        SessionPoll { session_id: String, since: u64 },
        SessionSend { session_id: String, text: String },
        SessionClose { session_id: String },
        /// Host: Anfrage zulassen oder ablehnen
        Approve { session_id: String, accept: bool },
        /// Verbindung bleibt offen und wird zum Datenstrom (4-Byte-Längenpräfix,
        /// JSON- oder Binärpakete) – siehe [`StreamKind`]
        Stream { kind: StreamKind },
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum StreamKind {
        /// Die App in der Benutzersitzung stellt Bildschirm und Eingaben bereit.
        /// `system`: unter Windows vom Dienst als SYSTEM gestartet (sieht auch
        /// UAC-Abfragen und Anmeldebildschirm) – hat Vorrang.
        DesktopHelper {
            #[serde(default)]
            system: bool,
        },
        /// Ein Bildschirmfenster des Supporters hängt sich an eine Sitzung
        View { session_id: String },
    }

    /// Dienst → Bildschirm-Helfer
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum HelperIn {
        /// Nachricht des Supporters aus einer Sitzung
        Session {
            session: String,
            msg: super::session::Msg,
            /// darf steuern (sonst nur ansehen)
            control: bool,
        },
        /// Sitzung beendet → alle Übertragungen dieser Sitzung stoppen
        Ended { session: String },
        /// Bildschirm sperren (letzte Sitzung beendet)
        Lock,
    }

    /// Bildschirm-Helfer → Dienst (JSON; Bilder als Binärpaket
    /// `HELPER_MEDIA`, Länge der Sitzungs-ID, Sitzungs-ID, Bildpaket)
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct HelperOut {
        pub session: String,
        pub msg: super::session::Msg,
    }

    pub const HELPER_MEDIA: u8 = 0x02;

    pub fn encode_helper_media(session: &str, frame: &[u8]) -> Vec<u8> {
        let sid = session.as_bytes();
        let mut out = Vec::with_capacity(2 + sid.len() + frame.len());
        out.push(HELPER_MEDIA);
        out.push(sid.len().min(255) as u8);
        out.extend_from_slice(&sid[..sid.len().min(255)]);
        out.extend_from_slice(frame);
        out
    }

    /// → (Sitzungs-ID, Bildpaket)
    pub fn decode_helper_media(data: &[u8]) -> Option<(&str, &[u8])> {
        if data.len() < 2 || data[0] != HELPER_MEDIA {
            return None;
        }
        let n = data[1] as usize;
        let sid = std::str::from_utf8(data.get(2..2 + n)?).ok()?;
        Some((sid, data.get(2 + n..)?))
    }

    /// Größte Paketlänge auf dem lokalen Datenstrom
    pub const STREAM_MAX: usize = 32 * 1024 * 1024;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionRole {
        Viewer,
        Host,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum SessionState {
        Connecting,
        Authenticating,
        WaitingApproval,
        Connected,
        Closed,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SessionInfo {
        pub id: String,
        pub role: SessionRole,
        pub peer_id: Option<DeviceId>,
        pub peer_name: String,
        pub state: SessionState,
        /// Grund bei Ende/Ablehnung
        pub reason: Option<String>,
        /// rotating | fixed | approved
        pub method: Option<String>,
        /// wan | lan
        pub via: String,
        pub started_at: u64,
        /// Name vom Server bestätigt (angemeldetes Konto)
        #[serde(default)]
        pub verified: bool,
        #[serde(default)]
        pub rights: Option<super::Rights>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ChatLine {
        pub seq: u64,
        pub from_me: bool,
        pub text: String,
        pub ts: u64,
    }

    /// Offene Anfrage, die der Benutzer am Host beantworten muss.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct PendingApproval {
        pub session_id: String,
        pub peer_name: String,
        #[serde(default)]
        pub verified: bool,
        pub peer_id: Option<DeviceId>,
        pub expires_in: u64,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Connection {
        NotEnrolled,
        Connecting,
        Online,
        Offline,
        Rejected,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Status {
        pub version: String,
        pub build_kind: ClientKind,
        pub client_kind: Option<ClientKind>,
        pub device_id: Option<DeviceId>,
        /// true = ID ist lokal aus dem Geräteschlüssel abgeleitet (nicht am Server registriert, nur LAN)
        #[serde(default)]
        pub id_is_local: bool,
        pub server_url: Option<String>,
        pub connection: Connection,
        pub last_error: Option<String>,
        /// Rotierendes Passwort im Klartext – wird lokal angezeigt und durchgegeben.
        pub password: String,
        pub password_rotated_at: u64,
        pub fixed_password_set: bool,
        pub lan_enabled: bool,
        pub lan_port: u16,
        pub lan_addresses: Vec<String>,
        /// Läuft der Dienst mit Systemrechten? Dann brauchen Änderungen eine Admin-Abfrage.
        pub privileged: bool,
        pub config_dir: String,
        /// Pfad zur Kommandozeile, über die die App Admin-Aktionen ausführt.
        pub cli_path: String,
        #[serde(default)]
        pub support_name: String,
        /// Rechner sperren, wenn die letzte Fernwartung endet
        #[serde(default)]
        pub lock_after_session: bool,
        #[serde(default)]
        pub sessions: Vec<SessionInfo>,
        #[serde(default)]
        pub pending: Option<PendingApproval>,
        /// Angemeldetes Konto (Full-Client)
        #[serde(default)]
        pub account: Option<super::AccountInfo>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Response {
        pub ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status: Option<Status>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub session: Option<SessionInfo>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub chat: Vec<ChatLine>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub devices: Vec<super::RemoteDevice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub address_book: Option<Vec<super::AddressEntry>>,
    }

    pub const SOCKET_NAME: &str = "agent.sock";
    pub const PIPE_NAME: &str = r"\\.\pipe\lifeline-agent";
}
