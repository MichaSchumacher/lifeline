//! Lokale Agent-Konfiguration inkl. Geräteschlüssel.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ed25519_dalek::SigningKey;
use lifeline_protocol::{ClientKind, DeviceId, DEFAULT_LAN_PORT};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanConfig {
    /// Direkte Verbindungen im lokalen Netz annehmen (ohne Server).
    pub enabled: bool,
    pub port: u16,
}

impl Default for LanConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_LAN_PORT,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Öffentliche Server-Adresse (WAN-Modus, über Nginx Proxy Manager), z. B. https://remote.example.de
    pub server_url: Option<String>,
    pub device_id: Option<DeviceId>,
    /// Vom Server zugewiesener Typ (kann von der gebauten Variante abweichen).
    pub client_kind: Option<ClientKind>,
    /// Ed25519-Geräteschlüssel (privat), Base64. Verlässt das Gerät nie.
    pub signing_key: String,
    #[serde(default)]
    pub lan: LanConfig,
    /// Anzeigename als Supporter („Micha Schumacher möchte sich verbinden“)
    #[serde(default)]
    pub support_name: Option<String>,
    /// Supporter mit passenden Konto-Rechten dürfen ohne Passwort/Rückfrage verbinden
    #[serde(default = "default_true")]
    pub allow_account_access: bool,
    /// Rechner sperren, wenn die letzte Fernwartung endet
    #[serde(default = "default_true")]
    pub lock_after_session: bool,
}

fn default_true() -> bool {
    true
}

impl AgentConfig {
    pub fn new() -> Self {
        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        Self {
            server_url: None,
            device_id: None,
            client_kind: None,
            signing_key: B64.encode(key.to_bytes()),
            lan: LanConfig::default(),
            support_name: None,
            allow_account_access: true,
            lock_after_session: true,
        }
    }

    pub fn signing_key(&self) -> anyhow::Result<SigningKey> {
        let bytes = B64
            .decode(&self.signing_key)
            .context("Geräteschlüssel in der Konfiguration ist beschädigt")?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("Geräteschlüssel hat falsche Länge"))?;
        Ok(SigningKey::from_bytes(&arr))
    }

    pub fn public_key_b64(&self) -> anyhow::Result<String> {
        Ok(B64.encode(self.signing_key()?.verifying_key().to_bytes()))
    }

    pub fn load_or_create(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join("agent.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("{} nicht lesbar", path.display()))?;
            return serde_json::from_str(&raw)
                .with_context(|| format!("{} ist ungültig", path.display()));
        }
        let cfg = Self::new();
        cfg.save(dir)?;
        Ok(cfg)
    }

    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        fs::create_dir_all(dir)
            .with_context(|| format!("Ordner {} kann nicht angelegt werden (Admin-Rechte?)", dir.display()))?;
        let path = dir.join("agent.json");
        let tmp = dir.join("agent.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("{} nicht schreibbar (Admin-Rechte?)", tmp.display()))?;
        restrict_permissions(&tmp);
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(unix)]
pub fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
pub fn restrict_permissions(_path: &Path) {
    // Unter Windows liegt die Datei in ProgramData; die ACLs setzt der Installer.
}

/// Systemweiter Konfigurationsordner (der Agent läuft als Dienst).
pub fn default_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LIFELINE_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
        PathBuf::from(base).join("Lifeline")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/Lifeline")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathBuf::from("/var/lib/lifeline")
    }
}
