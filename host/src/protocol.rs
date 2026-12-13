//! Wire format v3, all integers big-endian, carried inside TLS 1.3.
//!
//! Phone -> host, once after the TLS handshake (the "hello"):
//!     b"RPH3", u8 kind
//!     kind 1 (AUTH): 32-byte device token
//!     kind 2 (PAIR): 16-byte pairing secret from the QR, 32-byte new device token,
//!                    u8 name_len, name (UTF-8, max 64 bytes)
//! Host -> phone reply: b"RPH3", u8 status (0 ok, 1 unknown device, 2 not in pairing mode,
//!     3 wrong or expired pairing code, 4 bad request). Anything but 0 closes the connection.
//!
//! Then host -> phone messages:  u32 payload_len, u8 type, u64 host_time_us, payload
//!     type 0 video frame, 1 video keyframe (Annex-B H.264 access unit)
//!     type 2 pong (the 8 bytes the phone sent)
//!     type 3 audio (older hosts): u32 sample_rate, u8 channels, then s16 little-endian PCM, interleaved
//!     type 6 audio: u32 sample_rate, u8 channels, then one Opus packet (10 ms)
//!     type 4 clipboard text from the PC (UTF-8)
//!     type 5 host addresses, sent once right after the reply: UTF-8 lines "key=value\n" with
//!            lan=<IP:port> and routes=<letters l,t,i of the allowed routes> always,
//!            ts=<Tailscale IP:port> and wan=<internet IP:port> when available
//!
//! And phone -> host messages:   u8 kind, u16 payload_len, payload
//!     kind 1 ping:           u64 phone_time_us
//!     kind 2 mouse move:     i16 dx, i16 dy             (relative, trackpad mode)
//!     kind 3 mouse position: u16 x, u16 y               (0..65535 across the screen, direct-touch mode)
//!     kind 4 mouse button:   u8 button (1 left, 2 right, 3 middle), u8 pressed (1 down, 0 up)
//!     kind 5 scroll:         i16 vertical, i16 horizontal (120 = one wheel notch; positive = up / right)
//!     kind 6 key:            u16 Windows virtual-key code, u8 pressed (1 down, 0 up)
//!     kind 7 text:           UTF-8 text to type
//!     kind 8 clipboard:      UTF-8 text to put on the PC clipboard

pub const MAGIC: &[u8; 4] = b"RPH3";
pub const HELLO_AUTH: u8 = 1;
pub const HELLO_PAIR: u8 = 2;
pub const TOKEN_LEN: usize = 32;
pub const SECRET_LEN: usize = 16;
pub const MAX_NAME_LEN: usize = 64;

pub const STATUS_OK: u8 = 0;
pub const STATUS_UNKNOWN_DEVICE: u8 = 1;
pub const STATUS_NOT_PAIRING: u8 = 2;
pub const STATUS_BAD_CODE: u8 = 3;
pub const STATUS_BAD_REQUEST: u8 = 4;

pub const TYPE_VIDEO: u8 = 0;
pub const TYPE_KEYFRAME: u8 = 1;
pub const TYPE_PONG: u8 = 2;
pub const TYPE_AUDIO: u8 = 3;
pub const TYPE_CLIPBOARD: u8 = 4;
pub const TYPE_HOST_INFO: u8 = 5;
pub const TYPE_AUDIO_OPUS: u8 = 6;

/// Largest phone -> host payload we accept (clipboard text).
pub const MAX_IN_PAYLOAD: usize = u16::MAX as usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InMsg {
    Ping([u8; 8]),
    MouseMove { dx: i16, dy: i16 },
    MousePos { x: u16, y: u16 },
    MouseButton { button: u8, pressed: bool },
    Scroll { vertical: i16, horizontal: i16 },
    Key { vk: u16, pressed: bool },
    Text(String),
    Clipboard(String),
    Unknown(u8),
}

pub fn reply(status: u8) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.push(status);
    v
}

pub fn encode_message(kind: u8, host_time_us: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(13 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(&host_time_us.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn audio_payload(sample_rate: u32, channels: u8, pcm_le: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(5 + pcm_le.len());
    p.extend_from_slice(&sample_rate.to_be_bytes());
    p.push(channels);
    p.extend_from_slice(pcm_le);
    p
}

pub fn host_info(lan: &str, tailscale: Option<&str>, internet: Option<&str>, routes: &str) -> Vec<u8> {
    let mut s = format!("lan={lan}\nroutes={routes}\n");
    if let Some(t) = tailscale {
        s.push_str(&format!("ts={t}\n"));
    }
    if let Some(w) = internet {
        s.push_str(&format!("wan={w}\n"));
    }
    s.into_bytes()
}

/// Takes every complete message from the front of `buf`. Incomplete bytes stay in `buf`.
pub fn drain_messages(buf: &mut Vec<u8>) -> Vec<InMsg> {
    let mut out = Vec::new();
    let mut pos = 0;
    while buf.len() - pos >= 3 {
        let kind = buf[pos];
        let len = u16::from_be_bytes([buf[pos + 1], buf[pos + 2]]) as usize;
        if buf.len() - pos - 3 < len {
            break;
        }
        let p = &buf[pos + 3..pos + 3 + len];
        out.push(parse(kind, p));
        pos += 3 + len;
    }
    buf.drain(..pos);
    out
}

fn parse(kind: u8, p: &[u8]) -> InMsg {
    let u16_at = |i: usize| u16::from_be_bytes([p[i], p[i + 1]]);
    let i16_at = |i: usize| i16::from_be_bytes([p[i], p[i + 1]]);
    match (kind, p.len()) {
        (1, 8) => {
            let mut t = [0u8; 8];
            t.copy_from_slice(p);
            InMsg::Ping(t)
        }
        (2, 4) => InMsg::MouseMove { dx: i16_at(0), dy: i16_at(2) },
        (3, 4) => InMsg::MousePos { x: u16_at(0), y: u16_at(2) },
        (4, 2) => InMsg::MouseButton { button: p[0], pressed: p[1] != 0 },
        (5, 4) => InMsg::Scroll { vertical: i16_at(0), horizontal: i16_at(2) },
        (6, 3) => InMsg::Key { vk: u16_at(0), pressed: p[2] != 0 },
        (7, _) => InMsg::Text(String::from_utf8_lossy(p).into_owned()),
        (8, _) => InMsg::Clipboard(String::from_utf8_lossy(p).into_owned()),
        (k, _) => InMsg::Unknown(k),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_layout() {
        let m = encode_message(TYPE_KEYFRAME, 0x0102, &[9, 8, 7]);
        assert_eq!(m, vec![0, 0, 0, 3, 1, 0, 0, 0, 0, 0, 0, 1, 2, 9, 8, 7]);
    }

    #[test]
    fn parses_every_kind_and_keeps_partials() {
        let mut b = vec![];
        b.extend([1, 0, 8, 0, 0, 0, 0, 0, 0, 0, 42]);
        b.extend([2, 0, 4, 0xff, 0xfe, 0, 3]);
        b.extend([3, 0, 4, 0x80, 0, 0xff, 0xff]);
        b.extend([4, 0, 2, 2, 1]);
        b.extend([5, 0, 4, 0, 120, 0xff, 0x88]);
        b.extend([6, 0, 3, 0, 0x41, 0]);
        b.extend([7, 0, 2, b'h', b'i']);
        b.extend([8, 0, 3, b'a', b'b', b'c']);
        b.extend([7, 0, 5, b'x']); // incomplete
        let m = drain_messages(&mut b);
        assert_eq!(m.len(), 8);
        assert_eq!(m[0], InMsg::Ping([0, 0, 0, 0, 0, 0, 0, 42]));
        assert_eq!(m[1], InMsg::MouseMove { dx: -2, dy: 3 });
        assert_eq!(m[2], InMsg::MousePos { x: 0x8000, y: 0xffff });
        assert_eq!(m[3], InMsg::MouseButton { button: 2, pressed: true });
        assert_eq!(m[4], InMsg::Scroll { vertical: 120, horizontal: -120 });
        assert_eq!(m[5], InMsg::Key { vk: 0x41, pressed: false });
        assert_eq!(m[6], InMsg::Text("hi".into()));
        assert_eq!(m[7], InMsg::Clipboard("abc".into()));
        assert_eq!(b, vec![7, 0, 5, b'x']);
    }

    #[test]
    fn wrong_length_is_unknown_not_a_crash() {
        let mut b = vec![2, 0, 1, 5];
        assert_eq!(drain_messages(&mut b), vec![InMsg::Unknown(2)]);
    }

    #[test]
    fn reply_and_audio_layout() {
        assert_eq!(reply(STATUS_BAD_CODE), b"RPH3\x03".to_vec());
        assert_eq!(audio_payload(48000, 2, &[1, 2]), vec![0, 0, 0xbb, 0x80, 2, 1, 2]);
        assert_eq!(host_info("192.168.1.6:47900", Some("100.80.1.2:47900"), None, "lt"), b"lan=192.168.1.6:47900\nroutes=lt\nts=100.80.1.2:47900\n".to_vec());
    }
}
