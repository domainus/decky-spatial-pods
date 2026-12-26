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
  - **Smart Auto-Recenter (toggleable):** Velocity-gated stillness dwell keeps the soundstage locked during quick glances and glides smoothly to center when you settle at a new angle.
  - **In-Game Controller Hotkey:** Recenter mid-game without opening the Quick Access Menu (`L1 + R1 + L3`, `L1 + R1 + R3`, or `Select + R3`, plus `SIGUSR1` / `scripts/recenter.sh`), with a subtle SteamOS toast confirmation.
  - **Handheld Screen Lock (Steam Deck IMU Fusion):** On Steam Deck LCD/OLED, fuses the Deck's built-in `hid-steam` motion sensor so turning in a chair keeps audio locked to the handheld screen.
- **Auto-Bypass & Bluetooth Codec Toggle:**
  - **Auto-Bypass When Disconnected / Earbuds Removed:** Cleanly restores TV/speaker output when AirPods disconnect or leave your ears, and resumes your spatial mode automatically on reconnect.
  - **One-Tap Codec Switching:** Displays active Bluetooth A2DP codec and latency hint (`SBC-XQ` vs `AAC`) with one-tap switching right inside SpatialPods.
- **Per-Game & Per-Headset Profiles + Live Acoustic Tuning:** Remember settings per Steam App ID and separate acoustic tuning per Bluetooth headset, plus click-free live **Room Ambience**, **Stage Width (`25°–55°`)**, **L/R Balance (`±3 dB`)**, **Bass Warmth (`-3` to `+6 dB`)**, and a built-in **7.1 Speaker Test Sweep**.
- **Bundled + In-QAM Custom SOFA HRTFs:** Ships with **Reference Neutral (Neumann KU100)**, **Cinema Room (SADIE II H20)**, **Natural Balanced (IRCAM LISTEN)**, and **Neutral Studio (MIT KEMAR)**, plus an in-QAM **Import Custom `.sofa` Profile** file picker (`~/.config/spatialpods/hrtf/`).

## Quick Install (Decky Loader)

1. In Decky Loader settings, enable **Developer Mode**.
2. Choose **Install Plugin from URL** and paste:
   ```text
   https://github.com/domainus/decky-spatial-pods/releases/latest/download/SpatialPods-Decky.zip
   ```
3. *(Optional for shared Head Tracking + ANC with MagicPods)* Download `magicpodscore-headtracking-linux-x86_64.tar.gz` from [GitHub Releases](https://github.com/domainus/decky-spatial-pods/releases/latest) and install it with `./scripts/install-magicpods-patch.sh ./magicpodscore` (automatically backs up stock `magicpodscore`).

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
