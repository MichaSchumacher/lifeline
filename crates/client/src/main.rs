//! Lifeline-Client (Host- bzw. Full-Variante): Hintergrunddienst + Kommandozeile.

mod config;
mod desktop;
mod ipc;
mod lan;
mod secrets;
mod service;
mod session;
mod state;
mod sysinfo_collect;
mod wan;
mod winsession;

use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use lifeline_protocol::{EnrollRequest, EnrollResponse};
use tracing_subscriber::EnvFilter;

use crate::{config::AgentConfig, secrets::Secrets, state::AgentState};

#[derive(Parser)]
#[command(name = "lifeline", version, about = "Lifeline Remote-Support-Agent")]
struct Cli {
    /// Konfigurationsordner (Standard: systemweiter Ordner)
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,

    /// Ergebnis („ok“ oder Fehlermeldung) zusätzlich in diese Datei schreiben
    /// (für Aufrufe mit Admin-Rechten aus der App, deren Ausgabe sonst verloren geht)
    #[arg(long, global = true, hide = true)]
    result_file: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Gerät am Server registrieren
    Enroll {
        /// Server-Adresse, z. B. https://remote.example.de
        #[arg(long)]
        server: String,
        /// Registrierungs-Token aus der Admin-Oberfläche
        #[arg(long)]
        token: String,
    },
    /// Agent im Vordergrund starten (als Dienst: `lifeline service install`)
    Run,
    /// ID, Passwort-Status, Server und Einstellungen anzeigen
    Status,
    /// LAN-Modus ein- oder ausschalten
    Lan {
        #[arg(value_parser = ["on", "off"])]
        state: String,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Rechner sperren, wenn die letzte Fernwartung endet
    LockAfter {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Geräte-Passwörter verwalten
    Password {
        #[command(subcommand)]
        action: PasswordCmd,
    },
    /// Mit einem anderen Gerät verbinden (Full-Client, über den laufenden Dienst)
    Connect {
        /// 9-stellige ID des Zielgeräts
        target: String,
        /// Passwort; ohne = Anfrage, die am Ziel bestätigt werden muss
        #[arg(long)]
        password: Option<String>,
        /// Diese Chatnachricht senden und danach beenden (zum Testen)
        #[arg(long)]
        message: Option<String>,
        /// Direkt über die Rechte des angemeldeten Kontos (ohne Passwort/Rückfrage)
        #[arg(long)]
        direct: bool,
    },
    /// Full-Client: mit Konto am Server anmelden
    Login {
        #[arg(long)]
        user: String,
        /// Ohne: Eingabe im Terminal
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        totp: Option<String>,
    },
    /// Full-Client: Konto abmelden
    Logout,
    /// Lifeline-Geräte im lokalen Netz suchen (mDNS/Bonjour)
    Discover {
        /// Suchdauer in Sekunden
        #[arg(long, default_value_t = 3)]
        seconds: u64,
    },
    /// Hintergrunddienst installieren oder entfernen
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
    /// Einstieg für den Windows-Dienst (intern)
    #[command(hide = true)]
    ServiceRun,
}

#[derive(Subcommand)]
enum PasswordCmd {
    /// Neues rotierendes Passwort erzeugen
    Rotate,
    /// Festes Gerätepasswort setzen (für unbeaufsichtigten Zugriff)
    Set {
        /// Passwort aus Datei lesen (wird danach gelöscht). Ohne: Eingabe im Terminal.
        #[arg(long)]
        from_file: Option<PathBuf>,
    },
    /// Festes Gerätepasswort entfernen
    Clear,
}

#[derive(Subcommand)]
enum ServiceCmd {
    Install {
        /// Diese Binary direkt als Dienst nutzen statt sie zu kopieren (für Installer)
        #[arg(long)]
        no_copy: bool,
    },
    Uninstall {
        /// Auch Konfiguration, Geräteschlüssel und Passwörter löschen
        #[arg(long)]
        purge: bool,
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    // TLS-Backend festlegen (ring), bevor irgendeine Verbindung aufgebaut wird.
    #[allow(deprecated)] // ring reicht hier; Post-Quantum-Kryptografie kommt mit aws-lc-rs später
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cli = Cli::parse();
    let dir = cli.config_dir.clone().unwrap_or_else(config::default_dir);
    // Absoluten Pfad verwenden, damit App und Dienst denselben Ordner meinen
    let _ = std::fs::create_dir_all(&dir);
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    // Windows liefert „\\?\C:\…“ – für Anzeige und Weitergabe die normale Form nutzen
    #[cfg(windows)]
    let dir = match dir.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => dir,
    };

    if let Command::ServiceRun = cli.command {
        #[cfg(windows)]
        return service::windows_entry::run();
        #[cfg(not(windows))]
        anyhow::bail!("service-run gibt es nur unter Windows");
    }

    let result_file = cli.result_file.clone();
    let rt = tokio::runtime::Runtime::new()?;
    let result = rt.block_on(async_main(cli.command, dir));
    if let Some(path) = result_file {
        let text = match &result {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("{e:#}"),
        };
        let _ = std::fs::write(path, text);
    }
    result
}

/// Startet Dienst-Funktionen: lokale Schnittstelle + WAN-Verbindung.
pub async fn run_agent(dir: PathBuf) -> anyhow::Result<()> {
    let state = AgentState::load(dir)?;
    let st = state.status();
    tracing::info!(
        "Lifeline {} ({}) – ID {}",
        st.version,
        st.build_kind.as_str(),
        st.device_id.map(|i| i.to_string()).unwrap_or_else(|| "nicht registriert".into())
    );
    tokio::select! {
        r = ipc::serve(state.clone()) => r.context("Lokale Schnittstelle beendet"),
        r = wan::run_forever(state.clone()) => r,
        r = lan::run(state.clone()) => r.context("LAN-Modus beendet"),
        r = winsession::run(state.clone()) => r,
    }
}

async fn async_main(command: Command, dir: PathBuf) -> anyhow::Result<()> {
    match command {
        Command::Enroll { server, token } => enroll(&dir, &server, &token).await,
        Command::Run => run_agent(dir).await,
        Command::Status => {
            let cfg = AgentConfig::load_or_create(&dir)?;
            let secrets = Secrets::load_or_create(&dir)?;
            println!("Variante:      {}", sysinfo_collect::build_kind().as_str());
            println!("Geräte-ID:     {}", cfg.device_id.map(|i| i.to_string()).unwrap_or_else(|| "noch nicht registriert".into()));
            println!("Typ:           {}", cfg.client_kind.map(|k| k.as_str()).unwrap_or("–"));
            println!("Server:        {}", cfg.server_url.as_deref().unwrap_or("–"));
            println!("Passwort:      {}", secrets.rotating);
            println!("Festes PW:     {}", if secrets.fixed_hash.is_some() { "gesetzt" } else { "–" });
            println!("LAN-Modus:     {}", if cfg.lan.enabled { format!("an, Port {}", cfg.lan.port) } else { "aus".into() });
            if cfg.lan.enabled {
                println!("LAN-Adressen:  {}", sysinfo_collect::lan_addresses().join(", "));
            }
            println!("Konfiguration: {}", dir.display());
            Ok(())
        }
        Command::Lan { state, port } => {
            let mut cfg = AgentConfig::load_or_create(&dir)?;
            cfg.lan.enabled = state == "on";
            if let Some(p) = port {
                cfg.lan.port = p;
            }
            cfg.save(&dir)?;
            println!("LAN-Modus {}.", if cfg.lan.enabled { "aktiviert" } else { "deaktiviert" });
            ipc::notify_reload(&dir).await;
            Ok(())
        }
        Command::LockAfter { state } => {
            let mut cfg = AgentConfig::load_or_create(&dir)?;
            cfg.lock_after_session = state == "on";
            cfg.save(&dir)?;
            println!("Sperren nach Sitzungsende {}.", if cfg.lock_after_session { "an" } else { "aus" });
            ipc::notify_reload(&dir).await;
            Ok(())
        }
        Command::Password { action } => password(&dir, action).await,
        Command::Connect { target, password, message, direct } => cli_connect(&dir, target, password, message, direct).await,
        Command::Login { user, password, totp } => {
            let password = match password {
                Some(p) => p,
                None => {
                    eprint!("Passwort: ");
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line.trim_end_matches(['\r', '\n']).to_string()
                }
            };
            let r = ipc::request(&dir, &lifeline_protocol::local::Request::Login { username: user, password, totp })
                .await
                .context("Lifeline-Dienst läuft nicht")?;
            if !r.ok {
                anyhow::bail!("{}", r.error.unwrap_or_default());
            }
            let a = r.status.and_then(|s| s.account).context("Keine Kontodaten")?;
            println!("Angemeldet als {} ({}, Rolle {})", a.display_name, a.username, a.role);
            Ok(())
        }
        Command::Logout => {
            ipc::request(&dir, &lifeline_protocol::local::Request::Logout).await.context("Lifeline-Dienst läuft nicht")?;
            println!("Abgemeldet.");
            Ok(())
        }
        Command::Discover { seconds } => {
            println!("Suche {seconds} s nach Lifeline-Geräten im LAN …");
            let found = lan::discover(seconds).await?;
            if found.is_empty() {
                println!("Keine Geräte gefunden. (LAN-Modus am Zielgerät an? Gleiches Netz/VLAN?)");
            }
            for f in found {
                let id = f.id.parse::<u32>().map(|n| lifeline_protocol::DeviceId(n).to_string()).unwrap_or(f.id.clone());
                let check = match &f.hello {
                    Some(h) if h.device_id.0.to_string() == f.id => "✓ erreichbar".to_string(),
                    Some(_) => "⚠ Antwort passt nicht zur Ankündigung".to_string(),
                    None => "✗ nicht erreichbar (Firewall?)".to_string(),
                };
                println!("  {id}  {:<24} {:<5} {}:{}  {check}", f.name, f.kind, f.addrs.join(", "), f.port);
            }
            Ok(())
        }
        Command::Service { action } => match action {
            ServiceCmd::Install { no_copy } => service::install(no_copy),
            ServiceCmd::Uninstall { purge } => service::uninstall(purge),
        },
        Command::ServiceRun => unreachable!(),
    }
}

async fn cli_connect(dir: &Path, target: String, password: Option<String>, mut message: Option<String>, direct: bool) -> anyhow::Result<()> {
    use lifeline_protocol::local::{Request, SessionState};
    let resp = ipc::request(dir, &Request::Connect { target, password, direct })
        .await
        .context("Lifeline-Dienst läuft nicht")?;
    if !resp.ok {
        anyhow::bail!("{}", resp.error.unwrap_or_default());
    }
    let id = resp.session.context("Keine Sitzung")?.id;
    let mut last = None;
    let mut since = 0;
    for _ in 0..120 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let r = ipc::request(dir, &Request::SessionPoll { session_id: id.clone(), since }).await?;
        let Some(s) = r.session else { anyhow::bail!("Sitzung verschwunden") };
        for c in r.chat {
            since = since.max(c.seq);
            println!("{} {}", if c.from_me { "Ich:" } else { "Gegenüber:" }, c.text);
        }
        if last != Some(s.state) {
            println!("Status: {:?}{}", s.state, s.reason.as_deref().map(|r| format!(" – {r}")).unwrap_or_default());
            last = Some(s.state);
        }
        match s.state {
            SessionState::Connected => {
                println!("Verbunden mit {} über {} ({})", s.peer_name, s.via.to_uppercase(), s.method.unwrap_or_default());
                if let Some(text) = message.take() {
                    ipc::request(dir, &Request::SessionSend { session_id: id.clone(), text }).await?;
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    ipc::request(dir, &Request::SessionClose { session_id: id.clone() }).await?;
                    println!("Nachricht gesendet, Sitzung beendet.");
                    return Ok(());
                }
            }
            SessionState::Closed => anyhow::bail!("Sitzung beendet: {}", s.reason.unwrap_or_default()),
            _ => {}
        }
    }
    Ok(())
}

async fn password(dir: &Path, action: PasswordCmd) -> anyhow::Result<()> {
    // Rotieren über den laufenden Dienst, sonst direkt in der Datei
    if let PasswordCmd::Rotate = action {
        if let Ok(resp) = ipc::request(dir, &lifeline_protocol::local::Request::RotatePassword).await {
            if let Some(st) = resp.status {
                println!("Neues Passwort: {}", st.password);
                return Ok(());
            }
        }
    }

    let mut secrets = Secrets::load_or_create(dir)?;
    match action {
        PasswordCmd::Rotate => {
            secrets.rotate();
            secrets.save(dir)?;
            println!("Neues Passwort: {}", secrets.rotating);
        }
        PasswordCmd::Set { from_file } => {
            let pw = match from_file {
                Some(path) => {
                    let pw = std::fs::read_to_string(&path)
                        .with_context(|| format!("{} nicht lesbar", path.display()))?;
                    let _ = std::fs::remove_file(&path);
                    pw.trim_end_matches(['\r', '\n']).to_string()
                }
                None => {
                    eprint!("Festes Passwort (min. {} Zeichen): ", secrets::FIXED_MIN_LEN);
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    line.trim_end_matches(['\r', '\n']).to_string()
                }
            };
            secrets.set_fixed(&pw)?;
            secrets.save(dir)?;
            println!("Festes Passwort gesetzt.");
            ipc::notify_reload(dir).await;
        }
        PasswordCmd::Clear => {
            secrets.clear_fixed();
            secrets.save(dir)?;
            println!("Festes Passwort entfernt.");
            ipc::notify_reload(dir).await;
        }
    }
    Ok(())
}

/// Registriert das Gerät am Server (ohne Ausgabe – auch vom Dienst genutzt).
pub async fn enroll_device(dir: &Path, server: &str, token: &str) -> anyhow::Result<EnrollResponse> {
    let server = server.trim().trim_end_matches('/').to_string();
    if !(server.starts_with("https://") || server.starts_with("http://")) {
        anyhow::bail!("Server-Adresse muss mit https:// (oder http:// im LAN) beginnen");
    }
    let host = server.split("://").nth(1).unwrap_or("");
    if host.starts_with("localhost") || host.starts_with("127.") {
        // Häufiger Fehler: localhost meint DIESES Gerät, nicht den Server
        let reachable = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3))
            .build()?
            .get(format!("{server}/api/health"))
            .send()
            .await
            .is_ok();
        if !reachable {
            anyhow::bail!("„{server}“ zeigt auf dieses Gerät selbst. Bitte die Adresse des Servers angeben (z. B. http://192.168.x.x:8080 oder https://remote.example.de)");
        }
    }

    let mut cfg = AgentConfig::load_or_create(dir)?;
    let req = EnrollRequest {
        token: token.trim().to_string(),
        public_key: cfg.public_key_b64()?,
        info: sysinfo_collect::collect(&cfg),
    };

    let res = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(8))
        .timeout(std::time::Duration::from_secs(20))
        .build()?
        .post(format!("{server}/api/agent/enroll"))
        .json(&req)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() || e.is_connect() {
                anyhow::anyhow!("Server {server} nicht erreichbar – Adresse, Netzwerk und Firewall prüfen")
            } else {
                anyhow::anyhow!("Server nicht erreichbar: {e}")
            }
        })?;

    if !res.status().is_success() {
        let status = res.status();
        let body: serde_json::Value = res.json().await.unwrap_or_default();
        anyhow::bail!(
            "Registrierung fehlgeschlagen ({status}): {}",
            body["error"].as_str().unwrap_or("unbekannter Fehler")
        );
    }

    let res: EnrollResponse = res.json().await.context("Antwort des Servers ungültig")?;
    cfg.server_url = Some(server);
    cfg.device_id = Some(res.device_id);
    cfg.client_kind = Some(res.client_kind);
    cfg.save(dir)?;
    Secrets::load_or_create(dir)?;
    Ok(res)
}

async fn enroll(dir: &Path, server: &str, token: &str) -> anyhow::Result<()> {
    if server.trim().starts_with("http://") {
        eprintln!("Warnung: unverschlüsselte Verbindung – nur zum Testen im LAN verwenden!");
    }
    let res = enroll_device(dir, server, token).await?;

    println!("Registriert!");
    println!("  Geräte-ID: {}", res.device_id);
    println!("  Typ:       {}", res.client_kind.as_str());
    if let Some(g) = res.device_group {
        println!("  Gruppe:    {g}");
    }
    if res.client_kind != sysinfo_collect::build_kind() {
        println!("  Hinweis: Diese Installation ist die {}-Variante; der Server erwartet {}.",
            sysinfo_collect::build_kind().as_str(), res.client_kind.as_str());
    }
    ipc::notify_reload(dir).await;
    Ok(())
}
