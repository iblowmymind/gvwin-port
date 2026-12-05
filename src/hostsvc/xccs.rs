//! Name conversions of PCFILACC in long-file-name mode, as its code does them (tables derived
//! from 0x8d0 and 0x10): Windows ANSI (code page 1252) <-> Xerox Character Code Standard.
//! Both have the original's quirks: À and à are swapped, and a stand-alone diacritic before a
//! letter it cannot accent loses that letter on the way back.

/// ANSI -> XCCS (0x8d0, names in directory listings). Bytes without an entry pass unchanged.
pub fn from_ansi(s: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(s.len() * 2);
    for &c in s {
        let accent = |d: u8, base: u8| [d, base];
        let two: Option<[u8; 2]> = match c {
            0xC0 => Some(accent(0xC1, b'a')),
            0xC1..=0xC5 => Some(accent([0xC2, 0xC3, 0xC4, 0xC8, 0xCA][(c - 0xC1) as usize], b'A')),
            0xC8..=0xCB => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xC8) as usize], b'E')),
            0xCC..=0xCF => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xCC) as usize], b'I')),
            0xD2..=0xD6 => Some(accent([0xC1, 0xC2, 0xC3, 0xC4, 0xC8][(c - 0xD2) as usize], b'O')),
            0xD9..=0xDC => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xD9) as usize], b'U')),
            0xE0 => Some(accent(0xC1, b'A')),
            0xE1..=0xE5 => Some(accent([0xC2, 0xC3, 0xC4, 0xC8, 0xCA][(c - 0xE1) as usize], b'a')),
            0xE8..=0xEB => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xE8) as usize], b'e')),
            0xEC..=0xEF => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xEC) as usize], b'i')),
            0xF2..=0xF6 => Some(accent([0xC1, 0xC2, 0xC3, 0xC4, 0xC8][(c - 0xF2) as usize], b'o')),
            0xF9..=0xFC => Some(accent([0xC1, 0xC2, 0xC3, 0xC8][(c - 0xF9) as usize], b'u')),
            0x9F => Some([0xC8, b'Y']),
            0xD1 => Some([0xC4, b'N']),
            0xDD => Some([0xC2, b'Y']),
            0xF1 => Some([0xC4, b'n']),
            0xFD => Some([0xC2, b'y']),
            0xFF => Some([0xC8, b'y']),
            _ => None,
        };
        if let Some(t) = two {
            o.extend_from_slice(&t);
            continue;
        }
        match c {
            0x86 => o.extend_from_slice(&[0xFF, 0xEF, 0x30, 0xFF, 0x00]),
            0x87 => o.extend_from_slice(&[0xFF, 0xEF, 0x31, 0xFF, 0x00]),
            _ => o.push(match c {
                0x88 => 0xC3,
                0x8C => 0xEA,
                0x98 => 0xC4,
                0x99 => 0xD4,
                0x9C => 0xFA,
                0xA8 => 0xC8,
                0xA9 => 0xD3,
                0xAE => 0xD2,
                0xB4 => 0xC2,
                0xC6 => 0xE1,
                0xDF => 0xFB,
                0xE6 => 0xF1,
                0xF7 => 0xB8,
                c => c,
            }),
        }
    }
    o
}

/// XCCS -> ANSI (0x10, names of delete and open-for-read requests).
pub fn to_ansi(s: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(s.len());
    let mut charset_ef = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        i += 1;
        if c == 0xFF {
            // character-set switch: FF EF selects set 0xEF, anything else set 0
            charset_ef = s.get(i) == Some(&0xEF);
            i += 1;
            continue;
        }
        if charset_ef {
            o.push(match c {
                0x30 => 0x86,
                0x31 => 0x87,
                c => c,
            });
            continue;
        }
        if matches!(c, 0xC1 | 0xC2 | 0xC3 | 0xC4 | 0xC8 | 0xCA) {
            let base = s.get(i).copied();
            let hit = base.and_then(|b| {
                let t: &[(u8, u8)] = match c {
                    0xC1 => &[(b'A', 0xE0), (b'a', 0xC0), (b'E', 0xC8), (b'I', 0xCC), (b'O', 0xD2), (b'U', 0xD9), (b'e', 0xE8), (b'i', 0xEC), (b'o', 0xF2), (b'u', 0xF9)],
                    0xC2 => &[(b'A', 0xC1), (b'E', 0xC9), (b'I', 0xCD), (b'O', 0xD3), (b'U', 0xDA), (b'Y', 0xDD), (b'a', 0xE1), (b'e', 0xE9), (b'i', 0xED), (b'o', 0xF3), (b'u', 0xFA), (b'y', 0xFD)],
                    0xC3 => &[(b'A', 0xC2), (b'E', 0xCA), (b'I', 0xCE), (b'O', 0xD4), (b'U', 0xDB), (b'a', 0xE2), (b'e', 0xEA), (b'i', 0xEE), (b'o', 0xF4), (b'u', 0xFB)],
                    0xC4 => &[(b'A', 0xC3), (b'N', 0xD1), (b'O', 0xD5), (b'a', 0xE3), (b'n', 0xF1), (b'o', 0xF5)],
                    0xC8 => &[(b'A', 0xC4), (b'E', 0xCB), (b'I', 0xCF), (b'O', 0xD6), (b'U', 0xDC), (b'Y', 0x9F), (b'a', 0xE4), (b'e', 0xEB), (b'i', 0xEF), (b'o', 0xF6), (b'u', 0xFC), (b'y', 0xFF)],
                    _ => &[(b'A', 0xC5), (b'a', 0xE5)],
                };
                t.iter().find(|(k, _)| *k == b).map(|&(_, v)| v)
            });
            match (hit, base) {
                (Some(v), _) => {
                    o.push(v);
                    i += 1;
                }
                // grave and ring: the diacritic is dropped, the letter kept
                (None, _) if c == 0xC1 || c == 0xCA => {}
                // the others: the spacing diacritic, and the letter is dropped
                (None, b) => {
                    o.push(match c {
                        0xC2 => 0xB4,
                        0xC3 => 0x88,
                        0xC4 => 0x98,
                        _ => 0xA8,
                    });
                    if b.is_some() {
                        i += 1;
                    }
                }
            }
            continue;
        }
        o.push(match c {
            0x89 => 0x09,
            0xB8 => 0xF7,
            0xD2 => 0xAE,
            0xD3 => 0xA9,
            0xD4 => 0x99,
            0xE1 => 0xC6,
            0xEA => 0x8C,
            0xF1 => 0xE6,
            0xFA => 0x9C,
            0xFB => 0xDF,
            c => c,
        });
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        for b in 0x20u8..=0xFF {
            if [0x88, 0x89, 0x98, 0xA8, 0xB4, 0xB8].contains(&b) || b == b'?' {
                continue;
            }
            assert_eq!(to_ansi(&from_ansi(&[b'x', b, b'x'])), vec![b'x', b, b'x'], "{b:#x}");
        }
        assert_eq!(from_ansi("é".as_bytes().get(..0).unwrap()), b"");
        assert_eq!(from_ansi(&[0xE9]), [0xC2, b'e']);
        assert_eq!(from_ansi(&[0xC0]), [0xC1, b'a']);
        assert_eq!(from_ansi(&[0x86]), [0xFF, 0xEF, 0x30, 0xFF, 0x00]);
        assert_eq!(to_ansi(&[0xC2, b'x']), [0xB4]);
    }
}
