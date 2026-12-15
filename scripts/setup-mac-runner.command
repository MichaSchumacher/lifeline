#!/bin/bash
# Richtet diesen Mac als GitHub-Actions-Runner für Lifeline ein.
# Danach laufen die Mac-Builds sofort auf diesem Rechner statt in der GitHub-Warteschlange.
set -e
REPO_URL="https://github.com/MichaSchumacher/lifeline"
DIR="$HOME/actions-runner-lifeline"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

echo "== Lifeline: Mac als GitHub-Runner einrichten =="
echo
if [ -f "$DIR/.runner" ]; then
  echo "Runner ist bereits eingerichtet ($DIR)."
  cd "$DIR" && ./svc.sh status || true
  exit 0
fi

command -v cargo >/dev/null || { echo "Rust fehlt – bitte zuerst scripts/test-local.command einmal ausführen."; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Xcode Command Line Tools fehlen → xcode-select --install"; exit 1; }

echo "1. Gleich öffnet sich GitHub (Seite „New self-hosted runner“)."
echo "2. Dort steht unter „Configure“ ein Befehl mit  --token XXXXXXXX"
echo "3. Nur dieses Token kopieren und hier einfügen."
echo
open "$REPO_URL/settings/actions/runners/new?arch=arm64&os=mac"
read -r -p "Registrierungs-Token: " TOKEN
[ -n "$TOKEN" ] || { echo "Kein Token eingegeben."; exit 1; }

VER=$(curl -fsSL https://api.github.com/repos/actions/runner/releases/latest | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p')
[ -n "$VER" ] || { echo "Runner-Version konnte nicht ermittelt werden."; exit 1; }
echo "== Runner $VER herunterladen =="
mkdir -p "$DIR" && cd "$DIR"
curl -fL -o runner.tgz "https://github.com/actions/runner/releases/download/v$VER/actions-runner-osx-arm64-$VER.tar.gz"
tar xzf runner.tgz && rm runner.tgz

NAME="$(scutil --get ComputerName 2>/dev/null | tr ' ' '-' || hostname -s)"
./config.sh --url "$REPO_URL" --token "$TOKEN" --name "$NAME" \
  --labels lifeline-mac --work _work --unattended --replace

echo "== Als Hintergrunddienst einrichten (startet mit der Anmeldung) =="
./svc.sh install
./svc.sh start
echo
echo "Fertig! Der Runner „$NAME“ ist bei GitHub angemeldet."
echo "Prüfen: $REPO_URL/settings/actions/runners"
echo "Entfernen später: cd $DIR && ./svc.sh uninstall && ./config.sh remove --token <neues Token>"
