# MagicPodsCore Head-Tracking Patch

AirPods send control packets (battery, ANC, ear detection, high-res mic) and head-tracking IMU packets over the **same** Bluetooth Classic L2CAP channel (PSM `0x1001`).

When `MagicPodsDecky` is installed, `MagicPodsCore` holds that L2CAP `0x1001` socket. This patch adds lightweight head-tracking support directly to `MagicPodsCore` so **ANC, battery, ear detection, High-Res Mic, and Head-Tracked Spatial Audio all work at the same time**.

## What `head-tracking.patch` Changes

1. **`src/client/Client.cpp`**:
   - Raises the L2CAP receive MTU (`imtu = 4096`) via `setsockopt(SOL_L2CAP, L2CAP_OPTIONS, ...)` before `connect()` so AirPods `devmotion6` sensor descriptors (>833 bytes) are not truncated by Linux's 672-byte default.
   - Skips noisy hex trace logging for AAP `0x17` sensor stream frames (same pattern as AAP `0x58` mic audio).
2. **`src/sdk/aap/enums/AapCmd.h`**:
   - Adds `AapCmd::SensorData = 0x17`.
3. **`src/device/capabilities/aap/AapHeadTrackingCapability.{h,cpp}`**:
   - Exposes `"headTracking": { "readonly": false, "selected": bool }` on MagicPodsCore's existing `ws://127.0.0.1:2020/` JSON API.
   - Sends AAP `0x17` start/stop packets for legacy AirPods (service 14), RTBuddy `devmotion6` (service 16), and AirPods Max 2 (service 6).
   - Parses incoming RTBuddy protobuf quaternion frames and emits non-blocking 36-byte binary `MPIM` datagrams to `$XDG_RUNTIME_DIR/magicpods-imu.sock` (zero blocking when no consumer is listening).
4. **`src/device/AapDevice.cpp` & `CMakeLists.txt`**:
   - Registers `AapHeadTrackingCapability` for AirPods 3/4/5, AirPods Pro 1/2/3, AirPods Max 1/2, and supported Beats models.

## Building

```bash
./magicpods-core-patch/build-patched-core.sh
```

This builds a portable SteamOS binary at `out/magicpodscore/magicpodscore` using `MagicPodsCore`'s own Ubuntu 22.04 `Dockerfile`.

Because `MagicPodsDecky` (`extcore.py`) automatically attaches to any running `magicpodscore` process, you can either run it externally or swap it into `~/homebrew/plugins/MagicPodsDecky/bin/magicpodscore` (keeping a backup of the original).
