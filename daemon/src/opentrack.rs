use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::aap_l2cap::ImuSample;

/// Listens for standard 48-byte OpenTrack UDP pose packets:
/// 6 little-endian f64 values: [X, Y, Z, Yaw, Pitch, Roll].
pub async fn run_opentrack_listener(port: u16, tx: mpsc::Sender<ImuSample>) {
    let addr = format!("127.0.0.1:{port}");
    let socket = match UdpSocket::bind(&addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[opentrack] failed to bind {addr}: {e}");
            return;
        }
    };

    let mut buf = [0u8; 256];
    while let Ok((len, _)) = socket.recv_from(&mut buf).await {
        if len < 48 {
            continue;
        }
        let yaw = f64::from_le_bytes(buf[24..32].try_into().unwrap()) as f32;
        let pitch = f64::from_le_bytes(buf[32..40].try_into().unwrap()) as f32;
        let roll = f64::from_le_bytes(buf[40..48].try_into().unwrap()) as f32;

        if yaw.is_finite() && pitch.is_finite() && roll.is_finite() {
            let _ = tx
                .send(ImuSample {
                    yaw_deg: -yaw,
                    pitch_deg: -pitch,
                    roll_deg: roll,
                    quat: None,
                    source: "opentrack_udp",
                })
                .await;
        }
    }
}
