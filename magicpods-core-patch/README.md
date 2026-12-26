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

## What `auto-switch.patch` Adds (Stacked on `head-tracking.patch`)

1. **`src/pulseaudio/PulseAudioClient.{h,cpp}`**:
   - Watches PipeWire-Pulse / PulseAudio playback streams (`PA_SUBSCRIPTION_MASK_SINK_INPUT`) using per-stream start/uncork edges, ignoring `event`/`notification` chimes, clientless PipeWire filter-chain outputs (`spatialpods_output`, `effect_output.*`), and background idle streams (`alsa_playback.blip`, `pods_a2dp_keepalive`).
   - Preserves `spatialpods_virtual_71` routing in both `TakeOverAsync()` and `SwitchToCard()`.
2. **`src/device/capabilities/aap/AppAnimationCapability.{h,cpp}` & `src/DevicesInfoFetcher.{h,cpp}`**:
   - Extracts in-ear presence from verified AirPods `0x07` BLE proximity ads (`ParseBleInEar`) and keeps BLE scanning active when `auto_switch` + `auto_switch_require_in_ear` are enabled.
3. **`src/client/Client.cpp`, `src/dbus/DBusDeviceInfo.{h,cpp}`, `src/device/Device.{h,cpp}`, `src/device/AapDevice.{h,cpp}`**:
   - Adds a 6 s non-blocking L2CAP connect timeout, BlueZ `ConnectProfile`/`DisconnectProfile` for A2DP Sink, fast parallel `ConnectProfile(A2DP_SINK)` + L2CAP `PSM 0x1001` takeover (`TakeOverAsync`), async AAP handshake draining, and external-takeover yield suppression so MagicPods does not fight iPhone/Mac when they take the AirPods back.
4. **`src/device/capabilities/aap/AapAutoSwitchCapability.{h,cpp}` & `AapHeadTrackingCapability.{h,cpp}`**:
   - Implements Apple TiPi Smart Routing over L2CAP `0x1001` (`0x2E` connected peers, `0x0E` audio source, `0x10`/`0x11` Smart Routing `HostStreamingState` & `Hijackv2`, and `0x09`/`0x06` `OwnsConnection`): when `/etc/bluetooth/main.conf` has `DeviceID = bluetooth:004C:0000:0000`, AirPods stay multipoint-connected to both Linux and iPhone and switch A2DP cleanly without disconnecting on idle.
   - Exposes `"autoSwitch": { "selected": { "enabled", "requireInEarBle", "pauseOnExternalTakeover", "releaseOnIdleSeconds" } }` over `ws://127.0.0.1:2020/` (`releaseOnIdleSeconds` defaults to `0`, disabled) and persists settings per device in `config.toml`.
   - Re-sends AAP `0x17` head-tracking start once after async `AapInitExt` completes so SpatialPods head tracking resumes immediately after reconnect.

## Building

Patched `MagicPodsCore` (both `head-tracking` and `auto-switch` / Apple TiPi Smart Routing) is maintained directly in the fork [`domainus/MagicPodsCore`](https://github.com/domainus/MagicPodsCore/tree/feat/auto-switch) on branch `feat/auto-switch` (stacked on `feat/airpods-head-tracking`), with GitHub Actions CI building portable `$ORIGIN/lib` binaries.

```bash
./magicpods-core-patch/build-patched-core.sh
```

This builds a portable SteamOS/Linux binary at `out/magicpodscore/magicpodscore` from `domainus/MagicPodsCore` (`feat/auto-switch`) using its Ubuntu 22.04 `Dockerfile` (override with `MAGICPODS_CORE_REPO` / `MAGICPODS_CORE_REF` if needed). The standalone stacked `.patch` files (`head-tracking.patch` and `auto-switch.patch`) are also kept here as reference snapshots.

Because `MagicPodsDecky` (`extcore.py`) automatically attaches to any running `magicpodscore` process, you can either run it externally or swap it into `~/homebrew/plugins/MagicPodsDecky/bin/magicpodscore` (keeping a backup of the original).
