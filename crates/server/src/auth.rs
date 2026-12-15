//! Login, Sessions, 2FA (TOTP) und Passwort-Hashing.

use std::time::{Duration, Instant};

use anyhow::anyhow;
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{FromRequestParts, State},
    http::{request::Parts, StatusCode},
    Json,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use dashmap::DashMap;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use totp_rs::{Algorithm, TOTP};
use uuid::Uuid;

use crate::{
    audit,
    error::{ApiResult, AppError},
    state::{AppState, Config},
};

pub const SESSION_COOKIE: &str = "ll_session";
const MAX_FAILED_LOGINS: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);

// ---------------------------------------------------------------------------
// Hilfsfunktionen
// ---------------------------------------------------------------------------

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow!("Passwort-Hash fehlgeschlagen: {e}"))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

pub fn validate_password_strength(password: &str) -> ApiResult<()> {
    if password.chars().count() < 10 {
        return Err(AppError::bad_request(
            "Passwort muss mindestens 10 Zeichen haben",
        ));
    }
    Ok(())
}

fn new_totp_secret() -> String {
    let mut buf = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut buf);
    base32::encode(base32::Alphabet::Rfc4648 { padding: false }, &buf)
}

pub fn totp_valid(secret_b32: &str, code: &str) -> bool {
    let Some(bytes) = base32::decode(base32::Alphabet::Rfc4648 { padding: false }, secret_b32)
    else {
        return false;
    };
    let Ok(totp) = TOTP::new(Algorithm::SHA1, 6, 1, 30, bytes) else {
        return false;
    };
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    totp.check_current(&code).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Schutz gegen Durchprobieren
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct LoginLimiter {
    attempts: DashMap<String, (u32, Instant)>,
}

impl LoginLimiter {
    pub fn is_locked(&self, key: &str) -> bool {
        match self.attempts.get(key) {
            Some(e) => e.0 >= MAX_FAILED_LOGINS && e.1.elapsed() < LOCKOUT,
            None => false,
        }
    }

    pub fn fail(&self, key: &str) {
        let mut entry = self.attempts.entry(key.to_string()).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= LOCKOUT {
            *entry = (0, Instant::now());
        }
        entry.0 += 1;
        entry.1 = Instant::now();
    }

    pub fn reset(&self, key: &str) {
        self.attempts.remove(key);
    }
}

// ---------------------------------------------------------------------------
// Angemeldeter Benutzer (Extractor)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CurrentUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub totp_enabled: bool,
}

impl CurrentUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    pub fn require_admin(&self) -> ApiResult<()> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(AppError::forbidden())
        }
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar
            .get(SESSION_COOKIE)
            .map(|c| c.value().to_string())
            .ok_or_else(|| AppError::unauthorized("Nicht angemeldet"))?;

        sqlx::query_as::<_, CurrentUser>(
            "SELECT u.id, u.username, u.display_name, u.role, (u.totp_secret IS NOT NULL) AS totp_enabled
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > now() AND NOT u.disabled",
        )
        .bind(sha256_hex(&token))
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::unauthorized("Sitzung abgelaufen"))
    }
}

// ---------------------------------------------------------------------------
// Erstinstallation
// ---------------------------------------------------------------------------

pub async fn bootstrap_admin(db: &PgPool, config: &Config) -> anyhow::Result<()> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(db)
        .await?;
    if count > 0 {
        return Ok(());
    }

    let (password, generated) = match &config.admin_password {
        Some(p) => (p.clone(), false),
        None => (random_token(9), true),
    };

    sqlx::query(
        "INSERT INTO users (username, display_name, password_hash, role)
         VALUES ($1, 'Administrator', $2, 'admin')",
    )
    .bind(&config.admin_user)
    .bind(hash_password(&password)?)
    .execute(db)
    .await?;

    if generated {
        tracing::warn!(
            "Erster Admin angelegt: Benutzer '{}', Passwort '{}' – bitte nach dem Login ändern!",
            config.admin_user,
            password
        );
    } else {
        tracing::info!("Erster Admin '{}' angelegt", config.admin_user);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct LoginRequest {
    username: String,
    password: String,
    totp: Option<String>,
}

pub async fn login(
    State(st): State<AppState>,
    jar: CookieJar,
    Json(req): Json<LoginRequest>,
) -> ApiResult<(CookieJar, Json<CurrentUser>)> {
    let username = req.username.trim().to_lowercase();

    if st.login_limiter.is_locked(&username) {
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Zu viele Fehlversuche – bitte später erneut versuchen",
        ));
    }

    let row: Option<(Uuid, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, password_hash, totp_secret, disabled FROM users WHERE username = $1",
    )
    .bind(&username)
    .fetch_optional(&st.db)
    .await?;

    let Some((user_id, hash, totp_secret, disabled)) = row else {
        // Gleiche Laufzeit wie bei existierendem Benutzer, damit man
        // Benutzernamen nicht über die Antwortzeit erraten kann.
        let _ = hash_password(&req.password);
        st.login_limiter.fail(&username);
        return Err(AppError::unauthorized("Benutzername oder Passwort falsch"));
    };

    if disabled || !verify_password(&req.password, &hash) {
        st.login_limiter.fail(&username);
        audit::log(&st.db, Some(user_id), None, "login_failed", json!({})).await;
        return Err(AppError::unauthorized("Benutzername oder Passwort falsch"));
    }

    if let Some(secret) = totp_secret {
        match req.totp.as_deref().filter(|c| !c.trim().is_empty()) {
            None => return Err(AppError::unauthorized("totp_required")),
            Some(code) if !totp_valid(&secret, code) => {
                st.login_limiter.fail(&username);
                audit::log(&st.db, Some(user_id), None, "login_failed_totp", json!({})).await;
                return Err(AppError::unauthorized("2FA-Code falsch"));
            }
            Some(_) => {}
        }
    }

    st.login_limiter.reset(&username);

    let token = random_token(32);
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at)
         VALUES ($1, $2, now() + make_interval(hours => $3))",
    )
    .bind(sha256_hex(&token))
    .bind(user_id)
    .bind(st.config.session_hours as i32)
    .execute(&st.db)
    .await?;

    // Abgelaufene Sessions nebenbei aufräumen
    let _ = sqlx::query("DELETE FROM sessions WHERE expires_at < now()")
        .execute(&st.db)
        .await;

    audit::log(&st.db, Some(user_id), None, "login", json!({})).await;

    let user = sqlx::query_as::<_, CurrentUser>(
        "SELECT id, username, display_name, role, (totp_secret IS NOT NULL) AS totp_enabled
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(&st.db)
    .await?;

    let cookie = Cookie::build((SESSION_COOKIE, token))
        .http_only(true)
        .secure(st.config.secure_cookies)
        .same_site(SameSite::Strict)
        .path("/")
        .build();

    Ok((jar.add(cookie), Json(user)))
}

pub async fn logout(State(st): State<AppState>, jar: CookieJar) -> ApiResult<CookieJar> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(sha256_hex(c.value()))
            .execute(&st.db)
            .await?;
    }
    Ok(jar.remove(Cookie::build(SESSION_COOKIE).path("/").build()))
}

pub async fn me(user: CurrentUser) -> Json<CurrentUser> {
    Json(user)
}

#[derive(Deserialize)]
pub struct ChangePassword {
    old_password: String,
    new_password: String,
}

pub async fn change_password(
    State(st): State<AppState>,
    user: CurrentUser,
    jar: CookieJar,
    Json(req): Json<ChangePassword>,
) -> ApiResult<Json<serde_json::Value>> {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&st.db)
        .await?;
    if !verify_password(&req.old_password, &hash) {
        return Err(AppError::bad_request("Altes Passwort falsch"));
    }
    validate_password_strength(&req.new_password)?;

    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user.id)
        .bind(hash_password(&req.new_password)?)
        .execute(&st.db)
        .await?;

    // Alle anderen Sessions dieses Benutzers beenden
    if let Some(c) = jar.get(SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2")
            .bind(user.id)
            .bind(sha256_hex(c.value()))
            .execute(&st.db)
            .await?;
    }
    audit::log(&st.db, Some(user.id), None, "password_changed", json!({})).await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn totp_setup(
    State(st): State<AppState>,
    user: CurrentUser,
) -> ApiResult<Json<serde_json::Value>> {
    let secret = new_totp_secret();
    sqlx::query("UPDATE users SET totp_pending = $2 WHERE id = $1")
        .bind(user.id)
        .bind(&secret)
        .execute(&st.db)
        .await?;
    let uri = format!(
        "otpauth://totp/Lifeline:{}?secret={}&issuer=Lifeline&algorithm=SHA1&digits=6&period=30",
        user.username, secret
    );
    Ok(Json(json!({ "secret": secret, "otpauth_uri": uri })))
}

#[derive(Deserialize)]
pub struct TotpCode {
    code: String,
}

pub async fn totp_enable(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<TotpCode>,
) -> ApiResult<Json<serde_json::Value>> {
    let pending: Option<String> =
        sqlx::query_scalar("SELECT totp_pending FROM users WHERE id = $1")
            .bind(user.id)
            .fetch_one(&st.db)
            .await?;
    let secret = pending.ok_or_else(|| AppError::bad_request("Keine 2FA-Einrichtung gestartet"))?;
    if !totp_valid(&secret, &req.code) {
        return Err(AppError::bad_request("Code falsch – Uhrzeit am Handy prüfen"));
    }
    sqlx::query("UPDATE users SET totp_secret = totp_pending, totp_pending = NULL WHERE id = $1")
        .bind(user.id)
        .execute(&st.db)
        .await?;
    audit::log(&st.db, Some(user.id), None, "totp_enabled", json!({})).await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn totp_disable(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<TotpCode>,
) -> ApiResult<Json<serde_json::Value>> {
    let secret: Option<String> =
        sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = $1")
            .bind(user.id)
            .fetch_one(&st.db)
            .await?;
    let secret = secret.ok_or_else(|| AppError::bad_request("2FA ist nicht aktiv"))?;
    if !totp_valid(&secret, &req.code) {
        return Err(AppError::bad_request("Code falsch"));
    }
    sqlx::query("UPDATE users SET totp_secret = NULL WHERE id = $1")
        .bind(user.id)
        .execute(&st.db)
        .await?;
    audit::log(&st.db, Some(user.id), None, "totp_disabled", json!({})).await;
    Ok(Json(json!({ "ok": true })))
}
