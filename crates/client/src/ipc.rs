//! Lokale Schnittstelle zwischen Agent-App und Dienst.
//! macOS/Linux: Unix-Socket im Konfigurationsordner. Windows: Named Pipe.

use std::{path::Path, sync::Arc};

use lifeline_protocol::local::{Request, Response, StreamKind};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::state::AgentState;

fn ok_status(state: &AgentState) -> Response {
    Response { ok: true, error: None, status: Some(state.full_status()), session: None, chat: Vec::new(), devices: Vec::new(), address_book: None }
}

fn err(e: impl std::fmt::Display) -> Response {
    Response { ok: false, error: Some(e.to_string()), status: None, session: None, chat: Vec::new(), devices: Vec::new(), address_book: None }
}

async fn handle_request(state: &Arc<AgentState>, req: Request) -> Response {
    let simple = |r: anyhow::Result<()>| match r {
        Ok(()) => ok_status(state),
        Err(e) => {
            let mut resp = err(format!("{e:#}"));
            resp.status = Some(state.full_status());
            resp
        }
    };
    match req {
        Request::Status => ok_status(state),
        Request::RotatePassword => simple(state.rotate_password()),
        Request::Reload => simple(state.reload()),
        Request::SetSupportName { name } => simple(state.set_support_name(&name)),
        Request::Enroll { server, token } => {
            if state.config().device_id.is_some() {
                return err("Dieses Gerät ist bereits registriert. Neu registrieren nur mit Admin-Rechten: lifeline enroll --server … --token …");
            }
            match crate::enroll_device(&state.dir, &server, &token).await {
                Ok(res) => {
                    tracing::info!("Registriert als {}", res.device_id);
                    simple(state.reload())
                }
                Err(e) => err(format!("{e:#}")),
            }
        }
        Request::Connect { target, password, direct } => {
            match crate::session::connect(state.clone(), &target, password, direct) {
                Ok(info) => Response { session: Some(info), ..ok_status(state) },
                Err(e) => err(format!("{e:#}")),
            }
        }
        Request::Login { username, password, totp } => {
            let rid = format!("login-{}", rand::random::<u32>());
            let msg = lifeline_protocol::AgentMessage::UserLogin { request_id: rid.clone(), username, password, totp };
            match state.sessions.server_call(state, rid, msg, std::time::Duration::from_secs(15)).await {
                Ok(lifeline_protocol::ServerMessage::LoginResult { ok: true, account, .. }) => {
                    state.set_account(account);
                    ok_status(state)
                }
                Ok(lifeline_protocol::ServerMessage::LoginResult { error, .. }) => err(error.unwrap_or_else(|| "Anmeldung fehlgeschlagen".into())),
                Ok(_) => err("Unerwartete Antwort"),
                Err(e) if e.to_string() == "offline" => err("Keine Verbindung zum Server – das Gerät muss registriert und online sein"),
                Err(e) => err(format!("{e:#}")),
            }
        }
        Request::Logout => {
            state.wan_send(lifeline_protocol::AgentMessage::UserLogout);
            state.set_account(None);
            ok_status(state)
        }
        Request::ListDevices => {
            let rid = format!("list-{}", rand::random::<u32>());
            let msg = lifeline_protocol::AgentMessage::ListDevices { request_id: rid.clone() };
            match state.sessions.server_call(state, rid, msg, std::time::Duration::from_secs(10)).await {
                Ok(lifeline_protocol::ServerMessage::DeviceList { devices, .. }) => Response { devices, ..ok_status(state) },
                Ok(_) => err("Unerwartete Antwort"),
                Err(e) => err(format!("{e:#}")),
            }
        }
        Request::AddressBook { op } => {
            let rid = format!("book-{}", rand::random::<u32>());
            let msg = lifeline_protocol::AgentMessage::AddressBook { request_id: rid.clone(), op };
            match state.sessions.server_call(state, rid, msg, std::time::Duration::from_secs(10)).await {
                Ok(lifeline_protocol::ServerMessage::AddressBook { error: Some(e), .. }) => err(e),
                Ok(lifeline_protocol::ServerMessage::AddressBook { entries, .. }) => {
                    Response { address_book: Some(entries), ..ok_status(state) }
                }
                Ok(_) => err("Unerwartete Antwort"),
                Err(e) if e.to_string() == "offline" => err("Keine Verbindung zum Server"),
                Err(e) => err(format!("{e:#}")),
            }
        }
        Request::SessionPoll { session_id, since } => match state.sessions.poll(&session_id, since) {
            Some((info, chat)) => Response { ok: true, error: None, status: None, session: Some(info), chat, devices: Vec::new(), address_book: None },
            None => err("Sitzung unbekannt"),
        },
        Request::SessionSend { session_id, text } => simple(state.sessions.send_chat(&session_id, text)),
        Request::SessionClose { session_id } => {
            state.sessions.request_close(&session_id);
            ok_status(state)
        }
        Request::Stream { .. } => err("Datenstrom hier nicht möglich"),
        Request::Approve { session_id, accept } => {
            if state.sessions.answer(&session_id, accept) {
                ok_status(state)
            } else {
                err("Die Anfrage ist nicht mehr offen")
            }
        }
    }
}

async fn serve_conn<S>(state: Arc<AgentState>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(Request::Stream { kind }) => {
                // Verbindung wird zum Datenstrom
                let check = match &kind {
                    StreamKind::DesktopHelper { system } => match state.sessions.attach_helper(*system) {
                        Some(h) => Ok((None, Some(h))),
                        None => Err(anyhow::anyhow!("Bildschirm-Helfer läuft bereits als SYSTEM")),
                    },
                    StreamKind::View { session_id } => state.sessions.attach_view(session_id).map(|rx| (Some(rx), None)),
                };
                match check {
                    Ok((view_rx, helper)) => {
                        let mut out = serde_json::to_string(&ok_status(&state)).unwrap_or_default();
                        out.push('\n');
                        if write.write_all(out.as_bytes()).await.is_err() {
                            return;
                        }
                        let reader = lines.into_inner();
                        match kind {
                            StreamKind::DesktopHelper { .. } => {
                                if let Some((token, rx)) = helper {
                                    crate::desktop::serve_helper(state, token, rx, reader, write).await;
                                }
                            }
                            StreamKind::View { session_id } => {
                                if let Some(rx) = view_rx {
                                    crate::desktop::serve_view(state, session_id, rx, reader, write).await;
                                }
                            }
                        }
                        return;
                    }
                    Err(e) => err(format!("{e:#}")),
                }
            }
            Ok(req) => handle_request(&state, req).await,
            Err(e) => err(format!("Ungültige Anfrage: {e}")),
        };
        let mut out = serde_json::to_string(&resp).unwrap_or_default();
        out.push('\n');
        if write.write_all(out.as_bytes()).await.is_err() {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Unix
// ---------------------------------------------------------------------------

#[cfg(unix)]
pub fn socket_path(dir: &Path) -> std::path::PathBuf {
    dir.join(lifeline_protocol::local::SOCKET_NAME)
}

#[cfg(unix)]
pub async fn serve(state: Arc<AgentState>) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    let path = socket_path(&state.dir);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;

    if crate::state::is_privileged() {
        // Lesbar für angemeldete Benutzer (Gruppe staff bzw. users), nicht für Dienstkonten.
        let gid = admin_ui_group();
        // SAFETY: Pfad ist ein gültiger C-String, chown ändert nur die Gruppe.
        if let (Some(gid), Ok(c)) = (gid, std::ffi::CString::new(path.as_os_str().as_encoded_bytes())) {
            unsafe { libc::chown(c.as_ptr(), u32::MAX, gid) };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660))?;
        } else {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
        }
    } else {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    tracing::info!("Lokale Schnittstelle: {}", path.display());

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(serve_conn(state.clone(), stream));
            }
            Err(e) => {
                // z. B. zu viele offene Dateien – kurz warten, Dienst läuft weiter
                tracing::warn!("Lokale Verbindung nicht angenommen: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

#[cfg(unix)]
fn admin_ui_group() -> Option<libc::gid_t> {
    let name = if cfg!(target_os = "macos") { "staff" } else { "users" };
    let c = std::ffi::CString::new(name).ok()?;
    // SAFETY: getgrnam liefert einen Zeiger auf statischen Speicher oder NULL.
    let grp = unsafe { libc::getgrnam(c.as_ptr()) };
    if grp.is_null() {
        None
    } else {
        Some(unsafe { (*grp).gr_gid })
    }
}

/// Sendet eine Anfrage an einen laufenden Dienst (z. B. Reload nach CLI-Änderung).
#[cfg(unix)]
pub async fn request(dir: &Path, req: &Request) -> anyhow::Result<Response> {
    let stream = tokio::net::UnixStream::connect(socket_path(dir)).await?;
    exchange(stream, req).await
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub async fn serve(state: Arc<AgentState>) -> anyhow::Result<()> {
    use lifeline_protocol::local::PIPE_NAME;

    let sa = pipe_security()?;
    let mut server = create_pipe(&sa, true)?;
    tracing::info!("Lokale Schnittstelle: {PIPE_NAME}");
    loop {
        // Fehler einer einzelnen Verbindung dürfen nie die ganze Schnittstelle
        // (und damit den Dienst) beenden – nur diese Instanz ersetzen.
        let connected = server.connect().await;
        let next = loop {
            match create_pipe(&sa, false) {
                Ok(p) => break p,
                Err(e) => {
                    tracing::warn!("Neue Pipe-Instanz nicht anlegbar: {e} – neuer Versuch");
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }
        };
        let client = std::mem::replace(&mut server, next);
        match connected {
            Ok(()) => {
                tokio::spawn(serve_conn(state.clone(), client));
            }
            Err(e) => tracing::debug!("Verbindung an der Pipe abgebrochen: {e}"),
        }
    }
}

/// Zugriff: System und Administratoren voll, interaktiv angemeldete Benutzer
/// lesen/schreiben (damit die App den Dienst erreicht), sonst niemand.
#[cfg(windows)]
struct PipeSecurity(windows_sys::Win32::Security::SECURITY_ATTRIBUTES);

#[cfg(windows)]
unsafe impl Send for PipeSecurity {}
#[cfg(windows)]
unsafe impl Sync for PipeSecurity {}

#[cfg(windows)]
fn pipe_security() -> anyhow::Result<PipeSecurity> {
    use windows_sys::Win32::Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    };
    let sddl: Vec<u16> = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)\0".encode_utf16().collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: sddl ist nullterminiert; sd wird von Windows allokiert und bewusst
    // nie freigegeben (lebt so lange wie der Dienst).
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
    };
    if ok == 0 {
        anyhow::bail!("Sicherheitsbeschreibung für Named Pipe fehlgeschlagen");
    }
    Ok(PipeSecurity(SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    }))
}

#[cfg(windows)]
fn create_pipe(
    sa: &PipeSecurity,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut attrs = sa.0;
    // SAFETY: attrs zeigt auf gültige SECURITY_ATTRIBUTES für die Dauer des Aufrufs.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(
                lifeline_protocol::local::PIPE_NAME,
                &mut attrs as *mut _ as *mut std::ffi::c_void,
            )
    }
}

#[cfg(windows)]
pub async fn request(_dir: &Path, req: &Request) -> anyhow::Result<Response> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let client = loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(lifeline_protocol::local::PIPE_NAME) {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && std::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    exchange(client, req).await
}

async fn exchange<S>(stream: S, req: &Request) -> anyhow::Result<Response>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    write.write_all(line.as_bytes()).await?;
    let mut lines = BufReader::new(read).lines();
    let resp = lines
        .next_line()
        .await?
        .ok_or_else(|| anyhow::anyhow!("Dienst hat nicht geantwortet"))?;
    Ok(serde_json::from_str(&resp)?)
}

/// Informiert einen laufenden Dienst, dass sich die Konfiguration geändert hat.
pub async fn notify_reload(dir: &Path) {
    match request(dir, &Request::Reload).await {
        Ok(_) => println!("Laufender Dienst wurde informiert."),
        Err(_) => println!("(Kein laufender Dienst gefunden – Änderung gilt beim nächsten Start.)"),
    }
}
