//! Turns the phone's input messages into real mouse and keyboard input on Windows.
//!
//! `Injector` first plans each message as a list of `Action`s (plain data, tested on any OS),
//! then `send` hands them to Windows' SendInput. It remembers which keys and buttons are held
//! down so a dropped connection can never leave a key stuck.

use crate::displays::{self, Rect};
use crate::protocol::InMsg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Relative move in mickeys (Windows applies the user's pointer speed).
    MoveBy(i32, i32),
    /// Absolute move, 0..=65535 across the primary screen.
    MoveTo(u16, u16),
    /// Absolute move, 0..=65535 across the whole virtual desktop (all monitors).
    MoveToDesk(i32, i32),
    /// 1 left, 2 right, 3 middle.
    Button(u8, bool),
    /// Vertical wheel, 120 per notch, positive = away from the user.
    Wheel(i32),
    /// Horizontal wheel, 120 per notch, positive = right.
    HWheel(i32),
    /// Windows virtual-key code, pressed or released.
    Key(u16, bool),
    /// One UTF-16 code unit typed as a character, pressed or released.
    Unicode(u16, bool),
}

const VK_RETURN: u16 = 0x0D;
const VK_TAB: u16 = 0x09;

/// Most text a single message may type, so a huge paste can't freeze the PC.
const MAX_TEXT_CHARS: usize = 4000;

#[derive(Default)]
pub struct Injector {
    keys_down: Vec<u16>,
    buttons_down: Vec<u8>,
    /// The streamed monitor and the whole desktop, when it isn't simply the primary monitor.
    area: Option<(Rect, Rect)>,
}

impl Injector {
    pub fn new() -> Injector {
        Injector::default()
    }

    /// Applies one phone message. Messages that are not input are ignored.
    pub fn handle(&mut self, msg: &InMsg) {
        let actions = self.plan(msg);
        if !actions.is_empty() && !send(&actions) {
            self.refused(&actions);
        }
    }

    /// Windows took none of these, as happens while an admin prompt covers the desktop. What was
    /// let go is still down there, so it stays on the list for `release_all`.
    fn refused(&mut self, actions: &[Action]) {
        for a in actions {
            match *a {
                Action::Key(k, false) if !self.keys_down.contains(&k) => self.keys_down.push(k),
                Action::Button(b, false) if !self.buttons_down.contains(&b) => self.buttons_down.push(b),
                _ => {}
            }
        }
    }

    /// Direct-touch positions map onto `monitor`; None means the primary monitor.
    pub fn set_area(&mut self, monitor: Option<Rect>, desk: Rect) {
        self.area = monitor.map(|m| (m, desk));
    }

    pub fn plan(&mut self, msg: &InMsg) -> Vec<Action> {
        match *msg {
            InMsg::MouseMove { dx, dy } => vec![Action::MoveBy(dx as i32, dy as i32)],
            InMsg::MousePos { x, y } => match self.area {
                Some((m, d)) => {
                    let (nx, ny) = displays::to_virtual(m, d, x, y);
                    vec![Action::MoveToDesk(nx, ny)]
                }
                None => vec![Action::MoveTo(x, y)],
            },
            InMsg::MouseButton { button, pressed } => {
                if !(1..=3).contains(&button) {
                    return vec![];
                }
                let held = self.buttons_down.contains(&button);
                if pressed && !held {
                    self.buttons_down.push(button);
                } else if !pressed && held {
                    self.buttons_down.retain(|b| *b != button);
                } else if !pressed {
                    return vec![]; // release of a button we never pressed
                }
                vec![Action::Button(button, pressed)]
            }
            InMsg::Scroll { vertical, horizontal } => {
                let mut v = Vec::new();
                if vertical != 0 {
                    v.push(Action::Wheel(vertical as i32));
                }
                if horizontal != 0 {
                    v.push(Action::HWheel(horizontal as i32));
                }
                v
            }
            InMsg::Key { vk, pressed } => {
                if vk == 0 || vk > 0xFE {
                    return vec![];
                }
                let held = self.keys_down.contains(&vk);
                if pressed && !held {
                    self.keys_down.push(vk);
                } else if !pressed && held {
                    self.keys_down.retain(|k| *k != vk);
                } else if !pressed {
                    return vec![];
                }
                vec![Action::Key(vk, pressed)]
            }
            InMsg::Text(ref text) => plan_text(text),
            _ => vec![],
        }
    }

    /// Releases everything still held. Called when the phone disconnects.
    pub fn release_all(&mut self) -> Vec<Action> {
        let mut v: Vec<Action> = self.keys_down.drain(..).map(|k| Action::Key(k, false)).collect();
        v.extend(self.buttons_down.drain(..).map(|b| Action::Button(b, false)));
        v
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        let actions = self.release_all();
        if !actions.is_empty() {
            send(&actions);
        }
    }
}

/// Types text character by character. Newlines and tabs become real Enter/Tab presses so they
/// work in every app; everything else is sent as Unicode so any language works.
fn plan_text(text: &str) -> Vec<Action> {
    let mut v = Vec::new();
    for c in text.chars().filter(|c| *c != '\r').take(MAX_TEXT_CHARS) {
        match c {
            '\n' => v.extend([Action::Key(VK_RETURN, true), Action::Key(VK_RETURN, false)]),
            '\t' => v.extend([Action::Key(VK_TAB, true), Action::Key(VK_TAB, false)]),
            c if c.is_control() => {}
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    v.push(Action::Unicode(*unit, true));
                    v.push(Action::Unicode(*unit, false));
                }
            }
        }
    }
    v
}

/// Keys that Windows expects with the "extended" flag (they sit on the duplicated key blocks).
#[cfg_attr(not(windows), allow(dead_code))]
fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28   // PgUp PgDn End Home Left Up Right Down
        | 0x2D | 0x2E // Insert Delete
        | 0x5B | 0x5C | 0x5D // Win keys, Apps/menu
        | 0x6F        // numpad divide
        | 0x90        // NumLock
        | 0xA3 | 0xA5 // right Ctrl, right Alt
        | 0x2C        // PrintScreen
    )
}

#[cfg(windows)]
pub fn send(actions: &[Action]) -> bool {
    use std::mem::size_of;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

    let mouse = |dx: i32, dy: i32, data: u32, flags: u32| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let key = |vk: u16, scan: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };

    let inputs: Vec<INPUT> = actions
        .iter()
        .map(|a| match *a {
            Action::MoveBy(dx, dy) => mouse(dx, dy, 0, MOUSEEVENTF_MOVE),
            Action::MoveTo(x, y) => mouse(x as i32, y as i32, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
            Action::MoveToDesk(x, y) => {
                mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
            }
            Action::Button(b, down) => {
                let flags = match (b, down) {
                    (1, true) => MOUSEEVENTF_LEFTDOWN,
                    (1, false) => MOUSEEVENTF_LEFTUP,
                    (2, true) => MOUSEEVENTF_RIGHTDOWN,
                    (2, false) => MOUSEEVENTF_RIGHTUP,
                    (_, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (_, false) => MOUSEEVENTF_MIDDLEUP,
                };
                mouse(0, 0, 0, flags)
            }
            Action::Wheel(d) => mouse(0, 0, d as u32, MOUSEEVENTF_WHEEL),
            Action::HWheel(d) => mouse(0, 0, d as u32, MOUSEEVENTF_HWHEEL),
            Action::Key(vk, down) => {
                // SAFETY: plain Win32 call with value arguments.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
                let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
                if is_extended(vk) {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                key(vk, scan, flags)
            }
            Action::Unicode(unit, down) => {
                key(0, unit, KEYEVENTF_UNICODE | if down { 0 } else { KEYEVENTF_KEYUP })
            }
        })
        .collect();

    // SAFETY: `inputs` is a valid, initialised slice of INPUT for the duration of the call.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if (sent as usize) < inputs.len() {
        // Windows blocks input into windows of programs running as administrator (and the
        // UAC prompt) unless we run elevated too. Not fatal: the next message may work.
        eprintln!("[host] Windows accepted only {sent} of {} input events (an admin window may be in front)", inputs.len());
    }
    sent > 0 || inputs.is_empty()
}

#[cfg(not(windows))]
pub fn send(_actions: &[Action]) -> bool {
    // Input injection only exists on Windows. Other builds are for development and tests.
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_and_scroll() {
        let mut i = Injector::new();
        assert_eq!(i.plan(&InMsg::MouseMove { dx: -3, dy: 4 }), vec![Action::MoveBy(-3, 4)]);
        assert_eq!(i.plan(&InMsg::MousePos { x: 100, y: 200 }), vec![Action::MoveTo(100, 200)]);
        assert_eq!(
            i.plan(&InMsg::Scroll { vertical: -120, horizontal: 240 }),
            vec![Action::Wheel(-120), Action::HWheel(240)]
        );
        assert!(i.plan(&InMsg::Scroll { vertical: 0, horizontal: 0 }).is_empty());
    }

    #[test]
    fn held_keys_and_buttons_are_released() {
        let mut i = Injector::new();
        i.plan(&InMsg::Key { vk: 0x10, pressed: true });
        i.plan(&InMsg::Key { vk: 0x41, pressed: true });
        i.plan(&InMsg::Key { vk: 0x41, pressed: false });
        i.plan(&InMsg::MouseButton { button: 1, pressed: true });
        assert_eq!(i.release_all(), vec![Action::Key(0x10, false), Action::Button(1, false)]);
        assert!(i.release_all().is_empty());
    }

    #[test]
    fn what_windows_refused_to_let_go_is_released_later() {
        let mut i = Injector::new();
        i.plan(&InMsg::MouseButton { button: 1, pressed: true });
        let release = i.plan(&InMsg::MouseButton { button: 1, pressed: false });
        i.refused(&release);
        assert_eq!(i.release_all(), vec![Action::Button(1, false)]);
    }

    #[test]
    fn ignores_stray_releases_and_bad_codes() {
        let mut i = Injector::new();
        assert!(i.plan(&InMsg::Key { vk: 0x41, pressed: false }).is_empty());
        assert!(i.plan(&InMsg::Key { vk: 0, pressed: true }).is_empty());
        assert!(i.plan(&InMsg::MouseButton { button: 9, pressed: true }).is_empty());
        // Repeated press (key auto-repeat) is passed through but only tracked once.
        assert_eq!(i.plan(&InMsg::Key { vk: 0x41, pressed: true }).len(), 1);
        assert_eq!(i.plan(&InMsg::Key { vk: 0x41, pressed: true }).len(), 1);
        assert_eq!(i.release_all(), vec![Action::Key(0x41, false)]);
    }

    #[test]
    fn text_becomes_unicode_with_real_enter() {
        let mut i = Injector::new();
        let a = i.plan(&InMsg::Text("é\r\n😀".into()));
        assert_eq!(
            a,
            vec![
                Action::Unicode(0xE9, true),
                Action::Unicode(0xE9, false),
                Action::Key(VK_RETURN, true),
                Action::Key(VK_RETURN, false),
                Action::Unicode(0xD83D, true),
                Action::Unicode(0xD83D, false),
                Action::Unicode(0xDE00, true),
                Action::Unicode(0xDE00, false),
            ]
        );
    }

    #[test]
    fn extended_keys() {
        assert!(is_extended(0x25)); // Left arrow
        assert!(is_extended(0x2E)); // Delete
        assert!(!is_extended(0x41)); // A
    }
}
