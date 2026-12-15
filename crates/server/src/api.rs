//! REST-API für Web-UI und Full-Client.

use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    agent, audit,
    auth::{self, CurrentUser},
    error::{ApiResult, AppError},
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        // Anmeldung
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/totp/setup", post(auth::totp_setup))
        .route("/auth/totp/enable", post(auth::totp_enable))
        .route("/auth/totp/disable", post(auth::totp_disable))
        // Benutzer
        .route("/users", get(list_users).post(create_user))
        .route("/users/{id}", put(update_user).delete(delete_user))
        // Benutzergruppen
        .route("/user-groups", get(list_user_groups).post(create_user_group))
        .route("/user-groups/{id}", delete(delete_user_group))
        .route("/user-groups/{id}/members", put(set_group_members))
        // Gerätegruppen
        .route("/device-groups", get(list_device_groups).post(create_device_group))
        .route("/device-groups/{id}", delete(delete_device_group))
        // Rechte
        .route("/permissions", get(list_permissions).put(upsert_permission))
        .route("/permissions/{ug}/{dg}", delete(delete_permission))
        // Registrierungs-Tokens
        .route("/enrollment-tokens", get(list_tokens).post(create_token))
        .route("/enrollment-tokens/{id}", delete(delete_token))
        // Geräte
        .route("/devices", get(list_devices))
        .route("/devices/{id}", put(update_device).delete(delete_device))
        // Audit
        .route("/audit", get(list_audit))
        // Agent
        .route("/agent/enroll", post(agent::enroll))
        .route("/agent/ws", get(agent::ws_handler))
        .route("/relay/{session_id}", get(crate::relay::ws_handler))
}

/// Namen für das Audit-Log nachschlagen (IDs sind für Menschen nicht lesbar).
async fn name_of(db: &sqlx::PgPool, table: &str, id: Uuid) -> String {
    let col = if table == "users" { "username" } else if table == "enrollment_tokens" { "label" } else { "name" };
    let sql = format!("SELECT {col} FROM {table} WHERE id = $1");
    sqlx::query_scalar::<_, String>(&sql)
        .bind(id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "(gelöscht)".into())
}

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

const ROLES: [&str; 3] = ["admin", "technician", "viewer"];

fn validate_username(name: &str) -> ApiResult<String> {
    let name = name.trim().to_lowercase();
    let valid = (3..=40).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        Ok(name)
    } else {
        Err(AppError::bad_request(
            "Benutzername: 3–40 Zeichen, nur a–z, 0–9, Punkt, Unterstrich, Bindestrich",
        ))
    }
}

fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim().to_string();
    if name.is_empty() || name.len() > 80 {
        return Err(AppError::bad_request("Name: 1–80 Zeichen"));
    }
    Ok(name)
}

// ---------------------------------------------------------------------------
// Benutzer
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    username: String,
    display_name: String,
    role: String,
    disabled: bool,
    totp_enabled: bool,
    group_ids: Vec<Uuid>,
    created_at: DateTime<Utc>,
}

async fn list_users(State(st): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<UserRow>>> {
    user.require_admin()?;
    let rows = sqlx::query_as::<_, UserRow>(
        "SELECT u.id, u.username, u.display_name, u.role, u.disabled,
                (u.totp_secret IS NOT NULL) AS totp_enabled,
                COALESCE(array_agg(m.group_id) FILTER (WHERE m.group_id IS NOT NULL), '{}') AS group_ids,
                u.created_at
         FROM users u LEFT JOIN user_group_members m ON m.user_id = u.id
         GROUP BY u.id ORDER BY u.username",
    )
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct CreateUser {
    username: String,
    display_name: Option<String>,
    password: String,
    role: String,
}

async fn create_user(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<CreateUser>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let username = validate_username(&req.username)?;
    if !ROLES.contains(&req.role.as_str()) {
        return Err(AppError::bad_request("Unbekannte Rolle"));
    }
    auth::validate_password_strength(&req.password)?;

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (username, display_name, password_hash, role)
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(&username)
    .bind(req.display_name.unwrap_or_default().trim())
    .bind(auth::hash_password(&req.password)?)
    .bind(&req.role)
    .fetch_one(&st.db)
    .await?;

    audit::log(&st.db, Some(user.id), None, "user_created",
        json!({ "username": username, "role": req.role })).await;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
struct UpdateUser {
    display_name: Option<String>,
    role: Option<String>,
    disabled: Option<bool>,
    password: Option<String>,
    reset_totp: Option<bool>,
}

async fn update_user(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateUser>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if let Some(role) = &req.role {
        if !ROLES.contains(&role.as_str()) {
            return Err(AppError::bad_request("Unbekannte Rolle"));
        }
        if id == user.id && role != "admin" {
            return Err(AppError::bad_request("Du kannst dir selbst nicht die Admin-Rolle entziehen"));
        }
    }
    if id == user.id && req.disabled == Some(true) {
        return Err(AppError::bad_request("Du kannst dich nicht selbst deaktivieren"));
    }

    sqlx::query(
        "UPDATE users SET display_name = COALESCE($2, display_name),
                          role = COALESCE($3, role),
                          disabled = COALESCE($4, disabled)
         WHERE id = $1",
    )
    .bind(id)
    .bind(req.display_name.as_deref().map(str::trim))
    .bind(&req.role)
    .bind(req.disabled)
    .execute(&st.db)
    .await?;

    if let Some(pw) = req.password.as_deref().filter(|p| !p.is_empty()) {
        auth::validate_password_strength(pw)?;
        sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
            .bind(id)
            .bind(auth::hash_password(pw)?)
            .execute(&st.db)
            .await?;
    }
    if req.reset_totp == Some(true) {
        sqlx::query("UPDATE users SET totp_secret = NULL, totp_pending = NULL WHERE id = $1")
            .bind(id)
            .execute(&st.db)
            .await?;
    }
    // Bei Sperre, neuem Passwort oder Rollenwechsel alle Sessions beenden
    if req.disabled == Some(true) || req.password.is_some() || req.role.is_some() {
        if id != user.id {
            sqlx::query("DELETE FROM sessions WHERE user_id = $1")
                .bind(id)
                .execute(&st.db)
                .await?;
        }
    }

    audit::log(&st.db, Some(user.id), None, "user_updated", json!({
        "username": name_of(&st.db, "users", id).await,
        "role": req.role, "disabled": req.disabled,
        "password_reset": req.password.as_deref().is_some_and(|p| !p.is_empty()),
        "totp_reset": req.reset_totp.unwrap_or(false),
    })).await;
    Ok(ok())
}

async fn delete_user(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if id == user.id {
        return Err(AppError::bad_request("Du kannst dich nicht selbst löschen"));
    }
    let name: Option<String> = sqlx::query_scalar("DELETE FROM users WHERE id = $1 RETURNING username")
        .bind(id).fetch_optional(&st.db).await?;
    let name = name.ok_or_else(AppError::not_found)?;
    audit::log(&st.db, Some(user.id), None, "user_deleted", json!({ "username": name })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Benutzergruppen
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
struct UserGroupRow {
    id: Uuid,
    name: String,
    member_ids: Vec<Uuid>,
}

async fn list_user_groups(State(st): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<UserGroupRow>>> {
    user.require_admin()?;
    let rows = sqlx::query_as::<_, UserGroupRow>(
        "SELECT g.id, g.name,
                COALESCE(array_agg(m.user_id) FILTER (WHERE m.user_id IS NOT NULL), '{}') AS member_ids
         FROM user_groups g LEFT JOIN user_group_members m ON m.group_id = g.id
         GROUP BY g.id ORDER BY g.name",
    )
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct NameOnly {
    name: String,
    description: Option<String>,
}

async fn create_user_group(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<NameOnly>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let name = validate_name(&req.name)?;
    let id: Uuid = sqlx::query_scalar("INSERT INTO user_groups (name) VALUES ($1) RETURNING id")
        .bind(&name)
        .fetch_one(&st.db)
        .await?;
    audit::log(&st.db, Some(user.id), None, "user_group_created", json!({ "name": name })).await;
    Ok(Json(json!({ "id": id })))
}

async fn delete_user_group(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let name: Option<String> = sqlx::query_scalar("DELETE FROM user_groups WHERE id = $1 RETURNING name")
        .bind(id).fetch_optional(&st.db).await?;
    audit::log(&st.db, Some(user.id), None, "user_group_deleted", json!({ "name": name })).await;
    Ok(ok())
}

#[derive(Deserialize)]
struct Members {
    user_ids: Vec<Uuid>,
}

async fn set_group_members(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<Members>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let mut tx = st.db.begin().await?;
    sqlx::query("DELETE FROM user_group_members WHERE group_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for uid in &req.user_ids {
        sqlx::query("INSERT INTO user_group_members (user_id, group_id) VALUES ($1, $2)")
            .bind(uid)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let members: Vec<String> = sqlx::query_scalar("SELECT username FROM users WHERE id = ANY($1) ORDER BY username")
        .bind(&req.user_ids).fetch_all(&st.db).await?;
    audit::log(&st.db, Some(user.id), None, "user_group_members_set",
        json!({ "group": name_of(&st.db, "user_groups", id).await, "members": members })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Gerätegruppen
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
struct DeviceGroupRow {
    id: Uuid,
    name: String,
    description: String,
    device_count: i64,
}

async fn list_device_groups(State(st): State<AppState>, _user: CurrentUser) -> ApiResult<Json<Vec<DeviceGroupRow>>> {
    let rows = sqlx::query_as::<_, DeviceGroupRow>(
        "SELECT g.id, g.name, g.description, COUNT(d.id) AS device_count
         FROM device_groups g LEFT JOIN devices d ON d.device_group_id = g.id
         GROUP BY g.id ORDER BY g.name",
    )
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}

async fn create_device_group(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<NameOnly>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let name = validate_name(&req.name)?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO device_groups (name, description) VALUES ($1, $2) RETURNING id",
    )
    .bind(&name)
    .bind(req.description.unwrap_or_default().trim())
    .fetch_one(&st.db)
    .await?;
    audit::log(&st.db, Some(user.id), None, "device_group_created", json!({ "name": name })).await;
    Ok(Json(json!({ "id": id })))
}

async fn delete_device_group(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let name: Option<String> = sqlx::query_scalar("DELETE FROM device_groups WHERE id = $1 RETURNING name")
        .bind(id).fetch_optional(&st.db).await?;
    audit::log(&st.db, Some(user.id), None, "device_group_deleted", json!({ "name": name })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Rechte
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, sqlx::FromRow)]
struct Permission {
    user_group_id: Uuid,
    device_group_id: Uuid,
    can_view: bool,
    can_control: bool,
    can_terminal: bool,
    can_files: bool,
}

async fn list_permissions(State(st): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<Permission>>> {
    user.require_admin()?;
    let rows = sqlx::query_as::<_, Permission>("SELECT * FROM group_permissions")
        .fetch_all(&st.db)
        .await?;
    Ok(Json(rows))
}

async fn upsert_permission(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(p): Json<Permission>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    sqlx::query(
        "INSERT INTO group_permissions
           (user_group_id, device_group_id, can_view, can_control, can_terminal, can_files)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (user_group_id, device_group_id) DO UPDATE SET
           can_view = EXCLUDED.can_view, can_control = EXCLUDED.can_control,
           can_terminal = EXCLUDED.can_terminal, can_files = EXCLUDED.can_files",
    )
    .bind(p.user_group_id)
    .bind(p.device_group_id)
    // Wer steuern, Terminal oder Dateien darf, muss das Gerät auch sehen.
    .bind(p.can_view || p.can_control || p.can_terminal || p.can_files)
    .bind(p.can_control)
    .bind(p.can_terminal)
    .bind(p.can_files)
    .execute(&st.db)
    .await?;
    let rights: Vec<&str> = [
        (p.can_view || p.can_control || p.can_terminal || p.can_files, "sehen"),
        (p.can_control, "steuern"), (p.can_terminal, "Terminal"), (p.can_files, "Dateien"),
    ].into_iter().filter(|(on, _)| *on).map(|(_, n)| n).collect();
    audit::log(&st.db, Some(user.id), None, "permission_set", json!({
        "user_group": name_of(&st.db, "user_groups", p.user_group_id).await,
        "device_group": name_of(&st.db, "device_groups", p.device_group_id).await,
        "rights": rights,
    })).await;
    Ok(ok())
}

async fn delete_permission(
    State(st): State<AppState>,
    user: CurrentUser,
    Path((ug, dg)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    sqlx::query("DELETE FROM group_permissions WHERE user_group_id = $1 AND device_group_id = $2")
        .bind(ug)
        .bind(dg)
        .execute(&st.db)
        .await?;
    audit::log(&st.db, Some(user.id), None, "permission_removed", json!({
        "user_group": name_of(&st.db, "user_groups", ug).await,
        "device_group": name_of(&st.db, "device_groups", dg).await,
    })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Registrierungs-Tokens
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
struct TokenRow {
    id: Uuid,
    label: String,
    device_group_id: Option<Uuid>,
    group_name: Option<String>,
    client_kind: String,
    expires_at: Option<DateTime<Utc>>,
    max_uses: Option<i32>,
    uses: i32,
    created_at: DateTime<Utc>,
}

async fn list_tokens(State(st): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<TokenRow>>> {
    user.require_admin()?;
    let rows = sqlx::query_as::<_, TokenRow>(
        "SELECT t.id, t.label, t.device_group_id, g.name AS group_name, t.client_kind,
                t.expires_at, t.max_uses, t.uses, t.created_at
         FROM enrollment_tokens t LEFT JOIN device_groups g ON g.id = t.device_group_id
         ORDER BY t.created_at DESC",
    )
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct CreateToken {
    label: Option<String>,
    device_group_id: Option<Uuid>,
    client_kind: String,
    expires_in_hours: Option<i32>,
    max_uses: Option<i32>,
}

async fn create_token(
    State(st): State<AppState>,
    user: CurrentUser,
    Json(req): Json<CreateToken>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if lifeline_protocol::ClientKind::parse(&req.client_kind).is_none() {
        return Err(AppError::bad_request("Typ muss 'host' oder 'full' sein"));
    }
    let token = format!("ll_{}", auth::random_token(24));
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO enrollment_tokens
           (token_hash, label, device_group_id, client_kind, expires_at, max_uses, created_by)
         VALUES ($1, $2, $3, $4,
                 CASE WHEN $5::int IS NULL THEN NULL ELSE now() + make_interval(hours => $5::int) END,
                 $6, $7)
         RETURNING id",
    )
    .bind(auth::sha256_hex(&token))
    .bind(req.label.unwrap_or_default().trim())
    .bind(req.device_group_id)
    .bind(&req.client_kind)
    .bind(req.expires_in_hours.filter(|h| *h > 0))
    .bind(req.max_uses.filter(|m| *m > 0))
    .bind(user.id)
    .fetch_one(&st.db)
    .await?;
    let group = match req.device_group_id {
        Some(g) => Some(name_of(&st.db, "device_groups", g).await),
        None => None,
    };
    audit::log(&st.db, Some(user.id), None, "enrollment_token_created", json!({
        "label": name_of(&st.db, "enrollment_tokens", id).await,
        "client_kind": req.client_kind, "device_group": group,
    })).await;
    // Der Klartext-Token wird nur dieses eine Mal angezeigt.
    Ok(Json(json!({ "id": id, "token": token, "server_url": st.config.public_url })))
}

async fn delete_token(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let label: Option<String> = sqlx::query_scalar("DELETE FROM enrollment_tokens WHERE id = $1 RETURNING label")
        .bind(id).fetch_optional(&st.db).await?;
    audit::log(&st.db, Some(user.id), None, "enrollment_token_deleted", json!({ "label": label })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Geräte
// ---------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
struct DeviceRow {
    id: Uuid,
    device_id: i32,
    client_kind: String,
    build_kind: Option<String>,
    device_group_id: Option<Uuid>,
    group_name: Option<String>,
    name: Option<String>,
    hostname: String,
    os: String,
    os_version: String,
    arch: String,
    agent_version: String,
    lan_enabled: bool,
    lan_port: Option<i32>,
    lan_addresses: Vec<String>,
    last_ip: Option<String>,
    last_seen: Option<DateTime<Utc>>,
    online: bool,
    created_at: DateTime<Utc>,
    can_control: bool,
    can_terminal: bool,
    can_files: bool,
}

/// Geräte, die der Benutzer sehen darf, inklusive seiner Rechte darauf.
async fn list_devices(State(st): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<DeviceRow>>> {
    let rows = sqlx::query_as::<_, DeviceRow>(
        "WITH perms AS (
            SELECT gp.device_group_id,
                   bool_or(gp.can_view) AS can_view, bool_or(gp.can_control) AS can_control,
                   bool_or(gp.can_terminal) AS can_terminal, bool_or(gp.can_files) AS can_files
            FROM group_permissions gp
            JOIN user_group_members m ON m.group_id = gp.user_group_id
            WHERE m.user_id = $1
            GROUP BY gp.device_group_id
         )
         SELECT d.id, d.device_id, d.client_kind, d.build_kind, d.device_group_id, g.name AS group_name,
                d.name, d.hostname, d.os, d.os_version, d.arch, d.agent_version,
                d.lan_enabled, d.lan_port, d.lan_addresses, d.last_ip, d.last_seen, d.online, d.created_at,
                ($2 OR COALESCE(p.can_control, FALSE))  AS can_control,
                ($2 OR COALESCE(p.can_terminal, FALSE)) AS can_terminal,
                ($2 OR COALESCE(p.can_files, FALSE))    AS can_files
         FROM devices d
         LEFT JOIN device_groups g ON g.id = d.device_group_id
         LEFT JOIN perms p ON p.device_group_id = d.device_group_id
         WHERE $2 OR COALESCE(p.can_view, FALSE)
         ORDER BY d.online DESC, COALESCE(d.name, d.hostname)",
    )
    .bind(user.id)
    .bind(user.is_admin())
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct UpdateDevice {
    name: Option<String>,
    device_group_id: Option<Uuid>,
    /// true = Gerät aus jeder Gruppe nehmen
    clear_group: Option<bool>,
    client_kind: Option<String>,
}

async fn update_device(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateDevice>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if let Some(k) = &req.client_kind {
        if lifeline_protocol::ClientKind::parse(k).is_none() {
            return Err(AppError::bad_request("Typ muss 'host' oder 'full' sein"));
        }
    }
    let clear = req.clear_group.unwrap_or(false);
    let res = sqlx::query(
        "UPDATE devices SET
            name = CASE WHEN $2::text IS NULL THEN name ELSE NULLIF($2, '') END,
            device_group_id = CASE WHEN $4 THEN NULL ELSE COALESCE($3, device_group_id) END,
            client_kind = COALESCE($5, client_kind)
         WHERE id = $1",
    )
    .bind(id)
    .bind(req.name.as_deref().map(str::trim))
    .bind(req.device_group_id)
    .bind(clear)
    .bind(&req.client_kind)
    .execute(&st.db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found());
    }
    let (device_name, group_name): (String, Option<String>) = sqlx::query_as(
        "SELECT COALESCE(d.name, d.hostname), g.name FROM devices d
         LEFT JOIN device_groups g ON g.id = d.device_group_id WHERE d.id = $1")
        .bind(id).fetch_one(&st.db).await?;
    audit::log(&st.db, Some(user.id), Some(id), "device_updated", json!({
        "device": device_name, "device_group": group_name, "client_kind": req.client_kind,
    })).await;
    Ok(ok())
}

async fn delete_device(
    State(st): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let row: Option<(i32, String)> = sqlx::query_as(
        "DELETE FROM devices WHERE id = $1 RETURNING device_id, COALESCE(name, hostname)")
        .bind(id)
        .fetch_optional(&st.db)
        .await?;
    let (device_id, device_name) = row.ok_or_else(AppError::not_found)?;
    st.hub.revoke(device_id);
    audit::log(&st.db, Some(user.id), None, "device_deleted",
        json!({ "device_id": device_id, "device": device_name })).await;
    Ok(ok())
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
struct AuditRow {
    id: i64,
    at: DateTime<Utc>,
    username: Option<String>,
    device_number: Option<i32>,
    action: String,
    detail: Value,
}

async fn list_audit(
    State(st): State<AppState>,
    user: CurrentUser,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditRow>>> {
    user.require_admin()?;
    let rows = sqlx::query_as::<_, AuditRow>(
        "SELECT a.id, a.at, u.username, d.device_id AS device_number, a.action, a.detail
         FROM audit_log a
         LEFT JOIN users u ON u.id = a.user_id
         LEFT JOIN devices d ON d.id = a.device_id
         ORDER BY a.at DESC LIMIT $1",
    )
    .bind(q.limit.unwrap_or(200).clamp(1, 1000))
    .fetch_all(&st.db)
    .await?;
    Ok(Json(rows))
}
