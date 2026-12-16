#!/bin/bash
# Lifeline – nur den lokalen Testserver aktualisieren und neu starten
# (Doppelklick im Finder). Datenbank bleibt erhalten, neue Tabellen werden
# beim Start automatisch angelegt. Installierte Clients verbinden sich danach
# von selbst wieder.

cd "$(dirname "$0")/.." || exit 1
mkdir -p .localtest
exec > >(tee .localtest/server-update.log) 2>&1

fail() { echo; echo "FEHLER: $*"; echo; read -r -p "Enter zum Schließen …"; exit 1; }

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
BASE=http://localhost:8080
LANIP=$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null)
PUBLIC="http://${LANIP:-localhost}:8080"
ADMIN_PW=admin-test-123

echo "== Lifeline-Testserver aktualisieren – $(date) =="

command -v cargo >/dev/null || fail "Rust (cargo) fehlt – bitte einmal scripts/test-local.command ausführen"
command -v docker >/dev/null || fail "Docker ist nicht installiert"
if ! docker info >/dev/null 2>&1; then
  echo "Docker läuft nicht – starte Docker ..."
  open -a Docker 2>/dev/null || open -a OrbStack 2>/dev/null
  for _ in $(seq 1 90); do docker info >/dev/null 2>&1 && break; sleep 2; done
fi
docker info >/dev/null 2>&1 || fail "Docker startet nicht"

echo "== Datenbank =="
docker compose -f deploy/docker-compose.dev.yml up -d --wait || fail "Datenbank startet nicht"

echo "== Server bauen =="
cargo build -p lifeline-server || fail "Build fehlgeschlagen"

echo "== Alte Testprozesse beenden =="
for p in server agent host app; do
  [ -f ".localtest/$p.pid" ] && kill "$(cat ".localtest/$p.pid")" 2>/dev/null && echo "  $p beendet"
  rm -f ".localtest/$p.pid"
done
sleep 1

echo "== Server starten =="
LL_DATABASE_URL=postgres://lifeline:dev@localhost:55432/lifeline \
LL_ADMIN_PASSWORD=$ADMIN_PW LL_PUBLIC_URL=$PUBLIC RUST_LOG=info,sqlx=warn \
  nohup target/debug/lifeline-server > .localtest/server.log 2>&1 &
echo $! > .localtest/server.pid

for _ in $(seq 1 30); do curl -sf $BASE/api/health >/dev/null && break; sleep 1; done
curl -sf $BASE/api/health >/dev/null || fail "Server antwortet nicht – siehe .localtest/server.log"

echo
echo "Fertig. Der Server läuft unter:"
echo "  $PUBLIC   (für andere Geräte im LAN)"
echo "  Verwaltung: $BASE  (Benutzer admin, Passwort $ADMIN_PW)"
echo
echo "Installierte Lifeline-Clients verbinden sich in wenigen Sekunden wieder."
open "$BASE" 2>/dev/null
read -r -p "Enter zum Schließen (der Server läuft weiter) …"
