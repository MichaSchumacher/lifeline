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

## Stand (Phase 3)

- [x] Sitzungen: Verbinden per ID + Passwort, Anfrage mit Zulassen/Ablehnen (30 s), Chat
- [x] Ende-zu-Ende-verschlüsselt (X25519 + Ed25519-Handshake, ChaCha20-Poly1305); Server reicht nur durch
- [x] Über den Server (Relay, nur Port 443 via NPM) oder direkt im LAN
- [x] Konto-Anmeldung im Full-Client (Passwort + 2FA), Geräteliste nach Rechten,
      verifizierter Name am Host, Direktzugriff bei Steuern-Recht, Rechte gehen mit in die Sitzung
- [x] Badge am Host (immer im Vordergrund, Konto, Timer, Trennen, einklappbar), mehrere Supporter gleichzeitig
- [x] Tabs für mehrere Sitzungen, × beendet Sitzung und Tab
- [x] Rotierendes Passwort wird nach jeder erfolgreichen Sitzung erneuert (Passwort, Anfrage oder Konto), Sperre nach 5 Fehlversuchen
- [x] Installer mit eingebautem Dienst (Windows-Setup, macOS-.pkg, Linux-.deb)

## Stand (Phase 4 – in Arbeit)

- [x] Adressbuch und Favoriten pro Konto (auf dem Server, auf allen Geräten gleich):
      Bezeichnung, Notiz, ★, „zuletzt verbunden“, Schnellverbinden
- [x] Bildschirmfenster mit Reitern je Sitzung, × beendet Sitzung und Reiter
- [x] Bildübertragung (JPEG, passt sich Fenstergröße und Leitung an, Qualität wählbar)
- [x] Mehrere Monitore: umschalten oder jeden Bildschirm in einem eigenen Fenster
- [x] Maus & Tastatur, Sondertasten-Leiste (⌘, ⌥, ⌃, Win, Copilot, Strg, Alt, AltGr, Umschalt,
      Esc, Tab, Entf, Start, Task-Manager, Sperren); am Mac ⌘ wahlweise als Strg
- [x] Rechte: Konten mit „Nur ansehen“ sehen den Bildschirm, steuern aber nicht
- [x] Screenshots in voller Auflösung, Speicherort wählbar
- [x] Berechtigungen am Mac (Bildschirmaufnahme, Bedienungshilfen) mit Hinweisen in der App
- [x] Einstellungen hinter dem Zahnrad, inkl. Serverwechsel (mit Admin-Abfrage, neue ID)
- [x] Nach der Konto-Anmeldung „Angemeldet als: …“ mit Abmelden-Knopf; Auge an allen Passwortfeldern
- [x] Geteilte Zwischenablage (Text, beide Richtungen, nur mit Steuern-Recht)
- [x] Rechner nach der letzten Fernwartung sperren (abschaltbar in den Einstellungen)
- [x] Windows: UAC-Abfragen, Anmelde-/Sperrbildschirm und Admin-Fenster sicht- und steuerbar
      (Bildschirm-Helfer läuft als SYSTEM), Strg+Alt+Entf über die Tastenleiste
- [x] Tastatur: Kombinationen nach Layout des Supporters (QWERTZ), Tottasten (^ ´ `), Ziffernblock
- [x] Systemaudio des Geräts mithören (Windows; macOS ab 14.6 mit Berechtigung „Systemaudioaufnahme“),
      im Bildschirmfenster stummschaltbar
- [ ] Dateiübertragung; Systemaudio unter Linux
- [ ] macOS: Eingaben in Passwortdialoge des Systems; Linux: Wayland

Bild und Eingaben laufen am unterstützten Gerät über einen Bildschirm-Helfer: unter Windows
startet der Dienst ihn als SYSTEM in der aktiven Sitzung (auch ohne angemeldeten Benutzer),
unter macOS/Linux ist es die **Lifeline-App** in der Benutzersitzung (startet mit der Anmeldung).

## Geplant (Phase 5)

- Drucker- und Laufwerksweiterleitung (beide Richtungen, frei wählbar)

## Plattformen & Installation

**Gebaut wird ausschließlich auf GitHub** (`.github/workflows/build.yml`). Jeder Push nach `main`
erzeugt eine neue Version `0.1.<Build-Nr.>` und ein **GitHub-Release „Latest“** mit allen Installern.
Der Hintergrunddienst ist in den Installern eingebaut und wird automatisch eingerichtet,
aktualisiert und beim Deinstallieren entfernt.

| System | Installer (mit Dienst) | Dienst-Typ | Nur Kommandozeile |
|---|---|---|---|
| macOS (Apple Silicon) | `Lifeline_*_macos-arm64.pkg` | LaunchDaemon | `lifeline-macos-arm64` |
| Windows x64 | `Lifeline_*_x64-setup.exe` | Windows-Dienst „Lifeline Agent“ | `lifeline-windows-x64.exe` |
| Linux x64 / arm64 | `Lifeline_*_amd64.deb` / `_arm64.deb` | systemd `lifeline.service` | `lifeline-linux-x64` / `-arm64` |
| Server | Docker-Image `ghcr.io/michaschumacher/lifeline-server` | | |

Nach der Installation: Lifeline-App öffnen → **Mit Server verbinden** → Server-Adresse und
Registrierungs-Token eintragen. Full-Clients melden sich danach mit ihrem Lifeline-Konto an.

- Der Agent steckt als `lifeline-agent` in der App (macOS: `Lifeline.app/Contents/MacOS/`,
  Windows: Programmordner, Linux: `/usr/bin/`). Im Terminal steht er als `lifeline` bereit (macOS/Linux).
- macOS: Die Pakete sind noch nicht von Apple signiert → `.pkg` per Rechtsklick → *Öffnen*.
- **Mac-Builds** laufen auf einem eigenen Mac als GitHub-Runner (Label `lifeline-mac`, einrichten mit
  `scripts/setup-mac-runner.command`). Ist er aus, wartet der Mac-Build, bis er wieder online ist –
  oder manuell unter *Actions → Build → Run workflow → mac_runner: github* auf GitHubs Macs bauen.
- Größerer Versionssprung: `version` in `Cargo.toml` erhöhen (z. B. `0.2.0` → Releases `0.2.<n>`).
- Das Server-Image ist privat (wie das Repo). Auf dem Server einmalig `docker login ghcr.io -u MichaSchumacher`
  mit einem Token (Scope `read:packages`).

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

In der Web-UI unter **Registrierung** einen Token erzeugen (Typ Host oder Full). Dann am Gerät in der
Lifeline-App unter **Mit Server verbinden** eintragen – oder per Kommandozeile:

```bash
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
