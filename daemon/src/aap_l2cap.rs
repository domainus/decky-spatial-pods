use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use tokio::sync::mpsc;

pub const AAP_PREFIX: [u8; 4] = [0x04, 0x00, 0x04, 0x00];
pub const AAP_PSM: u16 = 0x1001;
pub const AAP_DESIRED_IMTU: u16 = 4096;

/// AAP init & notification packets (matches MagicPodsCore / LibrePods).
pub const AAP_HANDSHAKE: &[u8] = &[
    0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
pub const AAP_NOTIFY_ALL: &[u8] = &[0x04, 0x00, 0x04, 0x00, 0x0F, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];

/// Start head tracking (legacy AirPods Pro / AirPods 3, service 14 @ 25 Hz).
pub const AAP_START_LEGACY: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x08, 0xA1, 0x02,
    0x42, 0x0B, 0x08, 0x0E, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x40, 0x9C, 0x00, 0x00,
];
pub const AAP_STOP_LEGACY: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x11, 0x00, 0x08, 0x7E, 0x10,
    0x02, 0x42, 0x0B, 0x08, 0x4E, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00,
];

/// Start head tracking (newer firmware RTBuddy DEVMOTION6, service 16 @ 50 Hz).
pub const AAP_START_DEVMOTION6: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x08, 0x93, 0x01,
    0x42, 0x0B, 0x08, 0x10, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x20, 0x4E, 0x00, 0x00,
];
pub const AAP_STOP_DEVMOTION6: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x08, 0x95, 0x01,
    0x42, 0x0B, 0x08, 0x10, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00,
];

/// Start head tracking (AirPods Max 2 firmware 8E258, service 6 @ 50 Hz).
pub const AAP_START_MAX2: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x08, 0x98, 0x01,
    0x42, 0x0B, 0x08, 0x06, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x20, 0x4E, 0x00, 0x00,
];
pub const AAP_STOP_MAX2: &[u8] = &[
    0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x08, 0x9A, 0x01,
    0x42, 0x0B, 0x08, 0x06, 0x10, 0x02, 0x1A, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00,
];

use crate::math::Quat;

#[derive(Debug, Clone, Copy)]
pub struct ImuSample {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub roll_deg: f32,
    pub quat: Option<Quat>,
    pub source: &'static str,
}

/// Minimal zero-allocation protobuf wire reader for RTBuddy AAP 0x17 frames.
struct PbReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> PbReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_varint(&mut self) -> Option<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        while self.pos < self.buf.len() && shift < 64 {
            let b = self.buf[self.pos];
            self.pos += 1;
            out |= ((b & 0x7F) as u64) << shift;
            if (b & 0x80) == 0 {
                return Some(out);
            }
            shift += 7;
        }
        None
    }

    fn next_field(&mut self) -> Option<(u32, u8, u64, &'a [u8])> {
        if self.pos >= self.buf.len() {
            return None;
        }
        let tag = self.read_varint()?;
        let field_num = (tag >> 3) as u32;
        let wire_type = (tag & 0x07) as u8;
        match wire_type {
            0 => {
                let v = self.read_varint()?;
                Some((field_num, 0, v, &[]))
            }
            1 => {
                if self.pos + 8 > self.buf.len() {
                    return None;
                }
                let slice = &self.buf[self.pos..self.pos + 8];
                self.pos += 8;
                Some((field_num, 1, 0, slice))
            }
            2 => {
                let len = self.read_varint()? as usize;
                if self.pos + len > self.buf.len() {
                    return None;
                }
                let slice = &self.buf[self.pos..self.pos + len];
                self.pos += len;
                Some((field_num, 2, len as u64, slice))
            }
            5 => {
                if self.pos + 4 > self.buf.len() {
                    return None;
                }
                let slice = &self.buf[self.pos..self.pos + 4];
                self.pos += 4;
                Some((field_num, 5, 0, slice))
            }
            _ => None,
        }
    }
}

/// Extract RTBuddy sensor payload from an AAP 0x17 packet.
/// Supports both:
/// - Protobuf field 3 (`sensorStream`, AirPods Pro 2/3 & AirPods 3/4): 2-byte LE service ID + 58-byte payload
/// - Protobuf field 7 (`command`, AirPods Max 2): submessage { field 1: service, field 3: payload }
pub fn extract_rtbuddy_payload(packet: &[u8]) -> Option<(i32, &[u8])> {
    if packet.len() < 12 || packet[0..4] != AAP_PREFIX || packet[4] != 0x17 || packet[5] != 0x00 {
        return None;
    }
    let descriptor = u32::from_le_bytes([packet[6], packet[7], packet[8], packet[9]]);
    if descriptor != 0x0010_0000 {
        return None;
    }
    let declared_len = u16::from_le_bytes([packet[10], packet[11]]) as usize;
    let pb_len = declared_len.min(packet.len() - 12);
    let mut reader = PbReader::new(&packet[12..12 + pb_len]);

    while let Some((num, wire, _, bytes)) = reader.next_field() {
        if num == 3 && wire == 2 && bytes.len() >= 60 {
            let svc = u16::from_le_bytes([bytes[0], bytes[1]]) as i32;
            return Some((svc, &bytes[2..]));
        }
        if num == 7 && wire == 2 {
            let mut cmd_reader = PbReader::new(bytes);
            let mut service: Option<i32> = None;
            let mut payload: Option<&[u8]> = None;
            while let Some((cnum, cwire, cval, cbytes)) = cmd_reader.next_field() {
                if cnum == 1 && cwire == 0 {
                    service = Some(cval as i32);
                } else if cnum == 3 && cwire == 2 {
                    payload = Some(cbytes);
                }
            }
            if let (Some(svc), Some(pl)) = (service, payload) {
                if !pl.is_empty() {
                    return Some((svc, pl));
                }
            }
        }
    }
    None
}

/// Decode an AAP 0x17 head-tracking packet into a normalized raw quaternion.
pub fn decode_aap_head_tracking_quat(packet: &[u8]) -> Option<Quat> {
    let (service, payload) = extract_rtbuddy_payload(packet)?;
    if !matches!(service, 6 | 14 | 16) || payload.len() < 58 || payload[0] != 1 || payload[9] != 3 {
        return None;
    }

    let o1 = i16::from_le_bytes([payload[20], payload[21]]) as f64;
    let o2 = i16::from_le_bytes([payload[22], payload[23]]) as f64;
    let o3 = i16::from_le_bytes([payload[24], payload[25]]) as f64;

    const SCALE: f64 = 32768.0;
    let len_sq = (o1 * o1 + o2 * o2 + o3 * o3) / (SCALE * SCALE);
    if !(0.01..=1.01).contains(&len_sq) {
        return None;
    }

    let x = o1 / SCALE;
    let y = o2 / SCALE;
    let z = o3 / SCALE;
    let w = (1.0 - len_sq).max(0.0).sqrt();
    let norm = (x * x + y * y + z * z + w * w).sqrt();
    Some(Quat::new(
        (w / norm) as f32,
        (x / norm) as f32,
        (y / norm) as f32,
        (z / norm) as f32,
    ))
}

/// Decode an AAP 0x17 head-tracking packet into (yaw_deg, pitch_deg, roll_deg).
#[allow(dead_code)]
pub fn decode_aap_head_tracking(packet: &[u8]) -> Option<(f32, f32, f32)> {
    let q = decode_aap_head_tracking_quat(packet)?;
    Some(crate::math::airpods_quat_to_ypr_deg(q))
}

#[repr(C)]
struct SockAddrL2 {
    l2_family: u16,
    l2_psm: u16,
    l2_bdaddr: [u8; 6],
    l2_cid: u16,
    l2_bdaddr_type: u8,
}

#[repr(C)]
struct L2capOptions {
    omtu: u16,
    imtu: u16,
    flush_to: u16,
    mode: u8,
    fcs: u8,
    max_tx: u8,
    txwin_size: u16,
}

const AF_BLUETOOTH: i32 = 31;
const BTPROTO_L2CAP: i32 = 0;
const SOL_L2CAP: i32 = 6;
const L2CAP_OPTIONS: i32 = 1;

fn parse_mac_le(mac: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = mac.split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        out[5 - i] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(out)
}

pub fn connect_l2cap_aap(mac: &str) -> io::Result<OwnedFd> {
    let bdaddr = parse_mac_le(mac)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid MAC address"))?;

    let fd = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_SEQPACKET, BTPROTO_L2CAP) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // Raise L2CAP receive MTU so AirPods devmotion6 descriptors (>833B) are not truncated.
    let mut opts = L2capOptions {
        omtu: 0,
        imtu: AAP_DESIRED_IMTU,
        flush_to: 0,
        mode: 0,
        fcs: 0,
        max_tx: 0,
        txwin_size: 0,
    };
    let mut optlen = std::mem::size_of::<L2capOptions>() as libc::socklen_t;
    unsafe {
        let _ = libc::getsockopt(
            owned.as_raw_fd(),
            SOL_L2CAP,
            L2CAP_OPTIONS,
            &mut opts as *mut _ as *mut libc::c_void,
            &mut optlen,
        );
        opts.imtu = AAP_DESIRED_IMTU;
        let _ = libc::setsockopt(
            owned.as_raw_fd(),
            SOL_L2CAP,
            L2CAP_OPTIONS,
            &opts as *const _ as *const libc::c_void,
            std::mem::size_of::<L2capOptions>() as libc::socklen_t,
        );
    }

    let addr = SockAddrL2 {
        l2_family: AF_BLUETOOTH as u16,
        l2_psm: AAP_PSM.to_le(),
        l2_bdaddr: bdaddr,
        l2_cid: 0,
        l2_bdaddr_type: 0,
    };

    let rc = unsafe {
        libc::connect(
            owned.as_raw_fd(),
            &addr as *const SockAddrL2 as *const libc::sockaddr,
            std::mem::size_of::<SockAddrL2>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(owned)
}

fn send_packet(fd: &OwnedFd, data: &[u8]) -> io::Result<()> {
    let n = unsafe {
        libc::send(
            fd.as_raw_fd(),
            data.as_ptr() as *const libc::c_void,
            data.len(),
            0,
        )
    };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Runs a blocking L2CAP head-tracking session on a dedicated OS thread until `stop_rx` closes.
pub fn spawn_direct_l2cap_reader(
    mac: String,
    tx: mpsc::Sender<ImuSample>,
) -> tokio::sync::oneshot::Sender<()> {
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

    std::thread::spawn(move || {
        let fd = match connect_l2cap_aap(&mac) {
            Ok(fd) => fd,
            Err(e) => {
                eprintln!("[aap_l2cap] failed to connect to {mac}: {e}");
                return;
            }
        };

        // Set a 250ms recv timeout so we can check stop_rx promptly.
        let tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 250_000,
        };
        unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                &tv as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }

        let _ = send_packet(&fd, AAP_HANDSHAKE);
        std::thread::sleep(Duration::from_millis(80));
        let _ = send_packet(&fd, AAP_NOTIFY_ALL);
        std::thread::sleep(Duration::from_millis(80));
        // Request both legacy (svc 14), devmotion6 (svc 16), and Max2 (svc 6)
        let _ = send_packet(&fd, AAP_START_LEGACY);
        let _ = send_packet(&fd, AAP_START_DEVMOTION6);
        let _ = send_packet(&fd, AAP_START_MAX2);

        let mut buf = [0u8; 4096];
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            let n = unsafe {
                libc::recv(
                    fd.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    0,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::TimedOut
                {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            if let Some(q) = decode_aap_head_tracking_quat(&buf[..n as usize]) {
                let (yaw, pitch, roll) = crate::math::airpods_quat_to_ypr_deg(q);
                let _ = tx.blocking_send(ImuSample {
                    yaw_deg: yaw,
                    pitch_deg: pitch,
                    roll_deg: roll,
                    quat: Some(q),
                    source: "direct_l2cap",
                });
            }
        }

        let _ = send_packet(&fd, AAP_STOP_LEGACY);
        let _ = send_packet(&fd, AAP_STOP_DEVMOTION6);
        let _ = send_packet(&fd, AAP_STOP_MAX2);
    });

    stop_tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_synthetic_rtbuddy_sensor_packet() {
        // Construct a valid AAP 0x17 RTBuddy frame with service=16, 58-byte payload,
        // payload[0]=1, payload[9]=3, and a valid unit quaternion vector at offsets 20..26.
        let mut payload = vec![0u8; 58];
        payload[0] = 1;
        payload[9] = 3;
        // o1=0, o2=0, o3=8192 (~0.25 on Z-up yaw axis) => non-zero valid quaternion
        payload[20..22].copy_from_slice(&0i16.to_le_bytes());
        payload[22..24].copy_from_slice(&0i16.to_le_bytes());
        payload[24..26].copy_from_slice(&8192i16.to_le_bytes());

        // Inner protobuf: field 1 varint = 16 (0x08 0x10), field 3 bytes len=58 (0x1A 0x3A ...)
        let mut inner = vec![0x08, 16, 0x1A, 58];
        inner.extend_from_slice(&payload);

        // Outer protobuf: field 7 bytes (tag = (7<<3)|2 = 0x3A)
        let mut outer = vec![0x3A, inner.len() as u8];
        outer.extend_from_slice(&inner);

        let mut pkt = vec![0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00];
        pkt.extend_from_slice(&(outer.len() as u16).to_le_bytes());
        pkt.extend_from_slice(&outer);

        let decoded = decode_aap_head_tracking(&pkt);
        assert!(decoded.is_some(), "expected valid head-tracking decode");
        let (yaw, _pitch, _roll) = decoded.unwrap();
        assert!(yaw.abs() > 10.0, "expected non-trivial yaw, got {yaw}");
    }

    #[test]
    fn decodes_real_airpods_pro3_field3_packet() {
        // Real captured 79-byte AAP 0x17 field-3 DEVMOTION6 packet from AirPods Pro 3 (0x2027)
        let pkt: [u8; 79] = [
            0x04, 0x00, 0x04, 0x00, 0x17, 0x00, 0x00, 0x00, 0x10, 0x00, 0x43, 0x00, 0x08, 0x8a,
            0x16, 0x10, 0x03, 0x1a, 0x3c, 0x10, 0x00, 0x01, 0xb0, 0xaf, 0xe7, 0x5b, 0xf4, 0x03,
            0x00, 0x00, 0x03, 0x00, 0x43, 0x87, 0x7b, 0xff, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x9f,
            0xb9, 0x59, 0xbe, 0x22, 0xce, 0x06, 0x00, 0xfc, 0xff, 0xfe, 0xff, 0x9c, 0x84, 0x9c,
            0x84, 0x9c, 0x84, 0xf1, 0xff, 0x08, 0x00, 0x09, 0x00, 0x12, 0xfc, 0xd5, 0x00, 0xa5,
            0x00, 0x6f, 0x41, 0x8b, 0x39, 0xfe, 0x23, 0x00, 0x00,
        ];
        let decoded = decode_aap_head_tracking(&pkt);
        assert!(decoded.is_some(), "expected real AirPods Pro 3 packet to decode");
        let (yaw, pitch, roll) = decoded.unwrap();
        assert!(yaw.is_finite() && pitch.is_finite() && roll.is_finite());
    }
}
