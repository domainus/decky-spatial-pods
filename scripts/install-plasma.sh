#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLASMOID_SRC="$ROOT_DIR/plasma/com.domainus.spatialpods"
APP_DIR="$HOME/.local/share/spatial-pods/app"
RUNTIME_DIR="$HOME/.local/share/spatial-pods"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"
APPLICATIONS_DIR="$HOME/.local/share/applications"

UNINSTALL_MILLENNIUM=0
for arg in "$@"; do
  case "$arg" in
    --uninstall-millennium) UNINSTALL_MILLENNIUM=1 ;;
    -h|--help)
      echo "Usage: $(basename "$0") [--uninstall-millennium]"
      exit 0
      ;;
  esac
done

if ! command -v kpackagetool6 >/dev/null 2>&1; then
  echo "Error: kpackagetool6 not found (requires KDE Plasma 6)." >&2
  exit 1
fi

# Ensure the local SpatialPods daemon binary exists.
if [ ! -x "$ROOT_DIR/bin/spatialpods-daemon" ]; then
  echo "==> Building spatialpods-daemon"
  (cd "$ROOT_DIR/daemon" && cargo build --release)
  mkdir -p "$ROOT_DIR/bin"
  cp "$ROOT_DIR/daemon/target/release/spatialpods-daemon" "$ROOT_DIR/bin/spatialpods-daemon"
  chmod +x "$ROOT_DIR/bin/spatialpods-daemon"
fi

echo "==> Syncing SpatialPods system-wide service files into $APP_DIR"
mkdir -p "$APP_DIR/bin" "$APP_DIR/millennium" "$APP_DIR/scripts"
cp "$ROOT_DIR/main.py" "$ROOT_DIR/package.json" "$ROOT_DIR/LICENSE" "$ROOT_DIR/README.md" "$APP_DIR/"
cp "$ROOT_DIR/millennium/daemon.py" "$APP_DIR/millennium/daemon.py"
cp "$ROOT_DIR/scripts/recenter.sh" "$APP_DIR/scripts/recenter.sh"
chmod +x "$APP_DIR/millennium/daemon.py" "$APP_DIR/scripts/recenter.sh"
install -m 755 "$ROOT_DIR/bin/spatialpods-daemon" "$APP_DIR/bin/spatialpods-daemon"
if [ -e "$APP_DIR/assets" ]; then
  rm -r -- "$APP_DIR/assets"
fi
cp -r "$ROOT_DIR/assets" "$APP_DIR/assets"

# Migrate legacy spatialpods-millennium.service unit file cleanly to canonical spatialpods.service
mkdir -p "$SYSTEMD_USER_DIR"
OLD_UNIT="$SYSTEMD_USER_DIR/spatialpods-millennium.service"
if [ -f "$OLD_UNIT" ] && [ ! -L "$OLD_UNIT" ]; then
  echo "==> Migrating legacy spatialpods-millennium.service -> spatialpods.service"
  systemctl --user disable --now spatialpods-millennium.service 2>/dev/null || true
  rm -- "$OLD_UNIT"
fi

cat > "$SYSTEMD_USER_DIR/spatialpods.service" <<EOF
[Unit]
Description=SpatialPods PipeWire 7.1 SOFA Spatial Audio & Head-Tracking Service
After=pipewire.service wireplumber.service

[Service]
Type=simple
Environment=PYTHONUNBUFFERED=1
ExecStart=/usr/bin/python3 $APP_DIR/millennium/daemon.py --plugin-dir $APP_DIR --runtime-dir $RUNTIME_DIR
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
Alias=spatialpods-millennium.service
EOF

systemctl --user daemon-reload
systemctl --user enable --now spatialpods.service
systemctl --user restart spatialpods.service

echo "==> Installing KDE Plasma 6 Plasmoid (com.domainus.spatialpods)"
if kpackagetool6 --type Plasma/Applet --show com.domainus.spatialpods >/dev/null 2>&1; then
  kpackagetool6 --type Plasma/Applet --upgrade "$PLASMOID_SRC"
else
  kpackagetool6 --type Plasma/Applet --install "$PLASMOID_SRC"
fi

echo "==> Registering KDE global desktop shortcut (Meta+Shift+R -> Recenter)"
mkdir -p "$APPLICATIONS_DIR"
cat > "$APPLICATIONS_DIR/spatialpods-recenter.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Recenter SpatialPods Head Tracking
Comment=Instantly recenter SpatialPods head-tracked spatial audio
Exec=$APP_DIR/scripts/recenter.sh --notify
Icon=audio-headphones
NoDisplay=true
Categories=AudioVideo;Audio;
EOF

if command -v kwriteconfig6 >/dev/null 2>&1; then
  EXISTING_KEY="$(kreadconfig6 --file kglobalshortcutsrc --group services --group spatialpods-recenter.desktop --key _launch 2>/dev/null || true)"
  if [ -z "$EXISTING_KEY" ]; then
    kwriteconfig6 --file kglobalshortcutsrc --group services --group spatialpods-recenter.desktop --key _launch "Meta+Shift+R"
  fi
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
  kbuildsycoca6 >/dev/null 2>&1 || true
fi

if [ "$UNINSTALL_MILLENNIUM" = "1" ]; then
  MILL_PLUGIN="$HOME/.local/share/millennium/plugins/spatial-pods"
  if [ -d "$MILL_PLUGIN" ]; then
    echo "==> Removing Millennium plugin at $MILL_PLUGIN"
    rm -r -- "$MILL_PLUGIN"
  fi
  MILL_CFG="$HOME/.config/millennium/config.json"
  if [ -f "$MILL_CFG" ]; then
    python3 - "$MILL_CFG" <<'PY'
import json, sys
from pathlib import Path
p = Path(sys.argv[1])
cfg = json.loads(p.read_text(encoding="utf-8"))
enabled = cfg.get("plugins", {}).get("enabledPlugins", [])
if "spatial-pods" in enabled:
    enabled.remove("spatial-pods")
    p.write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")
    print("Removed spatial-pods from Millennium enabledPlugins")
PY
  fi
fi

echo "==> Done! SpatialPods service (spatialpods.service), Plasma widget, and Meta+Shift+R shortcut are installed."
