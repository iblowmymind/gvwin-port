//! PC keyboard -> Xerox level-V keyboard mapping, driven by GVWin's own KEYBD.DAT.
//!
//! KEYBD.DAT (installed into the GVWin directory by Setup) is a tab separated table:
//!   `code  key  extKey  toggle  ignore`
//! * `code > 0`  : a Windows virtual-key code (VK_xxx); mouse buttons are VK 1/2/4.
//! * `code < 0`  : a PC set-1 make scan code (negated). When a scan code appears twice,
//!                 the second entry is the E0-prefixed ("extended") variant.
//! * `key`       : the Xerox level-V key number (see `LevelVKey`), `extKey` the one used
//!                 when the Windows key-event had the "extended" bit (dedicated cursor block,
//!                 keypad Enter, ...).
//! * `toggle`    : Windows treats the key as a lock key (Caps/Num/Scroll lock).
//! * `ignore`    : the VK is not mapped by VK; GVWMAIN falls back to the scan-code entries.
//! This reproduces GVWMAIN's lookup: first by VK, then by scan code.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: u8,
    pub ext_key: u8,
    pub toggle: bool,
    pub ignore: bool,
}

#[derive(Default, Clone, Debug)]
pub struct KeyTable {
    by_vk: HashMap<i32, Entry>,
    by_scan: HashMap<i32, Entry>,
    by_scan_ext: HashMap<i32, Entry>,
}

/// A host key in Windows terms, as GVWMAIN saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcKey {
    pub vk: i32,
    pub scan: i32,
    pub extended: bool,
}

impl KeyTable {
    pub fn parse(text: &str) -> KeyTable {
        let mut t = KeyTable::default();
        for line in text.lines() {
            let f: Vec<i32> = line
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if f.len() < 5 {
                continue;
            }
            let e = Entry {
                key: f[1] as u8,
                ext_key: f[2] as u8,
                toggle: f[3] != 0,
                ignore: f[4] != 0,
            };
            if f[0] > 0 {
                t.by_vk.insert(f[0], e);
            } else if f[0] < 0 {
                let sc = -f[0];
                if t.by_scan.contains_key(&sc) {
                    t.by_scan_ext.insert(sc, e);
                } else {
                    t.by_scan.insert(sc, e);
                }
            }
        }
        t
    }

    /// The built-in table, identical in content to GVWin 2.1's KEYBD.DAT layout, used when
    /// no KEYBD.DAT is installed (e.g. when running a disk without the PC side).
    pub fn builtin() -> KeyTable {
        KeyTable::parse(BUILTIN)
    }

    /// Returns `(levelVKey, isToggle)` for a host key, or None if GV does not see it.
    pub fn lookup(&self, k: PcKey) -> Option<(u8, bool)> {
        if let Some(e) = self.by_vk.get(&k.vk) {
            if !e.ignore {
                let key = if k.extended { e.ext_key } else { e.key };
                return if key == 0 {
                    None
                } else {
                    Some((key, e.toggle))
                };
            }
        }
        let e = if k.extended {
            self.by_scan_ext
                .get(&k.scan)
                .or_else(|| self.by_scan.get(&k.scan))
        } else {
            self.by_scan.get(&k.scan)
        }?;
        if e.ignore {
            return None;
        }
        let key = if k.extended { e.ext_key } else { e.key };
        if key == 0 {
            None
        } else {
            Some((key, e.toggle))
        }
    }
}

/// Built-in default mapping (the semantic content of a stock US GVWin keyboard table:
/// F1..F12 = CENTER BOLD ITALIC CASE STRIKEOUT UNDERLINE SUPER/SUB SMALLER MARGINS FONT KEYBOARD PROPS,
/// Esc = STOP, Scroll Lock = HELP, cursor block = COPY MOVE FIND SAME DEF/EXP OPEN NEXT UNDO AGAIN DELETE).
const BUILTIN: &str = "1 13 13 0 0\n2 14 14 0 0\n4 15 15 0 0\n12 85 85 0 0\n13 60 106 0 0\n20 72 72 1 0\n\
24 81 81 0 0\n33 83 89 0 0\n34 6 78 0 0\n35 94 90 0 0\n36 81 30 0 0\n37 84 93 0 0\n38 82 46 0 0\n\
39 87 63 0 0\n40 5 79 0 0\n45 98 91 0 0\n46 105 62 0 0\n96 98 98 0 0\n97 94 94 0 0\n98 5 5 0 0\n\
99 6 6 0 0\n100 84 84 0 0\n101 85 85 0 0\n102 87 87 0 0\n103 81 81 0 0\n104 82 82 0 0\n105 83 83 0 0\n\
106 10 10 0 0\n107 8 8 0 0\n109 9 9 0 0\n110 105 105 0 0\n111 11 11 0 0\n144 12 12 1 0\n145 92 92 1 0\n\
-41 1 1 0 0\n-2 48 48 0 0\n-3 33 33 0 0\n-4 32 32 0 0\n-5 17 17 0 0\n-6 16 16 0 0\n-7 18 18 0 0\n\
-8 20 20 0 0\n-9 69 69 0 0\n-10 38 38 0 0\n-11 24 24 0 0\n-12 26 26 0 0\n-13 75 75 0 0\n-14 31 31 0 0\n\
-15 50 50 0 0\n-16 35 35 0 0\n-17 34 34 0 0\n-18 19 19 0 0\n-19 64 64 0 0\n-20 65 65 0 0\n-21 67 67 0 0\n\
-22 22 22 0 0\n-23 39 39 0 0\n-24 41 41 0 0\n-25 27 27 0 0\n-26 74 74 0 0\n-27 45 45 0 0\n-43 108 108 0 0\n\
-30 37 37 0 0\n-31 36 36 0 0\n-32 21 21 0 0\n-33 51 51 0 0\n-34 66 66 0 0\n-35 68 68 0 0\n-36 54 54 0 0\n\
-37 25 25 0 0\n-38 42 42 0 0\n-39 59 59 0 0\n-40 7 7 0 0\n-28 60 60 0 0\n-42 57 57 0 0\n-44 56 56 0 0\n\
-45 40 40 0 0\n-46 53 53 0 0\n-47 23 23 0 0\n-48 55 55 0 0\n-49 70 70 0 0\n-50 71 71 0 0\n-51 43 43 0 0\n\
-52 58 58 0 0\n-53 28 28 0 0\n-54 76 76 0 0\n-56 107 107 0 0\n-57 73 73 0 0\n-53 11 11 0 0\n-76 85 85 0 0\n\
-55 10 10 0 0\n-74 9 9 0 0\n-78 8 8 0 0\n-28 8 8 0 0\n-1 77 77 0 0\n-59 97 97 0 0\n-60 99 99 0 0\n\
-61 100 100 0 0\n-62 3 3 0 0\n-63 4 4 0 0\n-64 101 101 0 0\n-65 2 2 0 0\n-66 104 104 0 0\n-67 80 80 0 0\n\
-68 29 29 0 0\n-87 47 47 0 0\n-88 52 52 0 0\n-86 107 107 0 0\n";

/// Translate a minifb key into the Windows (VK, scan code, extended) triple GVWMAIN would
/// have received from Windows for the same physical key on a US 102-key keyboard.
#[cfg(not(target_os = "uefi"))]
pub fn pc_key(k: minifb::Key) -> Option<PcKey> {
    use minifb::Key::*;
    let (vk, scan, ext) = match k {
        Escape => (0x1B, 1, false),
        Key1 => (0x31, 2, false),
        Key2 => (0x32, 3, false),
        Key3 => (0x33, 4, false),
        Key4 => (0x34, 5, false),
        Key5 => (0x35, 6, false),
        Key6 => (0x36, 7, false),
        Key7 => (0x37, 8, false),
        Key8 => (0x38, 9, false),
        Key9 => (0x39, 10, false),
        Key0 => (0x30, 11, false),
        Minus => (0xBD, 12, false),
        Equal => (0xBB, 13, false),
        Backspace => (0x08, 14, false),
        Tab => (0x09, 15, false),
        Q => (0x51, 16, false),
        W => (0x57, 17, false),
        E => (0x45, 18, false),
        R => (0x52, 19, false),
        T => (0x54, 20, false),
        Y => (0x59, 21, false),
        U => (0x55, 22, false),
        I => (0x49, 23, false),
        O => (0x4F, 24, false),
        P => (0x50, 25, false),
        LeftBracket => (0xDB, 26, false),
        RightBracket => (0xDD, 27, false),
        Enter => (0x0D, 28, false),
        LeftCtrl => (0x11, 29, false),
        A => (0x41, 30, false),
        S => (0x53, 31, false),
        D => (0x44, 32, false),
        F => (0x46, 33, false),
        G => (0x47, 34, false),
        H => (0x48, 35, false),
        J => (0x4A, 36, false),
        K => (0x4B, 37, false),
        L => (0x4C, 38, false),
        Semicolon => (0xBA, 39, false),
        Apostrophe => (0xDE, 40, false),
        Backquote => (0xC0, 41, false),
        LeftShift => (0x10, 42, false),
        Backslash => (0xDC, 43, false),
        Z => (0x5A, 44, false),
        X => (0x58, 45, false),
        C => (0x43, 46, false),
        V => (0x56, 47, false),
        B => (0x42, 48, false),
        N => (0x4E, 49, false),
        M => (0x4D, 50, false),
        Comma => (0xBC, 51, false),
        Period => (0xBE, 52, false),
        Slash => (0xBF, 53, false),
        RightShift => (0x10, 54, false),
        NumPadAsterisk => (0x6A, 55, false),
        LeftAlt => (0x12, 56, false),
        Space => (0x20, 57, false),
        CapsLock => (0x14, 58, false),
        F1 => (0x70, 59, false),
        F2 => (0x71, 60, false),
        F3 => (0x72, 61, false),
        F4 => (0x73, 62, false),
        F5 => (0x74, 63, false),
        F6 => (0x75, 64, false),
        F7 => (0x76, 65, false),
        F8 => (0x77, 66, false),
        F9 => (0x78, 67, false),
        F10 => (0x79, 68, false),
        NumLock => (0x90, 69, false),
        ScrollLock => (0x91, 70, false),
        NumPad7 => (0x67, 71, false),
        NumPad8 => (0x68, 72, false),
        NumPad9 => (0x69, 73, false),
        NumPadMinus => (0x6D, 74, false),
        NumPad4 => (0x64, 75, false),
        NumPad5 => (0x65, 76, false),
        NumPad6 => (0x66, 77, false),
        NumPadPlus => (0x6B, 78, false),
        NumPad1 => (0x61, 79, false),
        NumPad2 => (0x62, 80, false),
        NumPad3 => (0x63, 81, false),
        NumPad0 => (0x60, 82, false),
        NumPadDot => (0x6E, 83, false),
        F11 => (0x7A, 87, false),
        F12 => (0x7B, 88, false),
        NumPadEnter => (0x0D, 28, true),
        RightCtrl => (0x11, 29, true),
        NumPadSlash => (0x6F, 53, true),
        RightAlt => (0x12, 56, true),
        Home => (0x24, 71, true),
        Up => (0x26, 72, true),
        PageUp => (0x21, 73, true),
        Left => (0x25, 75, true),
        Right => (0x27, 77, true),
        End => (0x23, 79, true),
        Down => (0x28, 80, true),
        PageDown => (0x22, 81, true),
        Insert => (0x2D, 82, true),
        Delete => (0x2E, 83, true),
        Pause => (0x13, 69, false),
        _ => return None,
    };
    Some(PcKey {
        vk,
        scan,
        extended: ext,
    })
}

/// Xerox level-V keyboard: the bit for key number `n` lives in word `n/16`, bit `15 - n%16`
/// (MSB first), active-low as the keyboard agent reports it (Dwarf eLevelVKey; Pilot LevelVKeys).
pub const KEYBOARD_WORDS: usize = 7;

#[derive(Clone, Debug)]
pub struct LevelVState {
    pub words: [u16; KEYBOARD_WORDS],
}

impl Default for LevelVState {
    fn default() -> Self {
        LevelVState {
            words: [0xFFFF; KEYBOARD_WORDS],
        }
    }
}

impl LevelVState {
    pub fn set(&mut self, key: u8, down: bool) {
        let w = (key as usize) / 16;
        if w >= KEYBOARD_WORDS {
            return;
        }
        let bit = 1u16 << (15 - (key as usize % 16));
        if down {
            self.words[w] &= !bit;
        } else {
            self.words[w] |= bit;
        }
    }
    pub fn is_down(&self, key: u8) -> bool {
        let w = (key as usize) / 16;
        w < KEYBOARD_WORDS && self.words[w] & (1u16 << (15 - (key as usize % 16))) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtin_lookups() {
        let t = KeyTable::builtin();
        // Esc -> STOP(77), F1 -> CENTER(97), dedicated Delete -> DELETE(62), keypad '.' -> KeypadPeriod(105)
        assert_eq!(
            t.lookup(pc_key(minifb::Key::Escape).unwrap()),
            Some((77, false))
        );
        assert_eq!(
            t.lookup(pc_key(minifb::Key::F1).unwrap()),
            Some((97, false))
        );
        assert_eq!(
            t.lookup(pc_key(minifb::Key::Delete).unwrap()),
            Some((62, false))
        );
        assert_eq!(
            t.lookup(pc_key(minifb::Key::NumPadDot).unwrap()),
            Some((105, false))
        );
        // 'A' is VK-ignored and resolved through scan code 30 -> A(37)
        assert_eq!(t.lookup(pc_key(minifb::Key::A).unwrap()), Some((37, false)));
        // Right shift via scan 54, keypad '/' via the extended second scan-53 entry
        assert_eq!(
            t.lookup(pc_key(minifb::Key::RightShift).unwrap()),
            Some((76, false))
        );
        assert_eq!(
            t.lookup(pc_key(minifb::Key::NumPadSlash).unwrap()),
            Some((11, false))
        );
        assert_eq!(
            t.lookup(pc_key(minifb::Key::ScrollLock).unwrap()),
            Some((92, true))
        );
    }
    #[test]
    fn levelv_bits() {
        let mut s = LevelVState::default();
        s.set(13, true);
        assert_eq!(s.words[0], !(1u16 << 2));
        assert!(s.is_down(13));
    }
}
