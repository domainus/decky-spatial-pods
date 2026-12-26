# Upstream PR Draft: `steam3d/MagicPodsCore` — AirPods Head-Tracking Capability (`AAP 0x17`)

> Ready to submit to `https://github.com/steam3d/MagicPodsCore` once authorized.
> Patch file: [`head-tracking.patch`](./head-tracking.patch) (verified cleanly against `steam3d/MagicPodsCore` HEAD in CI).

## Title

`Add opt-in AirPods head-tracking capability (AAP 0x17) and non-blocking IMU datagram stream`

## Summary

Adds an opt-in `headTracking` capability for Apple AirPods (AirPods 3/4, AirPods Pro 1/2/3, AirPods Max 1/2, and supported Beats models) so downstream spatial-audio tools (such as PipeWire SOFA spatializers / Decky plugins) can receive live 50 Hz head orientation while keeping MagicPodsCore in full control of the shared Bluetooth Classic L2CAP `0x1001` channel (ANC, battery, ear detection, High-Res Mic).

## Changes

1. **`src/client/Client.cpp`**
   - Raises L2CAP receive MTU (`imtu = 4096`) via `setsockopt(SOL_L2CAP, L2CAP_OPTIONS, ...)` before `connect()` so AirPods `DEVMOTION6` sensor frames and descriptors (>833 bytes) are not truncated by Linux's default 672-byte L2CAP MTU.
   - Suppresses verbose hex logging on high-frequency `0x17` sensor stream frames (matching existing handling for `0x58` mic audio).
2. **`src/sdk/aap/enums/AapCmd.h`**
   - Adds `AapCmd::SensorData = 0x17`.
3. **`src/device/capabilities/aap/AapHeadTrackingCapability.{h,cpp}`**
   - Exposes `"headTracking": { "readonly": false, "selected": bool }` over the existing `ws://127.0.0.1:2020/` WebSocket API (off by default; zero extra Bluetooth traffic unless explicitly enabled).
   - Sends AAP `0x17` start/stop commands for legacy AirPods (service 14), RTBuddy `DEVMOTION6` (service 16, AirPods Pro 2/3 & AirPods 4), and AirPods Max 2 (service 6).
   - Decodes both RTBuddy protobuf field-3 (`sensorStream`, AirPods Pro 2/3/4) and field-7 (`command`, AirPods Max 2) sensor packets.
   - Emits 36-byte little-endian `MPIM` datagrams (`yaw/pitch/roll` + unit quaternion `w/x/y/z`) to `$XDG_RUNTIME_DIR/magicpods-imu.sock` using non-blocking `SOCK_DGRAM` (`MSG_DONTWAIT`) so `MagicPodsCore` never stalls if no consumer is listening.
4. **`src/device/AapDevice.cpp` & `CMakeLists.txt`**
   - Registers `AapHeadTrackingCapability` on supported AirPods / Beats devices.

## Verification

- Verified live on **SteamOS 3.9.10** (BlueZ 5.87, PipeWire 1.6.8) with **AirPods Pro 3 (`0x2027`)**:
  - Streams live ~50 Hz Z-up gravity-aligned quaternions without requiring BlueZ `DeviceID = 004C` spoofing.
  - Battery, ANC/Transparency switching, ear detection, and Bluetooth codec switching continue operating normally over the shared `0x1001` L2CAP socket.
  - Zero overhead when `headTracking.selected` is `false`.
