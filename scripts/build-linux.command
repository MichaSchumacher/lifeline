#!/bin/bash
# Baut Lifeline für Linux per Docker (amd64 = normale PCs, arm64 = z. B. Raspberry Pi).
# Aufruf: Doppelklick (baut beide) oder: scripts/build-linux.command amd64
cd "$(dirname "$0")/.." || exit 1
mkdir -p .localtest
exec > >(tee .localtest/build-linux.log) 2>&1
echo "running" > .localtest/build-linux.status
fail() { echo; echo "FEHLER: $*"; echo "failed: $*" > .localtest/build-linux.status; exit 1; }
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"

docker info >/dev/null 2>&1 || { open -a Docker 2>/dev/null || open -a OrbStack 2>/dev/null; for _ in $(seq 1 60); do docker info >/dev/null 2>&1 && break; sleep 2; done; }
docker info >/dev/null 2>&1 || fail "Docker läuft nicht"

ARCHES="${*:-amd64 arm64}"
for ARCH in $ARCHES; do
  echo "== Linux $ARCH: Build-Umgebung (einmalig länger) =="
  docker build --platform "linux/$ARCH" -t "lifeline-linux-build:$ARCH" -f deploy/linux-build.Dockerfile deploy \
    || fail "Build-Umgebung $ARCH"

  echo "== Linux $ARCH: Agent + App =="
  docker run --rm --platform "linux/$ARCH" \
    -v "$PWD":/src \
    -v "lifeline-cargo-registry-$ARCH":/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR="/src/target/linux-$ARCH" \
    "lifeline-linux-build:$ARCH" \
    bash -c 'set -e; cargo build --release -p lifeline-client; cd crates/app; cargo tauri build --bundles deb' \
    || fail "Build $ARCH"

  mkdir -p "dist/linux-$ARCH"
  cp "target/linux-$ARCH/release/lifeline" "dist/linux-$ARCH/" || fail "lifeline fehlt"
  cp target/linux-$ARCH/release/bundle/deb/*.deb "dist/linux-$ARCH/" 2>/dev/null
done

echo "ok" > .localtest/build-linux.status
echo
echo "Fertig – Ergebnis in dist/linux-*/:"
ls -1 dist/linux-*/
echo
echo "Auf dem Linux-Gerät:  sudo apt install ./lifeline_*.deb   (App)"
echo "                      sudo ./lifeline service install    (Dienst)"
