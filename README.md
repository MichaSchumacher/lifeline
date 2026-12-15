# Lifeline – eigene Remote-Support-Lösung

> **Lifeline** – die Verbindung, über die Hilfe ankommt. Remote-Support aus eigener Hand.

Selbst betriebener Remote-Support für Windows, macOS und Linux. Er besteht aus einem
zentralen Server mit Benutzer- und Geräteverwaltung und einem Rust-Client in zwei Varianten:

| Variante | Kann ferngewartet werden | Kann Support geben |
|---|---|---|
| **Host** | ✔ | – |
| **Full** | ✔ | ✔ |

## Aufbau

```
crates/
  protocol/   gemeinsame Nachrichtentypen (Server ↔ Agent ↔ App ↔ Viewer)
  app/        Lifeline.app (Tauri): Fenster mit ID/Passwort + Menüleisten-Icon
  server/     axum + Postgres, REST-API, Agent-Hub, eingebettete Web-UI
  client/     Agent/Client, Binary „lifeline“, Features: host (Standard) | full
deploy/       docker-compose für Proxmox-LXC hinter Nginx Proxy Manager
```

## Verbindungsmodi

**WAN-Modus.** Alles läuft über den zentralen Server, der hinter dem Nginx Proxy Manager steht.
- Agents bauen nur *ausgehende* `wss://`-Verbindungen auf Port 443 auf. Beim Kunden muss nichts freigegeben werden.
- Rechte, Audit und Geräteliste kommen vom Server.
- Session-Daten (Bild, Eingabe, Dateien) suchen sich den besten Weg:
  1. direkt P2P, wenn möglich
  2. über TURN, wenn du TURN-Ports freigibst (optional)
  3. als **WSS-Relay über den NPM** (funktioniert immer, nur Port 443 nötig)

**LAN-Modus.** Direkte Verbindung im lokalen Netz, auch ganz ohne Server oder Internet.
- Ist am Gerät abschaltbar (`lifeline lan on|off`) und per Richtlinie sperrbar.
- Geräte finden sich per mDNS (`_lifeline._tcp`) oder über IP bzw. Hostname.
- Die Anmeldung erfolgt per Geräte-ID und Passwort (rotierend oder fest) bzw. per Vertrauens-Token. Das wird auf dem Host geprüft und funktioniert deshalb auch offline.
- Passwortloser Zugriff über Benutzerkonten braucht den Server.
- Audit-Einträge werden lokal gepuffert und später an den Server übertragen.

Auch im WAN-Modus bleibt der Datenverkehr im LAN, wenn beide Geräte im selben Netz sind (direkter ICE-Kandidat).

## Stand (Phase 1)

- [x] Workspace, Protokoll, 9-stellige Geräte-ID
- [x] Server: Login (Argon2id), 2FA (TOTP), Rollen Admin/Techniker/Nur ansehen, Schutz gegen Durchprobieren
- [x] Benutzergruppen, Gerätegruppen, Rechte-Matrix (sehen/steuern/Terminal/Dateien)
- [x] Registrierungs-Tokens (Typ Host/Full, Gruppe, Ablauf, max. Nutzungen)
- [x] Agent: Ed25519-Geräteschlüssel, Registrierung, WSS-Verbindung mit Challenge-Response, Heartbeat, Reconnect, Inventar inkl. LAN-Adressen
- [x] Web-UI: Geräte, Registrierung, Benutzer, Gruppen & Rechte, Audit, Konto/2FA
- [x] Docker Compose + Anleitung für NPM

## Stand (Phase 2a)

- [x] Agent als Hintergrunddienst: `lifeline service install|uninstall` (LaunchDaemon, systemd, Windows-Dienst)
- [x] Lokale Schnittstelle App ↔ Dienst (Unix-Socket bzw. Named Pipe)
- [x] Rotierendes Passwort (gut vorlesbar, „Neues Passwort“ per Klick) + festes Gerätepasswort (Argon2id)
- [x] Lifeline.app: ID und Passwort groß zum Durchgeben, Kopieren, Status, LAN, festes Passwort, Registrierung
- [x] Sensible Änderungen nur mit Admin-Abfrage (macOS-Passwortdialog, polkit, UAC)

## Stand (Phase 2b)

- [x] LAN-Listener (Port 21480) + Ankündigung per mDNS/Bonjour (`_lifeline._tcp`)
- [x] `lifeline discover` findet Lifeline-Geräte im LAN und prüft, ob sie antworten
- [x] Geräte ohne Server bekommen eine stabile lokale ID (aus dem Geräteschlüssel)
- [x] Autostart der App beim Login (Schalter in den Einstellungen)
- [x] `service install` macht `lifeline` im Terminal verfügbar
- [x] Aktivitäten-Log in verständlichen Sätzen, ohne IDs/Token-Daten, mit Filter

## Plattformen & Builds

**Gebaut wird ausschließlich auf GitHub** (`.github/workflows/build.yml`):

| | Agent/Dienst | App |
|---|---|---|
| macOS (Apple Silicon) | LaunchDaemon | `Lifeline.app` (zip) + DMG |
| Windows x64 | Windows-Dienst | NSIS-Installer + MSI |
| Linux x64 / arm64 | systemd | `.deb` (+ AppImage für x64) |
| Server | Docker-Image `ghcr.io/michaschumacher/lifeline-server` | |

- **Jeder Push nach `main`** = neue Version `0.1.<Build-Nr.>` → automatisch ein **GitHub-Release „Latest“**
  mit allen Installern (Repo → *Releases*) und das Server-Image `:latest` / `:<Version>`.
- Größerer Versionssprung: `version` in `Cargo.toml` erhöhen (z. B. `0.2.0` → Releases `0.2.<n>`)
  oder eigenen Tag pushen: `git tag v1.0.0 && git push --tags`.
- Das Server-Image ist privat (wie das Repo). Auf dem Server einmalig anmelden:
  `docker login ghcr.io -u MichaSchumacher` mit einem Token (Scope `read:packages`).

Installation auf den Geräten:

```bash
# macOS / Linux – Dienst
sudo ./lifeline-macos-arm64 service install       # bzw. lifeline-linux-x64
# Linux – App
sudo apt install ./Lifeline_*_amd64.deb
```
```powershell
# Windows (PowerShell als Administrator)
.\lifeline-windows-x64.exe service install
```

Hinweis macOS: Die App ist noch nicht von Apple signiert. Nach dem Download einmal
`xattr -dr com.apple.quarantine /Applications/Lifeline.app` ausführen (oder Rechtsklick → Öffnen).

## Server starten (Proxmox-LXC mit Docker)

```bash
cd deploy
cp .env.example .env     # Domain + Passwörter eintragen
docker compose pull && docker compose up -d
docker compose logs server   # zeigt ggf. das erzeugte Admin-Passwort
```

## Nginx Proxy Manager

Lege einen **Proxy Host** an:

| Feld | Wert |
|---|---|
| Domain Names | `remote.example.de` |
| Scheme / Forward Host / Port | `http` / IP des LXC / `8080` |
| **Websockets Support** | **AN** (zwingend, sonst verbinden sich keine Agents) |
| Block Common Exploits | an |
| SSL | Let's Encrypt, **Force SSL**, HTTP/2, HSTS |

Unter **Advanced → Custom Nginx Configuration**:

```nginx
proxy_read_timeout 3600s;
proxy_send_timeout 3600s;
proxy_buffering off;
client_max_body_size 0;
```

Damit bleiben Agent-Verbindungen und Session-Relay dauerhaft offen. Der Server liest die
echte Client-IP aus `X-Forwarded-For`, NPM setzt diesen Header automatisch.

Optional (später, für bessere Performance): Freigabe der TURN-Ports (UDP 3478 und ein
Relay-Portbereich) an der FritzBox bzw. UniFi direkt auf den LXC. Das kann der NPM nicht
übernehmen, ist aber dank WSS-Relay auch nicht zwingend nötig.

## Client registrieren

Agent aus dem neuesten Release laden (siehe oben). In der Web-UI unter **Registrierung** einen Token erzeugen. Dann auf dem Gerät:

```bash
sudo lifeline service install
sudo lifeline enroll --server https://remote.example.de --token ll_…
lifeline status
```

Zum Testen ohne Admin-Rechte kannst du einen eigenen Konfigurationsordner nutzen:
`--config-dir ./testagent` (oder `LIFELINE_CONFIG_DIR`).

## Lokal entwickeln (nur zum Testen, keine Release-Builds)

**Variante A – nur die Datenbank per Compose, Server mit `cargo run`** (schnellstes Arbeiten):

```bash
docker compose -f deploy/docker-compose.dev.yml up -d
LL_DATABASE_URL=postgres://lifeline:dev@localhost:55432/lifeline LL_ADMIN_PASSWORD=admin-test-123 \
  cargo run -p lifeline-server
# Web-UI: http://localhost:8080
cargo run -p lifeline-client -- --config-dir ./testagent enroll --server http://localhost:8080 --token ll_…
cargo run -p lifeline-client -- --config-dir ./testagent run
```

**Variante B – kompletter Server per Compose** (fertiges Image von GitHub, wie auf dem LXC):

```bash
cp deploy/.env.example deploy/.env    # LL_PUBLIC_URL=http://localhost:8080 und Passwörter setzen
docker compose -f deploy/docker-compose.yml pull
docker compose -f deploy/docker-compose.yml up -d
docker compose -f deploy/docker-compose.yml logs -f server
```

## Sicherheit (Grundprinzipien)

- **Geräte:** Jedes Gerät hat einen eigenen Ed25519-Schlüssel. Der private Schlüssel verlässt das Gerät nie. Bei jeder Verbindung beweist der Agent seine Identität per Challenge-Response.
- **Benutzer:** Passwörter werden mit Argon2id gespeichert. Sessions laufen über HttpOnly- und SameSite=Strict-Cookies, auf Wunsch mit TOTP-2FA.
- **Geräte-Passwörter (ab Phase 4):** Sie werden nur auf dem Host geprüft und laufen Ende-zu-Ende-verschlüsselt. Der Server sieht sie nie.
- **Audit:** Alles Relevante landet im Audit-Log.
