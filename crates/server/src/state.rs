use std::{net::SocketAddr, sync::Arc};

use axum::http::HeaderMap;
use sqlx::PgPool;

use crate::{agent::Hub, auth::LoginLimiter, relay::Relay};

#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub listen: String,
    /// Öffentliche Adresse, z. B. https://remote.example.de
    pub public_url: String,
    pub secure_cookies: bool,
    /// X-Forwarded-For auswerten (hinter Nginx Proxy Manager: true)
    pub trust_proxy: bool,
    pub admin_user: String,
    pub admin_password: Option<String>,
    pub session_hours: i64,
}

fn env_bool(key: &str, default: bool) -> bool {
    std::env::var(key)
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "ja"))
        .unwrap_or(default)
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let database_url = std::env::var("LL_DATABASE_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .map_err(|_| anyhow::anyhow!("LL_DATABASE_URL ist nicht gesetzt"))?;
        let public_url =
            std::env::var("LL_PUBLIC_URL").unwrap_or_else(|_| "http://localhost:8080".into());
        Ok(Self {
            database_url,
            listen: std::env::var("LL_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            secure_cookies: env_bool("LL_SECURE_COOKIES", public_url.starts_with("https://")),
            trust_proxy: env_bool("LL_TRUST_PROXY", true),
            admin_user: std::env::var("LL_ADMIN_USER").unwrap_or_else(|_| "admin".into()),
            admin_password: std::env::var("LL_ADMIN_PASSWORD").ok().filter(|p| !p.is_empty()),
            session_hours: std::env::var("LL_SESSION_HOURS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(12),
            public_url,
        })
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<Config>,
    pub hub: Arc<Hub>,
    pub login_limiter: Arc<LoginLimiter>,
    pub relay: Arc<Relay>,
}

impl AppState {
    pub fn new(db: PgPool, config: Config) -> Self {
        Self {
            db,
            config: Arc::new(config),
            hub: Arc::new(Hub::default()),
            login_limiter: Arc::new(LoginLimiter::default()),
            relay: Arc::new(Relay::default()),
        }
    }

    /// Ermittelt die Client-IP, bei Bedarf aus X-Forwarded-For.
    pub fn client_ip(&self, headers: &HeaderMap, addr: SocketAddr) -> String {
        if self.config.trust_proxy {
            if let Some(ip) = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
            {
                return ip;
            }
            if let Some(ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
                return ip.trim().to_string();
            }
        }
        addr.ip().to_string()
    }
}
