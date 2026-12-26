#!/usr/bin/env bash
set -euo pipefail

# Non-destructive helper to install or restore the patched MagicPodsCore binary
# with AirPods head-tracking (AAP 0x17) support on SteamOS.

PLUGIN_DIR="${MAGICPODS_PLUGIN_DIR:-$HOME/homebrew/plugins/MagicPodsDecky}"
CORE_BIN="$PLUGIN_DIR/bin/magicpodscore"
BACKUP_BIN="$HOME/magicpodscore.stock.bak"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEFAULT_PATCHED="$ROOT_DIR/out/magicpodscore/magicpodscore"

usage() {
  cat <<EOF
Usage:
  $(basename "$0") [PATH_TO_PATCHED_MAGICPODSCORE]
  $(basename "$0") --restore

Installs the patched magicpodscore binary into $PLUGIN_DIR/bin/magicpodscore,
backing up the stock binary to $BACKUP_BIN on first run.
Use --restore to revert to the stock MagicPodsCore binary.
EOF
}

if [ "${1:-}" = "--help" ] || [ "${1:-}" = "-h" ]; then
  usage
  exit 0
fi

if [ ! -d "$PLUGIN_DIR/bin" ]; then
  echo "Error: MagicPodsDecky not found at $PLUGIN_DIR" >&2
  echo "Install MagicPodsDecky first, or set MAGICPODS_PLUGIN_DIR." >&2
  exit 1
fi

if [ "${1:-}" = "--restore" ]; then
  if [ ! -f "$BACKUP_BIN" ]; then
    echo "Error: No stock backup found at $BACKUP_BIN" >&2
    exit 1
  fi
  echo "==> Restoring stock MagicPodsCore from $BACKUP_BIN"
  sudo systemctl stop plugin_loader.service
  pkill -x magicpodscore 2>/dev/null || true
  sudo install -m 755 "$BACKUP_BIN" "$CORE_BIN"
  sudo systemctl start plugin_loader.service
  echo "==> Restored stock MagicPodsCore and restarted Decky Loader."
  exit 0
fi

PATCHED_BIN="${1:-$DEFAULT_PATCHED}"
if [ ! -f "$PATCHED_BIN" ]; then
  echo "Error: Patched binary not found at $PATCHED_BIN" >&2
  echo "Build it first with: ./magicpods-core-patch/build-patched-core.sh" >&2
  echo "Or download magicpodscore-headtracking-linux-x86_64.tar.gz from GitHub Releases." >&2
  exit 1
fi

if [ ! -f "$BACKUP_BIN" ] && [ -f "$CORE_BIN" ]; then
  echo "==> Backing up stock magicpodscore to $BACKUP_BIN"
  cp "$CORE_BIN" "$BACKUP_BIN"
fi

echo "==> Installing patched magicpodscore into $CORE_BIN"
sudo systemctl stop plugin_loader.service
pkill -x magicpodscore 2>/dev/null || true
sudo install -m 755 "$PATCHED_BIN" "$CORE_BIN"
sudo systemctl start plugin_loader.service
echo "==> Done! Open SpatialPods in Quick Access to verify 'Patched MagicPodsCore Active'."
