//! PC keys on bare metal. Every input path is reduced to PC set-1 scan codes (make code plus
//! the E0 prefix flag), which are then given the Windows virtual-key code GVWMAIN received for
//! the same key on a US keyboard, so that KEYBD.DAT applies exactly as under Windows.
use gvwin::frontend::keyboard::PcKey;

/// (VK, set-1 make code, E0 prefix) for the keys of a US 102-key keyboard.
const KEYS: &[(i32, u8, bool)] = &[
    (0x1B, 0x01, false),
    (0x31, 0x02, false),
    (0x32, 0x03, false),
    (0x33, 0x04, false),
    (0x34, 0x05, false),
    (0x35, 0x06, false),
    (0x36, 0x07, false),
    (0x37, 0x08, false),
    (0x38, 0x09, false),
    (0x39, 0x0A, false),
    (0x30, 0x0B, false),
    (0xBD, 0x0C, false),
    (0xBB, 0x0D, false),
    (0x08, 0x0E, false),
    (0x09, 0x0F, false),
    (0x51, 0x10, false),
    (0x57, 0x11, false),
    (0x45, 0x12, false),
    (0x52, 0x13, false),
    (0x54, 0x14, false),
    (0x59, 0x15, false),
    (0x55, 0x16, false),
    (0x49, 0x17, false),
    (0x4F, 0x18, false),
    (0x50, 0x19, false),
    (0xDB, 0x1A, false),
    (0xDD, 0x1B, false),
    (0x0D, 0x1C, false),
    (0x11, 0x1D, false),
    (0x41, 0x1E, false),
    (0x53, 0x1F, false),
    (0x44, 0x20, false),
    (0x46, 0x21, false),
    (0x47, 0x22, false),
    (0x48, 0x23, false),
    (0x4A, 0x24, false),
    (0x4B, 0x25, false),
    (0x4C, 0x26, false),
    (0xBA, 0x27, false),
    (0xDE, 0x28, false),
    (0xC0, 0x29, false),
    (0x10, 0x2A, false),
    (0xDC, 0x2B, false),
    (0x5A, 0x2C, false),
    (0x58, 0x2D, false),
    (0x43, 0x2E, false),
    (0x56, 0x2F, false),
    (0x42, 0x30, false),
    (0x4E, 0x31, false),
    (0x4D, 0x32, false),
    (0xBC, 0x33, false),
    (0xBE, 0x34, false),
    (0xBF, 0x35, false),
    (0x10, 0x36, false),
    (0x6A, 0x37, false),
    (0x12, 0x38, false),
    (0x20, 0x39, false),
    (0x14, 0x3A, false),
    (0x70, 0x3B, false),
    (0x71, 0x3C, false),
    (0x72, 0x3D, false),
    (0x73, 0x3E, false),
    (0x74, 0x3F, false),
    (0x75, 0x40, false),
    (0x76, 0x41, false),
    (0x77, 0x42, false),
    (0x78, 0x43, false),
    (0x79, 0x44, false),
    (0x90, 0x45, false),
    (0x91, 0x46, false),
    (0x67, 0x47, false),
    (0x68, 0x48, false),
    (0x69, 0x49, false),
    (0x6D, 0x4A, false),
    (0x64, 0x4B, false),
    (0x65, 0x4C, false),
    (0x66, 0x4D, false),
    (0x6B, 0x4E, false),
    (0x61, 0x4F, false),
    (0x62, 0x50, false),
    (0x63, 0x51, false),
    (0x60, 0x52, false),
    (0x6E, 0x53, false),
    (0xE2, 0x56, false),
    (0x7A, 0x57, false),
    (0x7B, 0x58, false),
    (0x0D, 0x1C, true),
    (0x11, 0x1D, true),
    (0x6F, 0x35, true),
    (0x12, 0x38, true),
    (0x24, 0x47, true),
    (0x26, 0x48, true),
    (0x21, 0x49, true),
    (0x25, 0x4B, true),
    (0x27, 0x4D, true),
    (0x23, 0x4F, true),
    (0x28, 0x50, true),
    (0x22, 0x51, true),
    (0x2D, 0x52, true),
    (0x2E, 0x53, true),
    // Pause (E1 1D 45 on the wire; reported as E0 45 here), GVWMAIN saw VK_PAUSE with scan 69
    (0x13, 0x45, true),
];

/// Set-1 codes of keys the front end itself looks at.
pub mod sc {
    pub const ESC: u8 = 0x01;
    pub const TAB: u8 = 0x0F;
    pub const ENTER: u8 = 0x1C;
    pub const CTRL: u8 = 0x1D;
    pub const LSHIFT: u8 = 0x2A;
    pub const RSHIFT: u8 = 0x36;
    pub const ALT: u8 = 0x38;
    pub const SPACE: u8 = 0x39;
    pub const CAPS: u8 = 0x3A;
    pub const F4: u8 = 0x3E;
    pub const NUM: u8 = 0x45;
    pub const SCROLL: u8 = 0x46;
    pub const LEFT: u8 = 0x4B;
    pub const RIGHT: u8 = 0x4D;
    pub const DELETE: u8 = 0x53;
}

/// The Windows key for a set-1 key, as KEYBD.DAT expects it.
pub fn pc_key(scan: u8, ext: bool) -> Option<PcKey> {
    let &(vk, scan_code, e) = KEYS.iter().find(|k| k.1 == scan && k.2 == ext)?;
    // VK_PAUSE comes with scan code 69 and no extended bit (as under Windows)
    let extended = e && vk != 0x13;
    Some(PcKey {
        vk,
        scan: scan_code as i32,
        extended,
    })
}

/// USB HID usage (keyboard page) to set-1 (make code, E0).
pub fn hid_to_set1(usage: u8) -> Option<(u8, bool)> {
    const LETTERS: [u8; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
    ];
    Some(match usage {
        0x04..=0x1D => (LETTERS[(usage - 0x04) as usize], false),
        0x1E..=0x27 => (usage - 0x1E + 0x02, false),
        0x28 => (0x1C, false),
        0x29 => (0x01, false),
        0x2A => (0x0E, false),
        0x2B => (0x0F, false),
        0x2C => (0x39, false),
        0x2D => (0x0C, false),
        0x2E => (0x0D, false),
        0x2F => (0x1A, false),
        0x30 => (0x1B, false),
        0x31 | 0x32 => (0x2B, false),
        0x33 => (0x27, false),
        0x34 => (0x28, false),
        0x35 => (0x29, false),
        0x36 => (0x33, false),
        0x37 => (0x34, false),
        0x38 => (0x35, false),
        0x39 => (0x3A, false),
        0x3A..=0x43 => (usage - 0x3A + 0x3B, false),
        0x44 => (0x57, false),
        0x45 => (0x58, false),
        0x46 => (0x37, true),
        0x47 => (0x46, false),
        0x48 => (0x45, true),
        0x49 => (0x52, true),
        0x4A => (0x47, true),
        0x4B => (0x49, true),
        0x4C => (0x53, true),
        0x4D => (0x4F, true),
        0x4E => (0x51, true),
        0x4F => (0x4D, true),
        0x50 => (0x4B, true),
        0x51 => (0x50, true),
        0x52 => (0x48, true),
        0x53 => (0x45, false),
        0x54 => (0x35, true),
        0x55 => (0x37, false),
        0x56 => (0x4A, false),
        0x57 => (0x4E, false),
        0x58 => (0x1C, true),
        0x59 => (0x4F, false),
        0x5A => (0x50, false),
        0x5B => (0x51, false),
        0x5C => (0x4B, false),
        0x5D => (0x4C, false),
        0x5E => (0x4D, false),
        0x5F => (0x47, false),
        0x60 => (0x48, false),
        0x61 => (0x49, false),
        0x62 => (0x52, false),
        0x63 => (0x53, false),
        0x64 => (0x56, false),
        0x65 => (0x5D, true),
        _ => return None,
    })
}

/// The eight modifier bits of a HID boot keyboard report, as set-1 keys.
pub const HID_MODIFIERS: [(u8, bool); 8] = [
    (0x1D, false),
    (0x2A, false),
    (0x38, false),
    (0x5B, true),
    (0x1D, true),
    (0x36, false),
    (0x38, true),
    (0x5C, true),
];

/// A UEFI key stroke (EFI scan code or character) as a set-1 key and whether it needs Shift
/// on a US keyboard. Only used when no keyboard can be driven directly.
pub fn efi_key_to_set1(scan_code: u16, ch: u16) -> Option<(u8, bool, bool)> {
    let k = match scan_code {
        0x01 => (0x48, true),
        0x02 => (0x50, true),
        0x03 => (0x4D, true),
        0x04 => (0x4B, true),
        0x05 => (0x47, true),
        0x06 => (0x4F, true),
        0x07 => (0x52, true),
        0x08 => (0x53, true),
        0x09 => (0x49, true),
        0x0A => (0x51, true),
        0x0B..=0x14 => ((scan_code - 0x0B) as u8 + 0x3B, false),
        0x15 => (0x57, false),
        0x16 => (0x58, false),
        0x17 => (0x01, false),
        0x48 => (0x45, true),
        0 => return char_to_set1(ch),
        _ => return None,
    };
    Some((k.0, k.1, false))
}

/// A character typed on a US keyboard: (make code, E0, Shift).
pub fn char_to_set1(ch: u16) -> Option<(u8, bool, bool)> {
    let c = char::from_u32(ch as u32)?;
    const ROW: &[(char, char, u8)] = &[
        ('1', '!', 0x02),
        ('2', '@', 0x03),
        ('3', '#', 0x04),
        ('4', '$', 0x05),
        ('5', '%', 0x06),
        ('6', '^', 0x07),
        ('7', '&', 0x08),
        ('8', '*', 0x09),
        ('9', '(', 0x0A),
        ('0', ')', 0x0B),
        ('-', '_', 0x0C),
        ('=', '+', 0x0D),
        ('[', '{', 0x1A),
        (']', '}', 0x1B),
        (';', ':', 0x27),
        ('\'', '"', 0x28),
        ('`', '~', 0x29),
        ('\\', '|', 0x2B),
        (',', '<', 0x33),
        ('.', '>', 0x34),
        ('/', '?', 0x35),
        (' ', ' ', 0x39),
    ];
    match c {
        '\u{8}' => return Some((0x0E, false, false)),
        '\t' => return Some((0x0F, false, false)),
        '\r' | '\n' => return Some((0x1C, false, false)),
        'a'..='z' | 'A'..='Z' => {
            let (scan, _) = hid_to_set1(c.to_ascii_lowercase() as u8 - b'a' + 0x04)?;
            return Some((scan, false, c.is_ascii_uppercase()));
        }
        _ => {}
    }
    ROW.iter().find_map(|&(n, s, scan)| {
        if c == n {
            Some((scan, false, false))
        } else if c == s {
            Some((scan, false, true))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gvwin::frontend::keyboard::KeyTable;

    #[test]
    fn set1_keys_reach_the_builtin_table() {
        let t = KeyTable::builtin();
        // Esc = STOP, F1 = CENTER, the cursor block's Delete, A, and the right Shift
        assert_eq!(t.lookup(pc_key(0x01, false).unwrap()), Some((77, false)));
        assert_eq!(t.lookup(pc_key(0x3B, false).unwrap()), Some((97, false)));
        assert_eq!(t.lookup(pc_key(0x1E, false).unwrap()), Some((37, false)));
        assert_eq!(
            t.lookup(pc_key(0x36, false).unwrap()),
            t.lookup(PcKey {
                vk: 0x10,
                scan: 54,
                extended: false
            })
        );
        assert!(t.lookup(pc_key(0x53, true).unwrap()).is_some());
        assert_eq!(
            pc_key(0x45, true),
            Some(PcKey {
                vk: 0x13,
                scan: 0x45,
                extended: false
            })
        );
    }

    #[test]
    fn usb_usages() {
        assert_eq!(hid_to_set1(0x04), Some((0x1E, false))); // a
        assert_eq!(hid_to_set1(0x1D), Some((0x2C, false))); // z
        assert_eq!(hid_to_set1(0x27), Some((0x0B, false))); // 0
        assert_eq!(hid_to_set1(0x45), Some((0x58, false))); // F12
        assert_eq!(hid_to_set1(0x52), Some((0x48, true))); // Up
        for u in 0x04..=0x65u8 {
            if let Some((s, e)) = hid_to_set1(u) {
                assert!(
                    pc_key(s, e).is_some() || (s, e) == (0x37, true) || (s, e) == (0x5D, true),
                    "usage {u:#x}"
                );
            }
        }
    }

    #[test]
    fn typed_characters() {
        assert_eq!(char_to_set1('A' as u16), Some((0x1E, false, true)));
        assert_eq!(char_to_set1('?' as u16), Some((0x35, false, true)));
        assert_eq!(char_to_set1('\r' as u16), Some((0x1C, false, false)));
        assert_eq!(efi_key_to_set1(0x17, 0), Some((0x01, false, false)));
        assert_eq!(efi_key_to_set1(0x16, 0), Some((0x58, false, false)));
    }
}
