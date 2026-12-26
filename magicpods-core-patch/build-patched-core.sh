#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FORK_REPO="${MAGICPODS_CORE_REPO:-https://github.com/domainus/MagicPodsCore.git}"
FORK_REF="${MAGICPODS_CORE_REF:-feat/auto-switch}"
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
if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  CONTAINER_TOOL="docker"
elif command -v podman >/dev/null 2>&1; then
  CONTAINER_TOOL="podman"
else
  echo "docker or podman is required to build patched MagicPodsCore" >&2
  exit 1
fi

echo "==> Cloning $FORK_REPO ($FORK_REF)"
git clone --depth 1 --branch "$FORK_REF" "$FORK_REPO" "$WORK_DIR/MagicPodsCore"

echo "==> Building SteamOS/Linux portable magicpodscore via $CONTAINER_TOOL"
mkdir -p "$OUT_DIR"
if [ "$CONTAINER_TOOL" = "docker" ]; then
  DOCKER_BUILDKIT=1 docker build --output type=local,dest="$OUT_DIR" "$WORK_DIR/MagicPodsCore"
elif podman build --help 2>&1 | grep -q -- '--output'; then
  podman build --output type=local,dest="$OUT_DIR" "$WORK_DIR/MagicPodsCore"
else
  IMG_TAG="spatialpods-magicpodscore-export:tmp"
  podman build -t "$IMG_TAG" "$WORK_DIR/MagicPodsCore"
  CID="$(podman create "$IMG_TAG" /magicpodscore)"
  podman cp "$CID:/magicpodscore" "$OUT_DIR/magicpodscore"
  podman rm "$CID" >/dev/null
  podman rmi "$IMG_TAG" >/dev/null || true
fi
chmod +x "$OUT_DIR/magicpodscore"
if command -v patchelf >/dev/null 2>&1; then
  patchelf --set-rpath '$ORIGIN/lib' "$OUT_DIR/magicpodscore"
fi

echo "==> Built magicpodscore at $OUT_DIR/magicpodscore"
ls -lh "$OUT_DIR/magicpodscore"
