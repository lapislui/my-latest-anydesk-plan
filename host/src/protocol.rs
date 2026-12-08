//! Phase 1 wire format, TCP, all integers big-endian.
//!
//! Host -> phone, once on connect:   b"RPH1", u8 version
//! Host -> phone, per message:       u32 payload_len, u8 flags, u64 host_time_us, payload
//!     flags bit 0 = keyframe, bit 1 = pong (payload = the 8-byte time the phone sent)
//! Phone -> host:                     u8 kind (1 = ping), u64 phone_time_us
//!
//! Phase 3 replaces TCP with encrypted QUIC; this format only has to survive Phase 1 and 2.

pub const MAGIC: &[u8; 4] = b"RPH1";
pub const VERSION: u8 = 1;
pub const FLAG_KEYFRAME: u8 = 1;
pub const FLAG_PONG: u8 = 2;
pub const MSG_PING: u8 = 1;
pub const PING_LEN: usize = 9;

pub fn handshake() -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.push(VERSION);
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

/// Returns the phone's timestamp if `buf` is a ping.
pub fn parse_ping(buf: &[u8; PING_LEN]) -> Option<[u8; 8]> {
    if buf[0] != MSG_PING {
        return None;
    }
    let mut t = [0u8; 8];
    t.copy_from_slice(&buf[1..]);
    Some(t)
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
    fn ping_roundtrip() {
        let mut b = [0u8; PING_LEN];
        b[0] = MSG_PING;
        b[8] = 42;
        assert_eq!(parse_ping(&b).unwrap()[7], 42);
        b[0] = 7;
        assert!(parse_ping(&b).is_none());
    }
}
