#!/bin/bash
# Baut die fertige Lifeline.app (+ DMG) und die Kommandozeile im Release-Modus.
cd "$(dirname "$0")/.." || exit 1
mkdir -p .localtest
exec > >(tee .localtest/build-app.log) 2>&1
echo "running" > .localtest/build-app.status
fail() { echo; echo "FEHLER: $*"; echo "failed: $*" > .localtest/build-app.status; exit 1; }
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

if ! cargo tauri --version >/dev/null 2>&1; then
  echo "== Tauri-CLI installieren (einmalig, dauert ein paar Minuten) =="
  cargo install tauri-cli --version "^2" --locked || fail "Tauri-CLI konnte nicht installiert werden"
fi

echo "== Kommandozeile/Dienst (Release) =="
cargo build --release -p lifeline-client || fail "Build der Kommandozeile fehlgeschlagen"

echo "== Lifeline.app (Release) =="
(cd crates/app && cargo tauri build) || fail "Build der App fehlgeschlagen"

mkdir -p dist
rm -rf dist/Lifeline.app
cp -R target/release/bundle/macos/Lifeline.app dist/ || fail "Lifeline.app nicht gefunden"
cp target/release/bundle/dmg/*.dmg dist/ 2>/dev/null
cp target/release/lifeline dist/lifeline
echo "ok" > .localtest/build-app.status
echo
echo "=============================================="
echo " Fertig! Ergebnis im Ordner dist/:"
ls -1 dist
echo
echo " Dienst installieren:  sudo dist/lifeline service install"
echo " App installieren:     Lifeline.app nach /Programme ziehen"
echo "=============================================="
open dist
