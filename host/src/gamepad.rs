//! Virtual Xbox 360 controllers for the phone's gamepad, through the ViGEmBus driver.
//!
//! Games see a real wired Xbox 360 controller (XInput), so every PC game with controller support
//! works. ViGEmBus is a separate, signed driver the user installs once:
//! https://github.com/nefarius/ViGEmBus/releases (ViGEmBus_1.22.0_x64_x86_arm64.exe).
//! Without it, gamepad messages are ignored and the PC app shows how to install it.

use crate::protocol::Pad;
use crate::Log;

/// Up to four controllers, like XInput.
pub const MAX_PADS: usize = 4;

pub const DRIVER_URL: &str = "https://github.com/nefarius/ViGEmBus/releases/latest";

/// What the phone and PC app are told about gamepad support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadStatus {
    Ready,
    /// The ViGEmBus driver is not installed (or not running).
    Missing,
    /// Turned off in settings.
    Off,
}

impl PadStatus {
    pub fn name(&self) -> &'static str {
        match self {
            PadStatus::Ready => "ready",
            PadStatus::Missing => "missing",
            PadStatus::Off => "off",
        }
    }
}

/// Checks whether the driver is there, without creating a controller.
pub fn probe() -> PadStatus {
    #[cfg(windows)]
    {
        match vigem_client::Client::connect() {
            Ok(_) => PadStatus::Ready,
            Err(_) => PadStatus::Missing,
        }
    }
    #[cfg(not(windows))]
    {
        PadStatus::Missing
    }
}

/// The controllers of one phone session. Dropping it unplugs them, so games see them leave.
pub struct Gamepads {
    log: Log,
    warned: bool,
    #[cfg(windows)]
    client: Option<std::rc::Rc<vigem_client::Client>>,
    #[cfg(windows)]
    pads: Vec<Option<vigem_client::Xbox360Wired<std::rc::Rc<vigem_client::Client>>>>,
}

impl Gamepads {
    pub fn new(log: Log) -> Gamepads {
        Gamepads {
            log,
            warned: false,
            #[cfg(windows)]
            client: None,
            #[cfg(windows)]
            pads: (0..MAX_PADS).map(|_| None).collect(),
        }
    }

    /// Applies one controller state; the controller is plugged in on its first message.
    pub fn update(&mut self, pad: &Pad) {
        if pad.index as usize >= MAX_PADS {
            return;
        }
        if let Err(e) = self.apply(pad) {
            if !self.warned {
                self.warned = true;
                (self.log)(format!(
                    "gamepad: {e}. Install the ViGEmBus driver from {DRIVER_URL} and reconnect the phone"
                ));
            }
        }
    }

    #[cfg(windows)]
    fn apply(&mut self, pad: &Pad) -> Result<(), String> {
        use std::rc::Rc;
        use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

        if self.client.is_none() {
            let c = Client::connect().map_err(|e| format!("ViGEmBus driver not available ({e})"))?;
            self.client = Some(Rc::new(c));
        }
        let slot = &mut self.pads[pad.index as usize];
        if slot.is_none() {
            let client = Rc::clone(self.client.as_ref().expect("connected above"));
            let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
            target.plugin().map_err(|e| format!("could not add a virtual controller ({e})"))?;
            target.wait_ready().map_err(|e| format!("virtual controller did not start ({e})"))?;
            (self.log)(format!("gamepad {} connected as an Xbox 360 controller", pad.index + 1));
            *slot = Some(target);
        }
        let state = XGamepad {
            buttons: XButtons { raw: pad.buttons },
            left_trigger: pad.lt,
            right_trigger: pad.rt,
            thumb_lx: pad.lx,
            thumb_ly: pad.ly,
            thumb_rx: pad.rx,
            thumb_ry: pad.ry,
        };
        let target = slot.as_mut().expect("plugged in above");
        if let Err(e) = target.update(&state) {
            *slot = None; // try plugging it in again on the next message
            return Err(format!("virtual controller update failed ({e})"));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn apply(&mut self, _pad: &Pad) -> Result<(), String> {
        Err("virtual controllers need Windows".into())
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let had = self.pads.iter().filter(|p| p.is_some()).count();
            self.pads.clear(); // each Xbox360Wired unplugs itself when dropped
            if had > 0 {
                (self.log)(format!("{had} virtual controller(s) removed"));
            }
        }
    }
}
