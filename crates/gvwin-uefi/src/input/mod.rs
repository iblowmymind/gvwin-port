//! Keyboard and mouse. Devices are driven directly where possible, because GlobalView needs
//! every key's press and release (the firmware's console reports presses only):
//! * USB keyboards and mice in HID boot protocol (`usb`, a driver of the program's own in
//!   place of the firmware's), on almost every PC;
//! * the i8042 PS/2 controller (`ps2`), when the firmware describes one (QEMU, older PCs,
//!   laptops whose internal keyboard is behind an embedded controller);
//! * the firmware's console input and pointers (`firmware`) for anything else.
pub mod decode;
pub mod polling;
pub mod smi;
#[cfg(target_os = "uefi")]
pub mod firmware;
#[cfg(target_os = "uefi")]
pub mod ps2;
#[cfg(target_os = "uefi")]
pub mod usb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A PC key in set-1 terms: make code, E0 prefix, pressed or released.
    Key { scan: u8, ext: bool, down: bool },
    /// Relative motion in device counts (x right, y down).
    Move { dx: i32, dy: i32 },
    /// Absolute position as a fraction of the screen (0..=0xffff on each axis).
    Abs { x: u32, y: u32 },
    /// Button 0 left (POINT), 1 right (ADJUST), 2 middle (MENU).
    Button { index: usize, down: bool },
    /// The wheel turned: notches, positive away from the user (scrolling up).
    Wheel { notches: i32 },
}

#[cfg(target_os = "uefi")]
pub use devices::{Inputs, Policy};

#[cfg(target_os = "uefi")]
mod devices {
    use super::{firmware, ps2, usb, Event};

    /// Which kinds of device to use (config.toml `uefi.input`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Policy {
        /// USB and PS/2 directly, the firmware console for what they do not cover
        Auto,
        /// the firmware console only
        Firmware,
    }

    pub struct Inputs {
        usb: usb::Usb,
        ps2: Option<ps2::Ps2>,
        keys: Option<firmware::FirmwareKeys>,
        pointer: Option<firmware::FirmwarePointer>,
    }

    impl Inputs {
        /// `ps2`: None to use the PS/2 controller when the firmware lists one, Some(true) to
        /// use it regardless, Some(false) never.
        pub fn open(policy: Policy, ps2: Option<bool>, usb_mode: usb::UsbMode) -> Inputs {
            let (usb, ps2) = if policy == Policy::Auto {
                let p = if ps2 == Some(false) { None } else { ps2::Ps2::open(ps2 == Some(true)) };
                (usb::Usb::open(usb_mode), p)
            } else {
                (usb::Usb::empty(), None)
            };
            let keyboard = usb.has_keyboard() || ps2.is_some();
            let mouse = usb.has_mouse() || ps2.as_ref().is_some_and(|p| p.has_mouse());
            let keys = (!keyboard)
                .then(firmware::FirmwareKeys::open)
                .filter(|k| k.present());
            let pointer = (!mouse)
                .then(firmware::FirmwarePointer::open)
                .filter(|p| p.present());
            if keys.is_some() {
                eprintln!("input: firmware console keyboard (presses only)");
            }
            if pointer.is_some() {
                eprintln!("input: firmware console pointer");
            }
            Inputs {
                usb,
                ps2,
                keys,
                pointer,
            }
        }

        pub fn poll(&mut self, out: &mut Vec<Event>) {
            self.usb.poll(out);
            if let Some(p) = self.ps2.as_mut() {
                p.poll(out);
            }
            if let Some(k) = self.keys.as_mut() {
                k.poll(out);
            }
            if let Some(p) = self.pointer.as_mut() {
                p.poll(out);
            }
        }

        pub fn set_leds(&mut self, scroll: bool, num: bool, caps: bool) {
            self.usb.set_leds(scroll, num, caps);
            if let Some(p) = self.ps2.as_mut() {
                p.set_leds(scroll, num, caps);
            }
        }

        /// Hand every device back to the firmware.
        pub fn close(&mut self) {
            self.usb.close();
            if let Some(mut p) = self.ps2.take() {
                p.close();
            }
        }
    }
}
