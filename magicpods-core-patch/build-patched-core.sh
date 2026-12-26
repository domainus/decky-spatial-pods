#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PATCH_FILE="$ROOT_DIR/magicpods-core-patch/head-tracking.patch"
AUTO_SWITCH_PATCH="$ROOT_DIR/magicpods-core-patch/auto-switch.patch"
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

echo "==> Cloning steam3d/MagicPodsCore"
git clone --depth 1 https://github.com/steam3d/MagicPodsCore.git "$WORK_DIR/MagicPodsCore"

echo "==> Applying head-tracking.patch"
git -C "$WORK_DIR/MagicPodsCore" apply "$PATCH_FILE"

if [ -f "$AUTO_SWITCH_PATCH" ]; then
  echo "==> Applying auto-switch.patch"
  git -C "$WORK_DIR/MagicPodsCore" apply "$AUTO_SWITCH_PATCH"
fi

# Enable parallel C++ compilation and bake $ORIGIN/lib RUNPATH inside the container build
sed -i 's/RUN cmake -DCMAKE_BUILD_TYPE=Release \.\.\//RUN cmake -DCMAKE_BUILD_TYPE=Release -DCMAKE_BUILD_RPATH="\\$ORIGIN\/lib" -DCMAKE_INSTALL_RPATH="\\$ORIGIN\/lib" -DCMAKE_EXE_LINKER_FLAGS="-Wl,-rpath,\\$ORIGIN\/lib" ..\//' "$WORK_DIR/MagicPodsCore/Dockerfile"
sed -i 's/RUN cmake --build \.\//RUN cmake --build .\/ -j$(nproc)/' "$WORK_DIR/MagicPodsCore/Dockerfile"

echo "==> Building SteamOS-compatible magicpodscore via $CONTAINER_TOOL"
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

echo "==> Built patched magicpodscore at $OUT_DIR/magicpodscore"
ls -lh "$OUT_DIR/magicpodscore"
