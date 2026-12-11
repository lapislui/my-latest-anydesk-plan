//! Wire format, all integers big-endian, carried inside TLS 1.3.
//!
//! Phone -> host, once after the TLS handshake (the "hello"):
//!     b"RPH2", u8 kind
//!     kind 1 (AUTH): 32-byte device token
//!     kind 2 (PAIR): 16-byte pairing secret from the QR, 32-byte new device token,
//!                    u8 name_len, name (UTF-8, max 64 bytes)
//! Host -> phone reply: b"RPH2", u8 status (0 ok, 1 unknown device, 2 not in pairing mode,
//!     3 wrong or expired pairing code, 4 bad request). Anything but 0 closes the connection.
//! Then, host -> phone:  u32 payload_len, u8 flags, u64 host_time_us, payload
//!     flags bit 0 = keyframe, bit 1 = pong (payload = the 8-byte time the phone sent)
//! Phone -> host:        u8 kind (1 = ping), u64 phone_time_us

pub const MAGIC: &[u8; 4] = b"RPH2";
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

pub const FLAG_KEYFRAME: u8 = 1;
pub const FLAG_PONG: u8 = 2;
pub const MSG_PING: u8 = 1;
pub const PING_LEN: usize = 9;

pub fn reply(status: u8) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.push(status);
    v
}

pub fn encode_message(flags: u8, host_time_us: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(13 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.push(flags);
    out.extend_from_slice(&host_time_us.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Takes every complete 9-byte ping from the front of `buf` and returns their timestamps.
/// Unknown message kinds are skipped. Incomplete trailing bytes stay in `buf`.
pub fn drain_pings(buf: &mut Vec<u8>) -> Vec<[u8; 8]> {
    let mut out = Vec::new();
    let mut used = 0;
    while buf.len() - used >= PING_LEN {
        let msg = &buf[used..used + PING_LEN];
        if msg[0] == MSG_PING {
            let mut t = [0u8; 8];
            t.copy_from_slice(&msg[1..]);
            out.push(t);
        }
        used += PING_LEN;
    }
    buf.drain(..used);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_layout() {
        let m = encode_message(FLAG_KEYFRAME, 0x0102, &[9, 8, 7]);
        assert_eq!(m, vec![0, 0, 0, 3, 1, 0, 0, 0, 0, 0, 0, 1, 2, 9, 8, 7]);
    }

    #[test]
    fn pings_are_drained_and_partials_kept() {
        let mut b = vec![1, 0, 0, 0, 0, 0, 0, 0, 42, 1, 0, 0];
        let p = drain_pings(&mut b);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0][7], 42);
        assert_eq!(b, vec![1, 0, 0]);
    }

    #[test]
    fn reply_layout() {
        assert_eq!(reply(STATUS_BAD_CODE), b"RPH2\x03".to_vec());
    }
}
