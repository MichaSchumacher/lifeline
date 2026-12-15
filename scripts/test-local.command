#!/bin/bash
# Lifeline – lokaler Komplett-Test (Doppelklick im Finder startet es im Terminal)
# Baut Server + Client, startet Datenbank (Docker Compose), Server und einen
# Test-Agent und richtet alles über die API ein.

cd "$(dirname "$0")/.." || exit 1
mkdir -p .localtest
exec > >(tee .localtest/run.log) 2>&1
echo "running" > .localtest/status

fail() { echo; echo "FEHLER: $*"; echo "failed: $*" > .localtest/status; exit 1; }

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
BASE=http://localhost:8080
# Adresse, unter der andere Geräte im LAN (z. B. ein Windows-PC) den Testserver erreichen
LANIP=$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null)
PUBLIC="http://${LANIP:-localhost}:8080"
ADMIN_PW=admin-test-123
JAR=.localtest/cookies

echo "== Lifeline lokaler Test – $(date) =="

# --- Rust -------------------------------------------------------------------
if ! command -v cargo >/dev/null; then
  echo "Rust ist nicht installiert – installiere rustup (offizielles Skript) ..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
    || fail "Rust-Installation fehlgeschlagen"
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi
cargo --version || fail "cargo nicht gefunden"

# --- Docker -----------------------------------------------------------------
command -v docker >/dev/null || fail "Docker ist nicht installiert (Docker Desktop oder OrbStack nötig)"
if ! docker info >/dev/null 2>&1; then
  echo "Docker läuft nicht – starte Docker ..."
  open -a Docker 2>/dev/null || open -a OrbStack 2>/dev/null
  for _ in $(seq 1 90); do docker info >/dev/null 2>&1 && break; sleep 2; done
fi
docker info >/dev/null 2>&1 || fail "Docker startet nicht"

# Alte Test-Datenbank vom früheren Arbeitsnamen aufräumen
docker compose -p fernwart-dev down >/dev/null 2>&1

echo "== Datenbank (docker compose) =="
docker compose -f deploy/docker-compose.dev.yml up -d --wait || fail "Datenbank startet nicht"

# --- Build ------------------------------------------------------------------
echo "== Build (beim ersten Mal einige Minuten) =="
cargo build -p lifeline-server -p lifeline-client 2>&1 | tee .localtest/build.log
[ "${PIPESTATUS[0]}" -eq 0 ] || fail "Build fehlgeschlagen – siehe .localtest/build.log"
# Agent als Sidecar in die App einbetten (wie im Installer)
TRIPLE=$(rustc -vV | sed -n 's/^host: //p')
mkdir -p crates/app/binaries
cp target/debug/lifeline "crates/app/binaries/lifeline-agent-$TRIPLE"
cargo build -p lifeline-app 2>&1 | tee -a .localtest/build.log
[ "${PIPESTATUS[0]}" -eq 0 ] || fail "Build der App fehlgeschlagen – siehe .localtest/build.log"

# --- Alte Testprozesse beenden ----------------------------------------------
[ -f .localtest/server.pid ] && kill "$(cat .localtest/server.pid)" 2>/dev/null
[ -f .localtest/agent.pid ] && kill "$(cat .localtest/agent.pid)" 2>/dev/null
[ -f .localtest/host.pid ] && kill "$(cat .localtest/host.pid)" 2>/dev/null
[ -f .localtest/app.pid ] && kill "$(cat .localtest/app.pid)" 2>/dev/null
sleep 1

# --- Server -----------------------------------------------------------------
echo "== Server starten =="
LL_DATABASE_URL=postgres://lifeline:dev@localhost:55432/lifeline \
LL_ADMIN_PASSWORD=$ADMIN_PW LL_PUBLIC_URL=$PUBLIC RUST_LOG=info,sqlx=warn \
  nohup target/debug/lifeline-server > .localtest/server.log 2>&1 &
echo $! > .localtest/server.pid

for _ in $(seq 1 30); do curl -sf $BASE/api/health >/dev/null && break; sleep 1; done
curl -sf $BASE/api/health >/dev/null || fail "Server antwortet nicht – siehe .localtest/server.log"
echo "Server läuft."

# --- Einrichtung über die API -----------------------------------------------
echo "== Anmelden und Test-Token erzeugen =="
json() { python3 -c "import sys,json; d=json.load(sys.stdin); print($1)"; }

curl -sf -c $JAR -H 'Content-Type: application/json' \
  -d "{\"username\":\"admin\",\"password\":\"$ADMIN_PW\"}" $BASE/api/auth/login >/dev/null \
  || fail "Login fehlgeschlagen"

curl -s -b $JAR -H 'Content-Type: application/json' -d '{"name":"Test","description":"Lokaler Test"}' \
  $BASE/api/device-groups >/dev/null
GID=$(curl -sf -b $JAR $BASE/api/device-groups | json "next((g['id'] for g in d if g['name']=='Test'), '')")
[ -n "$GID" ] || fail "Gerätegruppe nicht angelegt"

TOKEN=$(curl -sf -b $JAR -H 'Content-Type: application/json' \
  -d "{\"label\":\"Lokaler Test\",\"client_kind\":\"full\",\"device_group_id\":\"$GID\",\"expires_in_hours\":1,\"max_uses\":1}" \
  $BASE/api/enrollment-tokens | json "d['token']") || fail "Token konnte nicht erzeugt werden"
echo "Token erzeugt."

# --- Agent ------------------------------------------------------------------
echo "== Agent registrieren =="
rm -rf .localtest/agent
target/debug/lifeline --config-dir .localtest/agent enroll --server $BASE --token "$TOKEN" \
  || fail "Registrierung fehlgeschlagen"
target/debug/lifeline --config-dir .localtest/agent lan on >/dev/null

echo "== Agent starten =="
nohup target/debug/lifeline --config-dir .localtest/agent run > .localtest/agent.log 2>&1 &
echo $! > .localtest/agent.pid
sleep 4

echo "== Geräteliste vom Server =="
curl -sf -b $JAR $BASE/api/devices | python3 -c "
import sys, json
for d in json.load(sys.stdin):
    i = str(d['device_id']).zfill(9)
    print(f\"  {'ONLINE ' if d['online'] else 'offline'}  {i[:3]} {i[3:6]} {i[6:]}  {d['hostname']}  {d['os']} {d['os_version']}  Typ={d['client_kind']}  Gruppe={d['group_name']}  LAN={d['lan_addresses']}\")
"

ONLINE=$(curl -sf -b $JAR $BASE/api/devices | json "sum(1 for x in d if x['online'])")
[ "$ONLINE" -ge 1 ] || fail "Agent ist nicht online – siehe .localtest/agent.log"

echo "== Zweiter Test-Agent als Host (Ziel für Sitzungen) =="
TOKEN2=$(curl -sf -b $JAR -H 'Content-Type: application/json' \
  -d "{\"label\":\"Test-Host\",\"client_kind\":\"host\",\"device_group_id\":\"$GID\",\"expires_in_hours\":1,\"max_uses\":1}" \
  $BASE/api/enrollment-tokens | json "d['token']") || fail "Host-Token"
rm -rf .localtest/host
target/debug/lifeline --config-dir .localtest/host enroll --server $BASE --token "$TOKEN2" >/dev/null || fail "Host-Registrierung"
nohup target/debug/lifeline --config-dir .localtest/host run > .localtest/host.log 2>&1 &
echo $! > .localtest/host.pid
sleep 3
HOST_ID=$(target/debug/lifeline --config-dir .localtest/host status | awk -F': *' '/Geräte-ID/ {gsub(/ /,"",$2); print $2}')
HOST_PW=$(target/debug/lifeline --config-dir .localtest/host status | awk -F': *' '/^Passwort/ {print $2}')
echo "Host-ID: $HOST_ID"

echo "== Full-Client mit Konto anmelden =="
target/debug/lifeline --config-dir .localtest/agent login --user admin --password "$ADMIN_PW" \
  || fail "Konto-Anmeldung im Client fehlgeschlagen"

echo "== Sitzung testen: Full-Client → Host mit Passwort, Chat, Ende =="
target/debug/lifeline --config-dir .localtest/agent connect "$HOST_ID" --password "$HOST_PW" --message "Hallo vom Test" \
  || fail "Sitzung mit Passwort fehlgeschlagen – siehe .localtest/agent.log / host.log"
sleep 2
NEW_PW=$(target/debug/lifeline --config-dir .localtest/host status | awk -F': *' '/^Passwort/ {print $2}')
[ "$NEW_PW" != "$HOST_PW" ] && echo "✓ Passwort wurde nach der Sitzung rotiert" || fail "Passwort wurde nicht rotiert"

echo "== Falsches Passwort muss abgelehnt werden =="
if target/debug/lifeline --config-dir .localtest/agent connect "$HOST_ID" --password "falsch123" 2>&1 | tee .localtest/wrongpw.log | grep -q "Falsches Passwort"; then
  echo "✓ abgelehnt"
else
  fail "Falsches Passwort wurde nicht abgelehnt"
fi

echo "== Direkt verbinden über Konto-Rechte (Admin) =="
target/debug/lifeline --config-dir .localtest/agent connect "$HOST_ID" --direct --message "Direktzugriff-Test" \
  || fail "Direktzugriff über Konto fehlgeschlagen"

echo "== Lifeline-App starten =="
LIFELINE_SOCKET="$PWD/.localtest/agent/agent.sock" nohup target/debug/lifeline-app > .localtest/app.log 2>&1 &
echo $! > .localtest/app.pid
sleep 2
kill -0 "$(cat .localtest/app.pid)" 2>/dev/null || fail "App ist abgestürzt – siehe .localtest/app.log"
echo "Zum Ausprobieren in der App:  Partner-ID $HOST_ID  ·  Passwort: $(target/debug/lifeline --config-dir .localtest/host status | awk -F': *' '/^Passwort/ {print $2}')"
echo "„Anfrage senden“ an sich selbst geht nicht – dafür einen zweiten Rechner nehmen."
echo "App läuft (Menüleisten-Symbol oben rechts)."

echo "ok" > .localtest/status
echo
echo "=============================================="
echo " Test erfolgreich!"
echo " Web-UI:  $BASE   (admin / $ADMIN_PW)"
echo " Für andere Geräte im LAN: $PUBLIC"
echo " Server, Agent und App laufen weiter im Hintergrund."
echo " Beenden: scripts/stop-local.command"
echo "=============================================="
