use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialMode {
    Off,
    Static,
    HeadTracked,
}

impl Default for SpatialMode {
    fn default() -> Self {
        Self::Off
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackingAnchor {
    FixedScreen,
    AutoRecenter,
}

impl Default for TrackingAnchor {
    fn default() -> Self {
        Self::FixedScreen
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImuSourceMode {
    Auto,
    MagicPods,
    DirectL2cap,
    OpenTrack,
}

impl Default for ImuSourceMode {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    pub mode: SpatialMode,
    pub hrtf_profile: String,
    pub anchor: TrackingAnchor,
    pub smart_auto_recenter: bool,
    pub auto_recenter_delay_secs: f32,
    pub auto_recenter_secs: f32,
    pub tracking_gain: f32,
    pub speaker_radius: f32,
    pub room_ambience: f32,
    pub horizon_lock: bool,
    pub invert_yaw: bool,
    pub invert_pitch: bool,
    pub imu_source: ImuSourceMode,
    pub opentrack_port: u16,
    pub auto_activate_on_airpods: bool,
    pub pause_on_ear_remove: bool,
    pub target_sink: Option<String>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            mode: SpatialMode::Off,
            hrtf_profile: "sadie_h20".to_string(),
            anchor: TrackingAnchor::FixedScreen,
            smart_auto_recenter: true,
            auto_recenter_delay_secs: 3.0,
            auto_recenter_secs: 4.0,
            tracking_gain: 1.0,
            speaker_radius: 2.5,
            room_ambience: 0.10,
            horizon_lock: true,
            invert_yaw: false,
            invert_pitch: false,
            imu_source: ImuSourceMode::Auto,
            opentrack_port: 4242,
            auto_activate_on_airpods: false,
            pause_on_ear_remove: true,
            target_sink: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HrtfProfile {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub builtin: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveDevice {
    pub name: String,
    pub address: String,
    pub vendor: u32,
    pub model: u32,
    pub connected: bool,
    pub in_ear: Option<bool>,
    pub supports_head_tracking: bool,
    pub magicpods_head_tracking_api: bool,
    pub source: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PoseTelemetry {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub roll_deg: f32,
    pub calibrated: bool,
    pub recentering: bool,
    pub packets_per_sec: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub config: DaemonConfig,
    pub pipewire_active: bool,
    pub pipewire_node_id: u32,
    pub target_sink: Option<String>,
    pub magicpods_connected: bool,
    pub active_imu_source: String,
    pub active_device: Option<ActiveDevice>,
    pub pose: PoseTelemetry,
    pub profiles: Vec<HrtfProfile>,
    pub last_error: Option<String>,
}

/// Wider cinema 7.1 surround layout in SOFA spherical convention:
/// Azimuth: 0° front, +90° left, 180° back, 270° (-90°) right.
/// Order matches `SPEAKER_PREFIXES` in `csrc/pw_bridge.c`:
/// FL, FR, FC, RL, RR, SL, SR.
pub const BASE_SPEAKERS_71: [(f32, f32); 7] = [
    (40.0, 0.0),  // spFL (wider front stage for out-of-head imaging)
    (320.0, 0.0), // spFR
    (0.0, 0.0),   // spFC
    (140.0, 0.0), // spRL
    (220.0, 0.0), // spRR
    (95.0, 0.0),  // spSL
    (265.0, 0.0), // spSR
];

pub fn discover_profiles(assets_dir: &Path) -> Vec<HrtfProfile> {
    let mut profiles = Vec::new();
    let builtin_dir = assets_dir.join("hrtf");
    scan_sofa_dir(&builtin_dir, true, &mut profiles);

    if let Ok(home) = std::env::var("HOME") {
        let user_dir = PathBuf::from(home).join(".config/spatialpods/hrtf");
        scan_sofa_dir(&user_dir, false, &mut profiles);
    }

    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    profiles
}

fn scan_sofa_dir(dir: &Path, builtin: bool, out: &mut Vec<HrtfProfile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_sofa = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("sofa"))
            .unwrap_or(false);
        if !is_sofa {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let id = stem.to_string();
        let name = match stem {
            "mit_kemar_normal" => "Neutral Studio (MIT KEMAR)".to_string(),
            "ircam_listen_1002" => "Natural Balanced (IRCAM LISTEN)".to_string(),
            "sadie_h20" => "Cinema Room (SADIE II H20)".to_string(),
            other => other.replace('_', " "),
        };
        out.push(HrtfProfile {
            id,
            name,
            path,
            builtin,
        });
    }
}
