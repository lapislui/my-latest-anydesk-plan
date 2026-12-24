//! Where the mouse pointer is on the streamed monitor, so a zoomed-in phone can keep it in view.
//! Runs only while the phone is zoomed in.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::displays::Rect;

const POLL: Duration = Duration::from_millis(30);

pub struct PointerWatch {
    stop: Arc<AtomicBool>,
    /// Pointer positions in physical desktop pixels, sent on change.
    pub positions: Receiver<(i32, i32)>,
}

impl PointerWatch {
    pub fn start(log: impl Fn(String) + Send + 'static) -> PointerWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let (tx, positions) = channel();
        let spawned = thread::Builder::new().name("pointer".into()).spawn(move || {
            use_physical_pixels();
            let mut last = None;
            while !flag.load(Ordering::Relaxed) {
                let now = position();
                if now != last {
                    last = now;
                    if now.is_some_and(|p| tx.send(p).is_err()) {
                        return;
                    }
                }
                thread::sleep(POLL);
            }
        });
        if let Err(e) = spawned {
            log(format!("can't follow the mouse pointer: {e}"));
        }
        PointerWatch { stop, positions }
    }
}

impl Drop for PointerWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// `p` as 0..=65535 across `monitor`; None when it is on another monitor.
pub fn on_monitor(p: (i32, i32), monitor: Rect) -> Option<(u16, u16)> {
    let part = |v: i32, start: i32, size: i32| {
        let d = v as i64 - start as i64;
        (d >= 0 && d < size as i64).then(|| (d * 65535 / size as i64) as u16)
    };
    Some((part(p.0, monitor.x, monitor.w)?, part(p.1, monitor.y, monitor.h)?))
}

#[cfg(windows)]
fn use_physical_pixels() {
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    // SAFETY: only affects this thread. The monitor list uses physical pixels too.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

#[cfg(windows)]
fn position() -> Option<(i32, i32)> {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut p = POINT::default();
    // SAFETY: p outlives the call.
    unsafe { GetCursorPos(&mut p) }.is_ok().then_some((p.x, p.y))
}

#[cfg(not(windows))]
fn use_physical_pixels() {}

#[cfg(not(windows))]
fn position() -> Option<(i32, i32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_onto_the_streamed_monitor_only() {
        let m = Rect { x: 1920, y: 0, w: 1920, h: 1080 };
        assert_eq!(on_monitor((1920, 0), m), Some((0, 0)));
        assert_eq!(on_monitor((2880, 540), m), Some((32767, 32767)));
        assert_eq!(on_monitor((1919, 540), m), None);
        assert_eq!(on_monitor((2000, 1080), m), None);
    }
}
