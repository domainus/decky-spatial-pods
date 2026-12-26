#!/usr/bin/env bash
set -euo pipefail

# Trigger an instant SpatialPods head-tracking recenter (for Steam Input or desktop hotkeys).
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
PID_FILE="$RUNTIME_DIR/spatialpods-daemon.pid"

if [ -f "$PID_FILE" ]; then
  PID="$(tr -d '[:space:]' < "$PID_FILE")"
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill -USR1 "$PID"
    exit 0
  fi
fi

echo "spatialpods-daemon is not running" >&2
exit 1
