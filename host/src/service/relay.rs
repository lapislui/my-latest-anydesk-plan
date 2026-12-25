//! One phone session inside the service: passes messages between the phone and whichever process
//! has the desktop right now, the PC app or the worker, and switches between them when the lock
//! screen or an admin prompt comes and goes. The phone sees one unbroken session.

use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::desktop;
use crate::engine::{send_failed, Command, SessionEnd, SessionHost};
use crate::protocol::{self, InMsg};
use crate::tls::Channel;

/// Who streams and controls the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    App,
    /// The worker on the protected desktop.
    Secure,
    /// The worker on the normal desktop, while the app isn't running (just after signing in).
    Normal,
}

/// What the app and the workers send up.
#[derive(Debug)]
pub enum Up {
    /// One whole host -> phone message.
    Message(Side, Vec<u8>),
    /// The app's half of the session ended by itself.
    AppEnded(Option<String>),
}

/// The other processes, as the relay steers them.
pub trait Ends {
    /// The PC app of the user at the screen is connected and this device may use it.
    fn app_ready(&mut self) -> bool;
    /// True once after the app that ran this session closed, or another user came to the screen.
    fn app_gone(&mut self) -> bool;
    /// The desktop that has the screen. None while unknown.
    fn desktop(&mut self) -> Option<String>;
    fn app_start(&mut self);
    fn app_stop(&mut self);
    fn app_send(&mut self, message: &[u8]);
    /// `Side::App` is never passed to these.
    fn worker_video(&mut self, side: Side, on: bool);
    fn worker_display(&mut self, index: u8);
    fn worker_send(&mut self, side: Side, message: &[u8]);
    fn worker_release(&mut self, side: Side);
    /// Presses the real Ctrl+Alt+Del.
    fn ctrl_alt_del(&mut self);
}

/// How long the loop waits for a message to pass on before it looks at everything else.
const TICK: Duration = Duration::from_millis(2);
/// How often to check who has the desktop.
const SIDE_CHECK: Duration = Duration::from_millis(20);
/// End the session if nobody could show the desktop for this long.
const NOBODY: Duration = Duration::from_secs(20);

const VK_DELETE: u16 = 0x2E;
const KIND_VIDEO: u8 = 20;

pub struct Relay<'a, E: Ends> {
    ends: &'a mut E,
    /// The device may use the lock screen and admin prompts.
    full: bool,
    no_input: bool,
    side: Option<Side>,
    app_running: bool,
    phone_wants_video: bool,
    held_keys: Vec<u16>,
    held_buttons: Vec<u8>,
    /// Releases the app must see before anything else: what was held when its desktop was covered.
    app_releases: Vec<Vec<u8>>,
    delete_swallowed: bool,
}

impl<'a, E: Ends> Relay<'a, E> {
    pub fn new(ends: &'a mut E, full: bool, no_input: bool) -> Self {
        Relay {
            ends,
            full,
            no_input,
            side: None,
            app_running: false,
            phone_wants_video: true,
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            app_releases: Vec::new(),
            delete_swallowed: false,
        }
    }

    pub fn run(
        &mut self,
        ch: &mut dyn Channel,
        up: &Receiver<Up>,
        host: &mut dyn SessionHost,
        cmds: &Receiver<Command>,
    ) -> Result<SessionEnd, String> {
        let end = self.pump(ch, up, host, cmds);
        self.switch(None);
        if self.app_running {
            self.ends.app_stop();
        }
        end
    }

    fn pump(
        &mut self,
        ch: &mut dyn Channel,
        up: &Receiver<Up>,
        host: &mut dyn SessionHost,
        cmds: &Receiver<Command>,
    ) -> Result<SessionEnd, String> {
        let epoch = Instant::now();
        let mut inbuf = Vec::new();
        let mut next_check = Instant::now();
        let mut side_since = Instant::now();
        loop {
            if Instant::now() >= next_check {
                next_check = Instant::now() + SIDE_CHECK;
                let side = self.pick();
                if side != self.side {
                    self.switch(side);
                }
                if self.side.is_some() {
                    side_since = Instant::now();
                } else if side_since.elapsed() > NOBODY || !self.full {
                    return Err("the user this device belongs to signed out, or Remote Play was closed on the PC".into());
                }
            }

            // Everything waiting, but not forever: input must not starve behind video.
            for next in waiting(up) {
                match next {
                    Up::Message(from, mut message) => {
                        if self.passes(from, &message) {
                            // The app and the workers count time from different starts.
                            message[5..13].copy_from_slice(&(epoch.elapsed().as_micros() as u64).to_be_bytes());
                            ch.send(&message).map_err(send_failed)?;
                        }
                    }
                    Up::AppEnded(error) => {
                        if self.app_running {
                            self.app_running = false;
                            if let Some(e) = error {
                                return Err(e);
                            }
                            if self.side == Some(Side::App) {
                                self.side = None;
                            }
                        }
                    }
                }
            }

            match ch.poll_read(&mut inbuf) {
                Ok(true) => {}
                Ok(false) => return Ok(SessionEnd::PhoneLeft),
                Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {
                    return Ok(SessionEnd::PhoneLeft)
                }
                Err(e) => return Err(format!("connection error while reading from the phone: {e}")),
            }
            for message in protocol::drain_raw(&mut inbuf) {
                if let Some(answer) = self.from_phone(&message, epoch) {
                    ch.send(&answer).map_err(send_failed)?;
                }
            }

            match cmds.try_recv() {
                Ok(cmd) => match host.command(cmd) {
                    Some(Command::Disconnect) => {
                        ch.close();
                        return Ok(SessionEnd::Disconnect);
                    }
                    Some(Command::Stop) => {
                        ch.close();
                        return Ok(SessionEnd::Stop);
                    }
                    _ => {}
                },
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return Ok(SessionEnd::Stop),
            }
            host.tick();
        }
    }

    /// Who should have the session now.
    fn pick(&mut self) -> Option<Side> {
        if self.ends.app_gone() {
            self.app_running = false;
            if self.side == Some(Side::App) {
                self.side = None;
            }
        }
        let app = self.ends.app_ready();
        if !self.full {
            // The app shows its own notice while the desktop is covered.
            return app.then_some(Side::App);
        }
        match self.ends.desktop() {
            None => self.side.filter(|s| *s != Side::App || app),
            Some(d) if d == desktop::NORMAL => Some(if app { Side::App } else { Side::Normal }),
            Some(_) => Some(Side::Secure),
        }
    }

    fn switch(&mut self, to: Option<Side>) {
        match self.side {
            Some(Side::App) if self.app_running => {
                self.ends.app_send(&protocol::encode_in(KIND_VIDEO, &[0]));
                // Windows ignores the app's input while its desktop is covered, so these wait.
                for k in &self.held_keys {
                    let [hi, lo] = k.to_be_bytes();
                    self.app_releases.push(protocol::encode_in(6, &[hi, lo, 0]));
                }
                for b in &self.held_buttons {
                    self.app_releases.push(protocol::encode_in(4, &[*b, 0]));
                }
            }
            Some(s @ (Side::Secure | Side::Normal)) => {
                self.ends.worker_video(s, false);
                self.ends.worker_release(s);
            }
            _ => {}
        }
        self.side = to;
        match to {
            Some(Side::App) => {
                if self.app_running {
                    for m in std::mem::take(&mut self.app_releases) {
                        self.ends.app_send(&m);
                    }
                    if self.phone_wants_video {
                        self.ends.app_send(&protocol::encode_in(KIND_VIDEO, &[1]));
                    }
                } else {
                    self.app_releases.clear();
                    self.ends.app_start(); // starts with video
                    self.app_running = true;
                    if !self.phone_wants_video {
                        self.ends.app_send(&protocol::encode_in(KIND_VIDEO, &[0]));
                    }
                }
            }
            Some(s) => self.ends.worker_video(s, self.phone_wants_video),
            None => {}
        }
    }

    /// Whether a message from `from` goes to the phone.
    fn passes(&self, from: Side, message: &[u8]) -> bool {
        // Header: u32 payload length, u8 type, u64 time.
        let whole = message.len() >= 13 && u32::from_be_bytes([message[0], message[1], message[2], message[3]]) as usize == message.len() - 13;
        if !whole {
            return false;
        }
        let picture = matches!(message[4], protocol::TYPE_VIDEO | protocol::TYPE_KEYFRAME | protocol::TYPE_STREAM_INFO);
        // Sound, clipboard and files go on while the lock screen shows.
        self.side == Some(from) || (from == Side::App && self.app_running && !picture)
    }

    /// Handles one message from the phone; returns an answer to send back, if any.
    fn from_phone(&mut self, raw: &[u8], epoch: Instant) -> Option<Vec<u8>> {
        let msg = protocol::parse_raw(raw);
        match msg {
            InMsg::Ping(t) => {
                return Some(protocol::encode_message(protocol::TYPE_PONG, epoch.elapsed().as_micros() as u64, &t));
            }
            InMsg::Video(on) => {
                self.phone_wants_video = on;
                match self.side {
                    Some(Side::App) => self.ends.app_send(raw),
                    Some(s) => self.ends.worker_video(s, on),
                    None => {}
                }
                return None;
            }
            InMsg::Display(i) => {
                self.ends.worker_display(i);
                if self.app_running {
                    self.ends.app_send(raw);
                }
                return None;
            }
            InMsg::MouseMove { .. }
            | InMsg::MousePos { .. }
            | InMsg::MouseButton { .. }
            | InMsg::Scroll { .. }
            | InMsg::Key { .. }
            | InMsg::Text(_) => {}
            _ => {
                if self.app_running {
                    self.ends.app_send(raw);
                }
                return None;
            }
        }
        if self.no_input {
            return None;
        }
        match msg {
            InMsg::Key { vk: VK_DELETE, pressed: true } if self.full && self.ctrl_alt_held() => {
                self.ends.ctrl_alt_del();
                self.delete_swallowed = true;
                return None;
            }
            InMsg::Key { vk: VK_DELETE, pressed: false } if self.delete_swallowed => {
                self.delete_swallowed = false;
                return None;
            }
            InMsg::Key { vk, pressed } => track(&mut self.held_keys, vk, pressed),
            InMsg::MouseButton { button, pressed } => track(&mut self.held_buttons, button, pressed),
            _ => {}
        }
        match self.side {
            Some(Side::App) => self.ends.app_send(raw),
            Some(s) => self.ends.worker_send(s, raw),
            None => {}
        }
        None
    }

    fn ctrl_alt_held(&self) -> bool {
        let any = |keys: [u16; 3]| self.held_keys.iter().any(|k| keys.contains(k));
        any([0x11, 0xA2, 0xA3]) && any([0x12, 0xA4, 0xA5])
    }
}

/// What the app and the workers sent, at most a batch of it. Waits a moment for the first.
fn waiting(up: &Receiver<Up>) -> impl Iterator<Item = Up> + '_ {
    up.recv_timeout(TICK).into_iter().chain(up.try_iter()).take(16)
}

fn track<T: PartialEq>(held: &mut Vec<T>, what: T, pressed: bool) {
    held.retain(|h| *h != what);
    if pressed {
        held.push(what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::encode_in;

    #[derive(Default)]
    struct Fake {
        app: bool,
        gone: bool,
        desktop: Option<&'static str>,
        log: Vec<String>,
    }

    impl Ends for Fake {
        fn app_ready(&mut self) -> bool {
            self.app
        }
        fn app_gone(&mut self) -> bool {
            std::mem::take(&mut self.gone)
        }
        fn desktop(&mut self) -> Option<String> {
            self.desktop.map(str::to_string)
        }
        fn app_start(&mut self) {
            self.log.push("app start".into());
        }
        fn app_stop(&mut self) {
            self.log.push("app stop".into());
        }
        fn app_send(&mut self, m: &[u8]) {
            self.log.push(format!("app {:?}", protocol::parse_raw(m)));
        }
        fn worker_video(&mut self, s: Side, on: bool) {
            self.log.push(format!("{s:?} video {on}"));
        }
        fn worker_display(&mut self, _: u8) {}
        fn worker_send(&mut self, s: Side, m: &[u8]) {
            self.log.push(format!("{s:?} {:?}", protocol::parse_raw(m)));
        }
        fn worker_release(&mut self, s: Side) {
            self.log.push(format!("{s:?} release"));
        }
        fn ctrl_alt_del(&mut self) {
            self.log.push("SAS".into());
        }
    }

    fn step(r: &mut Relay<Fake>) -> Vec<String> {
        let side = r.pick();
        if side != r.side {
            r.switch(side);
        }
        std::mem::take(&mut r.ends.log)
    }
    fn phone(r: &mut Relay<Fake>, kind: u8, payload: &[u8]) -> Vec<String> {
        r.from_phone(&encode_in(kind, payload), Instant::now());
        std::mem::take(&mut r.ends.log)
    }
    fn key(vk: u8, down: u8) -> [u8; 3] {
        [0, vk, down]
    }

    #[test]
    fn an_admin_prompt_moves_picture_and_input_to_the_worker_and_back() {
        let mut f = Fake { app: true, desktop: Some("Default"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, false);
        assert_eq!(step(&mut r), ["app start"]);
        assert_eq!(phone(&mut r, 4, &[1, 1]), ["app MouseButton { button: 1, pressed: true }"]);

        r.ends.desktop = Some("Winlogon");
        assert_eq!(step(&mut r), ["app Video(false)", "Secure video true"]);
        assert_eq!(phone(&mut r, 7, b"1"), ["Secure Text(\"1\")"]);
        let video = protocol::encode_message(protocol::TYPE_VIDEO, 0, &[1]);
        let sound = protocol::encode_message(protocol::TYPE_AUDIO_OPUS, 0, &[1]);
        assert!(!r.passes(Side::App, &video) && r.passes(Side::App, &sound) && r.passes(Side::Secure, &video));

        r.ends.desktop = Some("Default");
        // The click that opened the prompt is let go in the app before video starts again.
        assert_eq!(
            step(&mut r),
            ["Secure video false", "Secure release", "app MouseButton { button: 1, pressed: false }", "app Video(true)"]
        );
        assert!(!r.passes(Side::Secure, &video));
    }

    #[test]
    fn no_message_gets_lost_between_batches() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..40 {
            tx.send(Up::Message(Side::App, vec![i])).unwrap();
        }
        let mut got = Vec::new();
        for size in [16, 16, 8, 0] {
            let batch: Vec<Up> = waiting(&rx).collect();
            assert_eq!(batch.len(), size);
            got.extend(batch.into_iter().map(|u| match u {
                Up::Message(_, m) => m[0],
                u => panic!("{u:?}"),
            }));
        }
        assert_eq!(got, (0..40).collect::<Vec<u8>>());
    }

    #[test]
    fn a_device_without_permission_never_reaches_the_worker() {
        let mut f = Fake { app: true, desktop: Some("Winlogon"), ..Fake::default() };
        let mut r = Relay::new(&mut f, false, false);
        assert_eq!(step(&mut r), ["app start"]);
        phone(&mut r, 6, &key(0x11, 1));
        phone(&mut r, 6, &key(0x12, 1));
        assert_eq!(phone(&mut r, 6, &key(0x2E, 1)), ["app Key { vk: 46, pressed: true }"]);
        r.ends.app = false;
        assert_eq!(r.pick(), None);
    }

    #[test]
    fn sign_in_after_a_restart_then_the_app_takes_over() {
        let mut f = Fake { app: false, desktop: Some("Winlogon"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, false);
        assert_eq!(step(&mut r), ["Secure video true"]);
        r.ends.desktop = Some("Default");
        assert_eq!(step(&mut r), ["Secure video false", "Secure release", "Normal video true"]);
        r.ends.app = true;
        assert_eq!(step(&mut r), ["Normal video false", "Normal release", "app start"]);
    }

    #[test]
    fn closing_the_app_hands_over_and_a_new_one_starts_fresh() {
        let mut f = Fake { app: true, desktop: Some("Default"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, false);
        step(&mut r);
        (r.ends.app, r.ends.gone) = (false, true);
        assert_eq!(step(&mut r), ["Normal video true"]);
        r.ends.app = true;
        assert_eq!(step(&mut r), ["Normal video false", "Normal release", "app start"]);
        r.ends.gone = true; // another user's app
        assert_eq!(step(&mut r), ["app start"]);
    }

    #[test]
    fn ctrl_alt_del_is_pressed_for_real_once() {
        let mut f = Fake { app: true, desktop: Some("Winlogon"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, false);
        step(&mut r);
        phone(&mut r, 6, &key(0xA2, 1));
        phone(&mut r, 6, &key(0xA4, 1));
        assert_eq!(phone(&mut r, 6, &key(0x2E, 1)), ["SAS"]);
        assert!(phone(&mut r, 6, &key(0x2E, 0)).is_empty());
        phone(&mut r, 6, &key(0xA4, 0));
        assert_eq!(phone(&mut r, 6, &key(0x2E, 1)), ["Secure Key { vk: 46, pressed: true }"]);
    }

    #[test]
    fn paused_video_stays_paused_across_the_switch_and_view_only_blocks_input() {
        let mut f = Fake { app: true, desktop: Some("Default"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, true);
        step(&mut r);
        assert!(phone(&mut r, 7, b"x").is_empty());
        phone(&mut r, 20, &[0]);
        r.ends.desktop = Some("Winlogon");
        assert_eq!(step(&mut r), ["app Video(false)", "Secure video false"]);
        r.ends.desktop = Some("Default");
        assert_eq!(step(&mut r), ["Secure video false", "Secure release"]);
    }

    #[test]
    fn broken_messages_are_dropped() {
        let mut f = Fake { app: true, desktop: Some("Default"), ..Fake::default() };
        let mut r = Relay::new(&mut f, true, false);
        step(&mut r);
        assert!(!r.passes(Side::App, &[0, 0, 0, 9, 1]));
        let mut m = protocol::encode_message(protocol::TYPE_VIDEO, 0, &[1, 2]);
        m.pop();
        assert!(!r.passes(Side::App, &m));
    }
}
