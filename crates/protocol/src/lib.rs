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
}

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
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Response {
        pub ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub status: Option<Status>,
    }

    pub const SOCKET_NAME: &str = "agent.sock";
    pub const PIPE_NAME: &str = r"\\.\pipe\lifeline-agent";
}
