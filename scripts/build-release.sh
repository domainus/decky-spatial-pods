#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

CONTAINER_TOOL=""
if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  CONTAINER_TOOL="docker"
elif command -v podman >/dev/null 2>&1; then
  CONTAINER_TOOL="podman"
fi

echo "==> Building Decky frontend (pnpm)"
pnpm install --frozen-lockfile || pnpm install
pnpm run typecheck
pnpm run build

mkdir -p bin
if [ -n "$CONTAINER_TOOL" ] && [ "${BUILD_LOCAL_ONLY:-0}" != "1" ]; then
  echo "==> Building portable SteamOS spatialpods-daemon via $CONTAINER_TOOL (glibc 2.35)"
  if [ "$CONTAINER_TOOL" = "docker" ]; then
    DOCKER_BUILDKIT=1 docker build -f scripts/Dockerfile.daemon --output type=local,dest="$ROOT_DIR/bin" "$ROOT_DIR"
  elif podman build --help 2>&1 | grep -q -- '--output'; then
    podman build -f scripts/Dockerfile.daemon --output type=local,dest="$ROOT_DIR/bin" "$ROOT_DIR"
  else
    IMG_TAG="spatialpods-daemon-export:tmp"
    podman build -f scripts/Dockerfile.daemon -t "$IMG_TAG" "$ROOT_DIR"
    CID="$(podman create "$IMG_TAG" /spatialpods-daemon)"
    podman cp "$CID:/spatialpods-daemon" "$ROOT_DIR/bin/spatialpods-daemon"
    podman rm "$CID" >/dev/null
    podman rmi "$IMG_TAG" >/dev/null || true
  fi
else
  echo "==> Building local spatialpods-daemon via cargo"
  (cd daemon && cargo build --release)
  cp daemon/target/release/spatialpods-daemon bin/spatialpods-daemon
fi
chmod +x bin/spatialpods-daemon

OUT_DIR="$ROOT_DIR/out/SpatialPods"
if [ -e "$OUT_DIR" ]; then
  rm -r -- "$OUT_DIR"
fi
mkdir -p "$OUT_DIR"

cp plugin.json package.json main.py LICENSE README.md "$OUT_DIR/"
cp -r dist bin assets "$OUT_DIR/"

ZIP_PATH="$ROOT_DIR/out/SpatialPods-Decky.zip"
if [ -e "$ZIP_PATH" ]; then
  rm -- "$ZIP_PATH"
fi
(cd "$ROOT_DIR/out" && zip -r "SpatialPods-Decky.zip" SpatialPods)

echo "==> Packaged plugin at $ZIP_PATH"
ls -lh "$ZIP_PATH" bin/spatialpods-daemon
