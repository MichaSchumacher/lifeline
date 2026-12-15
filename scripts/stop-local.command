#!/bin/bash
# Beendet den lokalen Test: Agent, Server und Datenbank (Daten bleiben erhalten).
cd "$(dirname "$0")/.." || exit 1
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
[ -f .localtest/app.pid ] && kill "$(cat .localtest/app.pid)" 2>/dev/null && echo "App beendet"
[ -f .localtest/host.pid ] && kill "$(cat .localtest/host.pid)" 2>/dev/null && echo "Test-Host beendet"
[ -f .localtest/agent.pid ] && kill "$(cat .localtest/agent.pid)" 2>/dev/null && echo "Agent beendet"
[ -f .localtest/server.pid ] && kill "$(cat .localtest/server.pid)" 2>/dev/null && echo "Server beendet"
docker compose -f deploy/docker-compose.dev.yml down && echo "Datenbank gestoppt"
echo "stopped" > .localtest/status
