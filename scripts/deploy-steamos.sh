#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 <deck@steamos-ip> [patched-magicpodscore-binary]" >&2
  exit 1
fi

TARGET="$1"
PATCHED_CORE="${2:-}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUNDLE="$ROOT_DIR/out/SpatialPods"

if [ ! -d "$BUNDLE" ]; then
  echo "Run ./scripts/build-release.sh first to generate $BUNDLE" >&2
  exit 1
fi

echo "==> Copying SpatialPods plugin to $TARGET:~/SpatialPods-staging"
ssh "$TARGET" 'mkdir -p ~/SpatialPods-staging'
scp -r "$BUNDLE/." "$TARGET:~/SpatialPods-staging/"

if [ -n "$PATCHED_CORE" ] && [ -f "$PATCHED_CORE" ]; then
  echo "==> Copying patched magicpodscore to $TARGET:~/SpatialPods-staging/magicpodscore"
  scp "$PATCHED_CORE" "$TARGET:~/SpatialPods-staging/magicpodscore"
fi

cat << 'EOF'
Next steps on your SteamOS host:
  sudo rm -rf ~/homebrew/plugins/SpatialPods
  sudo cp -r ~/SpatialPods-staging ~/homebrew/plugins/SpatialPods
  sudo chown -R root:root ~/homebrew/plugins/SpatialPods
  sudo systemctl restart plugin_loader.service

Optional (if deploying patched MagicPodsCore for simultaneous ANC + Head Tracking):
  cp ~/homebrew/plugins/MagicPodsDecky/bin/magicpodscore ~/magicpodscore.bak
  cp ~/SpatialPods-staging/magicpodscore ~/homebrew/plugins/MagicPodsDecky/bin/magicpodscore
  chmod +x ~/homebrew/plugins/MagicPodsDecky/bin/magicpodscore
  pkill -x magicpodscore || true
EOF
