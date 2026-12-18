//! Byte- and report-level decoding for the input devices (no hardware access, so it is
//! tested on the host).
use super::Event;

/// PC keyboard bytes in scan code set 1 (what the i8042 delivers with translation on).
#[derive(Default)]
pub struct Set1 {
    e0: bool,
    /// bytes left of an E1 (Pause) sequence, and whether it was a break
    e1: u8,
}

impl Set1 {
    pub fn byte(&mut self, b: u8) -> Option<Event> {
        if self.e1 > 0 {
            self.e1 -= 1;
            // E1 1D 45 (make) / E1 9D C5 (break): the second byte names the key
            if self.e1 == 0 {
                return match b & 0x7f {
                    0x45 => Some(Event::Key {
                        scan: 0x45,
                        ext: true,
                        down: b & 0x80 == 0,
                    }),
                    _ => None,
                };
            }
            return None;
        }
        match b {
            0xe0 => {
                self.e0 = true;
                return None;
            }
            0xe1 => {
                self.e1 = 2;
                return None;
            }
            // controller and keyboard responses (ACK, resend, echo, errors, BAT)
            0x00 | 0xfa | 0xfe | 0xee | 0xff => {
                self.e0 = false;
                return None;
            }
            _ => {}
        }
        let ext = std::mem::take(&mut self.e0);
        let scan = b & 0x7f;
        // the "fake shifts" around extended keys with Shift or Num Lock
        if ext && (scan == 0x2a || scan == 0x36) {
            return None;
        }
        Some(Event::Key {
            scan,
            ext,
            down: b & 0x80 == 0,
        })
    }
}

/// A PS/2 mouse's three-byte packets, or four with an IntelliMouse wheel.
#[derive(Default)]
pub struct Ps2Mouse {
    buf: [u8; 4],
    n: usize,
    buttons: u8,
    /// IntelliMouse mode: a fourth byte with the wheel
    pub wheel: bool,
}

impl Ps2Mouse {
    pub fn with_wheel(wheel: bool) -> Ps2Mouse {
        Ps2Mouse { wheel, ..Default::default() }
    }

    pub fn byte(&mut self, b: u8, out: &mut Vec<Event>) {
        // the first byte always has bit 3 set: resynchronise on it
        if self.n == 0 && b & 0x08 == 0 {
            return;
        }
        self.buf[self.n] = b;
        self.n += 1;
        if self.n < if self.wheel { 4 } else { 3 } {
            return;
        }
        self.n = 0;
        let [s, x, y, z] = self.buf;
        if s & 0xc0 == 0 {
            let dx = x as i32 - (((s as i32) << 4) & 0x100);
            let dy = y as i32 - (((s as i32) << 3) & 0x100);
            if dx != 0 || dy != 0 {
                // the mouse counts up as it moves away from the user
                out.push(Event::Move { dx, dy: -dy });
            }
        }
        buttons(&mut self.buttons, s & 7, out);
        if self.wheel {
            // four-bit two's complement, negative away from the user
            let dz = ((z << 4) as i8 >> 4) as i32;
            if dz != 0 {
                out.push(Event::Wheel { notches: -dz });
            }
        }
    }
}

/// Button events for a new button mask (bit 0 left, 1 right, 2 middle).
pub fn buttons(prev: &mut u8, now: u8, out: &mut Vec<Event>) {
    for i in 0..3 {
        let bit = 1 << i;
        if (*prev ^ now) & bit != 0 {
            out.push(Event::Button {
                index: i,
                down: now & bit != 0,
            });
        }
    }
    *prev = now;
}

/// USB HID boot-protocol keyboard reports: modifiers, reserved, six key usages.
#[derive(Default)]
pub struct HidKeyboard {
    modifiers: u8,
    keys: [u8; 6],
}

impl HidKeyboard {
    pub fn report(&mut self, r: &[u8], out: &mut Vec<Event>) {
        if r.len() < 8 {
            return;
        }
        let keys: [u8; 6] = r[2..8].try_into().unwrap();
        // ErrorRollOver: too many keys down, the report says nothing about them
        if keys.iter().any(|&k| (1..=3).contains(&k)) {
            return;
        }
        for (i, &(scan, ext)) in crate::keymap::HID_MODIFIERS.iter().enumerate() {
            let bit = 1 << i;
            if (self.modifiers ^ r[0]) & bit != 0 {
                out.push(Event::Key {
                    scan,
                    ext,
                    down: r[0] & bit != 0,
                });
            }
        }
        for &k in self.keys.iter().filter(|&&k| k != 0 && !keys.contains(&k)) {
            if let Some((scan, ext)) = crate::keymap::hid_to_set1(k) {
                out.push(Event::Key {
                    scan,
                    ext,
                    down: false,
                });
            }
        }
        for &k in keys.iter().filter(|&&k| k != 0 && !self.keys.contains(&k)) {
            if let Some((scan, ext)) = crate::keymap::hid_to_set1(k) {
                out.push(Event::Key {
                    scan,
                    ext,
                    down: true,
                });
            }
        }
        self.modifiers = r[0];
        self.keys = keys;
    }

    /// Every key and modifier still down, released (the device went away).
    pub fn release(&mut self, out: &mut Vec<Event>) {
        self.report(&[0; 8], out);
    }
}

/// USB HID boot-protocol mouse reports: buttons, X, Y (signed bytes), optional wheel.
#[derive(Default)]
pub struct HidMouse {
    buttons: u8,
}

impl HidMouse {
    pub fn report(&mut self, r: &[u8], out: &mut Vec<Event>) {
        if r.len() < 3 {
            return;
        }
        let (dx, dy) = (r[1] as i8 as i32, r[2] as i8 as i32);
        if dx != 0 || dy != 0 {
            out.push(Event::Move { dx, dy });
        }
        buttons(&mut self.buttons, r[0] & 7, out);
        // most mice add the wheel as a fourth byte, positive away from the user
        if let Some(&z) = r.get(3) {
            if z != 0 {
                out.push(Event::Wheel { notches: z as i8 as i32 });
            }
        }
    }

    /// Every button still down, released (the device went away).
    pub fn release(&mut self, out: &mut Vec<Event>) {
        buttons(&mut self.buttons, 0, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(bytes: &[u8]) -> Vec<Event> {
        let mut d = Set1::default();
        bytes.iter().filter_map(|&b| d.byte(b)).collect()
    }

    #[test]
    fn set1_sequences() {
        assert_eq!(
            keys(&[0x1e, 0x9e]),
            vec![
                Event::Key {
                    scan: 0x1e,
                    ext: false,
                    down: true
                },
                Event::Key {
                    scan: 0x1e,
                    ext: false,
                    down: false
                }
            ]
        );
        // Delete on the cursor block with Num Lock on: fake shift, the key, fake shift
        assert_eq!(
            keys(&[0xe0, 0x2a, 0xe0, 0x53, 0xe0, 0xd3, 0xe0, 0xaa]),
            vec![
                Event::Key {
                    scan: 0x53,
                    ext: true,
                    down: true
                },
                Event::Key {
                    scan: 0x53,
                    ext: true,
                    down: false
                }
            ]
        );
        // Pause, ACKs ignored, left Shift break (0xAA) kept
        assert_eq!(
            keys(&[0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5, 0xfa, 0xaa]),
            vec![
                Event::Key {
                    scan: 0x45,
                    ext: true,
                    down: true
                },
                Event::Key {
                    scan: 0x45,
                    ext: true,
                    down: false
                },
                Event::Key {
                    scan: 0x2a,
                    ext: false,
                    down: false
                }
            ]
        );
    }

    #[test]
    fn ps2_mouse_packets() {
        let mut m = Ps2Mouse::default();
        let mut out = Vec::new();
        // a stray byte, then left button down moving right 5 and up 3 (dy +3)
        for b in [0x00, 0x09, 5, 3] {
            m.byte(b, &mut out);
        }
        // moving left 2 (negative X, sign bit 4) and down 1 (negative Y, sign bit 5), released
        for b in [0x38, 0xfe, 0xff] {
            m.byte(b, &mut out);
        }
        assert_eq!(
            out,
            vec![
                Event::Move { dx: 5, dy: -3 },
                Event::Button {
                    index: 0,
                    down: true
                },
                Event::Move { dx: -2, dy: 1 },
                Event::Button {
                    index: 0,
                    down: false
                }
            ]
        );
    }

    #[test]
    fn hid_keyboard_reports() {
        let mut k = HidKeyboard::default();
        let mut out = Vec::new();
        k.report(&[0x02, 0, 0x04, 0, 0, 0, 0, 0], &mut out); // Shift + a
        k.report(&[0x02, 0, 0x04, 0x05, 0, 0, 0, 0], &mut out); // + b
        k.report(&[0x02, 0, 1, 1, 1, 1, 1, 1], &mut out); // rollover: ignored
        k.report(&[0, 0, 0x05, 0, 0, 0, 0, 0], &mut out); // a and Shift up
        k.release(&mut out);
        assert_eq!(
            out,
            vec![
                Event::Key {
                    scan: 0x2a,
                    ext: false,
                    down: true
                },
                Event::Key {
                    scan: 0x1e,
                    ext: false,
                    down: true
                },
                Event::Key {
                    scan: 0x30,
                    ext: false,
                    down: true
                },
                Event::Key {
                    scan: 0x2a,
                    ext: false,
                    down: false
                },
                Event::Key {
                    scan: 0x1e,
                    ext: false,
                    down: false
                },
                Event::Key {
                    scan: 0x30,
                    ext: false,
                    down: false
                },
            ]
        );
    }

    #[test]
    fn wheels() {
        let mut m = Ps2Mouse { wheel: true, ..Default::default() };
        let mut out = Vec::new();
        // wheel away from the user (Z = -1), then towards (Z = +2), no motion
        for b in [0x08, 0, 0, 0x0f, 0x08, 0, 0, 0x02] {
            m.byte(b, &mut out);
        }
        let mut h = HidMouse::default();
        h.report(&[0, 0, 0, 0xff], &mut out);
        assert_eq!(out, vec![Event::Wheel { notches: 1 }, Event::Wheel { notches: -2 }, Event::Wheel { notches: -1 }]);
    }

    #[test]
    fn hid_mouse_reports() {
        let mut m = HidMouse::default();
        let mut out = Vec::new();
        m.report(&[0x04, 0xff, 0x02], &mut out);
        m.report(&[0x00, 0, 0], &mut out);
        assert_eq!(
            out,
            vec![
                Event::Move { dx: -1, dy: 2 },
                Event::Button {
                    index: 2,
                    down: true
                },
                Event::Button {
                    index: 2,
                    down: false
                }
            ]
        );
    }
}
