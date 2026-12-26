#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLASMOID_SRC="$ROOT_DIR/plasma/com.domainus.spatialpods"
APP_DIR="$HOME/.local/share/spatial-pods/app"
RUNTIME_DIR="$HOME/.local/share/spatial-pods"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"

if ! command -v kpackagetool6 >/dev/null 2>&1; then
  echo "Error: kpackagetool6 not found (requires KDE Plasma 6)." >&2
  exit 1
fi

# Ensure the local SpatialPods bridge service & daemon are installed and running.
if [ ! -x "$ROOT_DIR/bin/spatialpods-daemon" ]; then
  echo "==> Building spatialpods-daemon"
  (cd "$ROOT_DIR/daemon" && cargo build --release)
  mkdir -p "$ROOT_DIR/bin"
  cp "$ROOT_DIR/daemon/target/release/spatialpods-daemon" "$ROOT_DIR/bin/spatialpods-daemon"
  chmod +x "$ROOT_DIR/bin/spatialpods-daemon"
fi

echo "==> Syncing SpatialPods bridge service into $APP_DIR"
mkdir -p "$APP_DIR/bin" "$APP_DIR/millennium"
cp "$ROOT_DIR/main.py" "$ROOT_DIR/package.json" "$ROOT_DIR/LICENSE" "$ROOT_DIR/README.md" "$APP_DIR/"
cp "$ROOT_DIR/millennium/daemon.py" "$APP_DIR/millennium/daemon.py"
chmod +x "$APP_DIR/millennium/daemon.py"
install -m 755 "$ROOT_DIR/bin/spatialpods-daemon" "$APP_DIR/bin/spatialpods-daemon"
if [ -e "$APP_DIR/assets" ]; then
  rm -r -- "$APP_DIR/assets"
fi
cp -r "$ROOT_DIR/assets" "$APP_DIR/assets"

mkdir -p "$SYSTEMD_USER_DIR"
cat > "$SYSTEMD_USER_DIR/spatialpods-millennium.service" <<EOF
[Unit]
Description=SpatialPods Local RPC Bridge & PipeWire Spatial Audio Daemon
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

echo "==> Installing KDE Plasma 6 Plasmoid (com.domainus.spatialpods)"
if kpackagetool6 --type Plasma/Applet --show com.domainus.spatialpods >/dev/null 2>&1; then
  kpackagetool6 --type Plasma/Applet --upgrade "$PLASMOID_SRC"
else
  kpackagetool6 --type Plasma/Applet --install "$PLASMOID_SRC"
fi

echo "==> Installed! Right-click System Tray -> Configure System Tray -> Entries -> SpatialPods (Always shown)"
echo "    or add the SpatialPods widget directly to your panel."
