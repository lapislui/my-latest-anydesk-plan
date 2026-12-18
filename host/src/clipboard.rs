//! Two-way text clipboard while a phone is connected.
//!
//! A background thread owns the Windows clipboard. Every 500 ms it checks for new text copied
//! on the PC and hands it to the stream loop; text from the phone is written to the clipboard
//! and remembered so it is not echoed back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(500);
/// Larger clipboard text is not sent to the phone (a phone message is at most 64 KB anyway).
pub const MAX_TO_PHONE: usize = 1 << 20;

pub struct ClipboardSync {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    to_pc: Sender<String>,
    pub to_phone: Receiver<String>,
}

impl ClipboardSync {
    pub fn start(log: impl Fn(String) + Send + 'static) -> ClipboardSync {
        let stop = Arc::new(AtomicBool::new(false));
        let (to_pc, from_phone) = channel::<String>();
        let (tx_phone, to_phone) = channel::<String>();
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let mut board = match imp::Board::open() {
                    Ok(b) => b,
                    Err(e) => {
                        log(format!("clipboard sync is off: {e}"));
                        return;
                    }
                };
                let mut tracker = Tracker::new(board.get());
                while !flag.load(Ordering::Relaxed) {
                    match from_phone.recv_timeout(POLL) {
                        Ok(text) => {
                            if let Err(e) = board.set(&text) {
                                log(format!("could not set the PC clipboard: {e}"));
                            }
                            tracker.from_phone(text);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    if let Some(text) = tracker.poll(board.get()) {
                        if tx_phone.send(text).is_err() {
                            return;
                        }
                    }
                }
            })
            .ok();
        ClipboardSync { stop, thread, to_pc, to_phone }
    }

    /// Puts text from the phone on the PC clipboard.
    pub fn set_from_phone(&self, text: String) {
        let _ = self.to_pc.send(text);
    }
}

impl Drop for ClipboardSync {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Decides when the PC clipboard has new text worth sending. Kept separate for testing.
pub struct Tracker {
    last: Option<String>,
}

impl Tracker {
    /// `current` is what is on the clipboard when the phone connects; it is not sent.
    pub fn new(current: Option<String>) -> Tracker {
        Tracker { last: current }
    }

    pub fn from_phone(&mut self, text: String) {
        self.last = Some(text);
    }

    pub fn poll(&mut self, current: Option<String>) -> Option<String> {
        let text = current?;
        if text.is_empty() || self.last.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.last = Some(text.clone());
        if text.len() > MAX_TO_PHONE {
            return None;
        }
        Some(text)
    }
}

#[cfg(windows)]
mod imp {
    pub struct Board(arboard::Clipboard);

    impl Board {
        pub fn open() -> Result<Board, String> {
            arboard::Clipboard::new().map(Board).map_err(|e| e.to_string())
        }
        /// Current text, or None if the clipboard holds something else (an image, files…).
        pub fn get(&mut self) -> Option<String> {
            self.0.get_text().ok()
        }
        pub fn set(&mut self, text: &str) -> Result<(), String> {
            self.0.set_text(text.to_owned()).map_err(|e| e.to_string())
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Board;

    impl Board {
        pub fn open() -> Result<Board, String> {
            Err("only available on Windows".into())
        }
        pub fn get(&mut self) -> Option<String> {
            None
        }
        pub fn set(&mut self, _text: &str) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_only_new_pc_text() {
        let mut t = Tracker::new(Some("old".into()));
        assert_eq!(t.poll(Some("old".into())), None);
        assert_eq!(t.poll(Some("new".into())), Some("new".into()));
        assert_eq!(t.poll(Some("new".into())), None);
        assert_eq!(t.poll(None), None);
        assert_eq!(t.poll(Some(String::new())), None);
    }

    #[test]
    fn phone_text_is_not_echoed() {
        let mut t = Tracker::new(None);
        t.from_phone("from phone".into());
        assert_eq!(t.poll(Some("from phone".into())), None);
    }
}
