#!/bin/sh
# Lifeline: Dienst nur beim Entfernen abmelden (nicht bei Updates)
case "$1" in
  remove|purge)
    if [ -x /usr/bin/lifeline-agent ]; then /usr/bin/lifeline-agent service uninstall || true; fi ;;
esac
exit 0
