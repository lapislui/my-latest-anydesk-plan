//! Where the user is typing on the PC, so the phone can keep that spot visible above its own
//! on-screen keyboard.
//!
//! Runs only while the phone's keyboard is open. The text cursor is found the way Raymond Chen
//! describes (https://devblogs.microsoft.com/oldnewthing/20260108-00/?p=111973): the Windows caret
//! first, then the accessibility caret that Chromium apps and Word report. Programs that report
//! neither (Windows Terminal, for one) fall back to the mouse pointer, which is normally still on
//! the text box that was just clicked.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::displays::Rect;

const POLL: Duration = Duration::from_millis(60);

/// One look at the PC, in physical desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub caret: Option<Rect>,
    pub pointer: Option<(i32, i32)>,
}

pub struct TypingWatch {
    stop: Arc<AtomicBool>,
    pub samples: Receiver<Sample>,
}

impl TypingWatch {
    pub fn start(log: impl Fn(String) + Send + 'static) -> TypingWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let (tx, samples) = channel();
        let spawned = thread::Builder::new().name("typing".into()).spawn(move || {
            let probe = imp::Probe::new();
            let mut last = None;
            while !flag.load(Ordering::Relaxed) {
                let now = probe.sample();
                if last != Some(now) {
                    last = Some(now);
                    if tx.send(now).is_err() {
                        return;
                    }
                }
                thread::sleep(POLL);
            }
        });
        if let Err(e) = spawned {
            log(format!("can't follow the text cursor: {e}"));
        }
        TypingWatch { stop, samples }
    }
}

impl Drop for TypingWatch {
    /// Doesn't wait for the thread: a hung program can hold up the accessibility call it is in.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Picks the spot to keep visible: the text cursor or the mouse pointer, whichever moved last.
#[derive(Default)]
pub struct Tracker {
    caret: Option<Rect>,
    pointer: Option<(i32, i32)>,
    sent: Option<(u16, u16)>,
}

impl Tracker {
    /// Returns the new top and bottom of the spot (0..=65535 down the streamed monitor) when it
    /// changed. Anything on another monitor is ignored.
    pub fn update(&mut self, s: Sample, monitor: Rect) -> Option<(u16, u16)> {
        let caret = s.caret.filter(|c| c.h > 0 && contains(monitor, c.x, c.y + c.h / 2));
        let pointer = s.pointer.filter(|p| contains(monitor, p.0, p.1));
        let caret_moved = caret.is_some() && caret != self.caret;
        let pointer_moved = pointer.is_some() && pointer != self.pointer;
        self.caret = caret.or(self.caret);
        self.pointer = pointer.or(self.pointer);

        let spot = if caret_moved {
            caret.map(|c| (c.y, c.y + c.h))
        } else if pointer_moved {
            pointer.map(|p| (p.1, p.1))
        } else {
            None
        }?;
        let spot = (down(monitor, spot.0), down(monitor, spot.1));
        if self.sent == Some(spot) {
            return None;
        }
        self.sent = Some(spot);
        Some(spot)
    }
}

fn contains(m: Rect, x: i32, y: i32) -> bool {
    x >= m.x && x < m.x + m.w && y >= m.y && y < m.y + m.h
}

fn down(m: Rect, y: i32) -> u16 {
    ((y as i64 - m.y as i64) * 65535 / m.h.max(1) as i64).clamp(0, 65535) as u16
}

#[cfg(windows)]
mod imp {
    use super::{Rect, Sample};
    use windows::core::Interface;
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetGUIThreadInfo, GUITHREADINFO, OBJID_CARET};

    pub struct Probe {
        com: bool,
    }

    impl Probe {
        /// Call on the thread that will take the samples.
        pub fn new() -> Probe {
            // SAFETY: both calls only affect this thread. Per-monitor awareness makes every
            // position below physical pixels, the unit the monitor list uses.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                Probe { com: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() }
            }
        }

        pub fn sample(&self) -> Sample {
            let mut p = POINT::default();
            // SAFETY: p outlives the call.
            let pointer = unsafe { GetCursorPos(&mut p) }.is_ok().then_some((p.x, p.y));
            Sample { caret: caret(), pointer }
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            if self.com {
                // SAFETY: balances the successful CoInitializeEx on this same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn caret() -> Option<Rect> {
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        // SAFETY: info is a properly sized struct; thread 0 means the foreground window's thread.
        unsafe { GetGUIThreadInfo(0, &mut info) }.ok()?;
        system_caret(&info).or_else(|| accessible_caret(info.hwndFocus))
    }

    fn system_caret(info: &GUITHREADINFO) -> Option<Rect> {
        let r = info.rcCaret;
        if info.hwndCaret.is_invalid() || r.bottom <= r.top {
            return None;
        }
        let mut p = POINT { x: r.left, y: r.top };
        // SAFETY: p outlives the call; a window that just closed makes it return false.
        unsafe { ClientToScreen(info.hwndCaret, &mut p) }.as_bool().then_some(Rect {
            x: p.x,
            y: p.y,
            w: r.right - r.left,
            h: r.bottom - r.top,
        })
    }

    fn accessible_caret(focus: HWND) -> Option<Rect> {
        if focus.is_invalid() {
            return None;
        }
        let mut raw = std::ptr::null_mut();
        let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
        // SAFETY: on success raw is an IAccessible we own (from_raw takes over the reference);
        // the four out-pointers outlive the call. VARIANT 0 (VT_I4) is CHILDID_SELF.
        unsafe {
            AccessibleObjectFromWindow(focus, OBJID_CARET.0 as u32, &IAccessible::IID, &mut raw).ok()?;
            if raw.is_null() {
                return None;
            }
            let acc = IAccessible::from_raw(raw);
            acc.accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(0i32)).ok()?;
        }
        (h > 0).then_some(Rect { x, y, w, h })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Sample;

    pub struct Probe;

    impl Probe {
        pub fn new() -> Probe {
            Probe
        }

        pub fn sample(&self) -> Sample {
            Sample { caret: None, pointer: None }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect { x: 1920, y: 0, w: 1920, h: 1080 };

    fn caret(y: i32) -> Option<Rect> {
        Some(Rect { x: 2000, y, w: 1, h: 20 })
    }

    #[test]
    fn follows_whichever_moved_last() {
        let mut t = Tracker::default();
        // Clicked a box near the bottom: both are new, the text cursor wins.
        let s = Sample { caret: caret(1000), pointer: Some((2100, 1010)) };
        assert_eq!(t.update(s, MON), Some((60680, 61894)));
        // Nothing moved.
        assert_eq!(t.update(s, MON), None);
        // The pointer goes up to a button.
        let s = Sample { pointer: Some((2100, 100)), ..s };
        assert_eq!(t.update(s, MON), Some((6068, 6068)));
        // Typing goes on: back to the text cursor.
        let s = Sample { caret: Some(Rect { x: 2010, ..caret(1000).unwrap() }), ..s };
        assert_eq!(t.update(s, MON), Some((60680, 61894)));
        // Next letter on the same line needs no new message.
        let s = Sample { caret: Some(Rect { x: 2020, ..caret(1000).unwrap() }), ..s };
        assert_eq!(t.update(s, MON), None);
    }

    #[test]
    fn a_blinking_out_caret_changes_nothing() {
        let mut t = Tracker::default();
        let s = Sample { caret: caret(500), pointer: Some((2000, 500)) };
        assert!(t.update(s, MON).is_some());
        assert_eq!(t.update(Sample { caret: None, ..s }, MON), None);
        assert_eq!(t.update(s, MON), None);
    }

    #[test]
    fn no_caret_uses_the_pointer_and_other_monitors_are_ignored() {
        let mut t = Tracker::default();
        let other = Some(Rect { x: 100, y: 500, w: 1, h: 20 });
        assert_eq!(t.update(Sample { caret: other, pointer: Some((100, 500)) }, MON), None);
        assert_eq!(t.update(Sample { caret: other, pointer: Some((1920, 540)) }, MON), Some((32767, 32767)));
    }
}
