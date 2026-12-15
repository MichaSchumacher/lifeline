#!/bin/sh
# Lifeline: Dienst nach Installation/Update einrichten bzw. neu starten
if [ -x /usr/bin/lifeline-agent ] && command -v systemctl >/dev/null 2>&1; then
  /usr/bin/lifeline-agent service install --no-copy || true
fi
exit 0
