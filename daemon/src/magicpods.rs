use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::UnixDatagram;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::aap_l2cap::ImuSample;
use crate::config::ActiveDevice;
use crate::math::Quat;

pub const MAGICPODS_WS_URL: &str = "ws://127.0.0.1:2020/";

/// Binary IMU datagram packet emitted by patched MagicPodsCore onto
/// `$XDG_RUNTIME_DIR/magicpods-imu.sock` (36 bytes, little-endian):
/// [0..4]   magic   = b"MPIM"
/// [4..6]   version = 1u16
/// [6..8]   flags   = u16
/// [8..12]  yaw_deg   (f32)
/// [12..16] pitch_deg (f32)
/// [16..20] roll_deg  (f32)
/// [20..24] qw (f32)
/// [24..28] qx (f32)
/// [28..32] qy (f32)
/// [32..36] qz (f32)
pub const MPIM_MAGIC: &[u8; 4] = b"MPIM";

#[derive(Debug, Clone)]
pub enum MagicPodsCommand {
    SetHeadTracking { address: String, enabled: bool },
}

#[derive(Debug, Clone, Default)]
pub struct MagicPodsSnapshot {
    pub connected: bool,
    pub active_device: Option<ActiveDevice>,
}

pub fn imu_socket_path() -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(runtime).join("magicpods-imu.sock")
}

pub fn spawn_magicpods_imu_listener(tx: mpsc::Sender<ImuSample>) {
    tokio::spawn(async move {
        let path = imu_socket_path();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let socket = match UnixDatagram::bind(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[magicpods-imu] failed to bind {}: {e}", path.display());
                return;
            }
        };

        let mut buf = [0u8; 128];
        while let Ok(n) = socket.recv(&mut buf).await {
            if n < 20 || &buf[0..4] != MPIM_MAGIC {
                continue;
            }
            let yaw = f32::from_le_bytes(buf[8..12].try_into().unwrap());
            let pitch = f32::from_le_bytes(buf[12..16].try_into().unwrap());
            let roll = f32::from_le_bytes(buf[16..20].try_into().unwrap());
            let quat = if n >= 36 {
                let qw = f32::from_le_bytes(buf[20..24].try_into().unwrap());
                let qx = f32::from_le_bytes(buf[24..28].try_into().unwrap());
                let qy = f32::from_le_bytes(buf[28..32].try_into().unwrap());
                let qz = f32::from_le_bytes(buf[32..36].try_into().unwrap());
                let len_sq = qw * qw + qx * qx + qy * qy + qz * qz;
                if qw.is_finite()
                    && qx.is_finite()
                    && qy.is_finite()
                    && qz.is_finite()
                    && len_sq > 0.1
                {
                    Some(Quat::new(qw, qx, qy, qz).normalize())
                } else {
                    None
                }
            } else {
                None
            };
            if yaw.is_finite() && pitch.is_finite() && roll.is_finite() {
                let _ = tx
                    .send(ImuSample {
                        yaw_deg: -yaw,
                        pitch_deg: -pitch,
                        roll_deg: roll,
                        quat,
                        source: "magicpods_core",
                    })
                    .await;
            }
        }
    });
}

pub fn spawn_magicpods_ws_client(
    state_tx: watch::Sender<MagicPodsSnapshot>,
    mut cmd_rx: mpsc::Receiver<MagicPodsCommand>,
) {
    tokio::spawn(async move {
        loop {
            match connect_async(MAGICPODS_WS_URL).await {
                Ok((ws_stream, _)) => {
                    let (mut write, mut read) = ws_stream.split();
                    let _ = write
                        .send(Message::Text(r#"{"method":"GetAll"}"#.into()))
                        .await;

                    let mut snap = MagicPodsSnapshot {
                        connected: true,
                        active_device: None,
                    };
                    let _ = state_tx.send(snap.clone());

                    loop {
                        tokio::select! {
                            msg = read.next() => {
                                match msg {
                                    Some(Ok(Message::Text(text))) => {
                                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                            apply_magicpods_event(&val, &mut snap);
                                            let _ = state_tx.send(snap.clone());
                                        }
                                    }
                                    Some(Ok(Message::Ping(p))) => {
                                        let _ = write.send(Message::Pong(p)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => break,
                                    Some(Err(_)) => break,
                                    _ => {}
                                }
                            }
                            cmd = cmd_rx.recv() => {
                                match cmd {
                                    Some(MagicPodsCommand::SetHeadTracking { address, enabled }) => {
                                        let payload = json!({
                                            "method": "SetCapabilities",
                                            "arguments": {
                                                "address": address,
                                                "capabilities": {
                                                    "headTracking": { "selected": enabled }
                                                }
                                            }
                                        });
                                        let _ = write.send(Message::Text(payload.to_string().into())).await;
                                    }
                                    None => return,
                                }
                            }
                        }
                    }

                    let _ = state_tx.send(MagicPodsSnapshot::default());
                }
                Err(_) => {
                    let _ = state_tx.send(MagicPodsSnapshot::default());
                }
            }

            // Drain stale commands while disconnected, retry every 3 seconds.
            let sleep = tokio::time::sleep(Duration::from_secs(3));
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    cmd = cmd_rx.recv() => {
                        if cmd.is_none() { return; }
                    }
                }
            }
        }
    });
}

fn apply_magicpods_event(val: &Value, snap: &mut MagicPodsSnapshot) {
    // Full device list ("headphones": [...]) or single device update ("headphone": {...})
    if let Some(arr) = val.get("headphones").and_then(|v| v.as_array()) {
        let prev = snap.active_device.clone();
        let mut chosen: Option<ActiveDevice> = None;
        for item in arr {
            if let Some(mut dev) = parse_device(item) {
                if dev.connected {
                    // Preserve capability flags already learned from "info" messages.
                    if let Some(ref p) = prev {
                        if p.address == dev.address {
                            dev.magicpods_head_tracking_api |= p.magicpods_head_tracking_api;
                            if dev.in_ear.is_none() {
                                dev.in_ear = p.in_ear;
                            }
                        }
                    }
                    chosen = Some(dev);
                    break;
                }
            }
        }
        snap.active_device = chosen;
    }

    if let Some(hp) = val.get("headphone") {
        if let Some(mut dev) = parse_device(hp) {
            if dev.connected {
                if let Some(ref p) = snap.active_device {
                    if p.address == dev.address {
                        dev.magicpods_head_tracking_api |= p.magicpods_head_tracking_api;
                        if dev.in_ear.is_none() {
                            dev.in_ear = p.in_ear;
                        }
                    }
                }
                snap.active_device = Some(dev);
            } else if snap
                .active_device
                .as_ref()
                .map(|d| d.address == dev.address)
                .unwrap_or(false)
            {
                snap.active_device = None;
            }
        }
    }

    // MagicPodsCore reports live device capabilities under top-level "info": { "address", "capabilities": {...} }
    if let Some(info) = val.get("info") {
        let addr = info.get("address").and_then(|a| a.as_str());
        if let Some(caps) = info.get("capabilities") {
            let has_ht = caps.get("headTracking").is_some();
            let in_ear = parse_in_ear(caps);

            if let Some(ref mut active) = snap.active_device {
                if addr.is_none() || addr == Some(active.address.as_str()) {
                    if has_ht {
                        active.magicpods_head_tracking_api = true;
                        active.supports_head_tracking = true;
                    }
                    if in_ear.is_some() {
                        active.in_ear = in_ear;
                    }
                }
            } else if let Some(a) = addr {
                snap.active_device = Some(ActiveDevice {
                    name: "AirPods".to_string(),
                    address: a.to_string(),
                    vendor: 76,
                    model: 0,
                    connected: true,
                    in_ear,
                    supports_head_tracking: has_ht,
                    magicpods_head_tracking_api: has_ht,
                    source: "magicpods".to_string(),
                });
            }
        }
    }
}

fn parse_in_ear(caps: &Value) -> Option<bool> {
    if let Some(state) = caps
        .get("earDetectionState")
        .and_then(|e| e.get("selected"))
        .and_then(|v| v.as_i64())
    {
        return Some(state > 0);
    }
    caps.get("earDetection")
        .and_then(|e| e.get("ear"))
        .and_then(|ear| {
            let left = ear.get("left").and_then(|x| x.as_u64()).unwrap_or(0);
            let right = ear.get("right").and_then(|x| x.as_u64()).unwrap_or(0);
            if left == 0 && right == 0 {
                None
            } else {
                Some(true)
            }
        })
}

fn parse_device(v: &Value) -> Option<ActiveDevice> {
    let address = v.get("address")?.as_str()?.to_string();
    let name = v
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Headphones")
        .to_string();
    let vendor = v.get("vendor").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let model = v.get("model").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let connected = v.get("connected").and_then(|b| b.as_bool()).unwrap_or(false);

    let caps = v.get("capabilities");
    let magicpods_head_tracking_api = caps
        .and_then(|c| c.get("headTracking"))
        .is_some();

    // Parse ear detection state if present
    let in_ear = caps
        .and_then(|c| c.get("earDetection"))
        .and_then(|e| e.get("ear"))
        .and_then(|ear| {
            let left = ear.get("left").and_then(|x| x.as_u64()).unwrap_or(0);
            let right = ear.get("right").and_then(|x| x.as_u64()).unwrap_or(0);
            // MagicPodsCore DeviceEarStatus: 0=InEar in AAP or 1=InEar; check string/bool fallback too
            if left == 0 && right == 0 {
                None
            } else {
                Some(true)
            }
        });

    // Apple Vendor ID = 0x004C (76 decimal). AirPods 3/4/Pro/Max support head tracking.
    let supports_head_tracking = vendor == 76 || magicpods_head_tracking_api;

    Some(ActiveDevice {
        name,
        address,
        vendor,
        model,
        connected,
        in_ear,
        supports_head_tracking,
        magicpods_head_tracking_api,
        source: "magicpods".to_string(),
    })
}
