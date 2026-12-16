//! Gemeinsamer Laufzeitzustand des Dienstes (WAN-Verbindung, IPC, Passwörter).

use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

use lifeline_protocol::{
    local::{Connection, Status},
    ClientKind,
};
use lifeline_protocol::AgentMessage;
use tokio::sync::{mpsc, Notify};

use crate::{
    config::AgentConfig,
    secrets::{PasswordKind, Secrets},
    session::Sessions,
    sysinfo_collect,
};

struct Inner {
    cfg: AgentConfig,
    secrets: Secrets,
    connection: Connection,
    last_error: Option<String>,
    server_kind: Option<ClientKind>,
}

pub struct AgentState {
    pub dir: PathBuf,
    inner: RwLock<Inner>,
    /// Weckt die WAN-Schleife, z. B. nach einer Neuregistrierung.
    pub restart: Notify,
    /// Weckt den LAN-Listener (LAN an/aus, Port geändert).
    pub lan_changed: Notify,
    /// Laufende und kürzlich beendete Sitzungen
    pub sessions: Sessions,
    /// Sendekanal der aktiven Server-Verbindung (None = offline)
    wan_tx: std::sync::Mutex<Option<mpsc::UnboundedSender<AgentMessage>>>,
    /// Am Server angemeldetes Konto (Full-Client)
    account: std::sync::Mutex<Option<lifeline_protocol::AccountInfo>>,
}

impl AgentState {
    pub fn load(dir: PathBuf) -> anyhow::Result<Arc<Self>> {
        let cfg = AgentConfig::load_or_create(&dir)?;
        let secrets = Secrets::load_or_create(&dir)?;
        let connection = if cfg.device_id.is_some() {
            Connection::Connecting
        } else {
            Connection::NotEnrolled
        };
        Ok(Arc::new(Self {
            dir,
            inner: RwLock::new(Inner {
                server_kind: cfg.client_kind,
                cfg,
                secrets,
                connection,
                last_error: None,
            }),
            restart: Notify::new(),
            lan_changed: Notify::new(),
            sessions: Sessions::default(),
            wan_tx: std::sync::Mutex::new(None),
            account: std::sync::Mutex::new(None),
        }))
    }

    pub fn config(&self) -> AgentConfig {
        self.inner.read().expect("lock").cfg.clone()
    }

    pub fn set_connection(&self, connection: Connection, error: Option<String>) {
        let mut g = self.inner.write().expect("lock");
        g.connection = connection;
        if error.is_some() || connection == Connection::Online {
            g.last_error = error;
        }
    }

    pub fn set_server_kind(&self, kind: ClientKind) {
        self.inner.write().expect("lock").server_kind = Some(kind);
    }

    pub fn set_wan_tx(&self, tx: Option<mpsc::UnboundedSender<AgentMessage>>) {
        *self.wan_tx.lock().expect("lock") = tx;
    }

    /// Nachricht an den Server schicken (false = gerade keine Verbindung)
    pub fn wan_send(&self, msg: AgentMessage) -> bool {
        self.wan_tx
            .lock()
            .expect("lock")
            .as_ref()
            .map(|tx| tx.send(msg).is_ok())
            .unwrap_or(false)
    }

    pub fn verify_password(&self, input: &str) -> Option<PasswordKind> {
        self.inner.read().expect("lock").secrets.verify(input)
    }

    pub fn set_account(&self, account: Option<lifeline_protocol::AccountInfo>) {
        *self.account.lock().expect("lock") = account;
    }

    pub fn account(&self) -> Option<lifeline_protocol::AccountInfo> {
        self.account.lock().expect("lock").clone()
    }

    pub fn support_name(&self) -> String {
        if let Some(a) = self.account() {
            return if a.display_name.trim().is_empty() { a.username } else { a.display_name };
        }
        self.config()
            .support_name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| sysinfo::System::host_name().unwrap_or_else(|| "Supporter".into()))
    }

    pub fn set_support_name(&self, name: &str) -> anyhow::Result<()> {
        let name: String = name.trim().chars().take(60).collect();
        let mut g = self.inner.write().expect("lock");
        g.cfg.support_name = if name.is_empty() { None } else { Some(name) };
        g.cfg.save(&self.dir)
    }

    pub fn rotate_password(&self) -> anyhow::Result<()> {
        let mut g = self.inner.write().expect("lock");
        g.secrets.rotate();
        g.secrets.save(&self.dir)?;
        tracing::info!("Rotierendes Passwort erneuert");
        Ok(())
    }

    /// Liest Konfiguration und Passwörter neu ein (nach Änderungen per Kommandozeile).
    pub fn reload(&self) -> anyhow::Result<()> {
        let cfg = AgentConfig::load_or_create(&self.dir)?;
        let secrets = Secrets::load_or_create(&self.dir)?;
        {
            let mut g = self.inner.write().expect("lock");
            let changed = g.cfg.server_url != cfg.server_url || g.cfg.device_id != cfg.device_id;
            g.server_kind = cfg.client_kind.or(g.server_kind);
            g.cfg = cfg;
            g.secrets = secrets;
            if changed && g.cfg.device_id.is_some() {
                g.connection = Connection::Connecting;
            }
        }
        // WAN-Schleife wecken: neu verbinden oder Inventar (z. B. LAN) neu senden
        self.restart.notify_one();
        self.lan_changed.notify_one();
        tracing::info!("Konfiguration neu geladen");
        Ok(())
    }

    /// Geräte-ID: die vom Server vergebene, sonst die lokal abgeleitete (LAN ohne Server).
    pub fn identity(&self) -> (lifeline_protocol::DeviceId, bool) {
        let cfg = self.config();
        match cfg.device_id {
            Some(id) => (id, false),
            None => {
                let key = cfg
                    .signing_key()
                    .map(|k| k.verifying_key().to_bytes())
                    .unwrap_or([0u8; 32]);
                (lifeline_protocol::local_device_id(&key), true)
            }
        }
    }

    /// Vollständiger Status inkl. Sitzungen (für die App)
    pub fn full_status(&self) -> Status {
        let mut st = self.status();
        st.support_name = self.support_name();
        st.sessions = self.sessions.list();
        st.pending = self.sessions.pending();
        st.account = self.account();
        st
    }

    pub fn status(&self) -> Status {
        let (id, id_is_local) = self.identity();
        let g = self.inner.read().expect("lock");
        Status {
            version: env!("CARGO_PKG_VERSION").to_string(),
            build_kind: sysinfo_collect::build_kind(),
            client_kind: g.server_kind,
            device_id: Some(id),
            id_is_local,
            server_url: g.cfg.server_url.clone(),
            connection: g.connection,
            last_error: g.last_error.clone(),
            password: g.secrets.rotating.clone(),
            password_rotated_at: g.secrets.rotated_at,
            fixed_password_set: g.secrets.fixed_hash.is_some(),
            lan_enabled: g.cfg.lan.enabled,
            lan_port: g.cfg.lan.port,
            lan_addresses: if g.cfg.lan.enabled {
                sysinfo_collect::lan_addresses()
            } else {
                Vec::new()
            },
            privileged: is_privileged(),
            config_dir: self.dir.display().to_string(),
            cli_path: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            support_name: String::new(),
            lock_after_session: g.cfg.lock_after_session,
            sessions: Vec::new(),
            pending: None,
            account: None,
        }
    }
}

#[cfg(unix)]
pub fn is_privileged() -> bool {
    // SAFETY: geteuid hat keine Vorbedingungen.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(windows)]
pub fn is_privileged() -> bool {
    // Der Windows-Dienst läuft als LocalSystem; die App fragt für Änderungen per UAC.
    std::env::var("USERNAME").map(|u| u.ends_with('$') || u.eq_ignore_ascii_case("SYSTEM")).unwrap_or(false)
}
