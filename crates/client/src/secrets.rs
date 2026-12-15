//! Geräte-Passwörter: rotierendes Passwort (wird angezeigt) und optionales
//! festes Passwort (nur als Argon2id-Hash gespeichert).

use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{anyhow, Context};
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use rand::Rng;
use serde::{Deserialize, Serialize};

/// Gut vorlesbar: keine 0/O, 1/l/I.
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const ROTATING_LEN: usize = 10;
pub const FIXED_MIN_LEN: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Secrets {
    pub rotating: String,
    pub rotated_at: u64,
    #[serde(default)]
    pub fixed_hash: Option<String>,
    #[serde(default)]
    pub fixed_set_at: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn generate_password() -> String {
    let mut rng = rand::thread_rng();
    (0..ROTATING_LEN)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

impl Secrets {
    fn path(dir: &Path) -> std::path::PathBuf {
        dir.join("secrets.json")
    }

    pub fn load_or_create(dir: &Path) -> anyhow::Result<Self> {
        let path = Self::path(dir);
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("{} nicht lesbar", path.display()))?;
            return serde_json::from_str(&raw).context("secrets.json ist beschädigt");
        }
        let s = Self {
            rotating: generate_password(),
            rotated_at: now(),
            fixed_hash: None,
            fixed_set_at: None,
        };
        s.save(dir)?;
        Ok(s)
    }

    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        fs::create_dir_all(dir)?;
        let path = Self::path(dir);
        let tmp = dir.join("secrets.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("{} nicht schreibbar (Admin-Rechte?)", tmp.display()))?;
        crate::config::restrict_permissions(&tmp);
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn rotate(&mut self) {
        self.rotating = generate_password();
        self.rotated_at = now();
    }

    pub fn set_fixed(&mut self, password: &str) -> anyhow::Result<()> {
        if password.chars().count() < FIXED_MIN_LEN {
            return Err(anyhow!(
                "Das feste Passwort muss mindestens {FIXED_MIN_LEN} Zeichen haben"
            ));
        }
        let salt = SaltString::generate(&mut OsRng);
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| anyhow!("Hash fehlgeschlagen: {e}"))?
            .to_string();
        self.fixed_hash = Some(hash);
        self.fixed_set_at = Some(now());
        Ok(())
    }

    pub fn clear_fixed(&mut self) {
        self.fixed_hash = None;
        self.fixed_set_at = None;
    }

    /// Prüft eine Eingabe gegen beide Passwörter (wird ab Phase 4 beim
    /// Session-Aufbau genutzt).
    #[allow(dead_code)]
    pub fn verify(&self, input: &str) -> Option<PasswordKind> {
        if constant_time_eq(input.as_bytes(), self.rotating.as_bytes()) {
            return Some(PasswordKind::Rotating);
        }
        let hash = self.fixed_hash.as_deref()?;
        let parsed = PasswordHash::new(hash).ok()?;
        Argon2::default()
            .verify_password(input.as_bytes(), &parsed)
            .ok()
            .map(|_| PasswordKind::Fixed)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordKind {
    Rotating,
    Fixed,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_and_fixed() {
        let mut s = Secrets { rotating: generate_password(), rotated_at: 0, fixed_hash: None, fixed_set_at: None };
        assert_eq!(s.rotating.len(), ROTATING_LEN);
        let r = s.rotating.clone();
        assert_eq!(s.verify(&r), Some(PasswordKind::Rotating));
        s.set_fixed("ganz-geheim-123").unwrap();
        assert_eq!(s.verify("ganz-geheim-123"), Some(PasswordKind::Fixed));
        assert_eq!(s.verify("falsch"), None);
        s.rotate();
        assert_ne!(s.rotating, r);
        assert!(s.set_fixed("kurz").is_err());
    }
}
