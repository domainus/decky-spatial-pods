use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::math::Quat;

const EV_SYN: u16 = 0x00;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    type_: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

const fn ioc_read(typ: u8, nr: u8, size: usize) -> libc::c_ulong {
    ((2u64 << 30) | ((size as u64) << 16) | ((typ as u64) << 8) | (nr as u64)) as libc::c_ulong
}

/// Shared live orientation of the handheld Steam Deck in a gravity-aligned Z-up world frame.
pub struct DeckImuHandle {
    available: AtomicBool,
    latest: RwLock<Option<(Quat, Instant)>>,
}

impl DeckImuHandle {
    pub fn new() -> Arc<Self> {
        let available = is_steam_deck_hardware()
            || !find_deck_hidraw_devices().is_empty()
            || find_deck_motion_device().is_some();
        Arc::new(Self {
            available: AtomicBool::new(available),
            latest: RwLock::new(None),
        })
    }

    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    /// Return the most recent Steam Deck world quaternion if updated within 250 ms.
    pub fn latest_quat(&self) -> Option<Quat> {
        let guard = self.latest.read().ok()?;
        let (q, ts) = (*guard)?;
        if ts.elapsed() <= Duration::from_millis(250) {
            Some(q)
        } else {
            None
        }
    }
}

/// Check DMI product_name for Valve Steam Deck LCD (`Jupiter`) or OLED (`Galileo`).
pub fn is_steam_deck_hardware() -> bool {
    let Ok(name) = std::fs::read_to_string("/sys/devices/virtual/dmi/id/product_name") else {
        return false;
    };
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("Jupiter") || trimmed.eq_ignore_ascii_case("Galileo")
}

fn read_evdev_name(fd: i32) -> Option<String> {
    let mut buf = [0u8; 128];
    let req = ioc_read(b'E', 0x06, buf.len());
    let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
    if rc < 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).to_string())
}

fn read_abs_resolution(fd: i32, code: u16, fallback: f32) -> f32 {
    let mut info = InputAbsInfo::default();
    let req = ioc_read(b'E', 0x40 + code as u8, std::mem::size_of::<InputAbsInfo>());
    let rc = unsafe { libc::ioctl(fd, req, &mut info as *mut InputAbsInfo) };
    if rc >= 0 && info.resolution > 0 {
        info.resolution as f32
    } else {
        fallback
    }
}

fn find_deck_motion_device() -> Option<(PathBuf, File, [f32; 3], [f32; 3])> {
    let entries = std::fs::read_dir("/dev/input").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with("event") {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        else {
            continue;
        };
        let Some(name) = read_evdev_name(file.as_raw_fd()) else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        if low.contains("steam deck motion") || low.contains("valve") && low.contains("motion") {
            let fd = file.as_raw_fd();
            // hid-steam reports accel resolution in counts/g (default 16384) and gyro in counts/(deg/s) (default 16).
            let accel_res = [
                read_abs_resolution(fd, ABS_X, 16384.0),
                read_abs_resolution(fd, ABS_Y, 16384.0),
                read_abs_resolution(fd, ABS_Z, 16384.0),
            ];
            let gyro_res = [
                read_abs_resolution(fd, ABS_RX, 16.0),
                read_abs_resolution(fd, ABS_RY, 16.0),
                read_abs_resolution(fd, ABS_RZ, 16.0),
            ];
            return Some((path, file, accel_res, gyro_res));
        }
    }
    None
}

/// Lightweight 6-axis Mahony AHRS maintaining a gravity-aligned Z-up world quaternion
/// where `q * accel_body * q^-1 ≈ (0, 0, +1)` (matching AirPods Z-up world frame).
pub struct MahonyAhrs {
    q: Quat,
    kp: f32,
}

impl MahonyAhrs {
    pub fn new() -> Self {
        Self {
            q: Quat::IDENTITY,
            kp: 1.5,
        }
    }

    /// Update with accelerometer in g (`ax, ay, az`) and gyroscope in rad/s (`gx, gy, gz`).
    pub fn update(&mut self, accel_g: [f32; 3], gyro_rad: [f32; 3], dt: f32) -> Quat {
        let mut gx = gyro_rad[0];
        let mut gy = gyro_rad[1];
        let mut gz = gyro_rad[2];

        let anorm =
            (accel_g[0] * accel_g[0] + accel_g[1] * accel_g[1] + accel_g[2] * accel_g[2]).sqrt();
        if anorm > 0.25 && anorm < 4.0 {
            let ax = accel_g[0] / anorm;
            let ay = accel_g[1] / anorm;
            let az = accel_g[2] / anorm;

            // Estimated gravity direction in body frame: q^-1 * (0, 0, 1) * q
            let vx = 2.0 * (self.q.x * self.q.z - self.q.w * self.q.y);
            let vy = 2.0 * (self.q.w * self.q.x + self.q.y * self.q.z);
            let vz = self.q.w * self.q.w - self.q.x * self.q.x - self.q.y * self.q.y
                + self.q.z * self.q.z;

            // Cross product error between measured accel and estimated up vector
            let ex = ay * vz - az * vy;
            let ey = az * vx - ax * vz;
            let ez = ax * vy - ay * vx;

            gx += self.kp * ex;
            gy += self.kp * ey;
            gz += self.kp * ez;
        }

        // Integrate quaternion rate: dq/dt = 0.5 * q * (0, gx, gy, gz)
        let half_dt = 0.5 * dt.clamp(0.0005, 0.1);
        let q = self.q;
        self.q = Quat::new(
            q.w + (-q.x * gx - q.y * gy - q.z * gz) * half_dt,
            q.x + (q.w * gx + q.y * gz - q.z * gy) * half_dt,
            q.y + (q.w * gy - q.x * gz + q.z * gx) * half_dt,
            q.z + (q.w * gz + q.x * gy - q.y * gx) * half_dt,
        )
        .normalize();

        self.q
    }
}

type ImuVecs = ([f32; 3], [f32; 3]);

/// Parse a 64-byte Steam Deck HID input report (`ID_CONTROLLER_DECK_STATE = 0x09` at byte 2).
/// Matches upstream Linux `drivers/hid/hid-steam.c` `steam_deck_imu_mappings`:
///   accel: X=+le16[24..26], Z=-le16[26..28], Y=+le16[28..30] (16384 counts/g)
///   gyro:  X=+le16[30..32], Z=-le16[32..34], Y=+le16[34..36] (16 counts/(deg/s))
pub fn parse_deck_hid_report(buf: &[u8]) -> Option<ImuVecs> {
    // Some hidraw descriptors prepend a 0x00 report ID byte; handle both 64-byte and 65-byte frames.
    let data = if buf.len() >= 64 && buf[0] == 0x01 && buf[2] == 0x09 {
        buf
    } else if buf.len() >= 65 && buf[1] == 0x01 && buf[3] == 0x09 {
        &buf[1..]
    } else {
        return None;
    };

    let le16 = |off: usize| -> f32 { i16::from_le_bytes([data[off], data[off + 1]]) as f32 };
    let accel_g = [
        le16(24) / 16384.0,
        le16(28) / 16384.0,
        -le16(26) / 16384.0,
    ];
    let gyro_rad = [
        (le16(30) / 16.0).to_radians(),
        (le16(34) / 16.0).to_radians(),
        (-le16(32) / 16.0).to_radians(),
    ];
    Some((accel_g, gyro_rad))
}

/// Find all passive `/dev/hidraw*` nodes for Valve's Steam Deck controller (VID 0x28DE, PID 0x1205).
/// The Deck USB composite device exposes 3 hidraw interfaces (mouse, keyboard, and controller/IMU),
/// so we sort interface 02 (controller) first and probe all candidates for `ID_CONTROLLER_DECK_STATE (0x09)`.
fn find_deck_hidraw_devices() -> Vec<(PathBuf, File)> {
    let Ok(entries) = std::fs::read_dir("/sys/class/hidraw") else {
        return Vec::new();
    };
    let mut ranked: Vec<(u8, PathBuf, File)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(fname) = name.to_str() else { continue };
        let uevent_path = entry.path().join("device/uevent");
        let Ok(uevent) = std::fs::read_to_string(&uevent_path) else {
            continue;
        };
        let u_upper = uevent.to_ascii_uppercase();
        if !(u_upper.contains("000028DE:00001205") || u_upper.contains("28DE:00001205")) {
            continue;
        }
        let dev_path = PathBuf::from("/dev").join(fname);
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&dev_path)
        else {
            continue;
        };
        // Prefer USB interface :1.2 (gamepad/IMU) over :1.0/:1.1 (mouse/keyboard).
        let rank = if uevent.contains("/input2") || uevent.contains(":1.2") {
            0
        } else {
            1
        };
        ranked.push((rank, dev_path, file));
    }
    ranked.sort_by_key(|(rank, _, _)| *rank);
    ranked.into_iter().map(|(_, p, f)| (p, f)).collect()
}

/// Probe all matching Steam Deck hidraw interfaces for up to 400ms and lock onto whichever
/// interface emits `ID_CONTROLLER_DECK_STATE (0x09)` IMU packets.
fn select_streaming_deck_hidraw() -> Option<(PathBuf, File, ImuVecs)> {
    let mut candidates = find_deck_hidraw_devices();
    if candidates.is_empty() {
        return None;
    }
    let mut buf = [0u8; 128];
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        for idx in 0..candidates.len() {
            if let Ok(n) = candidates[idx].1.read(&mut buf) {
                if n >= 64 {
                    if let Some(sample) = parse_deck_hid_report(&buf[..n]) {
                        let (path, file) = candidates.swap_remove(idx);
                        return Some((path, file, sample));
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    None
}

/// Spawn passive reader for Steam Deck's built-in IMU (prefers `/dev/hidraw*` for Game Mode
/// compatibility, falling back to `hid-steam` `"Steam Deck Motion Sensors"` evdev node).
/// Only actively reads while `enabled_flag` is true (zero CPU overhead when disabled or on desktop).
pub fn spawn_deck_imu_reader(handle: Arc<DeckImuHandle>, enabled_flag: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("spatialpods-deck-imu".to_string())
        .spawn(move || {
            let mut raw_buf = [0u8; std::mem::size_of::<InputEvent>() * 32];
            let mut hid_buf = [0u8; 128];
            loop {
                if !enabled_flag.load(Ordering::Relaxed) {
                    if let Ok(mut g) = handle.latest.write() {
                        *g = None;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }

                // Preferred: passive hidraw (probed across all 28DE:1205 interfaces for Game Mode compatibility)
                if let Some((_path, mut file, first_sample)) = select_streaming_deck_hidraw() {
                    handle.available.store(true, Ordering::Relaxed);
                    let mut ahrs = MahonyAhrs::new();
                    let mut last_ts = Instant::now();
                    let q0 = ahrs.update(first_sample.0, first_sample.1, 0.004);
                    if let Ok(mut g) = handle.latest.write() {
                        *g = Some((q0, last_ts));
                    }
                    let mut idle_ticks = 0u32;

                    loop {
                        if !enabled_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        match file.read(&mut hid_buf) {
                            Ok(n) if n >= 64 => {
                                if let Some((accel_g, gyro_rad)) =
                                    parse_deck_hid_report(&hid_buf[..n])
                                {
                                    let now = Instant::now();
                                    let dt = now.duration_since(last_ts).as_secs_f32();
                                    last_ts = now;
                                    idle_ticks = 0;
                                    let q = ahrs.update(accel_g, gyro_rad, dt);
                                    if let Ok(mut g) = handle.latest.write() {
                                        *g = Some((q, now));
                                    }
                                }
                            }
                            Ok(_) => std::thread::sleep(Duration::from_millis(4)),
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                idle_ticks += 1;
                                if idle_ticks > 375 {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(4));
                            }
                            Err(_) => break,
                        }
                    }
                }

                let Some((_path, mut file, accel_res, gyro_res)) = find_deck_motion_device() else {
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                };
                handle.available.store(true, Ordering::Relaxed);

                let mut ahrs = MahonyAhrs::new();
                let mut accel_raw = [0i32; 3];
                let mut gyro_raw = [0i32; 3];
                let mut last_ts = Instant::now();

                loop {
                    if !enabled_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    match file.read(&mut raw_buf) {
                        Ok(n) if n >= std::mem::size_of::<InputEvent>() => {
                            let count = n / std::mem::size_of::<InputEvent>();
                            for i in 0..count {
                                let ev = unsafe {
                                    std::ptr::read_unaligned(
                                        raw_buf
                                            .as_ptr()
                                            .add(i * std::mem::size_of::<InputEvent>())
                                            as *const InputEvent,
                                    )
                                };
                                match ev.type_ {
                                    EV_ABS => match ev.code {
                                        ABS_X => accel_raw[0] = ev.value,
                                        ABS_Y => accel_raw[1] = ev.value,
                                        ABS_Z => accel_raw[2] = ev.value,
                                        ABS_RX => gyro_raw[0] = ev.value,
                                        ABS_RY => gyro_raw[1] = ev.value,
                                        ABS_RZ => gyro_raw[2] = ev.value,
                                        _ => {}
                                    },
                                    EV_SYN if ev.code == SYN_REPORT => {
                                        let now = Instant::now();
                                        let dt = now.duration_since(last_ts).as_secs_f32();
                                        last_ts = now;
                                        let accel_g = [
                                            accel_raw[0] as f32 / accel_res[0],
                                            accel_raw[1] as f32 / accel_res[1],
                                            accel_raw[2] as f32 / accel_res[2],
                                        ];
                                        let gyro_rad = [
                                            (gyro_raw[0] as f32 / gyro_res[0]).to_radians(),
                                            (gyro_raw[1] as f32 / gyro_res[1]).to_radians(),
                                            (gyro_raw[2] as f32 / gyro_res[2]).to_radians(),
                                        ];
                                        let q = ahrs.update(accel_g, gyro_rad, dt);
                                        if let Ok(mut g) = handle.latest.write() {
                                            *g = Some((q, now));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Ok(_) => std::thread::sleep(Duration::from_millis(4)),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(4));
                        }
                        Err(_) => break,
                    }
                }
            }
        })
        .ok();
}

/// Fuse world-frame AirPods quaternion with world-frame Steam Deck quaternion so turning
/// together in a chair produces 0° relative yaw while turning your head away from the Deck tracks normally.
pub fn fuse_airpods_with_deck(
    q_airpods: Quat,
    q_deck: Quat,
    q_deck_neutral: Quat,
) -> Quat {
    let mut q_deck_turn = q_deck.mul(q_deck_neutral.conjugate()).normalize();
    if q_deck_turn.w < 0.0 {
        q_deck_turn = q_deck_turn.negate();
    }
    q_deck_turn.conjugate().mul(q_airpods).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{HeadTrackerFilter, SmartRecenterParams};

    #[test]
    fn parses_steam_deck_hid_report_and_integrates_yaw() {
        let mut pkt = [0u8; 64];
        pkt[0] = 0x01;
        pkt[2] = 0x09; // ID_CONTROLLER_DECK_STATE
        // +1g along +Y (held upright) -> bytes 28..30
        pkt[28..30].copy_from_slice(&16384i16.to_le_bytes());
        // +90 deg/s yaw around +Y -> bytes 34..36 (90 * 16 = 1440)
        pkt[34..36].copy_from_slice(&1440i16.to_le_bytes());
        let (accel, gyro) = parse_deck_hid_report(&pkt).expect("should parse deck HID packet");
        assert!((accel[1] - 1.0).abs() < 1e-4);
        assert!((gyro[1].to_degrees() - 90.0).abs() < 0.1);
    }

    #[test]
    fn handheld_fusion_cancels_chair_turn_and_tracks_head_turn() {
        let disabled = SmartRecenterParams {
            enabled: false,
            delay_secs: 3.0,
            glide_secs: 4.0,
            horizon_lock: true,
        };
        let q_ap_neutral = Quat::new(0.85, 0.35, 0.15, -0.36).normalize();
        let q_deck_neutral = Quat::new(0.92, -0.30, 0.10, 0.22).normalize();

        let rot_z = |deg: f32| {
            let h = deg.to_radians() * 0.5;
            Quat::new(h.cos(), 0.0, 0.0, h.sin())
        };

        let mut f = HeadTrackerFilter::new();
        for _ in 0..5 {
            let q = fuse_airpods_with_deck(q_ap_neutral, q_deck_neutral, q_deck_neutral);
            f.update_quat(q, 0.02, disabled, false, false);
        }

        // Spin +45° in a swivel chair holding the Deck in front of you -> 0° relative yaw!
        let chair = rot_z(45.0);
        let q_ap_chair = chair.mul(q_ap_neutral).normalize();
        let q_deck_chair = chair.mul(q_deck_neutral).normalize();
        let mut yaw = 0.0;
        for _ in 0..30 {
            let fused = fuse_airpods_with_deck(q_ap_chair, q_deck_chair, q_deck_neutral);
            let (y, _, _, _) = f.update_quat(fused, 0.02, disabled, false, false);
            yaw = y;
        }
        assert!(yaw.abs() < 0.5, "chair turn should cancel out, got yaw={yaw}");

        // Now turn head an extra +30° left away from the Deck screen -> +30° relative yaw!
        let q_ap_head = rot_z(75.0).mul(q_ap_neutral).normalize();
        for _ in 0..30 {
            let fused = fuse_airpods_with_deck(q_ap_head, q_deck_chair, q_deck_neutral);
            let (y, _, _, _) = f.update_quat(fused, 0.02, disabled, false, false);
            yaw = y;
        }
        assert!((yaw - 30.0).abs() < 0.5, "head turn away from Deck should be +30°, got yaw={yaw}");
    }
}
