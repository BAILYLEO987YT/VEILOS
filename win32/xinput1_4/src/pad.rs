//! Where a controller driver comes in: what's in each slot. Until there is
//! one, nothing.

use crate::{Battery, Capabilities, State, Vibration};

/// A controller, as it is now.
#[cfg_attr(not(feature = "test-pad"), allow(dead_code))]
pub struct Pad {
    pub state: State,
    pub caps: Capabilities,
    pub battery: Battery,
}

/// The controller in `slot` (0 to 3), if there is one.
#[cfg(not(feature = "test-pad"))]
pub fn read(_slot: u32) -> Option<Pad> {
    None
}

/// Run the motors of the controller in `slot`; a Windows error code.
#[cfg(not(feature = "test-pad"))]
pub fn rumble(_slot: u32, _v: Vibration) -> u32 {
    crate::ERROR_DEVICE_NOT_CONNECTED
}

/// The made-up one in slot 1: A and the guide button held, the motors' speeds as
/// its right stick.
#[cfg(feature = "test-pad")]
static MOTORS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cfg(feature = "test-pad")]
pub fn read(slot: u32) -> Option<Pad> {
    use crate::Gamepad;
    let m = MOTORS.load(core::sync::atomic::Ordering::Acquire);
    (slot == 1).then(|| Pad {
        state: State { packet: 1 + m, pad: Gamepad { buttons: 0x1400, triggers: [10, 200], left: [-32768, 32767], right: [m as u16 as i16, (m >> 16) as i16] } },
        caps: Capabilities {
            kind: 1,
            subtype: 1,
            flags: 0,
            pad: Gamepad { buttons: 0xF3FF, triggers: [255; 2], left: [-64; 2], right: [-64; 2] },
            vibration: Vibration { left: 255, right: 255 },
        },
        battery: Battery { kind: 1, level: 3 },
    })
}

#[cfg(feature = "test-pad")]
pub fn rumble(_slot: u32, v: Vibration) -> u32 {
    MOTORS.store(v.left as u32 | (v.right as u32) << 16, core::sync::atomic::Ordering::Release);
    0
}
