//! The firmware's console input, for machines whose keyboard or mouse cannot be driven
//! directly: key strokes (Simple Text Input Ex, which reports presses only, so each key is
//! pressed and released at once) and the console's pointers (Simple / Absolute Pointer).
use super::Event;
use crate::efi::{
    self, AbsolutePointer, AbsolutePointerState, KeyData, SimplePointer, SimplePointerState,
    TextInputEx,
};
use crate::keymap::{self, sc};

#[derive(Default)]
pub struct FirmwareKeys {
    input: Option<*mut TextInputEx>,
    /// modifiers pressed for the last key: (set-1 code, E0)
    held: Vec<(u8, bool)>,
}

impl FirmwareKeys {
    pub fn open() -> FirmwareKeys {
        // SAFETY: the system table's console input handle.
        let h = unsafe { (*efi::system_table()).console_in_handle };
        let input =
            efi::protocol::<TextInputEx>(h, &efi::SIMPLE_TEXT_INPUT_EX_GUID).map(|p| p.as_ptr());
        if let Some(i) = input {
            // report Shift / Ctrl / Alt on their own as well, where the driver can
            let state = efi::TOGGLE_STATE_VALID | efi::KEY_STATE_EXPOSED;
            // SAFETY: SetState with a valid toggle-state byte.
            unsafe { ((*i).set_state)(i, &state) };
        }
        FirmwareKeys {
            input,
            held: Vec::new(),
        }
    }

    pub fn present(&self) -> bool {
        self.input.is_some()
    }

    fn set_modifiers(&mut self, want: &[(u8, bool)], out: &mut Vec<Event>) {
        for &k in self.held.iter().filter(|k| !want.contains(k)) {
            out.push(Event::Key {
                scan: k.0,
                ext: k.1,
                down: false,
            });
        }
        for &k in want.iter().filter(|k| !self.held.contains(k)) {
            out.push(Event::Key {
                scan: k.0,
                ext: k.1,
                down: true,
            });
        }
        self.held = want.to_vec();
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        let Some(input) = self.input else { return };
        let mut any = false;
        for _ in 0..32 {
            let mut k = KeyData::default();
            // SAFETY: ReadKeyStrokeEx with a valid out pointer.
            if efi::is_error(unsafe { ((*input).read_key_stroke_ex)(input, &mut k) }) {
                break;
            }
            any = true;
            let state = k.key_shift_state;
            let valid = state & efi::SHIFT_STATE_VALID != 0;
            let mut mods = Vec::new();
            if valid {
                for (bit, key) in [
                    (efi::LEFT_SHIFT_PRESSED, (sc::LSHIFT, false)),
                    (efi::RIGHT_SHIFT_PRESSED, (sc::RSHIFT, false)),
                    (efi::LEFT_CONTROL_PRESSED, (sc::CTRL, false)),
                    (efi::RIGHT_CONTROL_PRESSED, (sc::CTRL, true)),
                    (efi::LEFT_ALT_PRESSED, (sc::ALT, false)),
                    (efi::RIGHT_ALT_PRESSED, (sc::ALT, true)),
                ] {
                    if state & bit != 0 {
                        mods.push(key);
                    }
                }
            }
            let mut ch = k.unicode_char;
            // Ctrl+letter may arrive as a control character
            if (1..=26).contains(&ch) && ![8, 9, 13].contains(&ch) {
                ch += b'a' as u16 - 1;
                if !mods.iter().any(|m| m.0 == sc::CTRL) {
                    mods.push((sc::CTRL, false));
                }
            }
            let Some((scan, ext, shift)) = keymap::efi_key_to_set1(k.scan_code, ch) else {
                // a modifier on its own
                if valid {
                    self.set_modifiers(&mods, out);
                }
                continue;
            };
            if !valid && shift {
                mods.push((sc::LSHIFT, false));
            }
            self.set_modifiers(&mods, out);
            out.push(Event::Key {
                scan,
                ext,
                down: true,
            });
            out.push(Event::Key {
                scan,
                ext,
                down: false,
            });
        }
        if !any && !self.held.is_empty() {
            self.set_modifiers(&[], out);
        }
    }
}

/// The console's pointing devices.
#[derive(Default)]
pub struct FirmwarePointer {
    simple: Option<*mut SimplePointer>,
    absolute: Option<*mut AbsolutePointer>,
    buttons: u8,
}

impl FirmwarePointer {
    pub fn open() -> FirmwarePointer {
        // SAFETY: the system table's console input handle.
        let h = unsafe { (*efi::system_table()).console_in_handle };
        let simple =
            efi::protocol::<SimplePointer>(h, &efi::SIMPLE_POINTER_GUID).map(|p| p.as_ptr());
        let absolute =
            efi::protocol::<AbsolutePointer>(h, &efi::ABSOLUTE_POINTER_GUID).map(|p| p.as_ptr());
        if let Some(p) = simple {
            // SAFETY: Reset of a pointer protocol.
            unsafe { ((*p).reset)(p, false) };
        }
        if let Some(p) = absolute {
            // SAFETY: as above.
            unsafe { ((*p).reset)(p, false) };
        }
        FirmwarePointer {
            simple,
            absolute,
            buttons: 0,
        }
    }

    pub fn present(&self) -> bool {
        self.simple.is_some() || self.absolute.is_some()
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        if let Some(p) = self.absolute {
            let mut s = AbsolutePointerState::default();
            // SAFETY: GetState with a valid out pointer; Mode is valid while the protocol is.
            if !efi::is_error(unsafe { ((*p).get_state)(p, &mut s) }) {
                let m = unsafe { &*(*p).mode };
                let frac = |v: u64, lo: u64, hi: u64| {
                    (((v.clamp(lo, hi) - lo) << 16) / (hi - lo).max(1)).min(0xffff) as u32
                };
                out.push(Event::Abs {
                    x: frac(s.current_x, m.absolute_min_x, m.absolute_max_x),
                    y: frac(s.current_y, m.absolute_min_y, m.absolute_max_y),
                });
                super::decode::buttons(&mut self.buttons, (s.active_buttons & 3) as u8, out);
            }
        }
        if let Some(p) = self.simple {
            let mut s = SimplePointerState::default();
            // SAFETY: as above.
            if !efi::is_error(unsafe { ((*p).get_state)(p, &mut s) }) {
                let m = unsafe { &*(*p).mode };
                // counts per millimetre; about 4 pixels per millimetre of travel
                let scale = |v: i32, res: u64| {
                    if res > 0 {
                        (v as i64 * 4 / res as i64) as i32
                    } else {
                        v
                    }
                };
                let (dx, dy) = (
                    scale(s.relative_movement_x, m.resolution_x),
                    scale(s.relative_movement_y, m.resolution_y),
                );
                if dx != 0 || dy != 0 {
                    out.push(Event::Move { dx, dy });
                }
                // the wheel, where the firmware reports one (negative away from the user)
                if s.relative_movement_z != 0 {
                    let notches = -s.relative_movement_z.signum() * (s.relative_movement_z.abs() / m.resolution_z.max(1) as i32).max(1);
                    out.push(Event::Wheel { notches });
                }
                let b = s.left_button as u8 | (s.right_button as u8) << 1;
                super::decode::buttons(&mut self.buttons, b, out);
            }
        }
    }
}
