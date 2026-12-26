#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

MILLENNIUM_PLUGINS_DIR="${MILLENNIUM_PLUGINS_DIR:-$HOME/.local/share/millennium/plugins}"
PLUGIN_DEST="$MILLENNIUM_PLUGINS_DIR/spatial-pods"
RUNTIME_DIR="$HOME/.local/share/spatial-pods"
APP_DIR="$RUNTIME_DIR/app"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"
MILLENNIUM_CFG="$HOME/.config/millennium/config.json"

echo "==> Building Millennium frontend bundle"
pnpm run typecheck
pnpm run build:millennium

if [ ! -x "$ROOT_DIR/bin/spatialpods-daemon" ]; then
  echo "==> Building spatialpods-daemon"
  (cd "$ROOT_DIR/daemon" && cargo build --release)
  mkdir -p "$ROOT_DIR/bin"
  cp "$ROOT_DIR/daemon/target/release/spatialpods-daemon" "$ROOT_DIR/bin/spatialpods-daemon"
  chmod +x "$ROOT_DIR/bin/spatialpods-daemon"
fi

echo "==> Installing Millennium plugin into $PLUGIN_DEST"
mkdir -p "$PLUGIN_DEST/backend" "$PLUGIN_DEST/.millennium/Dist"
cp "$ROOT_DIR/millennium/plugin.json" "$PLUGIN_DEST/plugin.json"
cp "$ROOT_DIR/millennium/backend/main.lua" "$PLUGIN_DEST/backend/main.lua"
cp "$ROOT_DIR/millennium/dist/index.js" "$PLUGIN_DEST/.millennium/Dist/index.js"

echo "==> Installing SpatialPods bridge app into $APP_DIR"
mkdir -p "$APP_DIR/bin" "$APP_DIR/millennium"
cp "$ROOT_DIR/main.py" "$ROOT_DIR/package.json" "$ROOT_DIR/LICENSE" "$ROOT_DIR/README.md" "$APP_DIR/"
cp "$ROOT_DIR/millennium/daemon.py" "$APP_DIR/millennium/daemon.py"
chmod +x "$APP_DIR/millennium/daemon.py"
install -m 755 "$ROOT_DIR/bin/spatialpods-daemon" "$APP_DIR/bin/spatialpods-daemon"
if [ -e "$APP_DIR/assets" ]; then
  rm -r -- "$APP_DIR/assets"
fi
cp -r "$ROOT_DIR/assets" "$APP_DIR/assets"

echo "==> Installing systemd user service spatialpods-millennium.service"
mkdir -p "$SYSTEMD_USER_DIR"
cat > "$SYSTEMD_USER_DIR/spatialpods-millennium.service" <<EOF
[Unit]
Description=SpatialPods Local RPC Bridge & PipeWire Spatial Audio Daemon (Millennium)
After=pipewire.service wireplumber.service

[Service]
Type=simple
Environment=PYTHONUNBUFFERED=1
ExecStart=/usr/bin/python3 $APP_DIR/millennium/daemon.py --plugin-dir $APP_DIR --runtime-dir $RUNTIME_DIR
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
EOF

systemctl --user daemon-reload
systemctl --user enable --now spatialpods-millennium.service
systemctl --user restart spatialpods-millennium.service

if [ -f "$MILLENNIUM_CFG" ]; then
  echo "==> Enabling spatial-pods in $MILLENNIUM_CFG"
  python3 - "$MILLENNIUM_CFG" <<'PY'
import json, sys
from pathlib import Path
p = Path(sys.argv[1])
cfg = json.loads(p.read_text(encoding="utf-8"))
enabled = cfg.setdefault("plugins", {}).setdefault("enabledPlugins", [])
if "spatial-pods" not in enabled:
    enabled.append("spatial-pods")
    p.write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")
    print("Added spatial-pods to enabledPlugins")
else:
    print("spatial-pods already in enabledPlugins")
PY
fi

echo "==> Done! Restart Steam (or reload Millennium) to see SpatialPods in the sidebar."
