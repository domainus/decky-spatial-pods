mod aap_l2cap;
mod config;
mod magicpods;
mod math;
mod opentrack;
mod pipewire;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, oneshot, watch, Mutex};

use crate::aap_l2cap::{spawn_direct_l2cap_reader, ImuSample};
use crate::config::{
    discover_profiles, DaemonConfig, DaemonStatus, ImuSourceMode, PoseTelemetry, SpatialMode,
    TrackingAnchor,
};
use crate::magicpods::{
    spawn_magicpods_imu_listener, spawn_magicpods_ws_client, MagicPodsCommand, MagicPodsSnapshot,
};
use crate::math::{rotated_speakers_71, static_speakers_71, HeadTrackerFilter, SmartRecenterParams};
use crate::opentrack::run_opentrack_listener;
use crate::pipewire::{cleanup_stale_filter_chains, find_bluetooth_sink_for_mac, PipeWireEngine};

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ControlRequest {
    GetStatus,
    SetConfig { config: DaemonConfig },
    Recenter,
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
    last_error: Option<String>,
    direct_l2cap_stop: Option<oneshot::Sender<()>>,
    direct_l2cap_mac: Option<String>,
    magicpods_ht_enabled_mac: Option<String>,
    magicpods_cmd_tx: mpsc::Sender<MagicPodsCommand>,
    magicpods_rx: watch::Receiver<MagicPodsSnapshot>,
    imu_tx: mpsc::Sender<ImuSample>,
    last_imu_sample: Option<Instant>,
    last_pw_update: Instant,
    sample_counter: u32,
    sample_window_start: Instant,
}

impl RuntimeState {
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
        DaemonStatus {
            config: self.config.clone(),
            pipewire_active: self.pw.is_active(),
            pipewire_node_id: self.pw.node_id(),
            target_sink: self.pw.active_target_sink(),
            magicpods_connected: mp.connected,
            active_imu_source: self.active_imu_source.clone(),
            active_device: mp.active_device,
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

    fn reconcile(&mut self) {
        let mp = self.magicpods_rx.borrow().clone();
        let connected_mac = mp
            .active_device
            .as_ref()
            .filter(|d| d.connected)
            .map(|d| d.address.clone());

        let effective_mode = self.config.mode;

        if effective_mode == SpatialMode::Off {
            self.stop_head_tracking();
            if self.pw.is_active() {
                self.pw.stop();
            }
            self.active_imu_source = "none".to_string();
            self.pose.packets_per_sec = 0.0;
            self.last_error = None;
            return;
        }

        let Some(sofa_path) = self.resolve_sofa_path() else {
            self.last_error = Some(format!(
                "No .sofa HRTF profiles found in {}/hrtf",
                self.assets_dir.display()
            ));
            return;
        };

        let target_sink = self
            .config
            .target_sink
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| find_bluetooth_sink_for_mac(connected_mac.as_deref()));

        match self.pw.ensure_started(
            &sofa_path,
            target_sink.as_deref(),
            self.config.speaker_radius,
            self.config.room_ambience,
        ) {
            Ok(_) => {
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(e);
                return;
            }
        }

        match effective_mode {
            SpatialMode::Static => {
                self.stop_head_tracking();
                self.active_imu_source = "static".to_string();
                let (az, el) = static_speakers_71();
                let _ = self.pw.update_speakers(&az, &el, self.config.speaker_radius);
                self.pose = PoseTelemetry::default();
            }
            SpatialMode::HeadTracked => {
                self.ensure_head_tracking(&mp, connected_mac.as_deref());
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
                if self.magicpods_ht_enabled_mac.as_deref() != Some(m) {
                    let _ = self.magicpods_cmd_tx.try_send(
                        MagicPodsCommand::SetHeadTracking {
                            address: m.to_string(),
                            enabled: true,
                        },
                    );
                    self.magicpods_ht_enabled_mac = Some(m.to_string());
                }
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
            }
            self.active_imu_source = "direct_l2cap".to_string();
        } else if self.config.imu_source == ImuSourceMode::OpenTrack {
            self.stop_head_tracking();
            self.active_imu_source = "opentrack_udp".to_string();
        } else {
            // MagicPods is running without the head-tracking patch yet: listen passively on
            // magicpods-imu.sock and OpenTrack UDP without fighting MagicPodsCore for 0x1001.
            self.stop_direct_l2cap();
            self.active_imu_source = "waiting_for_imu".to_string();
        }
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
        if self.config.mode != SpatialMode::HeadTracked {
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
        };

        let (yaw, pitch, roll, changed) = if let Some(q) = sample.quat {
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
            let (az, el) = rotated_speakers_71(yaw, eff_pitch, eff_roll, self.config.tracking_gain);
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

    spawn_magicpods_ws_client(mp_state_tx, mp_cmd_rx);
    spawn_magicpods_imu_listener(imu_tx.clone());

    let default_ot_port = DaemonConfig::default().opentrack_port;
    tokio::spawn(run_opentrack_listener(default_ot_port, imu_tx.clone()));

    let state = Arc::new(Mutex::new(RuntimeState {
        config: DaemonConfig::default(),
        assets_dir,
        pw: PipeWireEngine::new(),
        tracker: HeadTrackerFilter::new(),
        pose: PoseTelemetry::default(),
        active_imu_source: "none".to_string(),
        last_error: None,
        direct_l2cap_stop: None,
        direct_l2cap_mac: None,
        magicpods_ht_enabled_mac: None,
        magicpods_cmd_tx: mp_cmd_tx,
        magicpods_rx: mp_state_rx.clone(),
        imu_tx,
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

    // Periodic reconciliation & MagicPods state watcher
    let state_watch = state.clone();
    let mut mp_watch = mp_state_rx;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3));
        let mut was_device_connected = false;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let mut st = state_watch.lock().await;
                    if st.config.mode != SpatialMode::Off && !st.pw.is_active() {
                        st.reconcile();
                    }
                }
                changed = mp_watch.changed() => {
                    if changed.is_err() { break; }
                    let mut st = state_watch.lock().await;
                    let mp_snap = st.magicpods_rx.borrow().clone();
                    let device_connected = mp_snap
                        .active_device
                        .as_ref()
                        .map(|d| d.connected)
                        .unwrap_or(false);
                    if st.config.auto_activate_on_airpods && mp_snap.connected {
                        if device_connected && !was_device_connected && st.config.mode == SpatialMode::Off {
                            st.config.mode = SpatialMode::Static;
                        } else if !device_connected && was_device_connected && st.config.mode != SpatialMode::Off {
                            st.config.mode = SpatialMode::Off;
                        }
                    }
                    if mp_snap.connected {
                        was_device_connected = device_connected;
                    }
                    st.reconcile();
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
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut lines = BufReader::new(read_half).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let resp = match serde_json::from_str::<ControlRequest>(&line) {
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
                                guard.tracker.recenter();
                                let (az, el) = static_speakers_71();
                                if guard.pw.update_speakers(&az, &el, 0.0).is_ok() {
                                    guard.tracker.mark_sent();
                                }
                                guard.last_pw_update = Instant::now() - Duration::from_secs(1);
                                ControlResponse {
                                    ok: true,
                                    status: Some(guard.current_status()),
                                    error: None,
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
    guard.stop_head_tracking();
    guard.pw.stop();
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
}

fn run_smoke_test(assets_dir: &PathBuf) {
    let profiles = discover_profiles(assets_dir);
    assert!(
        !profiles.is_empty(),
        "no SOFA profiles found under {}",
        assets_dir.display()
    );
    let sofa = &profiles[0].path;
    println!("Smoke testing PipeWire SOFA engine with {}", sofa.display());
    let mut pw = PipeWireEngine::new();
    let node_id = pw
        .ensure_started(sofa, None, 2.5, 0.35)
        .expect("failed to start PipeWire 7.1 SOFA virtual sink");
    println!("Virtual 7.1 sink active (node_id={node_id})");

    let (az, el) = rotated_speakers_71(35.0, 12.0, 0.0, 1.0);
    pw.update_speakers(&az, &el, 2.0)
        .expect("failed to push live speaker rotation over libpipewire");
    println!(
        "Live speaker update succeeded (center speaker rotated to az={:.1}°, el={:.1}°)",
        az[2], el[2]
    );

    pw.stop();
    println!("Clean shutdown OK");
}
