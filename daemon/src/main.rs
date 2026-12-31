mod aap_l2cap;
mod config;
mod deck_imu;
mod hotkey;
mod magicpods;
mod math;
mod opentrack;
mod pipewire;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{broadcast, mpsc, oneshot, watch, Mutex};

use crate::aap_l2cap::{spawn_direct_l2cap_reader, ImuSample};
use crate::config::{
    discover_profiles, ActiveDevice, CodecOption, DaemonConfig, DaemonStatus, ImuSourceMode,
    PoseTelemetry, RecenterHotkey, SpatialMode, TrackingAnchor,
};
use crate::deck_imu::{fuse_airpods_with_deck, spawn_deck_imu_reader, DeckImuHandle};
use crate::hotkey::spawn_gamepad_hotkey_listener;
use crate::magicpods::{
    spawn_magicpods_imu_listener, spawn_magicpods_ws_client, MagicPodsCommand, MagicPodsSnapshot,
};
use crate::math::{
    rotated_speakers_71_with_width, static_speakers_71_with_width, HeadTrackerFilter, Quat,
    SmartRecenterParams,
};
use crate::opentrack::run_opentrack_listener;
use crate::pipewire::{
    cleanup_stale_filter_chains, detect_bluetooth_codec, find_bluetooth_sink_for_mac,
    find_node_id_by_name, has_active_voice_call_stream, move_active_streams_to_sink,
    set_bluetooth_codec, spawn_speaker_test_sweep, PipeWireEngine, PipeWireGraphParams,
    VIRTUAL_SINK_NAME,
};

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ControlRequest {
    GetStatus,
    SetConfig { config: DaemonConfig },
    Recenter,
    SetCodec { profile: String },
    TestSweep,
    Subscribe,
    Shutdown,
}

#[derive(Debug, Serialize)]
struct ControlResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<DaemonStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct RuntimeState {
    config: DaemonConfig,
    assets_dir: PathBuf,
    pw: PipeWireEngine,
    tracker: HeadTrackerFilter,
    pose: PoseTelemetry,
    active_imu_source: String,
    bypass_reason: Option<String>,
    last_error: Option<String>,
    direct_l2cap_stop: Option<oneshot::Sender<()>>,
    direct_l2cap_mac: Option<String>,
    magicpods_ht_enabled_mac: Option<String>,
    last_ht_enable_attempt: Instant,
    magicpods_cmd_tx: mpsc::Sender<MagicPodsCommand>,
    magicpods_rx: watch::Receiver<MagicPodsSnapshot>,
    imu_tx: mpsc::Sender<ImuSample>,
    hotkey_cfg: Arc<RwLock<RecenterHotkey>>,
    deck_imu: Arc<DeckImuHandle>,
    deck_imu_enabled: Arc<AtomicBool>,
    deck_neutral_quat: Option<Quat>,
    recenter_seq: u64,
    event_tx: broadcast::Sender<String>,
    codec_cache: (Instant, Option<String>, Vec<CodecOption>),
    last_imu_sample: Option<Instant>,
    last_pw_update: Instant,
    sample_counter: u32,
    sample_window_start: Instant,
}

impl RuntimeState {
    fn refresh_codec_cache(&mut self, mac: Option<&str>) -> (Option<String>, Vec<CodecOption>) {
        if self.codec_cache.0.elapsed() >= Duration::from_secs(2) {
            let (_, active, opts) = detect_bluetooth_codec(mac);
            self.codec_cache = (Instant::now(), active, opts);
        }
        (self.codec_cache.1.clone(), self.codec_cache.2.clone())
    }

    fn current_status(&mut self) -> DaemonStatus {
        let mp = self.magicpods_rx.borrow().clone();
        let profiles = discover_profiles(&self.assets_dir);
        let mut pose = self.pose;
        if let Some(last) = self.last_imu_sample {
            if last.elapsed() > Duration::from_millis(1500) {
                pose.packets_per_sec = 0.0;
                pose.recentering = false;
            }
        }

        let mut active_device = mp.active_device;
        let mac_for_codec = active_device.as_ref().map(|d| d.address.clone());
        let needs_pactl_codec = active_device
            .as_ref()
            .map(|d| d.connected && d.bluetooth_codec_options.is_empty())
            .unwrap_or(true);

        if needs_pactl_codec {
            let (codec_id, codec_opts) = self.refresh_codec_cache(mac_for_codec.as_deref());
            if let Some(ref mut dev) = active_device {
                if dev.bluetooth_codec.is_none() {
                    dev.bluetooth_codec = codec_id;
                }
                if dev.bluetooth_codec_options.is_empty() {
                    dev.bluetooth_codec_options = codec_opts;
                }
            } else if !codec_opts.is_empty() {
                active_device = Some(ActiveDevice {
                    name: "Bluetooth Audio".to_string(),
                    address: String::new(),
                    vendor: 0,
                    model: 0,
                    connected: true,
                    in_ear: None,
                    ear_status: None,
                    supports_head_tracking: false,
                    magicpods_head_tracking_api: false,
                    magicpods_head_tracking_selected: None,
                    magicpods_owns_connection: None,
                    bluetooth_codec: codec_id,
                    bluetooth_codec_options: codec_opts,
                    source: "pipewire".to_string(),
                });
            }
        }

        DaemonStatus {
            config: self.config.clone(),
            pipewire_active: self.pw.is_active(),
            pipewire_node_id: self.pw.node_id(),
            bypass_reason: self.bypass_reason.clone(),
            target_sink: self.pw.active_target_sink(),
            magicpods_connected: mp.connected,
            active_imu_source: self.active_imu_source.clone(),
            deck_imu_available: self.deck_imu.is_available(),
            deck_imu_active: self.deck_imu_enabled.load(Ordering::Relaxed)
                && self.deck_imu.latest_quat().is_some(),
            recenter_seq: self.recenter_seq,
            active_device,
            pose,
            profiles,
            last_error: self.last_error.clone(),
        }
    }

    fn resolve_sofa_path(&self) -> Option<PathBuf> {
        let profiles = discover_profiles(&self.assets_dir);
        profiles
            .iter()
            .find(|p| p.id == self.config.hrtf_profile)
            .or_else(|| profiles.first())
            .map(|p| p.path.clone())
    }

    fn trigger_recenter(&mut self, source: &str) {
        self.tracker.recenter();
        self.deck_neutral_quat = None;
        self.recenter_seq = self.recenter_seq.saturating_add(1);
        let (az, el) = static_speakers_71_with_width(self.config.stage_width_deg);
        if self.pw.update_speakers(&az, &el, 0.0).is_ok() {
            self.tracker.mark_sent();
        }
        self.pose.yaw_deg = 0.0;
        self.pose.pitch_deg = 0.0;
        self.pose.roll_deg = 0.0;
        self.pose.recentering = false;
        self.last_pw_update = Instant::now() - Duration::from_secs(1);

        let evt = serde_json::json!({
            "event": "recentered",
            "source": source,
            "seq": self.recenter_seq,
        })
        .to_string();
        let _ = self.event_tx.send(evt);
    }

    fn apply_codec(&mut self, profile: &str) -> Result<(), String> {
        let mp = self.magicpods_rx.borrow().clone();
        if mp.connected {
            if let Some(dev) = mp.active_device.as_ref().filter(|d| d.connected) {
                if !dev.address.is_empty() && !dev.bluetooth_codec_options.is_empty() {
                    let _ = self.magicpods_cmd_tx.try_send(
                        MagicPodsCommand::SetBluetoothCodec {
                            address: dev.address.clone(),
                            profile: profile.to_string(),
                        },
                    );
                    self.codec_cache.0 = Instant::now() - Duration::from_secs(10);
                    return Ok(());
                }
            }
        }
        let mac = mp.active_device.as_ref().map(|d| d.address.as_str());
        let res = set_bluetooth_codec(mac, profile);
        self.codec_cache.0 = Instant::now() - Duration::from_secs(10);
        res
    }

    fn reconcile(&mut self) {
        self.reconcile_with_mode(false);
    }

    fn reconcile_with_mode(&mut self, from_background: bool) {
        if let Ok(mut hk) = self.hotkey_cfg.write() {
            *hk = self.config.recenter_hotkey;
        }

        let mp = self.magicpods_rx.borrow().clone();
        let connected_device = mp.active_device.as_ref().filter(|d| d.connected);
        let connected_mac = connected_device.map(|d| d.address.clone());

        if self.config.mode == SpatialMode::Off {
            self.bypass_reason = None;
            self.deck_imu_enabled.store(false, Ordering::Relaxed);
            self.deck_neutral_quat = None;
            self.stop_head_tracking();
            if self.pw.is_active() {
                self.pw.stop();
            }
            self.active_imu_source = "none".to_string();
            self.tracker.recenter();
            self.pose = PoseTelemetry::default();
            self.last_error = None;
            return;
        }

        // Auto-bypass when AirPods/Bluetooth headphones disconnect or are removed from ears,
        // without clobbering the user's preferred SpatialMode.
        let bt_sink = self
            .config
            .target_sink
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| find_bluetooth_sink_for_mac(connected_mac.as_deref()));

        let bypass = if self.config.auto_activate_on_airpods
            && ((mp.connected && connected_device.is_none()) || (!mp.connected && bt_sink.is_none()))
        {
            Some("disconnected".to_string())
        } else if self.config.auto_activate_on_airpods
            && connected_device.and_then(|d| d.magicpods_owns_connection) == Some(false)
        {
            Some("yielded".to_string())
        } else if self.config.pause_on_ear_remove
            && connected_device.and_then(|d| d.in_ear) == Some(false)
        {
            Some("not_worn".to_string())
        } else if has_active_voice_call_stream() {
            Some("voice_call".to_string())
        } else {
            None
        };

        if let Some(reason) = bypass {
            self.bypass_reason = Some(reason);
            self.deck_imu_enabled.store(false, Ordering::Relaxed);
            self.stop_head_tracking();
            if self.pw.is_active() {
                self.pw.stop();
            }
            self.active_imu_source = "paused".to_string();
            self.pose.packets_per_sec = 0.0;
            self.pose.recentering = false;
            self.last_error = None;
            return;
        }
        self.bypass_reason = None;

        let Some(sofa_path) = self.resolve_sofa_path() else {
            self.last_error = Some(format!(
                "No .sofa HRTF profiles found in {}/hrtf",
                self.assets_dir.display()
            ));
            return;
        };

        let graph_params = PipeWireGraphParams {
            sofa_path: &sofa_path,
            target_sink: bt_sink.as_deref(),
            radius: self.config.speaker_radius,
            room_ambience: self.config.room_ambience,
            stage_width_deg: self.config.stage_width_deg,
            lr_balance_db: self.config.lr_balance_db,
            bass_boost_db: self.config.bass_boost_db,
            only_running_streams: from_background,
        };
        match self.pw.ensure_started(&graph_params) {
            Ok(_) => {
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(e);
                return;
            }
        }

        match self.config.mode {
            SpatialMode::Static => {
                self.deck_imu_enabled.store(false, Ordering::Relaxed);
                self.deck_neutral_quat = None;
                self.stop_head_tracking();
                self.active_imu_source = "static".to_string();
                let (az, el) = static_speakers_71_with_width(self.config.stage_width_deg);
                let _ = self
                    .pw
                    .update_speakers(&az, &el, self.config.speaker_radius);
                self.pose = PoseTelemetry::default();
            }
            SpatialMode::HeadTracked => {
                let want_deck = self.config.handheld_screen_lock && self.deck_imu.is_available();
                self.deck_imu_enabled.store(want_deck, Ordering::Relaxed);
                if !want_deck {
                    self.deck_neutral_quat = None;
                }
                self.ensure_head_tracking(&mp, connected_mac.as_deref());
                // Immediately apply stage width / tracking gain / horizon lock updates to the active filter-chain.
                let eff_pitch = if self.config.horizon_lock {
                    0.0
                } else {
                    self.pose.pitch_deg
                };
                let eff_roll = if self.config.horizon_lock {
                    0.0
                } else {
                    self.pose.roll_deg
                };
                let (az, el) = rotated_speakers_71_with_width(
                    self.pose.yaw_deg,
                    eff_pitch,
                    eff_roll,
                    self.config.tracking_gain,
                    self.config.stage_width_deg,
                );
                let _ = self.pw.update_speakers(&az, &el, 0.0);
            }
            SpatialMode::Off => {}
        }
    }

    fn ensure_head_tracking(&mut self, mp: &MagicPodsSnapshot, mac: Option<&str>) {
        let mp_has_ht = mp
            .active_device
            .as_ref()
            .map(|d| d.magicpods_head_tracking_api)
            .unwrap_or(false);
        let mp_ht_selected = mp
            .active_device
            .as_ref()
            .and_then(|d| d.magicpods_head_tracking_selected);

        let use_magicpods = match self.config.imu_source {
            ImuSourceMode::MagicPods => true,
            ImuSourceMode::Auto => mp.connected && mp_has_ht,
            _ => false,
        };

        let use_direct_l2cap = match self.config.imu_source {
            ImuSourceMode::DirectL2cap => true,
            ImuSourceMode::Auto => !mp.connected,
            _ => false,
        };

        if use_magicpods {
            self.stop_direct_l2cap();
            if let Some(m) = mac {
                // Re-send headTracking=true if we haven't enabled this MAC yet OR MagicPodsCore
                // explicitly reports headTracking.selected == false (e.g. after reconnect/codec switch).
                let needs_enable = self.magicpods_ht_enabled_mac.as_deref() != Some(m)
                    || (mp_ht_selected == Some(false)
                        && self.last_ht_enable_attempt.elapsed() >= Duration::from_secs(2));
                if needs_enable {
                    let _ = self.magicpods_cmd_tx.try_send(
                        MagicPodsCommand::SetHeadTracking {
                            address: m.to_string(),
                            enabled: true,
                        },
                    );
                    self.magicpods_ht_enabled_mac = Some(m.to_string());
                    self.last_ht_enable_attempt = Instant::now();
                }
            } else {
                // Device disconnected — clear cached MAC so reconnect always re-enables head tracking.
                self.magicpods_ht_enabled_mac = None;
            }
            self.active_imu_source = "magicpods_core".to_string();
        } else if use_direct_l2cap {
            self.disable_magicpods_ht();
            if let Some(m) = mac {
                if self.direct_l2cap_mac.as_deref() != Some(m) {
                    self.stop_direct_l2cap();
                    let stop = spawn_direct_l2cap_reader(m.to_string(), self.imu_tx.clone());
                    self.direct_l2cap_stop = Some(stop);
                    self.direct_l2cap_mac = Some(m.to_string());
                }
            } else {
                self.stop_direct_l2cap();
            }
            self.active_imu_source = "direct_l2cap".to_string();
        } else if self.config.imu_source == ImuSourceMode::OpenTrack {
            self.stop_head_tracking();
            self.active_imu_source = "opentrack_udp".to_string();
        } else {
            // MagicPods is running without the head-tracking patch yet: listen passively on
            // magicpods-imu.sock and OpenTrack UDP without fighting MagicPodsCore for 0x1001.
            self.stop_direct_l2cap();
            if !mp.connected || mac.is_none() {
                self.magicpods_ht_enabled_mac = None;
            }
            self.active_imu_source = "waiting_for_imu".to_string();
        }
    }

    /// Handle wake from system suspend (S3 / s2idle) without waking warm-yielded Bluetooth sinks.
    fn handle_system_resume(&mut self) {
        eprintln!("[spatialpods-daemon] system resume detected; refreshing PipeWire & IMU state");
        self.magicpods_ht_enabled_mac = None;
        self.last_imu_sample = None;
        self.pose.packets_per_sec = 0.0;
        self.pose.recentering = false;
        self.codec_cache.0 = Instant::now() - Duration::from_secs(10);

        if self.pw.is_active() {
            let target_missing = self
                .pw
                .active_target_sink()
                .map(|name| find_node_id_by_name(&name).is_none())
                .unwrap_or(false);
            if target_missing {
                self.pw.stop();
            }
        }
        self.reconcile_with_mode(true);
        self.check_imu_health();
    }

    /// Recover from silent IMU stalls (e.g. AirPods stopped sending DEVMOTION6 after a codec switch
    /// or ear re-seat while MagicPodsCore still thinks headTracking.selected == true).
    fn check_imu_health(&mut self) {
        if self.config.mode != SpatialMode::HeadTracked || self.bypass_reason.is_some() {
            return;
        }
        let mp = self.magicpods_rx.borrow().clone();
        let Some(dev) = mp.active_device.as_ref().filter(|d| d.connected) else {
            self.magicpods_ht_enabled_mac = None;
            return;
        };
        if !mp.connected || !dev.magicpods_head_tracking_api || dev.in_ear == Some(false) {
            return;
        }
        let stale = self
            .last_imu_sample
            .map(|t| t.elapsed() >= Duration::from_secs(5))
            .unwrap_or(true);
        if !stale || self.last_ht_enable_attempt.elapsed() < Duration::from_secs(8) {
            return;
        }

        if dev.magicpods_head_tracking_selected == Some(false) {
            let _ = self.magicpods_cmd_tx.try_send(
                MagicPodsCommand::SetHeadTracking {
                    address: dev.address.clone(),
                    enabled: true,
                },
            );
        } else {
            // Pulse false -> wait 250ms -> true asynchronously so AirPods firmware cleanly
            // processes the stop before restarting the AAP 0x17 DEVMOTION6 stream.
            let tx = self.magicpods_cmd_tx.clone();
            let addr = dev.address.clone();
            tokio::spawn(async move {
                let _ = tx
                    .send(MagicPodsCommand::SetHeadTracking {
                        address: addr.clone(),
                        enabled: false,
                    })
                    .await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                let _ = tx
                    .send(MagicPodsCommand::SetHeadTracking {
                        address: addr,
                        enabled: true,
                    })
                    .await;
            });
        }
        self.magicpods_ht_enabled_mac = Some(dev.address.clone());
        self.last_ht_enable_attempt = Instant::now();
    }

    fn stop_head_tracking(&mut self) {
        self.stop_direct_l2cap();
        self.disable_magicpods_ht();
    }

    fn stop_direct_l2cap(&mut self) {
        if let Some(stop) = self.direct_l2cap_stop.take() {
            let _ = stop.send(());
        }
        self.direct_l2cap_mac = None;
    }

    fn disable_magicpods_ht(&mut self) {
        if let Some(mac) = self.magicpods_ht_enabled_mac.take() {
            let _ = self.magicpods_cmd_tx.try_send(
                MagicPodsCommand::SetHeadTracking {
                    address: mac,
                    enabled: false,
                },
            );
        }
    }

    fn handle_imu_sample(&mut self, sample: ImuSample) {
        if self.config.mode != SpatialMode::HeadTracked || self.bypass_reason.is_some() {
            return;
        }

        let now = Instant::now();
        let dt = self
            .last_imu_sample
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.001, 0.25))
            .unwrap_or(0.02);
        self.last_imu_sample = Some(now);
        self.active_imu_source = sample.source.to_string();

        self.sample_counter += 1;
        let elapsed = now.duration_since(self.sample_window_start).as_secs_f32();
        if elapsed >= 1.0 {
            self.pose.packets_per_sec = self.sample_counter as f32 / elapsed;
            self.sample_counter = 0;
            self.sample_window_start = now;
        }

        let recenter_params = SmartRecenterParams {
            enabled: self.config.smart_auto_recenter
                || self.config.anchor == TrackingAnchor::AutoRecenter,
            delay_secs: self.config.auto_recenter_delay_secs,
            glide_secs: self.config.auto_recenter_secs,
            horizon_lock: self.config.horizon_lock,
        };

        let (yaw, pitch, roll, changed) = if let Some(mut q) = sample.quat {
            // Fuse with Steam Deck built-in IMU when handheld screen lock is enabled & streaming.
            if self.config.handheld_screen_lock {
                if let Some(q_deck) = self.deck_imu.latest_quat() {
                    let q_deck_neutral = *self.deck_neutral_quat.get_or_insert(q_deck);
                    q = fuse_airpods_with_deck(q, q_deck, q_deck_neutral);
                }
            }
            self.tracker.update_quat(
                q,
                dt,
                recenter_params,
                self.config.invert_yaw,
                self.config.invert_pitch,
            )
        } else {
            let raw_yaw = if self.config.invert_yaw {
                -sample.yaw_deg
            } else {
                sample.yaw_deg
            };
            let raw_pitch = if self.config.invert_pitch {
                -sample.pitch_deg
            } else {
                sample.pitch_deg
            };
            self.tracker
                .update(raw_yaw, raw_pitch, sample.roll_deg, dt, recenter_params)
        };

        self.pose.yaw_deg = yaw;
        self.pose.pitch_deg = if self.config.horizon_lock { 0.0 } else { pitch };
        self.pose.roll_deg = if self.config.horizon_lock { 0.0 } else { roll };
        self.pose.calibrated = self.tracker.is_calibrated();
        self.pose.recentering = self.tracker.is_recentering();

        // Cap PipeWire convolver reloads to ~25 Hz (40ms) and skip unchanged Radius.
        // Only mark the pose as sent when we actually push it to PipeWire so final resting
        // poses are never dropped between rate-limit ticks.
        let update_interval_ok = now.duration_since(self.last_pw_update) >= Duration::from_millis(40);
        if changed && update_interval_ok && self.pw.is_active() {
            let eff_pitch = if self.config.horizon_lock { 0.0 } else { pitch };
            let eff_roll = if self.config.horizon_lock { 0.0 } else { roll };
            let (az, el) = rotated_speakers_71_with_width(
                yaw,
                eff_pitch,
                eff_roll,
                self.config.tracking_gain,
                self.config.stage_width_deg,
            );
            if self.pw.update_speakers(&az, &el, 0.0).is_ok() {
                self.tracker.mark_sent();
                self.last_pw_update = now;
            }
        }
    }
}

fn default_control_socket() -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(runtime).join("spatialpods.sock")
}

/// Ensure only one spatialpods-daemon instance owns the runtime socket and PipeWire filter-chain.
fn enforce_single_instance() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let pid_path = PathBuf::from(runtime).join("spatialpods-daemon.pid");
    let my_pid = std::process::id();

    if let Ok(text) = std::fs::read_to_string(&pid_path) {
        if let Ok(old_pid) = text.trim().parse::<u32>() {
            if old_pid != my_pid && old_pid > 1 {
                unsafe {
                    libc::kill(old_pid as libc::pid_t, libc::SIGTERM);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    let _ = std::fs::write(&pid_path, format!("{my_pid}\n"));
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut assets_dir = PathBuf::from("./assets");
    let mut socket_path = default_control_socket();
    let mut smoke_test = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--assets-dir" if i + 1 < args.len() => {
                assets_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--socket" if i + 1 < args.len() => {
                socket_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--smoke-test" => {
                smoke_test = true;
                i += 1;
            }
            _ => i += 1,
        }
    }

    if smoke_test {
        run_smoke_test(&assets_dir);
        return;
    }

    enforce_single_instance();
    cleanup_stale_filter_chains();

    let (mp_state_tx, mp_state_rx) = watch::channel(MagicPodsSnapshot::default());
    let (mp_cmd_tx, mp_cmd_rx) = mpsc::channel::<MagicPodsCommand>(16);
    let (imu_tx, mut imu_rx) = mpsc::channel::<ImuSample>(128);
    let (recenter_tx, mut recenter_rx) = mpsc::channel::<&'static str>(8);
    let (event_tx, _) = broadcast::channel::<String>(32);

    let hotkey_cfg = Arc::new(RwLock::new(DaemonConfig::default().recenter_hotkey));
    let deck_imu = DeckImuHandle::new();
    let deck_imu_enabled = Arc::new(AtomicBool::new(false));

    spawn_magicpods_ws_client(mp_state_tx, mp_cmd_rx);
    spawn_magicpods_imu_listener(imu_tx.clone());
    spawn_gamepad_hotkey_listener(hotkey_cfg.clone(), recenter_tx.clone());
    spawn_deck_imu_reader(deck_imu.clone(), deck_imu_enabled.clone());

    let default_ot_port = DaemonConfig::default().opentrack_port;
    tokio::spawn(run_opentrack_listener(default_ot_port, imu_tx.clone()));

    let state = Arc::new(Mutex::new(RuntimeState {
        config: DaemonConfig::default(),
        assets_dir,
        pw: PipeWireEngine::new(),
        tracker: HeadTrackerFilter::new(),
        pose: PoseTelemetry::default(),
        active_imu_source: "none".to_string(),
        bypass_reason: None,
        last_error: None,
        direct_l2cap_stop: None,
        direct_l2cap_mac: None,
        magicpods_ht_enabled_mac: None,
        last_ht_enable_attempt: Instant::now() - Duration::from_secs(30),
        magicpods_cmd_tx: mp_cmd_tx,
        magicpods_rx: mp_state_rx.clone(),
        imu_tx,
        hotkey_cfg,
        deck_imu,
        deck_imu_enabled,
        deck_neutral_quat: None,
        recenter_seq: 0,
        event_tx: event_tx.clone(),
        codec_cache: (
            Instant::now() - Duration::from_secs(10),
            None,
            Vec::new(),
        ),
        last_imu_sample: None,
        last_pw_update: Instant::now() - Duration::from_secs(1),
        sample_counter: 0,
        sample_window_start: Instant::now(),
    }));

    // IMU consumer task
    let state_imu = state.clone();
    tokio::spawn(async move {
        while let Some(sample) = imu_rx.recv().await {
            let mut st = state_imu.lock().await;
            st.handle_imu_sample(sample);
        }
    });

    // Gamepad hotkey + SIGUSR1 instant recenter consumer
    let state_recenter = state.clone();
    tokio::spawn(async move {
        let mut sigusr1 = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1()).ok();
        loop {
            tokio::select! {
                Some(src) = recenter_rx.recv() => {
                    let mut st = state_recenter.lock().await;
                    if st.config.mode == SpatialMode::HeadTracked && st.bypass_reason.is_none() {
                        st.trigger_recenter(src);
                    }
                }
                _ = async {
                    if let Some(ref mut s) = sigusr1 {
                        s.recv().await
                    } else {
                        std::future::pending::<Option<()>>().await
                    }
                } => {
                    let mut st = state_recenter.lock().await;
                    if st.config.mode == SpatialMode::HeadTracked && st.bypass_reason.is_none() {
                        st.trigger_recenter("sigusr1");
                    }
                }
            }
        }
    });

    // Periodic reconciliation, sleep/resume detector & MagicPods state watcher
    let state_watch = state.clone();
    let mut mp_watch = mp_state_rx;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3));
        let mut last_mono = Instant::now();
        let mut last_wall = SystemTime::now();
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now_mono = Instant::now();
                    let now_wall = SystemTime::now();
                    let mono_dt = now_mono.duration_since(last_mono).as_secs_f64();
                    let wall_dt = now_wall
                        .duration_since(last_wall)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(mono_dt);
                    last_mono = now_mono;
                    last_wall = now_wall;

                    let mut st = state_watch.lock().await;
                    // On Linux, CLOCK_MONOTONIC pauses during suspend while CLOCK_REALTIME advances.
                    if wall_dt - mono_dt > 8.0 {
                        st.handle_system_resume();
                    } else {
                        if st.config.mode != SpatialMode::Off {
                            st.reconcile_with_mode(true);
                        }
                        st.check_imu_health();
                    }
                }
                changed = mp_watch.changed() => {
                    if changed.is_err() { break; }
                    let mut st = state_watch.lock().await;
                    st.reconcile_with_mode(true);
                }
            }
        }
    });

    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    let listener = UnixListener::bind(&socket_path).expect("failed to bind spatialpods.sock");
    // Allow Decky's root Python backend and deck user to communicate over the runtime socket.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o660));
    }

    eprintln!(
        "[spatialpods-daemon] listening on {}",
        socket_path.display()
    );

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let shutdown_tx = Arc::new(Mutex::new(Some(shutdown_tx)));

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = &mut shutdown_rx => break,
            accept = listener.accept() => {
                let Ok((stream, _)) = accept else { continue };
                let st = state.clone();
                let sd = shutdown_tx.clone();
                let ev_tx = event_tx.clone();
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut lines = BufReader::new(read_half).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let parsed = serde_json::from_str::<ControlRequest>(&line);
                        if matches!(parsed, Ok(ControlRequest::Subscribe)) {
                            let mut rx = ev_tx.subscribe();
                            let ack = "{\"ok\":true,\"subscribed\":true}\n";
                            if write_half.write_all(ack.as_bytes()).await.is_err() {
                                break;
                            }
                            while let Ok(msg) = rx.recv().await {
                                let mut out = msg;
                                out.push('\n');
                                if write_half.write_all(out.as_bytes()).await.is_err() {
                                    break;
                                }
                            }
                            break;
                        }

                        let resp = match parsed {
                            Ok(ControlRequest::GetStatus) => {
                                let mut guard = st.lock().await;
                                ControlResponse {
                                    ok: true,
                                    status: Some(guard.current_status()),
                                    error: None,
                                }
                            }
                            Ok(ControlRequest::SetConfig { config }) => {
                                let mut guard = st.lock().await;
                                guard.config = config;
                                guard.reconcile();
                                ControlResponse {
                                    ok: true,
                                    status: Some(guard.current_status()),
                                    error: None,
                                }
                            }
                            Ok(ControlRequest::Recenter) => {
                                let mut guard = st.lock().await;
                                guard.trigger_recenter("ui");
                                ControlResponse {
                                    ok: true,
                                    status: Some(guard.current_status()),
                                    error: None,
                                }
                            }
                            Ok(ControlRequest::SetCodec { profile }) => {
                                let mut guard = st.lock().await;
                                match guard.apply_codec(&profile) {
                                    Ok(()) => {
                                        // WirePlumber recreates bluez_output.* ~500-800ms after a codec switch;
                                        // schedule a delayed re-reconcile & stream check so audio stays seamless.
                                        let st_delay = st.clone();
                                        tokio::spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(1000)).await;
                                            let mut g = st_delay.lock().await;
                                            g.codec_cache.0 = Instant::now() - Duration::from_secs(10);
                                            g.reconcile();
                                            if g.pw.is_active() {
                                                move_active_streams_to_sink(VIRTUAL_SINK_NAME);
                                            }
                                        });
                                        ControlResponse {
                                            ok: true,
                                            status: Some(guard.current_status()),
                                            error: None,
                                        }
                                    }
                                    Err(e) => ControlResponse {
                                        ok: false,
                                        status: Some(guard.current_status()),
                                        error: Some(e),
                                    },
                                }
                            }
                            Ok(ControlRequest::TestSweep) => {
                                let mut guard = st.lock().await;
                                if !guard.pw.is_active() {
                                    ControlResponse {
                                        ok: false,
                                        status: Some(guard.current_status()),
                                        error: Some("Enable Static or Head-Tracked mode before running the 7.1 speaker test".to_string()),
                                    }
                                } else {
                                    match spawn_speaker_test_sweep() {
                                        Ok(()) => ControlResponse {
                                            ok: true,
                                            status: Some(guard.current_status()),
                                            error: None,
                                        },
                                        Err(e) => ControlResponse {
                                            ok: false,
                                            status: Some(guard.current_status()),
                                            error: Some(e),
                                        },
                                    }
                                }
                            }
                            Ok(ControlRequest::Shutdown) => {
                                if let Some(tx) = sd.lock().await.take() {
                                    let _ = tx.send(());
                                }
                                ControlResponse {
                                    ok: true,
                                    status: None,
                                    error: None,
                                }
                            }
                            Ok(ControlRequest::Subscribe) => unreachable!(),
                            Err(e) => ControlResponse {
                                ok: false,
                                status: None,
                                error: Some(format!("invalid request: {e}")),
                            },
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            if write_half.write_all(out.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
        }
    }

    let mut guard = state.lock().await;
    guard.deck_imu_enabled.store(false, Ordering::Relaxed);
    guard.stop_head_tracking();
    guard.pw.stop();
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
}

fn run_smoke_test(assets_dir: &Path) {
    let profiles = discover_profiles(assets_dir);
    assert!(
        !profiles.is_empty(),
        "no SOFA profiles found under {}",
        assets_dir.display()
    );
    let sofa = profiles
        .iter()
        .find(|p| p.id == "ku100_thk")
        .unwrap_or(&profiles[0])
        .path
        .clone();
    println!("Smoke testing PipeWire SOFA engine with {}", sofa.display());
    let mut pw = PipeWireEngine::new();
    let params = PipeWireGraphParams {
        sofa_path: &sofa,
        target_sink: None,
        radius: 2.5,
        room_ambience: 0.35,
        stage_width_deg: 42.0,
        lr_balance_db: 0.0,
        bass_boost_db: 1.5,
        only_running_streams: false,
    };
    let node_id = pw
        .ensure_started(&params)
        .expect("failed to start PipeWire 7.1 SOFA virtual sink");
    println!("Virtual 7.1 sink active (node_id={node_id})");

    let (az, el) = rotated_speakers_71_with_width(35.0, 12.0, 0.0, 1.0, 42.0);
    pw.update_speakers(&az, &el, 2.0)
        .expect("failed to push live speaker rotation over libpipewire");
    pw.update_balance(1.0, 0.9)
        .expect("failed to push live L/R balance over libpipewire");
    pw.update_eq_low(2.0)
        .expect("failed to push live bass warmth EQ over libpipewire");
    println!(
        "Live speaker + balance + bass EQ update succeeded (center speaker rotated to az={:.1}°, el={:.1}°)",
        az[2], el[2]
    );

    pw.stop();
    println!("Clean shutdown OK");
}
