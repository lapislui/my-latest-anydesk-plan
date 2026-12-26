//! Which Windows desktop has the screen. Windows shows the lock screen, the sign-in screen and
//! admin (UAC) prompts on a separate, protected desktop that ordinary programs can't open.

/// The desktop that apps run on.
pub const NORMAL: &str = "Default";

/// The name of the desktop that has the screen and keyboard now. None if it can't be opened,
/// which for an ordinary program means a protected one is showing.
#[cfg(windows)]
pub fn input_desktop() -> Option<String> {
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_READOBJECTS};
    // SAFETY: the handle is checked and closed; `name_of` only reads its name.
    unsafe {
        let desk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desk.is_null() {
            return None;
        }
        let name = name_of(desk);
        CloseDesktop(desk);
        name
    }
}

#[cfg(windows)]
unsafe fn name_of(desk: *mut core::ffi::c_void) -> Option<String> {
    use windows_sys::Win32::System::StationsAndDesktops::{GetUserObjectInformationW, UOI_NAME};
    let mut buf = [0u16; 128];
    let mut needed = 0u32;
    let ok = GetUserObjectInformationW(desk, UOI_NAME, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut needed);
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// The lock screen, sign-in screen or an admin prompt covers the normal desktop.
#[cfg(windows)]
pub fn covered() -> bool {
    input_desktop().as_deref() != Some(NORMAL)
}

#[cfg(not(windows))]
pub fn covered() -> bool {
    false
}

/// Keeps a thread on the desktop that has the keyboard, so its `SendInput` arrives there. The
/// thread must not own windows or hooks. A protected desktop only lets SYSTEM processes in.
#[cfg(windows)]
pub struct Follower(*mut core::ffi::c_void);

#[cfg(windows)]
impl Follower {
    pub fn new() -> Follower {
        Follower(std::ptr::null_mut())
    }

    /// Moves the calling thread. Always call it from the same thread.
    pub fn follow(&mut self) -> bool {
        self.follow_if(|_| true)
    }

    /// Like `follow`, but only to a desktop whose name `wanted` accepts. False means the thread
    /// may be on another desktop than the one on the screen, so nothing may be typed.
    pub fn follow_if(&mut self, wanted: impl Fn(&str) -> bool) -> bool {
        use windows_sys::Win32::Foundation::GENERIC_ALL;
        use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, SetThreadDesktop};
        // SAFETY: handles are checked; the previous one is ours and unused after the switch.
        unsafe {
            let next = OpenInputDesktop(0, 0, GENERIC_ALL);
            if next.is_null() {
                return false;
            }
            if !name_of(next).is_some_and(|n| wanted(&n)) || SetThreadDesktop(next) == 0 {
                CloseDesktop(next);
                return false;
            }
            if !self.0.is_null() {
                CloseDesktop(self.0);
            }
            self.0 = next;
            true
        }
    }
}

#[cfg(windows)]
impl Default for Follower {
    fn default() -> Self {
        Follower::new()
    }
}
