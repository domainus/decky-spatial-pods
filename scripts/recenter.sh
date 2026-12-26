#!/usr/bin/env bash
set -euo pipefail

# Trigger an instant SpatialPods head-tracking recenter (for KDE global shortcuts, Steam Input, or CLI).
NOTIFY=0
if [ "${1:-}" = "--notify" ]; then
  NOTIFY=1
fi

RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
PID_FILE="$RUNTIME_DIR/spatialpods-daemon.pid"

if [ -f "$PID_FILE" ]; then
  PID="$(tr -d '[:space:]' < "$PID_FILE")"
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill -USR1 "$PID"
    if [ "$NOTIFY" = "1" ] && command -v notify-send >/dev/null 2>&1; then
      notify-send -a "SpatialPods" -i audio-headphones -t 1500 "SpatialPods" "Head tracking recentered" || true
    fi
    exit 0
  fi
fi

if [ "$NOTIFY" = "1" ] && command -v notify-send >/dev/null 2>&1; then
  notify-send -a "SpatialPods" -i audio-headphones -t 2000 "SpatialPods" "SpatialPods daemon is not running" || true
fi
echo "spatialpods-daemon is not running" >&2
exit 1
