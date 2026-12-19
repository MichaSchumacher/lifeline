//! Verbindung zum lokalen Lifeline-Dienst.

use lifeline_protocol::local::{Request, Response, Status};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

#[cfg(unix)]
pub(crate) fn socket_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("LIFELINE_SOCKET") {
        return p.into();
    }
    let dir = if cfg!(target_os = "macos") {
        "/Library/Application Support/Lifeline"
    } else {
        "/var/lib/lifeline"
    };
    std::path::Path::new(dir).join(lifeline_protocol::local::SOCKET_NAME)
}

async fn exchange<S>(stream: S, req: &Request) -> Result<Response, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    write.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(read).lines();
    let resp = lines
        .next_line()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Der Lifeline-Dienst hat nicht geantwortet")?;
    serde_json::from_str(&resp).map_err(|e| e.to_string())
}

/// Rohantwort des Dienstes (für Sitzungsbefehle)
pub async fn call(req: Request) -> Result<lifeline_protocol::local::Response, String> {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(socket_path())
        .await
        .map_err(|_| "service_unavailable".to_string())?;
    #[cfg(windows)]
    let stream = open_pipe().await.map_err(|_| "service_unavailable".to_string())?;
    let resp = exchange(stream, &req).await?;
    if resp.ok {
        Ok(resp)
    } else {
        Err(resp.error.unwrap_or_else(|| "Fehler".into()))
    }
}

pub async fn request(req: Request) -> Result<Status, String> {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(socket_path())
        .await
        .map_err(|_| "service_unavailable".to_string())?;
    #[cfg(windows)]
    let stream = open_pipe().await.map_err(|_| "service_unavailable".to_string())?;

    let resp = exchange(stream, &req).await?;
    match (resp.ok, resp.status, resp.error) {
        (true, Some(st), _) => Ok(st),
        (_, _, Some(err)) => Err(err),
        _ => Err("Unerwartete Antwort vom Dienst".into()),
    }
}

/// Windows: Pipe öffnen. Ist gerade keine freie Pipe-Instanz da (mehrere
/// gleichzeitige Anfragen), kurz warten statt „Dienst offline“ zu melden.
#[cfg(windows)]
pub(crate) async fn open_pipe() -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(lifeline_protocol::local::PIPE_NAME) {
            Ok(c) => return Ok(c),
            Err(e)
                if matches!(e.raw_os_error(), Some(ERROR_PIPE_BUSY) | Some(ERROR_FILE_NOT_FOUND))
                    && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e),
        }
    }
}
