use std::ffi::{c_float, c_int, CString};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::CodecOption;
use crate::magicpods::short_codec_label;
use crate::math::speakers_for_stage_width;

#[repr(C)]
struct SpPwBridge {
    _private: [u8; 0],
}

extern "C" {
    fn sp_pw_new(target_node_name: *const std::ffi::c_char) -> *mut SpPwBridge;
    fn sp_pw_free(bridge: *mut SpPwBridge);
    fn sp_pw_get_node_id(bridge: *mut SpPwBridge) -> u32;
    fn sp_pw_is_connected(bridge: *mut SpPwBridge) -> c_int;
    fn sp_pw_update_speakers(
        bridge: *mut SpPwBridge,
        az: *const c_float,
        el: *const c_float,
        radius: c_float,
    ) -> c_int;
    fn sp_pw_update_ambience(
        bridge: *mut SpPwBridge,
        er_same: c_float,
        er_cross: c_float,
    ) -> c_int;
    fn sp_pw_update_balance(
        bridge: *mut SpPwBridge,
        gain_l: c_float,
        gain_r: c_float,
    ) -> c_int;
    fn sp_pw_update_eq_low(bridge: *mut SpPwBridge, low_db: c_float) -> c_int;
}

pub const VIRTUAL_SINK_NAME: &str = "spatialpods_virtual_71";

pub struct PwParamClient {
    ptr: *mut SpPwBridge,
}

// SpPwBridge synchronizes all PipeWire access internally via pw_thread_loop_lock.
unsafe impl Send for PwParamClient {}
unsafe impl Sync for PwParamClient {}

impl PwParamClient {
    pub fn connect(node_name: &str) -> Option<Self> {
        let cname = CString::new(node_name).ok()?;
        let ptr = unsafe { sp_pw_new(cname.as_ptr()) };
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    pub fn node_id(&self) -> u32 {
        unsafe { sp_pw_get_node_id(self.ptr) }
    }

    pub fn is_connected(&self) -> bool {
        unsafe { sp_pw_is_connected(self.ptr) != 0 }
    }

    pub fn update_speakers(&self, az: &[f32; 7], el: &[f32; 7], radius: f32) -> Result<(), i32> {
        let rc = unsafe { sp_pw_update_speakers(self.ptr, az.as_ptr(), el.as_ptr(), radius) };
        // PipeWire SPA returns >= 0 on success (including SPA_RESULT_ASYNC_SEQ bit 0x40000000).
        if rc >= 0 {
            Ok(())
        } else {
            Err(rc)
        }
    }

    pub fn update_ambience(&self, er_same: f32, er_cross: f32) -> Result<(), i32> {
        let rc = unsafe { sp_pw_update_ambience(self.ptr, er_same, er_cross) };
        if rc >= 0 {
            Ok(())
        } else {
            Err(rc)
        }
    }

    pub fn update_balance(&self, gain_l: f32, gain_r: f32) -> Result<(), i32> {
        let rc = unsafe { sp_pw_update_balance(self.ptr, gain_l, gain_r) };
        if rc >= 0 {
            Ok(())
        } else {
            Err(rc)
        }
    }

    pub fn update_eq_low(&self, low_db: f32) -> Result<(), i32> {
        let rc = unsafe { sp_pw_update_eq_low(self.ptr, low_db) };
        if rc >= 0 {
            Ok(())
        } else {
            Err(rc)
        }
    }
}

impl Drop for PwParamClient {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { sp_pw_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct PipeWireEngine {
    child: Option<Child>,
    bridge: Option<PwParamClient>,
    active_sofa: Option<PathBuf>,
    active_target_sink: Option<String>,
    active_ambience_pct: i32,
    active_balance_tenth_db: i32,
    active_bass_tenth_db: i32,
    previous_default_sink: Option<String>,
    conf_path: PathBuf,
}

pub struct PipeWireGraphParams<'a> {
    pub sofa_path: &'a Path,
    pub target_sink: Option<&'a str>,
    pub radius: f32,
    pub room_ambience: f32,
    pub stage_width_deg: f32,
    pub lr_balance_db: f32,
    pub bass_boost_db: f32,
    /// When true (background reconcile / wake recovery), only move actively playing (uncorked)
    /// streams so paused browser tabs never wake a warm-yielded Bluetooth sink.
    pub only_running_streams: bool,
}

impl PipeWireEngine {
    pub fn new() -> Self {
        let runtime_dir =
            std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
        let conf_path = PathBuf::from(runtime_dir).join("spatialpods-filter-chain.conf");
        Self {
            child: None,
            bridge: PwParamClient::connect(VIRTUAL_SINK_NAME),
            active_sofa: None,
            active_target_sink: None,
            active_ambience_pct: -1,
            active_balance_tenth_db: i32::MIN,
            active_bass_tenth_db: i32::MIN,
            previous_default_sink: None,
            conf_path,
        }
    }

    pub fn is_active(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                _ => {
                    self.child = None;
                }
            }
        }
        false
    }

    pub fn node_id(&self) -> u32 {
        self.bridge.as_ref().map(|b| b.node_id()).unwrap_or(0)
    }

    pub fn active_target_sink(&self) -> Option<String> {
        self.active_target_sink.clone()
    }

    pub fn ensure_started(&mut self, params: &PipeWireGraphParams<'_>) -> Result<u32, String> {
        let sofa_path = params.sofa_path;
        let target_sink = params.target_sink;
        let room_ambience = params.room_ambience;
        let lr_balance_db = params.lr_balance_db;
        let bass_boost_db = params.bass_boost_db;
        let desired_target = target_sink.map(|s| s.to_string());
        let ambience_pct = (room_ambience.clamp(0.0, 1.0) * 100.0).round() as i32;
        let balance_tenth_db = (lr_balance_db.clamp(-3.0, 3.0) * 10.0).round() as i32;
        let bass_tenth_db = (bass_boost_db.clamp(-3.0, 6.0) * 10.0).round() as i32;
        let same_graph = self.is_active()
            && self.active_sofa.as_deref() == Some(sofa_path)
            && self.active_target_sink == desired_target;

        if same_graph {
            if self.active_ambience_pct != ambience_pct {
                let amb = room_ambience.clamp(0.0, 1.0);
                let _ = self.update_ambience(0.06 * amb, 0.16 * amb);
                self.active_ambience_pct = ambience_pct;
            }
            if self.active_balance_tenth_db != balance_tenth_db {
                let (gl, gr) = compute_lr_gains(sofa_path, lr_balance_db);
                let _ = self.update_balance(gl, gr);
                self.active_balance_tenth_db = balance_tenth_db;
            }
            if self.active_bass_tenth_db != bass_tenth_db {
                let cal = calibration_for_sofa(sofa_path);
                let low_db = cal.low_shelf_db + bass_boost_db.clamp(-3.0, 6.0);
                let _ = self.update_eq_low(low_db);
                self.active_bass_tenth_db = bass_tenth_db;
            }
            return Ok(self.node_id());
        }

        // Capture current default sink before taking over.
        if self.previous_default_sink.is_none() {
            if let Some(cur) = get_default_sink_name() {
                if cur != VIRTUAL_SINK_NAME {
                    self.previous_default_sink = Some(cur);
                }
            }
        }

        self.stop_process_only();
        // Wait briefly for the prior virtual sink to disappear so bridge.node_id() tracks the new node.
        let clear_deadline = Instant::now() + Duration::from_millis(400);
        while self.node_id() != 0 && Instant::now() < clear_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }

        let conf = build_filter_chain_conf(params);
        std::fs::write(&self.conf_path, conf)
            .map_err(|e| format!("failed to write filter-chain config: {e}"))?;

        let pw_bin = if Path::new("/usr/bin/pipewire").exists() {
            "/usr/bin/pipewire"
        } else {
            "pipewire"
        };

        let mut cmd = Command::new(pw_bin);
        cmd.arg("-c")
            .arg(&self.conf_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        // Ensure the filter-chain child exits immediately if spatialpods-daemon ever terminates.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn {pw_bin}: {e}"))?;

        self.child = Some(child);
        self.active_sofa = Some(sofa_path.to_path_buf());
        self.active_target_sink = desired_target;
        self.active_ambience_pct = ambience_pct;
        self.active_balance_tenth_db = balance_tenth_db;
        self.active_bass_tenth_db = bass_tenth_db;

        if self.bridge.is_none() || !self.bridge.as_ref().unwrap().is_connected() {
            self.bridge = PwParamClient::connect(VIRTUAL_SINK_NAME);
        }

        // Wait up to 2.5s for PipeWire to register the virtual sink node.
        let deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < deadline {
            if !self.is_active() {
                return Err("PipeWire filter-chain exited prematurely".to_string());
            }
            let id = self.node_id();
            if id != 0 {
                let _ = set_default_sink_by_id(id);
                move_active_streams_to_sink_filtered(VIRTUAL_SINK_NAME, params.only_running_streams);
                return Ok(id);
            }
            std::thread::sleep(Duration::from_millis(40));
        }

        // Fallback lookup via pw-dump if registry callback lagged.
        if let Some(id) = find_node_id_by_name(VIRTUAL_SINK_NAME) {
            let _ = set_default_sink_by_id(id);
            move_active_streams_to_sink_filtered(VIRTUAL_SINK_NAME, params.only_running_streams);
            return Ok(id);
        }

        Err("timed out waiting for SpatialPods Virtual 7.1 PipeWire node".to_string())
    }

    pub fn update_speakers(&mut self, az: &[f32; 7], el: &[f32; 7], radius: f32) -> Result<(), String> {
        let Some(bridge) = self.bridge.as_ref() else {
            return Err("PipeWire bridge not connected".to_string());
        };
        if bridge.node_id() == 0 {
            return Err("SpatialPods virtual sink node not registered".to_string());
        }
        bridge
            .update_speakers(az, el, radius)
            .map_err(|rc| format!("pw_node_set_param failed: {rc}"))
    }

    pub fn update_ambience(&mut self, er_same: f32, er_cross: f32) -> Result<(), String> {
        let Some(bridge) = self.bridge.as_ref() else {
            return Err("PipeWire bridge not connected".to_string());
        };
        if bridge.node_id() == 0 {
            return Err("SpatialPods virtual sink node not registered".to_string());
        }
        bridge
            .update_ambience(er_same, er_cross)
            .map_err(|rc| format!("pw_node_set_param ambience failed: {rc}"))
    }

    pub fn update_balance(&mut self, gain_l: f32, gain_r: f32) -> Result<(), String> {
        let Some(bridge) = self.bridge.as_ref() else {
            return Err("PipeWire bridge not connected".to_string());
        };
        if bridge.node_id() == 0 {
            return Err("SpatialPods virtual sink node not registered".to_string());
        }
        bridge
            .update_balance(gain_l, gain_r)
            .map_err(|rc| format!("pw_node_set_param balance failed: {rc}"))
    }

    pub fn update_eq_low(&mut self, low_db: f32) -> Result<(), String> {
        let Some(bridge) = self.bridge.as_ref() else {
            return Err("PipeWire bridge not connected".to_string());
        };
        if bridge.node_id() == 0 {
            return Err("SpatialPods virtual sink node not registered".to_string());
        }
        bridge
            .update_eq_low(low_db)
            .map_err(|rc| format!("pw_node_set_param eq_low failed: {rc}"))
    }

    pub fn stop(&mut self) {
        self.stop_process_only();
        // Wait briefly for the prior virtual sink to disappear so bridge.node_id() tracks the new node.
        let clear_deadline = Instant::now() + Duration::from_millis(400);
        while self.node_id() != 0 && Instant::now() < clear_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        // Restore underlying Bluetooth sink (if still present) or previous default sink.
        let active_target = self.active_target_sink.take();
        let prev_default = self.previous_default_sink.take();
        let restore_target = active_target
            .filter(|name| find_node_id_by_name(name).is_some())
            .or(prev_default);
        if let Some(name) = restore_target {
            if let Some(id) = find_node_id_by_name(&name) {
                let _ = set_default_sink_by_id(id);
            }
            move_active_streams_to_sink(&name);
        }
        self.active_sofa = None;
        self.active_ambience_pct = -1;
        self.active_balance_tenth_db = i32::MIN;
        self.active_bass_tenth_db = i32::MIN;
    }

    fn stop_process_only(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for PipeWireEngine {
    fn drop(&mut self) {
        self.stop();
        if self.conf_path.exists() {
            let _ = std::fs::remove_file(&self.conf_path);
        }
    }
}

fn escape_spa_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

struct ProfileCalibration {
    sofa_gain: f32,
    right_trim: f32,
    low_shelf_db: f32,
    mid_cut_db: f32,
    high_cut_db: f32,
}

fn calibration_for_sofa(sofa_path: &Path) -> ProfileCalibration {
    let stem = sofa_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match stem.as_str() {
        // TH Köln Neumann KU100 dummy head (128-tap, flat 100Hz-4kHz @ +4.8 dB, right capsule +0.81 dB hotter).
        "ku100_thk" => ProfileCalibration {
            sofa_gain: 0.56,
            right_trim: 0.91,
            low_shelf_db: 0.5,
            mid_cut_db: 0.0,
            high_cut_db: 0.0,
        },
        // SADIE II H20 is diffuse-field flat (±0.4 dB) but stored ~+19 dB loud with +1.06 dB L>R stereo asymmetry.
        "sadie_h20" => ProfileCalibration {
            sofa_gain: 0.115,
            right_trim: 1.135,
            low_shelf_db: 1.0,
            mid_cut_db: 0.0,
            high_cut_db: 0.0,
        },
        // IRCAM LISTEN 1002 is ~+5.5 dB loud with -2.5 dB bass rolloff and +0.90 dB L>R stereo asymmetry.
        "ircam_listen_1002" => ProfileCalibration {
            sofa_gain: 0.52,
            right_trim: 1.11,
            low_shelf_db: 2.5,
            mid_cut_db: -0.5,
            high_cut_db: 0.0,
        },
        // Raw MIT KEMAR is free-field symmetric (0.00 dB L/R) with a +14-17 dB 2-4 kHz ear-canal peak.
        "mit_kemar_normal" => ProfileCalibration {
            sofa_gain: 0.75,
            right_trim: 1.00,
            low_shelf_db: 6.0,
            mid_cut_db: -12.0,
            high_cut_db: -5.0,
        },
        _ => ProfileCalibration {
            sofa_gain: 0.50,
            right_trim: 1.00,
            low_shelf_db: 1.5,
            mid_cut_db: 0.0,
            high_cut_db: 0.0,
        },
    }
}

/// Compute left/right direct mixer gains combining per-SOFA symmetry trim and user L/R balance.
/// Negative `lr_balance_db` attenuates right (favors Left); positive attenuates left (favors Right).
pub fn compute_lr_gains(sofa_path: &Path, lr_balance_db: f32) -> (f32, f32) {
    let cal = calibration_for_sofa(sofa_path);
    let bal = lr_balance_db.clamp(-3.0, 3.0);
    let (user_l, user_r) = if bal < 0.0 {
        (1.0, 10.0f32.powf(bal / 20.0))
    } else if bal > 0.0 {
        (10.0f32.powf(-bal / 20.0), 1.0)
    } else {
        (1.0, 1.0)
    };
    (user_l, cal.right_trim * user_r)
}

pub fn build_filter_chain_conf(params: &PipeWireGraphParams<'_>) -> String {
    let sofa_path = params.sofa_path;
    let target_sink = params.target_sink;
    let radius = params.radius;
    let room_ambience = params.room_ambience;
    let stage_width_deg = params.stage_width_deg;
    let lr_balance_db = params.lr_balance_db;
    let bass_boost_db = params.bass_boost_db;
    let sofa = escape_spa_string(&sofa_path.to_string_lossy());
    let cal = calibration_for_sofa(sofa_path);
    let low_shelf_total = cal.low_shelf_db + bass_boost_db.clamp(-3.0, 6.0);
    let (gain_l, gain_r) = compute_lr_gains(sofa_path, lr_balance_db);
    let speakers = speakers_for_stage_width(stage_width_deg);
    let r = radius.clamp(0.5, 10.0);
    let amb = room_ambience.clamp(0.0, 1.0);
    // Subtle cross-ear early reflections for natural out-of-head externalization without comb-echo
    let er_cross = 0.16 * amb;
    let er_same = 0.06 * amb;
    let names = ["spFL", "spFR", "spFC", "spRL", "spRR", "spSL", "spSR"];

    let mut nodes = String::new();
    for (idx, name) in names.iter().enumerate() {
        let (az, el) = speakers[idx];
        nodes.push_str(&format!(
            "                    {{ type = sofa label = spatializer name = {name} config = {{ filename = \"{sofa}\" blocksize = 64 tailsize = 512 gain = {gain:.4} }} control = {{ \"Azimuth\" = {az:.2} \"Elevation\" = {el:.2} \"Radius\" = {r:.2} }} }}\n",
            gain = cal.sofa_gain,
        ));
    }

    let target_prop = match target_sink {
        Some(t) if !t.is_empty() => {
            format!("                target.object  = \"{}\"\n", escape_spa_string(t))
        }
        _ => String::new(),
    };

    format!(
        r#"context.properties = {{
    log.level = 1
}}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt
        args = {{ nice.level = -11 }}
        flags = [ ifexists nofail ]
    }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-filter-chain
        args = {{
            node.description = "SpatialPods Virtual 7.1"
            media.name       = "SpatialPods Virtual 7.1"
            filter.graph = {{
                nodes = [
{nodes}                    {{ type = builtin label = bq_lowpass name = lfeLP control = {{ "Freq" = 120.0 "Q" = 0.707 }} }}
                    {{ type = builtin label = mixer name = mixL control = {{ "Gain 1" = 1.0 "Gain 2" = 1.0 "Gain 3" = 0.85 "Gain 4" = 0.85 "Gain 5" = 0.85 "Gain 6" = 0.90 "Gain 7" = 0.90 "Gain 8" = 0.50 }} }}
                    {{ type = builtin label = mixer name = mixR control = {{ "Gain 1" = 1.0 "Gain 2" = 1.0 "Gain 3" = 0.85 "Gain 4" = 0.85 "Gain 5" = 0.85 "Gain 6" = 0.90 "Gain 7" = 0.90 "Gain 8" = 0.50 }} }}
                    {{ type = builtin label = delay name = erDelayL config = {{ max-delay = 0.05 }} control = {{ "Delay (s)" = 0.017 }} }}
                    {{ type = builtin label = delay name = erDelayR config = {{ max-delay = 0.05 }} control = {{ "Delay (s)" = 0.019 }} }}
                    {{ type = builtin label = bq_lowpass name = erLpL control = {{ "Freq" = 2800.0 "Q" = 0.65 }} }}
                    {{ type = builtin label = bq_lowpass name = erLpR control = {{ "Freq" = 2800.0 "Q" = 0.65 }} }}
                    {{ type = builtin label = mixer name = outMixL control = {{ "Gain 1" = {l_gain:.3} "Gain 2" = {er_same:.3} "Gain 3" = {er_cross:.3} }} }}
                    {{ type = builtin label = mixer name = outMixR control = {{ "Gain 1" = {r_gain:.3} "Gain 2" = {er_same:.3} "Gain 3" = {er_cross:.3} }} }}
                    {{ type = builtin label = bq_lowshelf name = eqLowL control = {{ "Freq" = 150.0 "Q" = 0.707 "Gain" = {low_db:.2} }} }}
                    {{ type = builtin label = bq_lowshelf name = eqLowR control = {{ "Freq" = 150.0 "Q" = 0.707 "Gain" = {low_db:.2} }} }}
                    {{ type = builtin label = bq_peaking name = eqMidL control = {{ "Freq" = 2600.0 "Q" = 0.75 "Gain" = {mid_db:.2} }} }}
                    {{ type = builtin label = bq_peaking name = eqMidR control = {{ "Freq" = 2600.0 "Q" = 0.75 "Gain" = {mid_db:.2} }} }}
                    {{ type = builtin label = bq_highshelf name = eqHighL control = {{ "Freq" = 7500.0 "Q" = 0.707 "Gain" = {high_db:.2} }} }}
                    {{ type = builtin label = bq_highshelf name = eqHighR control = {{ "Freq" = 7500.0 "Q" = 0.707 "Gain" = {high_db:.2} }} }}
                ]
                links = [
                    {{ output = "spFL:Out L" input = "mixL:In 1" }}
                    {{ output = "spFL:Out R" input = "mixR:In 1" }}
                    {{ output = "spFR:Out L" input = "mixL:In 2" }}
                    {{ output = "spFR:Out R" input = "mixR:In 2" }}
                    {{ output = "spFC:Out L" input = "mixL:In 3" }}
                    {{ output = "spFC:Out R" input = "mixR:In 3" }}
                    {{ output = "spRL:Out L" input = "mixL:In 4" }}
                    {{ output = "spRL:Out R" input = "mixR:In 4" }}
                    {{ output = "spRR:Out L" input = "mixL:In 5" }}
                    {{ output = "spRR:Out R" input = "mixR:In 5" }}
                    {{ output = "spSL:Out L" input = "mixL:In 6" }}
                    {{ output = "spSL:Out R" input = "mixR:In 6" }}
                    {{ output = "spSR:Out L" input = "mixL:In 7" }}
                    {{ output = "spSR:Out R" input = "mixR:In 7" }}
                    {{ output = "lfeLP:Out"  input = "mixL:In 8" }}
                    {{ output = "lfeLP:Out"  input = "mixR:In 8" }}
                    {{ output = "mixL:Out"   input = "outMixL:In 1" }}
                    {{ output = "mixR:Out"   input = "outMixR:In 1" }}
                    {{ output = "mixL:Out"   input = "erDelayL:In" }}
                    {{ output = "mixR:Out"   input = "erDelayR:In" }}
                    {{ output = "erDelayL:Out" input = "erLpL:In" }}
                    {{ output = "erDelayR:Out" input = "erLpR:In" }}
                    {{ output = "erLpL:Out"  input = "outMixL:In 2" }}
                    {{ output = "erLpR:Out"  input = "outMixL:In 3" }}
                    {{ output = "erLpR:Out"  input = "outMixR:In 2" }}
                    {{ output = "erLpL:Out"  input = "outMixR:In 3" }}
                    {{ output = "outMixL:Out" input = "eqLowL:In" }}
                    {{ output = "outMixR:Out" input = "eqLowR:In" }}
                    {{ output = "eqLowL:Out"  input = "eqMidL:In" }}
                    {{ output = "eqLowR:Out"  input = "eqMidR:In" }}
                    {{ output = "eqMidL:Out"  input = "eqHighL:In" }}
                    {{ output = "eqMidR:Out"  input = "eqHighR:In" }}
                ]
                inputs  = [ "spFL:In" "spFR:In" "spFC:In" "lfeLP:In" "spRL:In" "spRR:In" "spSL:In" "spSR:In" ]
                outputs = [ "eqHighL:Out" "eqHighR:Out" ]
            }}
            capture.props = {{
                node.name        = "{VIRTUAL_SINK_NAME}"
                media.class      = "Audio/Sink"
                audio.channels   = 8
                audio.position   = [ FL FR FC LFE RL RR SL SR ]
                node.latency     = "128/48000"
                channelmix.upmix = false
            }}
            playback.props = {{
                node.name      = "spatialpods_output"
                node.passive   = true
                audio.channels = 2
                audio.position = [ FL FR ]
                node.latency   = "128/48000"
{target_prop}            }}
        }}
    }}
]
"#,
        l_gain = gain_l,
        r_gain = gain_r,
        low_db = low_shelf_total,
        mid_db = cal.mid_cut_db,
        high_db = cal.high_cut_db,
    )
}

fn tool_bin(name: &str) -> String {
    let usr = format!("/usr/bin/{name}");
    if Path::new(&usr).exists() {
        usr
    } else {
        name.to_string()
    }
}

pub fn find_bluetooth_sink_for_mac(mac: Option<&str>) -> Option<String> {
    let output = Command::new(tool_bin("pw-dump")).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let arr = val.as_array()?;
    let mac_under = mac.map(|m| m.replace(':', "_").to_uppercase());

    let mut fallback: Option<String> = None;
    for obj in arr {
        let props = obj.get("info").and_then(|i| i.get("props"));
        let Some(props) = props else { continue };
        if props.get("media.class").and_then(|v| v.as_str()) != Some("Audio/Sink") {
            continue;
        }
        let Some(name) = props.get("node.name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !name.starts_with("bluez_output.") {
            continue;
        }
        if let Some(ref m) = mac_under {
            if name.to_uppercase().contains(m) {
                return Some(name.to_string());
            }
        }
        if fallback.is_none() {
            fallback = Some(name.to_string());
        }
    }
    fallback
}

pub fn find_node_id_by_name(node_name: &str) -> Option<u32> {
    let output = Command::new(tool_bin("pw-dump")).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    for obj in val.as_array()? {
        let name = obj
            .get("info")
            .and_then(|i| i.get("props"))
            .and_then(|p| p.get("node.name"))
            .and_then(|v| v.as_str());
        if name == Some(node_name) {
            return obj.get("id").and_then(|v| v.as_u64()).map(|v| v as u32);
        }
    }
    None
}

pub fn get_default_sink_name() -> Option<String> {
    let output = Command::new(tool_bin("pactl"))
        .arg("get-default-sink")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

pub fn set_default_sink_by_id(id: u32) -> bool {
    Command::new(tool_bin("wpctl"))
        .args(["set-default", &id.to_string()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Move currently playing streams onto `sink_name` so switching HRTF profiles or
/// enabling spatial audio immediately takes over already-running games.
pub fn move_active_streams_to_sink(sink_name: &str) {
    move_active_streams_to_sink_filtered(sink_name, false);
}

/// Move sink-inputs onto `sink_name`. When `only_running` is true, skip corked/paused streams
/// so wake recovery or background reconnects never wake a warm-yielded Bluetooth sink.
pub fn move_active_streams_to_sink_filtered(sink_name: &str, only_running: bool) {
    let pactl = tool_bin("pactl");
    if only_running {
        let Ok(output) = Command::new(&pactl)
            .args(["--format=json", "list", "sink-inputs"])
            .output()
        else {
            return;
        };
        if !output.status.success() {
            return;
        }
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
            return;
        };
        let Some(inputs) = val.as_array() else {
            return;
        };
        for inp in inputs {
            if inp.get("corked").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let props = inp.get("properties");
            let app_name = props
                .and_then(|p| p.get("application.name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let node_name = props
                .and_then(|p| p.get("node.name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if app_name.contains("SpatialPods")
                || node_name.contains("spatialpods_output")
                || node_name.contains("SpatialPods")
                || inp.get("client").and_then(|v| v.as_str()) == Some("-")
            {
                continue;
            }
            let Some(idx) = inp.get("index").and_then(|v| v.as_u64()) else {
                continue;
            };
            let _ = Command::new(&pactl)
                .args(["move-sink-input", &idx.to_string(), sink_name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        return;
    }

    let Ok(output) = Command::new(&pactl)
        .args(["list", "short", "sink-inputs"])
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        // Don't loop our own spatialpods_output stream or internal PipeWire filter-chain streams (client "-")!
        if line.contains("spatialpods_output") || line.contains("SpatialPods") {
            continue;
        }
        let mut cols = line.split_whitespace();
        let Some(id) = cols.next() else { continue };
        let _sink = cols.next();
        if cols.next() == Some("-") {
            continue;
        }
        let _ = Command::new(&pactl)
            .args(["move-sink-input", id, sink_name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Returns true if an uncorked local voice/phone communication stream (Discord/Zoom/Meet/etc.)
/// is currently playing, so SpatialPods can auto-bypass 7.1 HRTF during calls.
pub fn has_active_voice_call_stream() -> bool {
    let pactl = tool_bin("pactl");
    let Ok(output) = Command::new(&pactl)
        .args(["--format=json", "list", "sink-inputs"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return false;
    };
    let Some(inputs) = val.as_array() else {
        return false;
    };
    for inp in inputs {
        if inp.get("corked").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let role = inp
            .get("properties")
            .and_then(|p| p.get("media.role"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if role == "phone" || role == "communication" {
            return true;
        }
    }
    false
}

/// Detect active Bluetooth card codec and available A2DP profiles via `pactl` (standalone fallback).
pub fn detect_bluetooth_codec(mac: Option<&str>) -> (Option<String>, Option<String>, Vec<CodecOption>) {
    let output = match Command::new(tool_bin("pactl"))
        .args(["--format=json", "list", "cards"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return (None, None, Vec::new()),
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return (None, None, Vec::new());
    };
    let Some(cards) = val.as_array() else {
        return (None, None, Vec::new());
    };
    let mac_under = mac.map(|m| m.replace(':', "_").to_uppercase());
    let mut chosen: Option<&serde_json::Value> = None;
    for card in cards {
        let Some(name) = card.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !name.starts_with("bluez_card.") {
            continue;
        }
        if let Some(ref m) = mac_under {
            if name.to_uppercase().contains(m) {
                chosen = Some(card);
                break;
            }
        }
        if chosen.is_none() {
            chosen = Some(card);
        }
    }
    let Some(card) = chosen else {
        return (None, None, Vec::new());
    };
    let card_name = card.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
    let active = card
        .get("active_profile")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let mut options = Vec::new();
    if let Some(profiles) = card.get("profiles").and_then(|v| v.as_object()) {
        for (id, info) in profiles {
            if !id.starts_with("a2dp-sink") {
                continue;
            }
            let available = info
                .get("available")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if !available {
                continue;
            }
            let desc = info
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            options.push(CodecOption {
                id: id.clone(),
                label: short_codec_label(id, desc),
            });
        }
    }
    options.sort_by(|a, b| a.label.cmp(&b.label));
    (card_name, active, options)
}

/// Switch a Bluetooth audio card's A2DP codec profile directly via `pactl set-card-profile`.
pub fn set_bluetooth_codec(mac: Option<&str>, profile: &str) -> Result<(), String> {
    let (card_name, _, _) = detect_bluetooth_codec(mac);
    let Some(card) = card_name else {
        return Err("No active Bluetooth audio card found".to_string());
    };
    let status = Command::new(tool_bin("pactl"))
        .args(["set-card-profile", &card, profile])
        .status()
        .map_err(|e| format!("failed to run pactl set-card-profile: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("pactl set-card-profile {card} {profile} failed"))
    }
}

/// Build an 8-channel 48 kHz 16-bit PCM WAV sweeping FL -> FC -> FR -> SR -> RR -> RL -> SL.
/// Channel order matches standard 7.1 PipeWire layout: [FL, FR, FC, LFE, RL, RR, SL, SR].
pub fn build_test_sweep_71_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 8;
    const STEP_FRAMES: usize = 26_400; // 0.55s per speaker
    // Order: Front-Left, Center, Front-Right, Side-Right, Rear-Right, Rear-Left, Side-Left
    const SEQUENCE: [(usize, f32); 7] = [
        (0, 440.0), // FL (A4)
        (2, 554.37), // FC (C#5 - brighter center chime)
        (1, 440.0), // FR (A4)
        (7, 392.0), // SR (G4)
        (5, 349.23), // RR (F4)
        (4, 349.23), // RL (F4)
        (6, 392.0), // SL (G4)
    ];

    let total_frames = STEP_FRAMES * SEQUENCE.len();
    let data_bytes = (total_frames * CHANNELS as usize * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);

    // RIFF WAVE header
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    let byte_rate = SAMPLE_RATE * CHANNELS as u32 * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = CHANNELS * 2;
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let fade_frames = 2400usize; // 50ms soft attack/decay
    let active_frames = STEP_FRAMES - 4800; // 100ms pause between speakers

    for &(ch_idx, freq) in &SEQUENCE {
        for frame in 0..STEP_FRAMES {
            let env = if frame >= active_frames {
                0.0
            } else if frame < fade_frames {
                let x = frame as f32 / fade_frames as f32;
                0.5 * (1.0 - (std::f32::consts::PI * x).cos())
            } else if frame > active_frames - fade_frames {
                let x = (active_frames - frame) as f32 / fade_frames as f32;
                0.5 * (1.0 - (std::f32::consts::PI * x).cos())
            } else {
                1.0
            };
            let t = frame as f32 / SAMPLE_RATE as f32;
            let wave = (2.0 * std::f32::consts::PI * freq * t).sin() * 0.75
                + (2.0 * std::f32::consts::PI * (freq * 2.0) * t).sin() * 0.25;
            let sample = (wave * env * 0.28 * i16::MAX as f32) as i16;

            for c in 0..CHANNELS as usize {
                let v = if c == ch_idx { sample } else { 0i16 };
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

/// Play a 7.1 speaker test sweep asynchronously through `spatialpods_virtual_71`.
pub fn spawn_speaker_test_sweep() -> Result<(), String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let wav_path = PathBuf::from(runtime).join("spatialpods-test-71.wav");
    let wav = build_test_sweep_71_wav();
    std::fs::write(&wav_path, wav)
        .map_err(|e| format!("failed to write 7.1 test sweep WAV: {e}"))?;

    std::thread::Builder::new()
        .name("spatialpods-sweep".to_string())
        .spawn(move || {
            let pw_play = tool_bin("pw-play");
            let ok = Command::new(&pw_play)
                .args([
                    "--target",
                    VIRTUAL_SINK_NAME,
                    "--channel-map",
                    "FL,FR,FC,LFE,RL,RR,SL,SR",
                ])
                .arg(&wav_path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);

            if !ok {
                let paplay = tool_bin("paplay");
                let _ = Command::new(&paplay)
                    .args(["-d", VIRTUAL_SINK_NAME])
                    .arg(&wav_path)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            if wav_path.exists() {
                let _ = std::fs::remove_file(&wav_path);
            }
        })
        .map_err(|e| format!("failed to spawn speaker sweep thread: {e}"))?;

    Ok(())
}

/// Kill any orphaned filter-chain pipewire processes left over from a prior crash.
pub fn cleanup_stale_filter_chains() {
    let _ = Command::new("pkill")
        .args(["-f", "[s]patialpods-filter-chain.conf"])
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sweep_wav_has_valid_71_header_and_channel_isolation() {
        let wav = build_test_sweep_71_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let channels = u16::from_le_bytes([wav[22], wav[23]]);
        let sr = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
        assert_eq!(channels, 8);
        assert_eq!(sr, 48_000);
        // Frames inside first step (FL, channel 0): channel 0 active, channels 1..7 zero
        let mut ch0_peak = 0i32;
        let mut ch1_peak = 0i32;
        for frame in 5000..5200 {
            let off = 44 + (frame * 8 * 2);
            let ch0 = i16::from_le_bytes([wav[off], wav[off + 1]]) as i32;
            let ch1 = i16::from_le_bytes([wav[off + 2], wav[off + 3]]) as i32;
            ch0_peak = ch0_peak.max(ch0.abs());
            ch1_peak = ch1_peak.max(ch1.abs());
        }
        assert!(ch0_peak > 1000, "expected active FL chime, got peak={ch0_peak}");
        assert_eq!(ch1_peak, 0, "expected silent FR during FL step");
    }
}
