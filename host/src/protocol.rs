//! Wire format v3, all integers big-endian, carried inside TLS 1.3.
//!
//! Phone -> host, once after the TLS handshake (the "hello"):
//!     b"RPH3", u8 kind
//!     kind 1 (AUTH): 32-byte device token
//!     kind 2 (PAIR): 16-byte pairing secret from the QR, 32-byte new device token,
//!                    u8 name_len, name (UTF-8, max 64 bytes)
//!     kind 3 (REQUEST, connect by ID and wait for Accept on the PC): 32-byte new device token,
//!                    u8 name_len, name. The host answers within 35 s.
//!     kind 4 (LOGIN, connect by ID with an account's PIN or password, SRP-6a, see srp.rs):
//!                    u8 user_len, user, 256-byte A, 32-byte new device token, u8 name_len, name.
//!                    Host replies b"RPH3" 7, 16-byte salt, 256-byte B; phone sends 32-byte M1;
//!                    host replies b"RPH3" 0 + 32-byte M2 (phone must check it) or a failure status.
//! Host -> phone reply: b"RPH3", u8 status (0 ok, 1 unknown device, 2 not in pairing mode,
//!     3 wrong or expired pairing code / wrong PIN or password, 4 bad request, 5 declined on the PC,
//!     6 nobody answered on the PC, 7 login continues (kind 4 only), 8 account locked for 15 minutes
//!     after too many wrong tries, 9 this way of connecting is turned off on the PC).
//!     Anything but 0 and 7 closes the connection.
//!
//! Then host -> phone messages:  u32 payload_len, u8 type, u64 host_time_us, payload
//!     type 0 video frame, 1 video keyframe (Annex-B H.264 access unit)
//!     type 2 pong (the 8 bytes the phone sent)
//!     type 3 audio (older hosts): u32 sample_rate, u8 channels, then s16 little-endian PCM, interleaved
//!     type 6 audio: u32 sample_rate, u8 channels, then one Opus packet (10 ms)
//!     type 4 clipboard text from the PC (UTF-8)
//!     type 5 host addresses, sent once right after the reply: UTF-8 lines "key=value\n" with
//!            lan=<IP:port>, routes=<letters l,t,i of the allowed routes> and id=<9-digit PC ID> always,
//!            ts=<VPN IP:port> (Tailscale, else ZeroTier) and wan=<internet IP:port> when available,
//!            and one vpn=<IP:port> <VPN name> line for every VPN a phone can use, and
//!            phone=<n>, the version of the phone app that goes with this PC app
//!     type 7 stream info, sent right before the first frame of every (re)started stream:
//!            UTF-8 lines codec=<h264|hevc>, display=<index>, displays=<count>,
//!            gamepad=<ready|missing|off>. A codec change means: recreate the video decoder.
//!     type 8 game library: UTF-8 JSON array of {"id","name","source","art"} ("art" may be "")
//!     type 9 file from the PC starts:  u32 file_id, u64 size, UTF-8 file name
//!     type 10 file data:               u32 file_id, bytes (at most 60000)
//!     type 11 file from the PC ends:   u32 file_id
//!     type 12 file to the PC result:   u32 file_id, u8 ok (1 saved, 0 failed), UTF-8 message
//!     type 13 notice:                  UTF-8 text to show briefly on the phone
//!     type 14 typing spot:             u16 top, u16 bottom (0..65535 down the streamed monitor) of the text cursor
//!                                      or mouse pointer, sent on change while the phone's keyboard is open
//!     type 15 now playing:             UTF-8 JSON, see media::NowPlaying. Sent once at the start and on change
//!     type 16 cover:                   u32 number (the "art" of type 15), then a JPEG or PNG file
//!     type 17 mouse pointer:           u16 x, u16 y (0..65535 across the streamed monitor), sent on change
//!                                      while the phone is zoomed in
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
//!     kind 9 gamepad:        u8 pad (0..3), u16 XInput buttons, u8 left trigger, u8 right trigger,
//!                            i16 left x, i16 left y, i16 right x, i16 right y (y positive = up)
//!     kind 10 library:       (empty) asks for the game library (answered with type 8)
//!     kind 11 launch game:   UTF-8 game id from the library
//!     kind 12 file start:    u32 file_id, u64 size, UTF-8 file name   (phone -> PC)
//!     kind 13 file data:     u32 file_id, bytes (at most 60000)
//!     kind 14 file end:      u32 file_id
//!     kind 15 display:       u8 monitor index to stream
//!     kind 16 file cancel:   u32 file_id (stop a PC -> phone transfer, or abandon a phone -> PC one)
//!     kind 17 keyboard:      u8 open (1 the phone's on-screen keyboard is open, 0 closed)
//!     kind 18 zoomed:        u8 on (1 the phone is zoomed in and wants type 17, 0 not any more)
//!     kind 19 media:         u8 command (1 play, 2 pause, 3 play/pause, 4 next, 5 previous,
//!                            6 seek, followed by u64 milliseconds)
//!     kind 20 video:         u8 on (0 stop sending video, the phone's screen is off or shows another app;
//!                            1 start again with stream info and a keyframe). Sound and the rest go on.
//!     kind 21 phone app:     u16 version of the phone app, sent after every type 7. Older ones don't send it.

/// Version of docs/ai-studio-prompt.md, the phone app that goes with this code. Raise it here and
/// there whenever the phone app has to be built again.
pub const PHONE_APP: u16 = 10;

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
pub const STATUS_DECLINED: u8 = 5;
pub const STATUS_NO_ANSWER: u8 = 6;
pub const STATUS_CONTINUE: u8 = 7;
pub const STATUS_LOCKED: u8 = 8;
pub const STATUS_OFF: u8 = 9;
pub const HELLO_REQUEST: u8 = 3;
pub const HELLO_LOGIN: u8 = 4;

pub const TYPE_VIDEO: u8 = 0;
pub const TYPE_KEYFRAME: u8 = 1;
pub const TYPE_PONG: u8 = 2;
pub const TYPE_AUDIO: u8 = 3;
pub const TYPE_CLIPBOARD: u8 = 4;
pub const TYPE_HOST_INFO: u8 = 5;
pub const TYPE_AUDIO_OPUS: u8 = 6;
pub const TYPE_STREAM_INFO: u8 = 7;
pub const TYPE_LIBRARY: u8 = 8;
pub const TYPE_FILE_START: u8 = 9;
pub const TYPE_FILE_DATA: u8 = 10;
pub const TYPE_FILE_END: u8 = 11;
pub const TYPE_FILE_RESULT: u8 = 12;
pub const TYPE_NOTICE: u8 = 13;
pub const TYPE_TYPING_SPOT: u8 = 14;
pub const TYPE_NOW_PLAYING: u8 = 15;
pub const TYPE_COVER: u8 = 16;
pub const TYPE_POINTER: u8 = 17;

/// Largest file chunk either side sends.
pub const FILE_CHUNK: usize = 60_000;

/// Largest phone -> host payload we accept (clipboard text).
pub const MAX_IN_PAYLOAD: usize = u16::MAX as usize;

use crate::media::MediaCommand;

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
    Gamepad(Pad),
    LibraryRequest,
    Launch(String),
    FileStart { id: u32, size: u64, name: String },
    FileData { id: u32, data: Vec<u8> },
    FileEnd(u32),
    Display(u8),
    FileCancel(u32),
    Keyboard(bool),
    Zoomed(bool),
    Media(MediaCommand),
    Video(bool),
    PhoneApp(u16),
    Unknown(u8),
}

/// One controller's full state, XInput layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pad {
    pub index: u8,
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

pub fn stream_info(codec: &str, display: u32, displays: u32, gamepad: &str) -> Vec<u8> {
    format!("codec={codec}\ndisplay={display}\ndisplays={displays}\ngamepad={gamepad}\n").into_bytes()
}

pub fn file_start(id: u32, size: u64, name: &str) -> Vec<u8> {
    let mut p = id.to_be_bytes().to_vec();
    p.extend_from_slice(&size.to_be_bytes());
    p.extend_from_slice(name.as_bytes());
    p
}

pub fn file_data(id: u32, data: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + data.len());
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(data);
    p
}

pub fn file_result(id: u32, ok: bool, message: &str) -> Vec<u8> {
    let mut p = id.to_be_bytes().to_vec();
    p.push(ok as u8);
    p.extend_from_slice(message.as_bytes());
    p
}

pub fn typing_spot(top: u16, bottom: u16) -> Vec<u8> {
    [top.to_be_bytes(), bottom.to_be_bytes()].concat()
}

/// A cover picture with its number.
pub fn cover(number: u32, image: &[u8]) -> Vec<u8> {
    [&number.to_be_bytes()[..], image].concat()
}

pub fn pointer(x: u16, y: u16) -> Vec<u8> {
    [x.to_be_bytes(), y.to_be_bytes()].concat()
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

/// `vpns` are (address, VPN name), best first. The first also goes out as `ts`, the only VPN
/// address phone apps before v6 know.
pub fn host_info(lan: &str, vpns: &[(String, &str)], internet: Option<&str>, routes: &str, id: &str) -> Vec<u8> {
    let mut s = format!("lan={lan}\nroutes={routes}\nid={id}\nphone={PHONE_APP}\n");
    if let Some((address, _)) = vpns.first() {
        s.push_str(&format!("ts={address}\n"));
    }
    for (address, name) in vpns {
        s.push_str(&format!("vpn={address} {name}\n"));
    }
    if let Some(w) = internet {
        s.push_str(&format!("wan={w}\n"));
    }
    s.into_bytes()
}

/// Takes every complete message from the front of `buf`. Incomplete bytes stay in `buf`.
pub fn drain_messages(buf: &mut Vec<u8>) -> Vec<InMsg> {
    drain_raw(buf).iter().map(|m| parse_raw(m)).collect()
}

/// Like `drain_messages`, but leaves each message in its wire form (to pass it on).
pub fn drain_raw(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while buf.len() - pos >= 3 {
        let len = u16::from_be_bytes([buf[pos + 1], buf[pos + 2]]) as usize;
        if buf.len() - pos - 3 < len {
            break;
        }
        out.push(buf[pos..pos + 3 + len].to_vec());
        pos += 3 + len;
    }
    buf.drain(..pos);
    out
}

/// Reads one message from `drain_raw`.
pub fn parse_raw(message: &[u8]) -> InMsg {
    parse(message[0], &message[3..])
}

/// A phone -> host message in wire form.
pub fn encode_in(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut m = vec![kind];
    m.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    m.extend_from_slice(payload);
    m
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
        (9, 13) => InMsg::Gamepad(Pad {
            index: p[0],
            buttons: u16_at(1),
            lt: p[3],
            rt: p[4],
            lx: i16_at(5),
            ly: i16_at(7),
            rx: i16_at(9),
            ry: i16_at(11),
        }),
        (10, _) => InMsg::LibraryRequest,
        (11, 1..) => InMsg::Launch(String::from_utf8_lossy(p).into_owned()),
        (12, 13..) => InMsg::FileStart {
            id: u32_at(p, 0),
            size: u64::from_be_bytes(p[4..12].try_into().unwrap()),
            name: String::from_utf8_lossy(&p[12..]).into_owned(),
        },
        (13, 4..) => InMsg::FileData { id: u32_at(p, 0), data: p[4..].to_vec() },
        (14, 4) => InMsg::FileEnd(u32_at(p, 0)),
        (15, 1) => InMsg::Display(p[0]),
        (16, 4) => InMsg::FileCancel(u32_at(p, 0)),
        (17, 1) => InMsg::Keyboard(p[0] != 0),
        (18, 1) => InMsg::Zoomed(p[0] != 0),
        (19, _) => MediaCommand::parse(p).map_or(InMsg::Unknown(19), InMsg::Media),
        (20, 1) => InMsg::Video(p[0] != 0),
        (21, 2) => InMsg::PhoneApp(u16_at(0)),
        (k, _) => InMsg::Unknown(k),
    }
}

fn u32_at(p: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])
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
    fn parses_game_and_file_kinds() {
        let mut b = vec![];
        b.extend([9, 0, 13, 1, 0x10, 0x01, 255, 0, 0x7f, 0xff, 0x80, 0x00, 0, 0, 0, 5]);
        b.extend([10, 0, 0]);
        b.extend([11, 0, 9]);
        b.extend(b"steam:570");
        b.extend([12, 0, 15, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 1, 0, b'a', b'.', b'b']);
        b.extend([13, 0, 6, 0, 0, 0, 7, 1, 2]);
        b.extend([14, 0, 4, 0, 0, 0, 7]);
        b.extend([15, 0, 1, 2]);
        b.extend([16, 0, 4, 0, 0, 0, 9]);
        b.extend([17, 0, 1, 1]);
        b.extend([18, 0, 1, 1]);
        b.extend([19, 0, 1, 4]);
        b.extend([20, 0, 1, 0]);
        b.extend([19, 0, 1, 77]);
        b.extend([21, 0, 2, 1, 4]);
        let m = drain_messages(&mut b);
        assert_eq!(
            m[0],
            InMsg::Gamepad(Pad { index: 1, buttons: 0x1001, lt: 255, rt: 0, lx: 32767, ly: -32768, rx: 0, ry: 5 })
        );
        assert_eq!(m[1], InMsg::LibraryRequest);
        assert_eq!(m[2], InMsg::Launch("steam:570".into()));
        assert_eq!(m[3], InMsg::FileStart { id: 7, size: 256, name: "a.b".into() });
        assert_eq!(m[4], InMsg::FileData { id: 7, data: vec![1, 2] });
        assert_eq!(m[5], InMsg::FileEnd(7));
        assert_eq!(m[6], InMsg::Display(2));
        assert_eq!(m[7], InMsg::FileCancel(9));
        assert_eq!(m[8], InMsg::Keyboard(true));
        assert_eq!(m[9], InMsg::Zoomed(true));
        assert_eq!(m[10], InMsg::Media(MediaCommand::Next));
        assert_eq!(m[11], InMsg::Video(false));
        assert_eq!(m[12], InMsg::Unknown(19));
        assert_eq!(m[13], InMsg::PhoneApp(260));
        assert_eq!(cover(2, &[7]), vec![0, 0, 0, 2, 7]);
        assert_eq!(typing_spot(0x1234, 0x5678), vec![0x12, 0x34, 0x56, 0x78]);
        assert!(b.is_empty());
        assert_eq!(file_result(7, true, "ok"), vec![0, 0, 0, 7, 1, b'o', b'k']);
        assert_eq!(stream_info("hevc", 1, 2, "ready"), b"codec=hevc\ndisplay=1\ndisplays=2\ngamepad=ready\n".to_vec());
    }

    #[test]
    fn phone_app_prompt_has_the_same_version() {
        let prompt = include_str!("../../docs/ai-studio-prompt.md");
        let line = format!("const val PHONE_APP_VERSION = {PHONE_APP}");
        assert!(prompt.lines().any(|l| l == line));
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
        let vpns = [("100.80.1.2:47900".to_string(), "Tailscale"), ("10.147.17.5:47900".to_string(), "ZeroTier")];
        assert_eq!(
            String::from_utf8(host_info("192.168.1.6:47900", &vpns, None, "lt", "123456789")).unwrap(),
            format!("lan=192.168.1.6:47900\nroutes=lt\nid=123456789\nphone={PHONE_APP}\nts=100.80.1.2:47900\nvpn=100.80.1.2:47900 Tailscale\nvpn=10.147.17.5:47900 ZeroTier\n")
        );
    }
}
