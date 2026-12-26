use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::config::RecenterHotkey;

const EV_KEY: u16 = 0x01;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_SELECT: u16 = 0x13a;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    type_: u16,
    code: u16,
    value: i32,
}

const fn ioc_read(typ: u8, nr: u8, size: usize) -> libc::c_ulong {
    ((2u64 << 30) | ((size as u64) << 16) | ((typ as u64) << 8) | (nr as u64)) as libc::c_ulong
}

fn device_supports_gamepad_buttons(fd: i32) -> bool {
    let mut key_bits = [0u8; 96]; // covers keys 0..767 (includes BTN_TL..BTN_THUMBR at 310..318)
    let req = ioc_read(b'E', 0x20 + EV_KEY as u8, key_bits.len());
    let rc = unsafe { libc::ioctl(fd, req, key_bits.as_mut_ptr()) };
    if rc < 0 {
        return false;
    }
    let has_bit = |code: u16| -> bool {
        let idx = (code / 8) as usize;
        let bit = code % 8;
        idx < key_bits.len() && (key_bits[idx] & (1 << bit)) != 0
    };
    has_bit(BTN_TL) && has_bit(BTN_TR) && (has_bit(BTN_THUMBL) || has_bit(BTN_THUMBR))
}

fn chord_for_hotkey(hotkey: RecenterHotkey) -> &'static [u16] {
    match hotkey {
        RecenterHotkey::Off => &[],
        RecenterHotkey::L1R1L3 => &[BTN_TL, BTN_TR, BTN_THUMBL],
        RecenterHotkey::L1R1R3 => &[BTN_TL, BTN_TR, BTN_THUMBR],
        RecenterHotkey::SelectR3 => &[BTN_SELECT, BTN_THUMBR],
    }
}

struct OpenedPad {
    file: File,
    pressed: HashSet<u16>,
    chord_latched: bool,
}

/// Passive read-only evdev gamepad chord listener (never grabs devices).
/// Fires a recenter signal whenever the configured controller chord is pressed.
pub fn spawn_gamepad_hotkey_listener(
    hotkey_cfg: Arc<RwLock<RecenterHotkey>>,
    recenter_tx: mpsc::Sender<&'static str>,
) {
    std::thread::Builder::new()
        .name("spatialpods-hotkey".to_string())
        .spawn(move || {
            let mut pads: HashMap<PathBuf, OpenedPad> = HashMap::new();
            let mut last_scan = Instant::now() - Duration::from_secs(10);
            let mut last_trigger = Instant::now() - Duration::from_secs(5);
            let mut raw_buf = [0u8; std::mem::size_of::<InputEvent>() * 16];

            loop {
                let active_hotkey = *hotkey_cfg.read().unwrap();
                let chord = chord_for_hotkey(active_hotkey);

                if chord.is_empty() {
                    if !pads.is_empty() {
                        pads.clear();
                    }
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }

                if last_scan.elapsed() >= Duration::from_secs(5) {
                    rescan_gamepads(&mut pads);
                    last_scan = Instant::now();
                }

                let mut dead_paths = Vec::new();
                let mut triggered = false;

                for (path, pad) in pads.iter_mut() {
                    loop {
                        match pad.file.read(&mut raw_buf) {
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
                                    if ev.type_ != EV_KEY {
                                        continue;
                                    }
                                    if ev.value > 0 {
                                        pad.pressed.insert(ev.code);
                                    } else if ev.value == 0 {
                                        pad.pressed.remove(&ev.code);
                                    }
                                }
                            }
                            Ok(_) => break,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                dead_paths.push(path.clone());
                                break;
                            }
                        }
                    }

                    let all_down = chord.iter().all(|c| pad.pressed.contains(c));
                    if all_down && !pad.chord_latched {
                        pad.chord_latched = true;
                        triggered = true;
                    } else if !all_down {
                        pad.chord_latched = false;
                    }
                }

                for p in dead_paths {
                    pads.remove(&p);
                }

                if triggered && last_trigger.elapsed() >= Duration::from_millis(600) {
                    last_trigger = Instant::now();
                    let _ = recenter_tx.try_send("hotkey");
                }

                std::thread::sleep(Duration::from_millis(20));
            }
        })
        .ok();
}

fn rescan_gamepads(pads: &mut HashMap<PathBuf, OpenedPad>) {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with("event") || pads.contains_key(&path) {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        else {
            continue;
        };
        if device_supports_gamepad_buttons(file.as_raw_fd()) {
            pads.insert(
                path,
                OpenedPad {
                    file,
                    pressed: HashSet::new(),
                    chord_latched: false,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_chords_are_distinct() {
        assert!(chord_for_hotkey(RecenterHotkey::Off).is_empty());
        assert_eq!(
            chord_for_hotkey(RecenterHotkey::L1R1L3),
            &[BTN_TL, BTN_TR, BTN_THUMBL]
        );
        assert_eq!(
            chord_for_hotkey(RecenterHotkey::L1R1R3),
            &[BTN_TL, BTN_TR, BTN_THUMBR]
        );
        assert_eq!(
            chord_for_hotkey(RecenterHotkey::SelectR3),
            &[BTN_SELECT, BTN_THUMBR]
        );
    }
}
