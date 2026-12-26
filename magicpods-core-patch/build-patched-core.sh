#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PATCH_FILE="$ROOT_DIR/magicpods-core-patch/head-tracking.patch"
OUT_DIR="$ROOT_DIR/out/magicpodscore"
WORK_DIR="$(mktemp -d /tmp/magicpodscore-build-XXXX)"

cleanup() {
  if [ -e "$WORK_DIR" ]; then
    chmod -R u+w "$WORK_DIR" 2>/dev/null || true
    rm -r -- "$WORK_DIR"
  fi
}
trap cleanup EXIT

CONTAINER_TOOL=""
if command -v podman >/dev/null 2>&1; then
  CONTAINER_TOOL="podman"
elif command -v docker >/dev/null 2>&1; then
  CONTAINER_TOOL="docker"
else
  echo "podman or docker is required to build patched MagicPodsCore" >&2
  exit 1
fi

echo "==> Cloning steam3d/MagicPodsCore"
git clone --depth 1 https://github.com/steam3d/MagicPodsCore.git "$WORK_DIR/MagicPodsCore"

echo "==> Applying head-tracking.patch"
git -C "$WORK_DIR/MagicPodsCore" apply "$PATCH_FILE"

echo "==> Building SteamOS-compatible magicpodscore via $CONTAINER_TOOL"
mkdir -p "$OUT_DIR"
"$CONTAINER_TOOL" build --output type=local,dest="$OUT_DIR" "$WORK_DIR/MagicPodsCore"
chmod +x "$OUT_DIR/magicpodscore"

echo "==> Built patched magicpodscore at $OUT_DIR/magicpodscore"
ls -lh "$OUT_DIR/magicpodscore"
