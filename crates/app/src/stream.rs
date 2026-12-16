//! Datenstrom zum lokalen Dienst (Bildschirm-Helfer und Bildschirmfenster).
//! Nach der Zeile `{"cmd":"stream",…}` gilt: 4-Byte-Längenpräfix + Paket.

use lifeline_protocol::local::{Request, Response, StreamKind, STREAM_MAX};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

pub async fn open(kind: StreamKind) -> Result<(Reader, Writer), String> {
    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(crate::local::socket_path())
        .await
        .map_err(|_| "service_unavailable".to_string())?;
    #[cfg(windows)]
    let stream = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(lifeline_protocol::local::PIPE_NAME)
        .map_err(|_| "service_unavailable".to_string())?;

    let (read, mut write) = tokio::io::split(stream);
    let mut line = serde_json::to_string(&Request::Stream { kind }).map_err(|e| e.to_string())?;
    line.push('\n');
    write.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;

    // Antwortzeile byteweise lesen, damit danach nichts im Puffer hängen bleibt
    let mut reader = BufReader::new(read);
    let mut resp = String::new();
    reader.read_line(&mut resp).await.map_err(|e| e.to_string())?;
    let resp: Response = serde_json::from_str(resp.trim()).map_err(|e| e.to_string())?;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "Fehler".into()));
    }
    Ok((Box::new(reader), Box::new(write)))
}

pub async fn read_packet(r: &mut Reader) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.ok()?;
    let len = u32::from_be_bytes(len) as usize;
    if len > STREAM_MAX {
        return None;
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

pub async fn write_packet(w: &mut Writer, data: &[u8]) -> std::io::Result<()> {
    w.write_all(&(data.len() as u32).to_be_bytes()).await?;
    w.write_all(data).await?;
    w.flush().await
}
