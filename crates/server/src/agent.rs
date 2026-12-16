//! Agent-Registrierung und dauerhafte Agent-Verbindungen (Hub).

use std::{
    net::SocketAddr,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, State,
    },
    http::{HeaderMap, StatusCode},
    response::Response,
    Json,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use dashmap::DashMap;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use lifeline_protocol::{
    auth_payload, AccountInfo, AgentMessage, ClientKind, DeviceId, DeviceInfo, EnrollRequest,
    EnrollResponse, AddressEntry, AddressOp, RemoteDevice, Rights, ServerMessage, SessionEventKind, SessionKind,
    PROTOCOL_VERSION,
};
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    audit, auth,
    error::{ApiResult, AppError},
    state::AppState,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const PING_INTERVAL: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Hub: welche Agents sind gerade verbunden
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Hub {
    conns: DashMap<i32, (u64, mpsc::UnboundedSender<ServerMessage>)>,
    next_conn: AtomicU64,
}

impl Hub {
    /// Registriert eine Verbindung. Eine ältere Verbindung desselben Geräts
    /// wird dadurch beendet (ihr Sender wird verworfen).
    fn register(&self, device_id: i32) -> (u64, mpsc::UnboundedReceiver<ServerMessage>) {
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        self.conns.insert(device_id, (conn, tx));
        (conn, rx)
    }

    /// Entfernt nur, wenn es noch dieselbe Verbindung ist.
    fn unregister(&self, device_id: i32, conn: u64) -> bool {
        self.conns
            .remove_if(&device_id, |_, (c, _)| *c == conn)
            .is_some()
    }

    pub fn send(&self, device_id: i32, msg: ServerMessage) -> bool {
        self.conns
            .get(&device_id)
            .map(|e| e.1.send(msg).is_ok())
            .unwrap_or(false)
    }

    pub fn revoke(&self, device_id: i32) {
        if let Some((_, (_, tx))) = self.conns.remove(&device_id) {
            let _ = tx.send(ServerMessage::Revoked);
        }
    }
}

// ---------------------------------------------------------------------------
// Registrierung
// ---------------------------------------------------------------------------

fn decode_public_key(b64: &str) -> ApiResult<[u8; 32]> {
    let bytes = B64
        .decode(b64.trim())
        .map_err(|_| AppError::bad_request("Public Key ist kein gültiges Base64"))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AppError::bad_request("Public Key muss 32 Bytes lang sein"))?;
    VerifyingKey::from_bytes(&arr).map_err(|_| AppError::bad_request("Ungültiger Public Key"))?;
    Ok(arr)
}

pub async fn enroll(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<EnrollRequest>,
) -> ApiResult<Json<EnrollResponse>> {
    let ip = st.client_ip(&headers, addr);
    let key_limit = format!("enroll:{ip}");
    if st.login_limiter.is_locked(&key_limit) {
        return Err(AppError::new(StatusCode::TOO_MANY_REQUESTS, "Zu viele Fehlversuche"));
    }

    let public_key = decode_public_key(&req.public_key)?;
    let mut tx = st.db.begin().await?;

    let token: Option<(Uuid, Option<Uuid>, String, bool)> = sqlx::query_as(
        "SELECT id, device_group_id, client_kind,
                (expires_at IS NULL OR expires_at > now())
                AND (max_uses IS NULL OR uses < max_uses) AS usable
         FROM enrollment_tokens WHERE token_hash = $1 FOR UPDATE",
    )
    .bind(auth::sha256_hex(req.token.trim()))
    .fetch_optional(&mut *tx)
    .await?;

    let Some((token_id, group_id, kind, _usable)) = token.filter(|t| t.3) else {
        st.login_limiter.fail(&key_limit);
        return Err(AppError::unauthorized("Registrierungs-Token ungültig oder abgelaufen"));
    };
    let client_kind = ClientKind::parse(&kind).unwrap_or(ClientKind::Host);

    // Gleicher Schlüssel schon registriert? Dann dieselbe ID zurückgeben.
    let existing: Option<i32> =
        sqlx::query_scalar("SELECT device_id FROM devices WHERE public_key = $1")
            .bind(&public_key[..])
            .fetch_optional(&mut *tx)
            .await?;

    let (device_uuid, device_number) = match existing {
        Some(n) => {
            let id: Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE device_id = $1")
                .bind(n)
                .fetch_one(&mut *tx)
                .await?;
            (id, n)
        }
        None => {
            let mut created = None;
            for _ in 0..20 {
                let candidate: i32 = rand::thread_rng()
                    .gen_range(DeviceId::MIN..=DeviceId::MAX) as i32;
                let row: Option<Uuid> = sqlx::query_scalar(
                    "INSERT INTO devices (device_id, public_key, client_kind, device_group_id, last_ip)
                     VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (device_id) DO NOTHING RETURNING id",
                )
                .bind(candidate)
                .bind(&public_key[..])
                .bind(client_kind.as_str())
                .bind(group_id)
                .bind(&ip)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(id) = row {
                    created = Some((id, candidate));
                    break;
                }
            }
            created.ok_or_else(|| anyhow::anyhow!("Keine freie Geräte-ID gefunden"))?
        }
    };

    update_info(&mut *tx, device_uuid, &req.info).await?;

    sqlx::query("UPDATE enrollment_tokens SET uses = uses + 1 WHERE id = $1")
        .bind(token_id)
        .execute(&mut *tx)
        .await?;

    let group_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM device_groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(&mut *tx)
            .await?;

    tx.commit().await?;
    st.login_limiter.reset(&key_limit);

    let token_label: String = sqlx::query_scalar("SELECT label FROM enrollment_tokens WHERE id = $1")
        .bind(token_id).fetch_optional(&st.db).await.ok().flatten().unwrap_or_default();
    audit::log(&st.db, None, Some(device_uuid), "device_enrolled", json!({
        "hostname": req.info.hostname, "client_kind": client_kind, "ip": ip,
        "token_label": token_label, "device_group": group_name,
    })).await;

    Ok(Json(EnrollResponse {
        device_id: DeviceId(device_number as u32),
        client_kind,
        device_group: group_name,
    }))
}

async fn update_info<'e, E>(db: E, id: Uuid, info: &DeviceInfo) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query(
        "UPDATE devices SET hostname = $2, os = $3, os_version = $4, kernel_version = $5,
                arch = $6, agent_version = $7, build_kind = $8,
                lan_enabled = $9, lan_port = $10, lan_addresses = $11, capabilities = $12
         WHERE id = $1",
    )
    .bind(id)
    .bind(&info.hostname)
    .bind(&info.os)
    .bind(&info.os_version)
    .bind(&info.kernel_version)
    .bind(&info.arch)
    .bind(&info.agent_version)
    .bind(info.build_kind.map(|k| k.as_str()))
    .bind(info.lan.enabled)
    .bind(info.lan.enabled.then_some(info.lan.port as i32))
    .bind(&info.lan.addresses)
    .bind(&info.capabilities)
    .execute(db)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = st.client_ip(&headers, addr);
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = handle_socket(st, socket, ip.clone()).await {
            tracing::debug!("Agent-Verbindung von {ip} beendet: {e:#}");
        }
    })
}

fn encode(msg: &ServerMessage) -> Message {
    Message::Text(serde_json::to_string(msg).unwrap_or_default().into())
}

fn random_nonce() -> String {
    auth::random_token(24)
}

async fn handle_socket(st: AppState, socket: WebSocket, ip: String) -> anyhow::Result<()> {
    let (mut sink, mut stream) = socket.split();

    // 1. Challenge senden, signierte Antwort abwarten
    let nonce = random_nonce();
    sink.send(encode(&ServerMessage::Challenge { nonce: nonce.clone() }))
        .await?;

    let auth_msg = tokio::time::timeout(AUTH_TIMEOUT, async {
        while let Some(msg) = stream.next().await {
            if let Message::Text(t) = msg? {
                return Ok::<_, anyhow::Error>(serde_json::from_str::<AgentMessage>(t.as_str())?);
            }
        }
        anyhow::bail!("Verbindung vor Anmeldung geschlossen")
    })
    .await??;

    let AgentMessage::Auth { device_id, signature, protocol_version } = auth_msg else {
        anyhow::bail!("Erste Nachricht war keine Anmeldung");
    };

    if protocol_version != PROTOCOL_VERSION {
        sink.send(encode(&ServerMessage::AuthFailed {
            reason: format!("Protokollversion {protocol_version} nicht unterstützt"),
        }))
        .await?;
        anyhow::bail!("Falsche Protokollversion");
    }

    let device = verify_device(&st.db, device_id, &nonce, &signature).await;
    let (device_uuid, client_kind) = match device {
        Ok(d) => d,
        Err(reason) => {
            st.login_limiter.fail(&format!("agent:{ip}"));
            sink.send(encode(&ServerMessage::AuthFailed { reason: reason.clone() }))
                .await?;
            anyhow::bail!("Anmeldung von Gerät {device_id} fehlgeschlagen: {reason}");
        }
    };

    let number = device_id.0 as i32;
    let (conn, mut rx) = st.hub.register(number);

    sqlx::query("UPDATE devices SET online = TRUE, last_seen = now(), last_ip = $2 WHERE id = $1")
        .bind(device_uuid)
        .bind(&ip)
        .execute(&st.db)
        .await?;

    sink.send(encode(&ServerMessage::AuthOk { device_id, client_kind }))
        .await?;
    sink.send(encode(&ServerMessage::RequestInfo)).await?;
    let account = account_for_device(&st.db, device_uuid).await.map(|(_, a)| a);
    sink.send(encode(&ServerMessage::AccountState { account })).await?;
    tracing::info!("Gerät {device_id} verbunden ({ip})");

    // 2. Hauptschleife
    let result: anyhow::Result<()> = async {
        let mut ping = tokio::time::interval(PING_INTERVAL);
        let mut last_rx = Instant::now();
        loop {
            tokio::select! {
                incoming = stream.next() => {
                    let Some(msg) = incoming else { break };
                    last_rx = Instant::now();
                    match msg? {
                        Message::Text(t) => {
                            match serde_json::from_str::<AgentMessage>(t.as_str()) {
                                Ok(AgentMessage::Info { info }) => {
                                    update_info(&st.db, device_uuid, &info).await?;
                                }
                                Ok(AgentMessage::Heartbeat { .. }) | Ok(AgentMessage::Pong { .. }) => {
                                    sqlx::query("UPDATE devices SET last_seen = now() WHERE id = $1")
                                        .bind(device_uuid)
                                        .execute(&st.db)
                                        .await?;
                                }
                                Ok(AgentMessage::Auth { .. }) => {}
                                Ok(AgentMessage::SessionRequest { request_id, target, kind, requester_name }) => {
                                    let reply = broker_session(
                                        &st, device_uuid, device_id, client_kind,
                                        &request_id, target, kind, &requester_name,
                                    ).await;
                                    sink.send(encode(&reply)).await?;
                                }
                                Ok(AgentMessage::UserLogin { request_id, username, password, totp }) => {
                                    let (reply, account) = client_login(&st, device_uuid, &ip, &username, &password, totp.as_deref()).await;
                                    sink.send(encode(&ServerMessage::LoginResult {
                                        request_id, ok: account.is_some(), error: reply, account: account.clone(),
                                    })).await?;
                                    if account.is_some() {
                                        sink.send(encode(&ServerMessage::AccountState { account })).await?;
                                    }
                                }
                                Ok(AgentMessage::UserLogout) => {
                                    if let Some((uid, _)) = account_for_device(&st.db, device_uuid).await {
                                        audit::log(&st.db, Some(uid), Some(device_uuid), "client_logout", json!({})).await;
                                    }
                                    sqlx::query("DELETE FROM client_logins WHERE device_uuid = $1")
                                        .bind(device_uuid).execute(&st.db).await?;
                                    sink.send(encode(&ServerMessage::AccountState { account: None })).await?;
                                }
                                Ok(AgentMessage::ListDevices { request_id }) => {
                                    let devices = devices_for(&st, device_uuid).await.unwrap_or_default();
                                    sink.send(encode(&ServerMessage::DeviceList { request_id, devices })).await?;
                                }
                                Ok(AgentMessage::AddressBook { request_id, op }) => {
                                    let reply = match address_book(&st, device_uuid, op).await {
                                        Ok(entries) => ServerMessage::AddressBook { request_id, entries, error: None },
                                        Err(e) => ServerMessage::AddressBook { request_id, entries: Vec::new(), error: Some(e) },
                                    };
                                    sink.send(encode(&reply)).await?;
                                }
                                Ok(AgentMessage::SessionEvent { session_id, event, method, peer_name }) => {
                                    let action = match event {
                                        SessionEventKind::Started => "session_started",
                                        SessionEventKind::Rejected => "session_rejected",
                                        SessionEventKind::Ended => "session_ended",
                                    };
                                    audit::log(&st.db, None, Some(device_uuid), action, json!({
                                        "session": &session_id[..session_id.len().min(8)],
                                        "supporter": peer_name, "method": method,
                                    })).await;
                                }
                                Err(e) => tracing::warn!("Ungültige Nachricht von {device_id}: {e}"),
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                outgoing = rx.recv() => {
                    match outgoing {
                        Some(msg) => {
                            let revoked = matches!(msg, ServerMessage::Revoked);
                            sink.send(encode(&msg)).await?;
                            if revoked { break; }
                        }
                        // Neue Verbindung desselben Geräts hat übernommen
                        None => break,
                    }
                }
                _ = ping.tick() => {
                    if last_rx.elapsed() > IDLE_TIMEOUT {
                        anyhow::bail!("Zeitüberschreitung");
                    }
                    sink.send(Message::Ping(Default::default())).await?;
                }
            }
        }
        Ok(())
    }
    .await;

    if st.hub.unregister(number, conn) {
        sqlx::query("UPDATE devices SET online = FALSE, last_seen = now() WHERE id = $1")
            .bind(device_uuid)
            .execute(&st.db)
            .await?;
        tracing::info!("Gerät {device_id} getrennt");
    }
    let _ = sink.close().await;
    result
}

async fn verify_device(
    db: &PgPool,
    device_id: DeviceId,
    nonce: &str,
    signature_b64: &str,
) -> Result<(Uuid, ClientKind), String> {
    let row: Option<(Uuid, Vec<u8>, String)> = sqlx::query_as(
        "SELECT id, public_key, client_kind FROM devices WHERE device_id = $1",
    )
    .bind(device_id.0 as i32)
    .fetch_optional(db)
    .await
    .map_err(|_| "Interner Fehler".to_string())?;

    let Some((id, key, kind)) = row else {
        return Err("Gerät unbekannt – bitte neu registrieren".into());
    };
    let key: [u8; 32] = key.try_into().map_err(|_| "Schlüssel defekt".to_string())?;
    let vk = VerifyingKey::from_bytes(&key).map_err(|_| "Schlüssel defekt".to_string())?;
    let sig_bytes = B64.decode(signature_b64).map_err(|_| "Signatur ungültig".to_string())?;
    let sig = Signature::from_slice(&sig_bytes).map_err(|_| "Signatur ungültig".to_string())?;
    vk.verify(&auth_payload(nonce, device_id), &sig)
        .map_err(|_| "Signatur ungültig".to_string())?;
    Ok((id, ClientKind::parse(&kind).unwrap_or(ClientKind::Host)))
}

// ---------------------------------------------------------------------------
// Sitzungsvermittlung
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn broker_session(
    st: &AppState,
    requester_uuid: Uuid,
    requester_id: DeviceId,
    requester_kind: ClientKind,
    request_id: &str,
    target: DeviceId,
    kind: SessionKind,
    requester_name: &str,
) -> ServerMessage {
    let fail = |reason: &str| ServerMessage::SessionFailed {
        request_id: request_id.to_string(),
        reason: reason.to_string(),
    };
    if requester_kind != ClientKind::Full {
        return fail("Nur Full-Clients können Support geben");
    }
    let Some((user_id, account)) = account_for_device(&st.db, requester_uuid).await else {
        return fail("Bitte zuerst im Lifeline-Client mit deinem Konto anmelden");
    };
    if target == requester_id {
        return fail("Das ist die eigene ID");
    }
    let row: Option<(Vec<u8>, String, Option<String>, Vec<String>, String, Option<Uuid>)> = match sqlx::query_as(
        "SELECT public_key, hostname, name, capabilities, agent_version, device_group_id FROM devices WHERE device_id = $1",
    )
    .bind(target.0 as i32)
    .fetch_optional(&st.db)
    .await
    {
        Ok(r) => r,
        Err(_) => return fail("Interner Fehler"),
    };
    let Some((target_key, hostname, alias, caps, version, target_group)) = row else {
        return fail("Unbekannte ID");
    };
    if !caps.iter().any(|c| c == lifeline_protocol::CAP_SESSIONS) {
        return fail(&format!(
            "Auf dem Zielgerät läuft eine ältere Lifeline-Version ({version}) ohne Sitzungen – bitte dort Lifeline aktualisieren"
        ));
    }
    let requester_key: Vec<u8> =
        match sqlx::query_scalar("SELECT public_key FROM devices WHERE id = $1")
            .bind(requester_uuid)
            .fetch_one(&st.db)
            .await
        {
            Ok(k) => k,
            Err(_) => return fail("Interner Fehler"),
        };

    // Rechte: Direktzugriff nach Gruppenrechten; mit Passwort/Zustimmung des Hosts
    // volle Rechte (außer Rolle „Nur ansehen“).
    let group_rights = rights_for(&st.db, user_id, &account.role, target_group).await;
    let rights = match kind {
        SessionKind::Account => {
            if !group_rights.control {
                return fail("Dein Konto darf dieses Gerät nicht direkt steuern – bitte Passwort oder Anfrage verwenden");
            }
            group_rights
        }
        _ if account.role == "viewer" => Rights::view_only(),
        _ => Rights::all(),
    };

    let session_id = auth::random_token(16);
    let viewer_token = auth::random_token(24);
    let host_token = auth::random_token(24);
    st.relay.create(&session_id, &viewer_token, &host_token);

    let _ = requester_name; // Name kommt jetzt verlässlich aus dem Konto
    let name = if account.display_name.trim().is_empty() { account.username.as_str() } else { account.display_name.trim() };
    let offered = st.hub.send(
        target.0 as i32,
        ServerMessage::SessionOffer {
            session_id: session_id.clone(),
            relay_token: host_token,
            kind,
            peer_id: requester_id,
            peer_name: name.chars().take(80).collect(),
            peer_public_key: B64.encode(&requester_key),
            account: Some(account.clone()),
            rights,
        },
    );
    if !offered {
        return fail("Gerät ist nicht online");
    }

    let display = alias.unwrap_or(hostname);
    audit::log(&st.db, Some(user_id), Some(requester_uuid), "session_requested", json!({
        "target": display, "target_id": target.0, "kind": kind, "supporter": name,
    })).await;

    ServerMessage::SessionReady {
        request_id: request_id.to_string(),
        session_id,
        relay_token: viewer_token,
        peer_name: display,
        peer_public_key: B64.encode(&target_key),
    }
}

// ---------------------------------------------------------------------------
// Konto-Anmeldung im Full-Client
// ---------------------------------------------------------------------------

const CLIENT_LOGIN_DAYS: i32 = 7;

async fn account_for_device(db: &PgPool, device_uuid: Uuid) -> Option<(Uuid, AccountInfo)> {
    let row: Option<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT u.id, u.username, u.display_name, u.role
         FROM client_logins l JOIN users u ON u.id = l.user_id
         WHERE l.device_uuid = $1 AND l.expires_at > now() AND NOT u.disabled",
    )
    .bind(device_uuid)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    row.map(|(id, username, display_name, role)| (id, AccountInfo { username, display_name, role }))
}

async fn client_login(
    st: &AppState,
    device_uuid: Uuid,
    ip: &str,
    username: &str,
    password: &str,
    totp: Option<&str>,
) -> (Option<String>, Option<AccountInfo>) {
    let username = username.trim().to_lowercase();
    let key = format!("client:{username}");
    if st.login_limiter.is_locked(&key) {
        return (Some("Zu viele Fehlversuche – bitte später erneut versuchen".into()), None);
    }
    let row: Option<(Uuid, String, String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, password_hash, display_name, role, totp_secret, disabled FROM users WHERE username = $1",
    )
    .bind(&username)
    .fetch_optional(&st.db)
    .await
    .ok()
    .flatten();
    let Some((user_id, hash, display_name, role, totp_secret, disabled)) = row else {
        let _ = auth::hash_password(password);
        st.login_limiter.fail(&key);
        return (Some("Benutzername oder Passwort falsch".into()), None);
    };
    if disabled || !auth::verify_password(password, &hash) {
        st.login_limiter.fail(&key);
        audit::log(&st.db, Some(user_id), Some(device_uuid), "client_login_failed", json!({ "ip": ip })).await;
        return (Some("Benutzername oder Passwort falsch".into()), None);
    }
    if let Some(secret) = totp_secret {
        match totp.filter(|c| !c.trim().is_empty()) {
            None => return (Some("totp_required".into()), None),
            Some(code) if !auth::totp_valid(&secret, code) => {
                st.login_limiter.fail(&key);
                return (Some("2FA-Code falsch".into()), None);
            }
            Some(_) => {}
        }
    }
    st.login_limiter.reset(&key);
    let saved = sqlx::query(
        "INSERT INTO client_logins (device_uuid, user_id, expires_at)
         VALUES ($1, $2, now() + make_interval(days => $3))
         ON CONFLICT (device_uuid) DO UPDATE SET user_id = EXCLUDED.user_id,
             created_at = now(), expires_at = EXCLUDED.expires_at",
    )
    .bind(device_uuid)
    .bind(user_id)
    .bind(CLIENT_LOGIN_DAYS)
    .execute(&st.db)
    .await;
    if saved.is_err() {
        return (Some("Interner Fehler".into()), None);
    }
    audit::log(&st.db, Some(user_id), Some(device_uuid), "client_login", json!({ "ip": ip })).await;
    (None, Some(AccountInfo { username, display_name, role }))
}

async fn rights_for(db: &PgPool, user_id: Uuid, role: &str, device_group: Option<Uuid>) -> Rights {
    if role == "admin" {
        return Rights::all();
    }
    let Some(group) = device_group else { return Rights::default() };
    let row: Option<(Option<bool>, Option<bool>, Option<bool>, Option<bool>)> = sqlx::query_as(
        "SELECT bool_or(gp.can_view), bool_or(gp.can_control), bool_or(gp.can_terminal), bool_or(gp.can_files)
         FROM group_permissions gp JOIN user_group_members m ON m.group_id = gp.user_group_id
         WHERE m.user_id = $1 AND gp.device_group_id = $2",
    )
    .bind(user_id)
    .bind(group)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    let Some((v, c, t, f)) = row else { return Rights::default() };
    let viewer = role == "viewer";
    Rights {
        view: v.unwrap_or(false),
        control: c.unwrap_or(false) && !viewer,
        terminal: t.unwrap_or(false) && !viewer,
        files: f.unwrap_or(false) && !viewer,
    }
}

async fn devices_for(st: &AppState, requester_uuid: Uuid) -> anyhow::Result<Vec<RemoteDevice>> {
    let Some((user_id, account)) = account_for_device(&st.db, requester_uuid).await else {
        return Ok(Vec::new());
    };
    let is_admin = account.role == "admin";
    let rows: Vec<(i32, Option<String>, String, Option<String>, bool, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT d.device_id, d.name, d.hostname, g.name, d.online, d.os, d.client_kind, d.device_group_id
         FROM devices d LEFT JOIN device_groups g ON g.id = d.device_group_id
         WHERE d.id <> $1 AND ($2 OR d.device_group_id IN (
            SELECT gp.device_group_id FROM group_permissions gp
            JOIN user_group_members m ON m.group_id = gp.user_group_id
            WHERE m.user_id = $3 AND gp.can_view))
         ORDER BY d.online DESC, COALESCE(d.name, d.hostname)",
    )
    .bind(requester_uuid)
    .bind(is_admin)
    .bind(user_id)
    .fetch_all(&st.db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (num, name, hostname, group, online, os, kind, group_id) in rows {
        out.push(RemoteDevice {
            device_id: DeviceId(num as u32),
            name: name.unwrap_or(hostname),
            group,
            online,
            os,
            client_kind: ClientKind::parse(&kind).unwrap_or(ClientKind::Host),
            rights: rights_for(&st.db, user_id, &account.role, group_id).await,
        });
    }
    Ok(out)
}

/// Adressbuch des am Gerät angemeldeten Kontos ändern und vollständig zurückgeben
async fn address_book(st: &AppState, requester_uuid: Uuid, op: AddressOp) -> Result<Vec<AddressEntry>, String> {
    let Some((user_id, account)) = account_for_device(&st.db, requester_uuid).await else {
        return Err("Bitte zuerst mit deinem Konto anmelden".into());
    };
    let internal = |_| "Interner Fehler".to_string();
    match op {
        AddressOp::List => {}
        AddressOp::Save { device_id, label, note, favorite } => {
            let label: String = label.trim().chars().take(80).collect();
            let note: String = note.trim().chars().take(500).collect();
            sqlx::query(
                "INSERT INTO address_book (user_id, device_id, label, note, favorite) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (user_id, device_id) DO UPDATE
                 SET label = EXCLUDED.label, note = EXCLUDED.note, favorite = EXCLUDED.favorite",
            )
            .bind(user_id).bind(device_id.0 as i32).bind(label).bind(note).bind(favorite)
            .execute(&st.db).await.map_err(internal)?;
        }
        AddressOp::Delete { device_id } => {
            sqlx::query("DELETE FROM address_book WHERE user_id = $1 AND device_id = $2")
                .bind(user_id).bind(device_id.0 as i32)
                .execute(&st.db).await.map_err(internal)?;
        }
        AddressOp::Touch { device_id } => {
            sqlx::query("UPDATE address_book SET last_used_at = now() WHERE user_id = $1 AND device_id = $2")
                .bind(user_id).bind(device_id.0 as i32)
                .execute(&st.db).await.map_err(internal)?;
        }
    }
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i32, String, String, bool, Option<i64>, Option<String>, Option<String>, Option<bool>, Option<String>, Option<Uuid>)> =
        sqlx::query_as(
            "SELECT a.device_id, a.label, a.note, a.favorite,
                    EXTRACT(EPOCH FROM a.last_used_at)::BIGINT,
                    COALESCE(d.name, d.hostname), d.os, d.online, d.client_kind, d.device_group_id
             FROM address_book a LEFT JOIN devices d ON d.device_id = a.device_id
             WHERE a.user_id = $1
             ORDER BY a.favorite DESC, lower(COALESCE(NULLIF(a.label, ''), d.name, d.hostname, '')), a.device_id",
        )
        .bind(user_id)
        .fetch_all(&st.db)
        .await
        .map_err(internal)?;
    let mut out = Vec::with_capacity(rows.len());
    for (num, label, note, favorite, last_used, name, os, online, kind, group) in rows {
        let rights = if kind.is_some() {
            rights_for(&st.db, user_id, &account.role, group).await
        } else {
            Rights::default()
        };
        out.push(AddressEntry {
            device_id: DeviceId(num as u32),
            label,
            note,
            favorite,
            device_name: name,
            online: online.unwrap_or(false),
            os,
            rights,
            last_used,
        });
    }
    Ok(out)
}
