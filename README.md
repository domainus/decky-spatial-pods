# SpatialPods (`decky-spatial-pods`)

**Static and head-tracked 7.1 spatial audio for AirPods and wireless headphones on SteamOS (Steam Deck, Steam Machine, Bazzite), built as a Decky Loader plugin with first-class [MagicPods](https://github.com/steam3d/MagicPodsDecky) compatibility.**

## Features

- **Three clean modes in the Quick Access Menu:**
  - **Off** — Direct A2DP stereo output (virtual sink torn down, zero CPU overhead).
  - **Static Spatial** — PipeWire 7.1 virtual surround sink downmixed to binaural stereo via SOFA HRTFs (`libpipewire-module-filter-chain` + `libspa-filter-graph-plugin-sofa`, both preinstalled on SteamOS 3.9+). Works with **every** MagicPods-supported headset (AirPods, Beats, Galaxy Buds, Pixel Buds) and standard Bluetooth headphones.
  - **Head-Tracked Spatial** — Rotates all 7 virtual surround speakers in real time using AirPods IMU orientation data over native `libpipewire` (`pw_node_set_param` with PipeWire's built-in linear crossfade interpolation — zero `pw-cli` subprocess spawning).
- **MagicPods Addon Compatibility:**
  - Connects to `MagicPodsCore`'s local WebSocket API (`ws://127.0.0.1:2020/`) for active headset detection, model info, and auto-activation.
  - Ships a clean, PR-ready patch (`magicpods-core-patch/head-tracking.patch`) for `steam3d/MagicPodsCore` that raises the L2CAP `0x1001` receive MTU to `4096` and streams AirPods IMU quaternions over `$XDG_RUNTIME_DIR/magicpods-imu.sock` — so **ANC, Transparency, battery telemetry, High-Res Mic (`0x58`), and Head-Tracked Spatial Audio all work at the same time**.
  - Works **standalone** too (direct Linux `AF_BLUETOOTH` L2CAP `0x1001` reader or OpenTrack UDP `:4242` input) when MagicPods is not installed.
- **TV vs. Handheld Ergonomics:**
  - **Fixed Screen (Steam Machine / TV):** Anchors the 7.1 soundstage to the screen with one-tap **Recenter Now**.
  - **Auto-Recenter (Steam Deck / Handheld):** Smoothly drifts neutral orientation back toward your gaze over a configurable time constant (2–20s).
- **Per-Game Profiles:** Remember `Off` / `Static` / `Head-Tracked` and HRTF profile per Steam App ID.
- **Bundled + Custom SOFA HRTFs:** Ships with Neutral Studio (MIT KEMAR), Natural Balanced (IRCAM LISTEN), and Cinema Room (SADIE II 48 kHz), plus automatic discovery of custom `.sofa` files in `~/.config/spatialpods/hrtf/`.

## Architecture

```text
[Games / Proton] ──(7.1 PCM)──► [PipeWire filter-chain + SOFA spatializer] ──(2.0)──► [AirPods A2DP]
                                                  ▲
                                                  │ libpipewire SPA_PARAM_Props (~60 Hz)
                                                  │
[Decky QAM UI] ◄──RPC──► [main.py] ◄──IPC──► [spatialpods-daemon (Rust + C)]
                                                  ▲                    ▲
                                                  │ ws://127.0.0.1:2020│ $XDG_RUNTIME_DIR/magicpods-imu.sock
                                                  │                    │ (or direct L2CAP 0x1001 / OpenTrack UDP)
                                            [MagicPodsCore (patched)] ◄── L2CAP 0x1001 ──► [AirPods]
```

## Quick Build & Packaging

### 1. Build the Decky Plugin (Frontend + Portable SteamOS Daemon)

```bash
./scripts/build-release.sh
```

This builds:
- Decky frontend bundle (`dist/index.js`) via `pnpm` + `@decky/rollup`
- Portable SteamOS `bin/spatialpods-daemon` via `podman`/`docker` (Ubuntu 22.04 / glibc 2.35 + `libpipewire-0.3`)
- Installable plugin archive at `out/SpatialPods-Decky.zip`

### 2. Optional: Build Patched `MagicPodsCore` for Simultaneous ANC + Head Tracking

```bash
./magicpods-core-patch/build-patched-core.sh
```

Produces `out/magicpodscore/magicpodscore`. See [`magicpods-core-patch/README.md`](magicpods-core-patch/README.md) for details.

### 3. Deploy to SteamOS (Steam Deck / Steam Machine)

```bash
./scripts/deploy-steamos.sh deck@<steamos-ip> out/magicpodscore/magicpodscore
```

## BlueZ Note for Newer AirPods Firmware

Some AirPods firmware revisions require the Linux host to advertise Apple's Bluetooth Vendor ID before unlocking the full AAP `0x17` sensor stream. If Head-Tracked mode connects but receives `0 Hz` IMU packets, add the following to `/etc/bluetooth/main.conf` under `[General]` and restart Bluetooth (`sudo systemctl restart bluetooth`):

```ini
[General]
DeviceID = bluetooth:004C:0000:0000
```

Static Spatial Audio does **not** require any BlueZ configuration changes.

## Local Smoke Test (Linux Desktop / Bazzite)

```bash
cd daemon
cargo test
cargo run -- --assets-dir ../assets --smoke-test
```

## License

GPL-3.0-only (matching `MagicPodsCore`, `MagicPodsDecky`, and `aap-head-tracker`). See [`assets/hrtf/LICENSES.md`](assets/hrtf/LICENSES.md) for HRTF dataset credits.
