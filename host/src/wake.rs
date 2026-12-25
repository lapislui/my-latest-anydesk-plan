//! Turns a sleeping monitor on when someone connects, and keeps the PC and the monitor awake
//! while they watch. Windows doesn't draw the desktop while the monitor is off, so there would be
//! nothing to capture.

use std::thread;
use std::time::{Duration, Instant};

use crate::input::{self, Action};
use crate::Log;

/// How long to wait for the monitor. It never comes on when a laptop's lid is closed.
const PATIENCE: Duration = Duration::from_secs(3);
const NUDGE_EVERY: Duration = Duration::from_secs(1);
/// Windows lays the desktop out again once the monitor is back.
const SETTLE: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    On,
    Off,
    Unknown,
}

/// Turns the monitor on if it is asleep and waits until it is. Quick when it is already on.
pub fn wake_screen(log: &Log) {
    if screen() != Screen::Off {
        return;
    }
    log("the monitor is asleep; waking it".into());
    let start = Instant::now();
    let mut nudged: Option<Instant> = None;
    while screen() == Screen::Off {
        if start.elapsed() > PATIENCE {
            log("the monitor didn't wake up (is the laptop's lid closed?)".into());
            return;
        }
        if nudged.is_none_or(|t| t.elapsed() >= NUDGE_EVERY) {
            // Only input wakes a monitor for certain; asking Windows politely doesn't always.
            input::send(&[Action::MoveBy(1, 0), Action::MoveBy(-1, 0)]);
            nudged = Some(Instant::now());
        }
        thread::sleep(Duration::from_millis(50));
        if screen() != Screen::Off {
            thread::sleep(SETTLE); // and look again: it can drop out right after coming on
        }
    }
}

/// While it exists, the PC doesn't go to sleep by itself. Belongs to the thread that made it.
pub struct Awake(());

impl Awake {
    pub fn start() -> Awake {
        let a = Awake(());
        a.watching(true);
        a
    }

    /// Whether the monitor has to stay on too: only while someone sees the picture.
    pub fn watching(&self, on: bool) {
        stay_awake(true, on);
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        stay_awake(false, false);
    }
}

#[cfg(windows)]
fn stay_awake(pc: bool, monitor: bool) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
    let mut flags = ES_CONTINUOUS;
    if pc {
        flags |= ES_SYSTEM_REQUIRED;
    }
    if monitor {
        flags |= ES_DISPLAY_REQUIRED;
    }
    // SAFETY: plain call with a value argument.
    unsafe { SetThreadExecutionState(flags) };
}

#[cfg(not(windows))]
fn stay_awake(_pc: bool, _monitor: bool) {}

/// Whether the monitor is on, as Windows last told us.
#[cfg(windows)]
pub fn screen() -> Screen {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Once;
    use windows_sys::Win32::System::Power::{PowerSettingRegisterNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING};
    use windows_sys::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE};

    const UNKNOWN: u32 = u32::MAX;
    static STATE: AtomicU32 = AtomicU32::new(UNKNOWN);
    static ASK: Once = Once::new();

    unsafe extern "system" fn changed(_context: *const core::ffi::c_void, kind: u32, setting: *const core::ffi::c_void) -> u32 {
        if kind == PBT_POWERSETTINGCHANGE && !setting.is_null() {
            // SAFETY: Windows passes a POWERBROADCAST_SETTING with this kind; ours carries a u32.
            let value = unsafe { std::ptr::addr_of!((*setting.cast::<POWERBROADCAST_SETTING>()).Data).cast::<u32>().read_unaligned() };
            STATE.store(value, Ordering::Relaxed);
        }
        0
    }

    ASK.call_once(|| {
        let recipient = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(changed), Context: std::ptr::null_mut() };
        let mut handle = std::ptr::null_mut();
        // SAFETY: Windows copies the parameters. The registration lasts as long as the program, and
        // so does the callback.
        let result = unsafe {
            PowerSettingRegisterNotification(&GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_CALLBACK, std::ptr::addr_of!(recipient) as _, &mut handle)
        };
        // Windows reports the current state right after registering.
        let start = Instant::now();
        while result == 0 && STATE.load(Ordering::Relaxed) == UNKNOWN && start.elapsed() < Duration::from_millis(500) {
            thread::sleep(Duration::from_millis(5));
        }
    });
    match STATE.load(Ordering::Relaxed) {
        0 => Screen::Off,
        UNKNOWN => Screen::Unknown,
        _ => Screen::On, // 2 = dimmed
    }
}

#[cfg(not(windows))]
pub fn screen() -> Screen {
    Screen::Unknown
}
