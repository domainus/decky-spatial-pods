use crate::config::BASE_SPEAKERS_71;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    pub fn new(w: f32, x: f32, y: f32, z: f32) -> Self {
        Self { w, x, y, z }
    }

    pub fn dot(self, other: Self) -> f32 {
        self.w * other.w + self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn normalize(self) -> Self {
        let len = self.dot(self).sqrt();
        if len <= 1e-7 {
            Self::IDENTITY
        } else {
            Self::new(self.w / len, self.x / len, self.y / len, self.z / len)
        }
    }

    pub fn conjugate(self) -> Self {
        Self::new(self.w, -self.x, -self.y, -self.z)
    }

    #[allow(dead_code)]
    pub fn negate(self) -> Self {
        Self::new(-self.w, -self.x, -self.y, -self.z)
    }

    pub fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
            self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
        )
    }

    #[allow(dead_code)]
    pub fn slerp(self, mut target: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mut cos_theta = self.dot(target);
        if cos_theta < 0.0 {
            target = target.negate();
            cos_theta = -cos_theta;
        }
        if cos_theta > 0.9995 {
            return Self::new(
                self.w + t * (target.w - self.w),
                self.x + t * (target.x - self.x),
                self.y + t * (target.y - self.y),
                self.z + t * (target.z - self.z),
            )
            .normalize();
        }
        let theta = cos_theta.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        let s0 = ((1.0 - t) * theta).sin() / sin_theta;
        let s1 = (t * theta).sin() / sin_theta;
        Self::new(
            s0 * self.w + s1 * target.w,
            s0 * self.x + s1 * target.x,
            s0 * self.y + s1 * target.y,
            s0 * self.z + s1 * target.z,
        )
        .normalize()
    }

    /// Build head orientation quaternion in right-handed listener frame:
    /// +X = forward, +Y = left, +Z = up.
    /// yaw_deg > 0 turns head LEFT (CCW around +Z).
    /// pitch_deg > 0 tilts nose UP (negative rotation around +Y).
    /// roll_deg > 0 tilts right ear DOWN (positive rotation around +X).
    pub fn from_ypr_deg(yaw_deg: f32, pitch_deg: f32, roll_deg: f32) -> Self {
        let hz = (yaw_deg.to_radians()) * 0.5;
        let hy = (-pitch_deg.to_radians()) * 0.5;
        let hx = (roll_deg.to_radians()) * 0.5;

        let qz = Self::new(hz.cos(), 0.0, 0.0, hz.sin());
        let qy = Self::new(hy.cos(), 0.0, hy.sin(), 0.0);
        let qx = Self::new(hx.cos(), hx.sin(), 0.0, 0.0);

        qz.mul(qy).mul(qx).normalize()
    }

    pub fn rotate_vec3(self, v: [f32; 3]) -> [f32; 3] {
        let qv = Self::new(0.0, v[0], v[1], v[2]);
        let r = self.mul(qv).mul(self.conjugate());
        [r.x, r.y, r.z]
    }
}

/// Convert SOFA spherical (azimuth deg [0,360), elevation deg [-90,90]) to unit Cartesian
/// (+X forward, +Y left, +Z up).
pub fn sofa_to_cartesian(az_deg: f32, el_deg: f32) -> [f32; 3] {
    let az = az_deg.to_radians();
    let el = el_deg.to_radians();
    let cos_el = el.cos();
    [cos_el * az.cos(), cos_el * az.sin(), el.sin()]
}

/// Convert Cartesian (+X forward, +Y left, +Z up) back to SOFA spherical (az [0,360), el [-90,90]).
pub fn cartesian_to_sofa(v: [f32; 3]) -> (f32, f32) {
    let horiz = (v[0] * v[0] + v[1] * v[1]).sqrt();
    let mut az = v[1].atan2(v[0]).to_degrees();
    if az < 0.0 {
        az += 360.0;
    }
    if az >= 360.0 {
        az -= 360.0;
    }
    let el = v[2].atan2(horiz).to_degrees().clamp(-90.0, 90.0);
    (az, el)
}

/// Compute 7.1 virtual speaker layout for a given front stage half-width (`stage_width_deg`, 25°–55°).
/// Default `40.0°` matches `BASE_SPEAKERS_71` (FL/FR at ±40°, SL/SR at ±95°, RL/RR at ±140°).
pub fn speakers_for_stage_width(stage_width_deg: f32) -> [(f32, f32); 7] {
    let front = stage_width_deg.clamp(25.0, 55.0);
    let side = (95.0 + (front - 40.0) * 0.35).clamp(85.0, 110.0);
    let rear = (140.0 - (front - 40.0) * 0.20).clamp(130.0, 150.0);
    [
        (front, 0.0),          // spFL
        (360.0 - front, 0.0),  // spFR
        (0.0, 0.0),            // spFC
        (rear, 0.0),           // spRL
        (360.0 - rear, 0.0),   // spRR
        (side, 0.0),           // spSL
        (360.0 - side, 0.0),   // spSR
    ]
}

/// Compute 7.1 speaker coordinates in head-centered SOFA frame given head yaw/pitch/roll (degrees).
#[allow(dead_code)]
pub fn rotated_speakers_71(
    yaw_deg: f32,
    pitch_deg: f32,
    roll_deg: f32,
    gain: f32,
) -> ([f32; 7], [f32; 7]) {
    rotated_speakers_71_with_width(yaw_deg, pitch_deg, roll_deg, gain, BASE_SPEAKERS_71[0].0)
}

pub fn rotated_speakers_71_with_width(
    yaw_deg: f32,
    pitch_deg: f32,
    roll_deg: f32,
    gain: f32,
    stage_width_deg: f32,
) -> ([f32; 7], [f32; 7]) {
    let g = gain.clamp(0.0, 2.0);
    let q_head = Quat::from_ypr_deg(yaw_deg * g, pitch_deg * g, roll_deg * g);
    let q_inv = q_head.conjugate();
    let speakers = speakers_for_stage_width(stage_width_deg);

    let mut az = [0.0f32; 7];
    let mut el = [0.0f32; 7];
    for (i, &(base_az, base_el)) in speakers.iter().enumerate() {
        let v_world = sofa_to_cartesian(base_az, base_el);
        let v_head = q_inv.rotate_vec3(v_world);
        let (a, e) = cartesian_to_sofa(v_head);
        az[i] = a;
        el[i] = e;
    }
    (az, el)
}

pub fn static_speakers_71_with_width(stage_width_deg: f32) -> ([f32; 7], [f32; 7]) {
    let speakers = speakers_for_stage_width(stage_width_deg);
    let mut az = [0.0f32; 7];
    let mut el = [0.0f32; 7];
    for (i, &(a, e)) in speakers.iter().enumerate() {
        az[i] = a;
        el[i] = e;
    }
    (az, el)
}

#[allow(dead_code)]
pub fn static_speakers_71() -> ([f32; 7], [f32; 7]) {
    static_speakers_71_with_width(BASE_SPEAKERS_71[0].0)
}

/// Decompose an AirPods Z-up world-frame relative quaternion into (yaw, pitch, roll) degrees.
/// Verified against live AirPods Pro 3 DEVMOTION6 telemetry (`q * g_body * q^-1 = (0, 0, -1)`):
/// +Z is gravity-up in the world frame, so Z-axis rotation is exact horizontal head yaw:
///   +yaw   = turning head LEFT  (anchors front speakers to the RIGHT)
///   +pitch = tilting head UP    (anchors front speakers DOWN)
///   +roll  = tilting right ear DOWN
pub fn airpods_quat_to_ypr_deg(q: Quat) -> (f32, f32, f32) {
    let qw = q.w as f64;
    let qx = q.x as f64;
    let qy = q.y as f64;
    let qz = q.z as f64;

    // Standard aerospace Z-Y-X (Tait-Bryan) decomposition in Z-up world frame
    let siny_cosp = 2.0 * (qw * qz + qx * qy);
    let cosy_cosp = 1.0 - 2.0 * (qy * qy + qz * qz);
    let yaw = siny_cosp.atan2(cosy_cosp).to_degrees() as f32;

    let sinp = (2.0 * (qw * qy - qz * qx)).clamp(-1.0, 1.0);
    let pitch = (-sinp.asin()).to_degrees() as f32;

    let sinr_cosp = 2.0 * (qw * qx + qy * qz);
    let cosr_cosp = 1.0 - 2.0 * (qx * qx + qy * qy);
    let roll = sinr_cosp.atan2(cosr_cosp).to_degrees() as f32;

    (yaw, pitch, roll)
}

#[derive(Debug, Clone, Copy)]
pub struct SmartRecenterParams {
    pub enabled: bool,
    pub delay_secs: f32,
    pub glide_secs: f32,
    pub horizon_lock: bool,
}

#[derive(Debug, Clone)]
pub struct HeadTrackerFilter {
    neutral_quat: Quat,
    cal_accum: [f32; 4],
    cal_count: u8,
    prev_raw_quat: Option<Quat>,
    neutral_yaw: f32,
    neutral_pitch: f32,
    neutral_roll: f32,
    initialized: bool,

    prev_raw_yaw: Option<f32>,
    ang_vel_dps: f32,
    still_secs: f32,
    center_still_secs: f32,
    cal_wait_secs: f32,
    recentering: bool,
    recenter_elapsed: f32,
    settle_anchor_yaw: f32,
    settle_anchor_pitch: f32,
    settle_anchor_valid: bool,
    prev_abs_offset: f32,

    smooth_yaw: f32,
    smooth_pitch: f32,
    smooth_roll: f32,

    last_sent_yaw: f32,
    last_sent_pitch: f32,
    last_sent_roll: f32,
}

impl Default for HeadTrackerFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadTrackerFilter {
    const CALIBRATION_SAMPLES: u8 = 5;

    pub fn new() -> Self {
        Self {
            neutral_quat: Quat::IDENTITY,
            cal_accum: [0.0; 4],
            cal_count: 0,
            prev_raw_quat: None,
            neutral_yaw: 0.0,
            neutral_pitch: 0.0,
            neutral_roll: 0.0,
            initialized: false,
            prev_raw_yaw: None,
            ang_vel_dps: 0.0,
            still_secs: 0.0,
            center_still_secs: 0.0,
            cal_wait_secs: 0.0,
            recentering: false,
            recenter_elapsed: 0.0,
            settle_anchor_yaw: 0.0,
            settle_anchor_pitch: 0.0,
            settle_anchor_valid: false,
            prev_abs_offset: 0.0,
            smooth_yaw: 0.0,
            smooth_pitch: 0.0,
            smooth_roll: 0.0,
            last_sent_yaw: 999.0,
            last_sent_pitch: 999.0,
            last_sent_roll: 999.0,
        }
    }

    pub fn recenter(&mut self) {
        self.initialized = false;
        self.cal_accum = [0.0; 4];
        self.cal_count = 0;
        self.prev_raw_quat = None;
        self.prev_raw_yaw = None;
        self.ang_vel_dps = 0.0;
        self.still_secs = 0.0;
        self.center_still_secs = 0.0;
        self.cal_wait_secs = 0.0;
        self.recentering = false;
        self.recenter_elapsed = 0.0;
        self.settle_anchor_yaw = 0.0;
        self.settle_anchor_pitch = 0.0;
        self.settle_anchor_valid = false;
        self.prev_abs_offset = 0.0;
        self.smooth_yaw = 0.0;
        self.smooth_pitch = 0.0;
        self.smooth_roll = 0.0;
        self.last_sent_yaw = 999.0;
    }

    /// Record that the current smoothed pose was actually sent to PipeWire.
    /// Keeping this separate from `update_*` ensures rate-limited ticks never swallow the final resting pose.
    pub fn mark_sent(&mut self) {
        self.last_sent_yaw = self.smooth_yaw;
        self.last_sent_pitch = self.smooth_pitch;
        self.last_sent_roll = self.smooth_roll;
    }

    pub fn is_calibrated(&self) -> bool {
        self.initialized
    }

    pub fn is_recentering(&self) -> bool {
        self.recentering
    }

    /// Smart Auto-Recenter controller:
    /// - Uses a ±10° spatial heading cluster so natural reading micro-movements / nods don't
    ///   hard-reset dwell time, while deliberate head turns outside the cluster lock neutral immediately.
    /// - Angle-adaptive dwell delay: patient for small monitor scans (4°–18°), responsive for
    ///   large chair/monitor pivots (>55°).
    /// - Return-to-center snap-cancel: actively turning back toward original neutral cancels a glide.
    /// - Smoothstep ease-in ramp + 28°/s velocity cap so even 120° recenters glide smoothly.
    ///
    /// Returns `Some(alpha)` (slerp/blend fraction for this step), or `None` when locked.
    fn compute_smart_recenter_alpha(
        &mut self,
        rel_yaw: f32,
        rel_pitch: f32,
        head_vel_dps: f32,
        dt_secs: f32,
        params: SmartRecenterParams,
    ) -> Option<f32> {
        if !params.enabled || dt_secs <= 0.0 {
            self.still_secs = 0.0;
            self.center_still_secs = 0.0;
            self.recentering = false;
            self.recenter_elapsed = 0.0;
            self.settle_anchor_valid = false;
            return None;
        }

        let eff_pitch = if params.horizon_lock { 0.0 } else { rel_pitch * 0.7 };
        let abs_offset = rel_yaw.hypot(eff_pitch);
        let offset_vel = if dt_secs > 0.0 {
            (abs_offset - self.prev_abs_offset) / dt_secs
        } else {
            0.0
        };
        self.prev_abs_offset = abs_offset;

        let vel_alpha = 1.0 - (-dt_secs / 0.08).exp();
        self.ang_vel_dps += (head_vel_dps - self.ang_vel_dps) * vel_alpha;

        // Hysteresis: begin glide once settled > 4° away, and finish smoothly down to < 0.5°
        let engage_thresh = if self.recentering { 0.5 } else { 4.0 };

        // Near center: NEVER accumulate off-center dwell time (`still_secs`).
        // Keeping center_still_secs separate ensures sitting still at 0° for 10s never causes
        // a small 5° head turn to trigger recentering with 0ms delay!
        if abs_offset <= engage_thresh {
            self.still_secs = 0.0;
            self.recentering = false;
            self.recenter_elapsed = 0.0;
            self.settle_anchor_valid = false;
            if self.ang_vel_dps < 8.0 {
                self.center_still_secs = (self.center_still_secs + dt_secs).min(60.0);
                if self.center_still_secs >= 1.5 {
                    // Subtle MEMS gyro micro-drift trim near center (imperceptible)
                    return Some(1.0 - (-dt_secs / 30.0).exp());
                }
            } else {
                self.center_still_secs = 0.0;
            }
            return None;
        }
        self.center_still_secs = 0.0;

        // Return-to-center snap-cancel: if mid-glide and user actively turns back toward center,
        // stop dragging neutral immediately so the original screen stays anchored.
        if self.recentering && offset_vel < -16.0 && self.ang_vel_dps >= 14.0 {
            self.recentering = false;
            self.recenter_elapsed = 0.0;
            self.still_secs = 0.0;
            self.settle_anchor_valid = false;
            return None;
        }

        // Spatial heading cluster (±10° cone): allows natural reading micro-movements and nods
        // around a new monitor/posture without resetting dwell time.
        const CLUSTER_RADIUS_DEG: f32 = 10.0;
        let in_cluster = if self.settle_anchor_valid {
            let dy = wrap_deg(rel_yaw - self.settle_anchor_yaw);
            let dp = eff_pitch - self.settle_anchor_pitch;
            dy.hypot(dp) <= CLUSTER_RADIUS_DEG
        } else {
            false
        };

        if !in_cluster {
            // Entered a new off-center heading -> seed anchor & start dwell timer from 0.
            self.settle_anchor_yaw = rel_yaw;
            self.settle_anchor_pitch = eff_pitch;
            self.settle_anchor_valid = true;
            self.still_secs = 0.0;
            self.recentering = false;
            self.recenter_elapsed = 0.0;
        } else {
            // Gently follow the centroid of natural micro-movements inside the cone.
            let anchor_alpha = 1.0 - (-dt_secs / 1.2).exp();
            self.settle_anchor_yaw = wrap_deg(
                self.settle_anchor_yaw + wrap_deg(rel_yaw - self.settle_anchor_yaw) * anchor_alpha,
            );
            self.settle_anchor_pitch += (eff_pitch - self.settle_anchor_pitch) * anchor_alpha;

            if self.ang_vel_dps < 9.0 {
                self.still_secs = (self.still_secs + dt_secs).min(60.0);
            } else if self.ang_vel_dps < 22.0 {
                // Minor reading scan or nod inside the cluster -> hold steady rather than reset.
                self.still_secs = (self.still_secs + dt_secs * 0.25).min(60.0);
            } else {
                // Fast head whip -> pause & decay dwell softly, pause active glide.
                self.still_secs = (self.still_secs - dt_secs * 1.5).max(0.0);
                self.recentering = false;
                self.recenter_elapsed = 0.0;
                return None;
            }
        }

        // Hard lock during fast deliberate head turns so quick glances never drag the stage.
        if self.ang_vel_dps >= 24.0 {
            self.recentering = false;
            self.recenter_elapsed = 0.0;
            return None;
        }

        let base_delay = params.delay_secs.clamp(0.5, 15.0);
        let glide = params.glide_secs.clamp(0.5, 20.0);

        // Angle-adaptive dwell delay:
        // - Small gaze offsets (4°..18°): more patient (1.35x) so scanning a wide monitor stays locked.
        // - Moderate shifts (18°..55°): standard base_delay.
        // - Large chair/monitor turns (>55°): snappier (down to 0.65x, floor 1.2s) once settled.
        let eff_delay = if abs_offset < 18.0 {
            base_delay * 1.35
        } else if abs_offset > 55.0 {
            let t = ((abs_offset - 55.0) / 45.0).clamp(0.0, 1.0);
            (base_delay * (1.0 - 0.35 * t)).max(1.2)
        } else {
            base_delay
        };

        if self.still_secs >= eff_delay {
            self.recentering = true;
            self.recenter_elapsed = (self.recenter_elapsed + dt_secs).min(10.0);
            // Smoothstep ease-in over 0.8s so the stage starts moving imperceptibly.
            let r = (self.recenter_elapsed / 0.8).clamp(0.0, 1.0);
            let ease = r * r * (3.0 - 2.0 * r);
            let base_alpha = (1.0 - (-dt_secs / glide).exp()) * ease.max(0.05);
            // Cap angular glide speed to <= 28°/s so even a 120° chair pivot feels silky.
            let max_step_deg = 28.0 * dt_secs;
            let cap_alpha = if abs_offset > 0.01 {
                (max_step_deg / abs_offset).clamp(0.0, 1.0)
            } else {
                1.0
            };
            Some(base_alpha.min(cap_alpha))
        } else {
            self.recentering = false;
            self.recenter_elapsed = 0.0;
            None
        }
    }

    /// Feed a raw quaternion (preferred, gimbal-lock-free) or fallback raw Euler degrees.
    /// Returns (rel_yaw, rel_pitch, rel_roll, needs_pw_update).
    pub fn update_quat(
        &mut self,
        raw_quat: Quat,
        dt_secs: f32,
        recenter: SmartRecenterParams,
        invert_yaw: bool,
        invert_pitch: bool,
    ) -> (f32, f32, f32, bool) {
        let mut q = raw_quat.normalize();
        let mut head_vel_dps = 0.0f32;
        if let Some(prev) = self.prev_raw_quat {
            if q.dot(prev) < 0.0 {
                q = q.negate();
            }
            if dt_secs > 0.0 {
                let cos_half = q.dot(prev).abs().clamp(0.0, 1.0);
                head_vel_dps = (2.0 * cos_half.acos().to_degrees()) / dt_secs;
            }
        }
        self.prev_raw_quat = Some(q);

        if !self.initialized {
            // Wait up to 0.5s for head motion to settle during manual recenter calibration so
            // pressing Recenter mid-turn doesn't bake an off-center bias into neutral_quat.
            self.cal_wait_secs += dt_secs.max(0.0);
            if head_vel_dps > 18.0 && self.cal_wait_secs < 0.5 {
                return (0.0, 0.0, 0.0, false);
            }
            self.cal_accum[0] += q.w;
            self.cal_accum[1] += q.x;
            self.cal_accum[2] += q.y;
            self.cal_accum[3] += q.z;
            self.cal_count += 1;
            self.neutral_quat = Quat::new(
                self.cal_accum[0],
                self.cal_accum[1],
                self.cal_accum[2],
                self.cal_accum[3],
            )
            .normalize();
            if self.cal_count >= Self::CALIBRATION_SAMPLES {
                self.initialized = true;
            }
            return (0.0, 0.0, 0.0, self.cal_count == 1);
        }

        // Compute current relative pose before deciding whether to glide neutral.
        let mut q_rel = q.mul(self.neutral_quat.conjugate()).normalize();
        if q_rel.w < 0.0 {
            q_rel = q_rel.negate();
        }
        let (rel_yaw_raw, rel_pitch_raw, _) = airpods_quat_to_ypr_deg(q_rel);

        if let Some(alpha) = self.compute_smart_recenter_alpha(
            rel_yaw_raw,
            rel_pitch_raw,
            head_vel_dps,
            dt_secs,
            recenter,
        ) {
            self.neutral_quat = self.neutral_quat.slerp(q, alpha);
            // Keep settle anchor in sync with neutral glide so the cluster follows recentering cleanly.
            self.settle_anchor_yaw = wrap_deg(self.settle_anchor_yaw * (1.0 - alpha));
            self.settle_anchor_pitch *= 1.0 - alpha;
            q_rel = q.mul(self.neutral_quat.conjugate()).normalize();
            if q_rel.w < 0.0 {
                q_rel = q_rel.negate();
            }
        }

        let (mut rel_yaw, mut rel_pitch, rel_roll) = airpods_quat_to_ypr_deg(q_rel);
        if invert_yaw {
            rel_yaw = -rel_yaw;
        }
        if invert_pitch {
            rel_pitch = -rel_pitch;
        }
        self.apply_smoothing(rel_yaw, rel_pitch, rel_roll, dt_secs)
    }

    /// Feed a raw Euler pose sample in degrees (for OpenTrack UDP or quat-less sources).
    /// Returns (rel_yaw, rel_pitch, rel_roll, changed_enough).
    pub fn update(
        &mut self,
        raw_yaw: f32,
        raw_pitch: f32,
        raw_roll: f32,
        dt_secs: f32,
        recenter: SmartRecenterParams,
    ) -> (f32, f32, f32, bool) {
        let head_vel_dps = match (self.prev_raw_yaw, dt_secs > 0.0) {
            (Some(prev), true) => wrap_deg(raw_yaw - prev).abs() / dt_secs,
            _ => 0.0,
        };
        self.prev_raw_yaw = Some(raw_yaw);

        if !self.initialized {
            self.neutral_yaw = raw_yaw;
            self.neutral_pitch = raw_pitch;
            self.neutral_roll = raw_roll;
            self.initialized = true;
        } else {
            let cur_rel_yaw = wrap_deg(raw_yaw - self.neutral_yaw);
            let cur_rel_pitch = raw_pitch - self.neutral_pitch;
            if let Some(alpha) = self.compute_smart_recenter_alpha(
                cur_rel_yaw,
                cur_rel_pitch,
                head_vel_dps,
                dt_secs,
                recenter,
            ) {
                self.neutral_yaw += wrap_deg(raw_yaw - self.neutral_yaw) * alpha;
                self.neutral_pitch += (raw_pitch - self.neutral_pitch) * alpha;
                self.neutral_roll += (raw_roll - self.neutral_roll) * alpha;
                self.settle_anchor_yaw = wrap_deg(self.settle_anchor_yaw * (1.0 - alpha));
                self.settle_anchor_pitch *= 1.0 - alpha;
            }
        }

        let rel_yaw = wrap_deg(raw_yaw - self.neutral_yaw);
        let rel_pitch = wrap_deg(raw_pitch - self.neutral_pitch);
        let rel_roll = wrap_deg(raw_roll - self.neutral_roll);
        self.apply_smoothing(rel_yaw, rel_pitch, rel_roll, dt_secs)
    }

    fn apply_smoothing(
        &mut self,
        rel_yaw: f32,
        rel_pitch: f32,
        rel_roll: f32,
        dt_secs: f32,
    ) -> (f32, f32, f32, bool) {
        let rel_yaw = rel_yaw.clamp(-180.0, 180.0);
        let rel_pitch = rel_pitch.clamp(-85.0, 85.0);
        let rel_roll = rel_roll.clamp(-60.0, 60.0);

        // Smooth (~10ms time constant) with 0.5° deadband for clean PipeWire convolver crossfades
        let smooth_alpha = if dt_secs > 0.0 {
            1.0 - (-dt_secs / 0.010).exp()
        } else {
            0.55
        };
        self.smooth_yaw += wrap_deg(rel_yaw - self.smooth_yaw) * smooth_alpha;
        self.smooth_pitch += (rel_pitch - self.smooth_pitch) * smooth_alpha;
        self.smooth_roll += (rel_roll - self.smooth_roll) * smooth_alpha;

        const DEADBAND_DEG: f32 = 0.5;
        let delta = wrap_deg(self.smooth_yaw - self.last_sent_yaw)
            .abs()
            .max((self.smooth_pitch - self.last_sent_pitch).abs())
            .max((self.smooth_roll - self.last_sent_roll).abs());

        let needs_update = delta >= DEADBAND_DEG;
        (self.smooth_yaw, self.smooth_pitch, self.smooth_roll, needs_update)
    }
}

pub fn wrap_deg(mut deg: f32) -> f32 {
    while deg > 180.0 {
        deg -= 360.0;
    }
    while deg < -180.0 {
        deg += 360.0;
    }
    deg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_head_left_moves_center_speaker_right() {
        let (az, el) = rotated_speakers_71(40.0, 0.0, 0.0, 1.0);
        // Center speaker (index 2, base az=0) should now be at 320° (40° to the right)
        assert!((az[2] - 320.0).abs() < 0.05, "got az={}", az[2]);
        assert!(el[2].abs() < 0.05, "got el={}", el[2]);
        // Front-left speaker (index 0, base az=40) should now be straight ahead (0°)
        assert!(az[0].abs() < 0.05 || (az[0] - 360.0).abs() < 0.05, "got az={}", az[0]);
    }

    #[test]
    fn turn_head_right_moves_center_speaker_left() {
        let (az, el) = rotated_speakers_71(-45.0, 0.0, 0.0, 1.0);
        assert!((az[2] - 45.0).abs() < 0.05, "got az={}", az[2]);
        assert!(el[2].abs() < 0.05);
    }

    #[test]
    fn tilt_head_up_moves_center_speaker_down() {
        let (az, el) = rotated_speakers_71(0.0, 20.0, 0.0, 1.0);
        assert!(az[2].abs() < 0.05 || (az[2] - 360.0).abs() < 0.05);
        assert!((el[2] - (-20.0)).abs() < 0.05, "got el={}", el[2]);
    }

    #[test]
    fn smart_recenter_ignores_brief_glance_then_glides_when_held() {
        let params = SmartRecenterParams {
            enabled: true,
            delay_secs: 3.0,
            glide_secs: 2.0,
            horizon_lock: true,
        };
        let mut f = HeadTrackerFilter::new();
        f.update(0.0, 0.0, 0.0, 0.02, params);

        // Brief 1.5s glance to +40° (shorter than 3.0s dwell delay) -> neutral must stay locked!
        let mut y = 0.0;
        for _ in 0..75 {
            let (ny, _, _, _) = f.update(40.0, 0.0, 0.0, 0.02, params);
            y = ny;
        }
        assert!((y - 40.0).abs() < 1.0, "brief glance should stay near 40°, got {y}");
        assert!(!f.is_recentering(), "should not recenter during brief glance");

        // Continue holding steady at +40° for another 10 seconds -> should glide back near 0°
        let mut saw_recentering = false;
        for _ in 0..500 {
            let (ny, _, _, _) = f.update(40.0, 0.0, 0.0, 0.02, params);
            y = ny;
            if f.is_recentering() {
                saw_recentering = true;
            }
        }
        assert!(saw_recentering, "expected recentering flag during glide");
        assert!(y.abs() < 2.5, "expected glide near 0°, got {y}");
    }

    #[test]
    fn smart_recenter_tolerates_reading_micro_movements_in_cluster() {
        let params = SmartRecenterParams {
            enabled: true,
            delay_secs: 2.5,
            glide_secs: 2.0,
            horizon_lock: true,
        };
        let mut f = HeadTrackerFilter::new();
        f.update(0.0, 0.0, 0.0, 0.02, params);

        // Turn chair +65° to a second monitor and gently scan text (±3.5° oscillation)
        let mut y = 0.0;
        for step in 0..600 {
            let t = step as f32 * 0.02;
            let raw = 65.0 + 3.5 * (t * 2.0).sin();
            let (ny, _, _, _) = f.update(raw, 0.0, 0.0, 0.02, params);
            y = ny;
        }
        assert!(
            y.abs() < 5.0,
            "reading micro-scans inside ±10° cluster should still settle & recenter, got {y}"
        );
    }

    #[test]
    fn smart_recenter_reclining_pitch_when_horizon_unlocked() {
        let params = SmartRecenterParams {
            enabled: true,
            delay_secs: 2.0,
            glide_secs: 2.0,
            horizon_lock: false,
        };
        let mut f = HeadTrackerFilter::new();
        f.update(0.0, 0.0, 0.0, 0.02, params);

        let mut p = 0.0;
        for _ in 0..500 {
            let (_, np, _, _) = f.update(0.0, 22.0, 0.0, 0.02, params);
            p = np;
        }
        assert!(p.abs() < 2.5, "reclining pitch should recenter when horizon_lock=false, got {p}");
    }

    #[test]
    fn smart_recenter_does_not_fire_immediately_after_sitting_at_center() {
        let params = SmartRecenterParams {
            enabled: true,
            delay_secs: 3.0,
            glide_secs: 2.0,
            horizon_lock: true,
        };
        let mut f = HeadTrackerFilter::new();
        // Sit dead-still at 0° for 8 seconds
        for _ in 0..400 {
            f.update(0.0, 0.0, 0.0, 0.02, params);
        }
        // Now glance 6° off center for 0.5s -> MUST NOT trigger recentering immediately!
        for _ in 0..25 {
            f.update(6.0, 0.0, 0.0, 0.02, params);
            assert!(
                !f.is_recentering(),
                "small turn from center must wait full dwell delay before recentering"
            );
        }
    }

    #[test]
    fn tilted_earbud_world_yaw_produces_pure_yaw() {
        let disabled = SmartRecenterParams {
            enabled: false,
            delay_secs: 3.0,
            glide_secs: 4.0,
            horizon_lock: true,
        };
        // Earbud sitting tilted 40° in ear canal at neutral
        let q_neutral = Quat::new(0.85, 0.35, 0.15, -0.36).normalize();
        // Pure +30° horizontal turn around AirPods Z-up world vertical axis
        let half = 30.0f32.to_radians() * 0.5;
        let q_world_turn = Quat::new(half.cos(), 0.0, 0.0, half.sin());
        let q_turned = q_world_turn.mul(q_neutral).normalize();

        let mut f = HeadTrackerFilter::new();
        for _ in 0..HeadTrackerFilter::CALIBRATION_SAMPLES {
            f.update_quat(q_neutral, 0.02, disabled, false, false);
        }
        let mut yaw = 0.0;
        let mut pitch = 0.0;
        let mut roll = 0.0;
        for _ in 0..30 {
            let (y, p, r, _) = f.update_quat(q_turned, 0.02, disabled, false, false);
            yaw = y;
            pitch = p;
            roll = r;
        }
        assert!((yaw - 30.0).abs() < 0.5, "expected ~30° pure yaw, got yaw={yaw} pitch={pitch} roll={roll}");
        assert!(pitch.abs() < 0.5, "expected ~0° pitch, got pitch={pitch}");
        assert!(roll.abs() < 0.5, "expected ~0° roll, got roll={roll}");
    }
}
