//! Scripted input for unattended runs (`gvwin --headless --script FILE`), used by the disk build
//! to perform the post-install steps a user would do in GlobalView (Font Loader, logoff).
//!
//! One command per line (`#` starts a comment); coordinates are workspace pixels:
//! ```text
//! wait-mp 8000          wait until the maintenance panel shows this code
//! sleep 2.5             wait (seconds)
//! move X Y              move the pointer
//! click X Y             left click        dclick X Y   double click
//! press X Y             press and hold    release X Y  move there and release
//! rclick X Y            right (Adjust) click
//! type text...          type text (US layout)
//! key NAME              press a key: Return, Tab, Escape, F1..F12, Delete, Backspace, ...
//! shot FILE.png         save a screenshot
//! wait-quiet 60         wait until the disk has not been written for 60 seconds
//! wait-change X Y W H   wait until that screen region changes (e.g. a status message)
//! wait-exit             wait until GlobalView stops the emulator
//! close                 the user closes the window (GlobalView shows its Logoff sheet)
//! ```
use super::keyboard::PcKey;

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    WaitMp(u16),
    Sleep(f64),
    Move(i16, i16),
    Button(u8, bool),
    Type(String),
    Key(PcKey, bool),
    Shot(String),
    WaitExit,
    /// continue once the disk has not been written for this many seconds
    WaitQuiet(f64),
    /// continue once this screen region differs from how it looked when the command started
    WaitChange(i16, i16, i16, i16),
    /// the window's close box
    Close,
    /// host files dropped on the window at (x, y)
    Drop(i16, i16, Vec<std::path::PathBuf>),
    /// a DDE transaction from another program: kind (0 request, 1 execute, 2 poke), topic,
    /// item, data
    Dde(u16, String, String, String),
}

/// Low-level steps; clicks expand to move / press / pause / release.
pub fn parse(text: &str) -> Result<Vec<Cmd>, String> {
    let mut out = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let xy = || -> Result<(i16, i16), String> {
            let v: Vec<i16> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            if v.len() == 2 {
                Ok((v[0], v[1]))
            } else {
                Err(format!("line {}: expected X Y", n + 1))
            }
        };
        let num = || rest.parse::<f64>().map_err(|_| format!("line {}: expected a number", n + 1));
        match cmd {
            "wait-mp" => out.push(Cmd::WaitMp(num()? as u16)),
            "sleep" => out.push(Cmd::Sleep(num()?)),
            "move" => {
                let (x, y) = xy()?;
                out.push(Cmd::Move(x, y));
            }
            "click" | "dclick" | "rclick" => {
                let (x, y) = xy()?;
                let b = if cmd == "rclick" { 2 } else { 1 };
                out.push(Cmd::Move(x, y));
                for i in 0..if cmd == "dclick" { 2 } else { 1 } {
                    if i > 0 {
                        out.push(Cmd::Sleep(0.12));
                    }
                    out.push(Cmd::Button(b, true));
                    out.push(Cmd::Sleep(0.1));
                    out.push(Cmd::Button(b, false));
                }
                out.push(Cmd::Sleep(0.3));
            }
            "press" => {
                let (x, y) = xy()?;
                out.push(Cmd::Move(x, y));
                out.push(Cmd::Button(1, true));
                out.push(Cmd::Sleep(1.0));
            }
            "release" => {
                let (x, y) = xy()?;
                out.push(Cmd::Move(x, y));
                out.push(Cmd::Sleep(0.5));
                out.push(Cmd::Button(1, false));
                out.push(Cmd::Sleep(0.3));
            }
            "type" => out.push(Cmd::Type(rest.to_string())),
            "key" => {
                let k = named_key(rest).ok_or(format!("line {}: unknown key {rest}", n + 1))?;
                out.push(Cmd::Key(k, true));
                out.push(Cmd::Key(k, false));
            }
            "shot" => out.push(Cmd::Shot(rest.to_string())),
            "wait-exit" => out.push(Cmd::WaitExit),
            "close" => out.push(Cmd::Close),
            "dde" => {
                // dde request|execute|poke TOPIC [ITEM] [DATA...]
                let mut it = rest.split_whitespace();
                let kind = match it.next() {
                    Some("request") => 0,
                    Some("execute") => 1,
                    Some("poke") => 2,
                    _ => return Err(format!("line {}: dde request|execute|poke TOPIC [ITEM] [DATA]", n + 1)),
                };
                let topic = it.next().unwrap_or("").to_string();
                let item = if kind == 1 { String::new() } else { it.next().unwrap_or("").to_string() };
                let data: Vec<&str> = it.collect();
                out.push(Cmd::Dde(kind, topic, item, data.join(" ")));
            }
            "drop" => {
                let mut it = rest.split_whitespace();
                let x = it.next().and_then(|v| v.parse().ok());
                let y = it.next().and_then(|v| v.parse().ok());
                let files: Vec<std::path::PathBuf> = it.map(std::path::PathBuf::from).collect();
                match (x, y) {
                    (Some(x), Some(y)) if !files.is_empty() => out.push(Cmd::Drop(x, y, files)),
                    _ => return Err(format!("line {}: drop X Y FILE...", n + 1)),
                }
            }
            "wait-quiet" => out.push(Cmd::WaitQuiet(num()?)),
            "wait-change" => {
                let v: Vec<i16> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                if v.len() != 4 {
                    return Err(format!("line {}: expected X Y W H", n + 1));
                }
                out.push(Cmd::WaitChange(v[0], v[1], v[2], v[3]));
            }
            _ => return Err(format!("line {}: unknown command {cmd}", n + 1)),
        }
    }
    Ok(out)
}

fn k(vk: i32, scan: i32, extended: bool) -> PcKey {
    PcKey { vk, scan, extended }
}

pub fn named_key(name: &str) -> Option<PcKey> {
    Some(match name.to_ascii_lowercase().as_str() {
        "return" | "enter" => k(0x0D, 28, false),
        "tab" => k(0x09, 15, false),
        "escape" | "esc" => k(0x1B, 1, false),
        "backspace" => k(0x08, 14, false),
        "space" => k(0x20, 57, false),
        "delete" => k(0x2E, 83, true),
        "insert" => k(0x2D, 82, true),
        "home" => k(0x24, 71, true),
        "end" => k(0x23, 79, true),
        "pageup" => k(0x21, 73, true),
        "pagedown" => k(0x22, 81, true),
        "up" => k(0x26, 72, true),
        "down" => k(0x28, 80, true),
        "left" => k(0x25, 75, true),
        "right" => k(0x27, 77, true),
        "shift" => k(0x10, 42, false),
        f if f.starts_with('f') && f.len() <= 3 => {
            let n: i32 = f[1..].parse().ok()?;
            let scan = match n {
                1..=10 => 58 + n,
                11 => 87,
                12 => 88,
                _ => return None,
            };
            k(0x6F + n, scan, false)
        }
        _ => return None,
    })
}

/// US-layout key for a character: (key, needs shift).
pub fn char_key(c: char) -> Option<(PcKey, bool)> {
    const ROW1: &str = "1234567890-=";
    const ROW1S: &str = "!@#$%^&*()_+";
    const LETTERS: [(char, i32); 26] = [
        ('a', 30), ('b', 48), ('c', 46), ('d', 32), ('e', 18), ('f', 33), ('g', 34), ('h', 35), ('i', 23),
        ('j', 36), ('k', 37), ('l', 38), ('m', 50), ('n', 49), ('o', 24), ('p', 25), ('q', 16), ('r', 19),
        ('s', 31), ('t', 20), ('u', 22), ('v', 47), ('w', 17), ('x', 45), ('y', 21), ('z', 44),
    ];
    let lc = c.to_ascii_lowercase();
    if let Some(&(_, scan)) = LETTERS.iter().find(|(l, _)| *l == lc) {
        return Some((k(lc.to_ascii_uppercase() as i32, scan, false), c.is_ascii_uppercase()));
    }
    if let Some(i) = ROW1.find(c) {
        let vk = [0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x30, 0xBD, 0xBB][i];
        return Some((k(vk, 2 + i as i32, false), false));
    }
    if let Some(i) = ROW1S.find(c) {
        let vk = [0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x30, 0xBD, 0xBB][i];
        return Some((k(vk, 2 + i as i32, false), true));
    }
    let (vk, scan, shift) = match c {
        ' ' => (0x20, 57, false),
        '.' => (0xBE, 52, false),
        ',' => (0xBC, 51, false),
        '/' => (0xBF, 53, false),
        ';' => (0xBA, 39, false),
        '\'' => (0xDE, 40, false),
        '[' => (0xDB, 26, false),
        ']' => (0xDD, 27, false),
        '\\' => (0xDC, 43, false),
        '`' => (0xC0, 41, false),
        '>' => (0xBE, 52, true),
        '<' => (0xBC, 51, true),
        '?' => (0xBF, 53, true),
        ':' => (0xBA, 39, true),
        '"' => (0xDE, 40, true),
        _ => return None,
    };
    Some((k(vk, scan, false), shift))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_script() {
        let s = parse("wait-mp 8000\nclick 10 20 # comment\ntype Ab\nkey F2\n").unwrap();
        assert_eq!(s[0], Cmd::WaitMp(8000));
        assert!(s.contains(&Cmd::Move(10, 20)));
        assert!(matches!(s.last(), Some(Cmd::Key(_, false))));
        assert_eq!(char_key('A').unwrap().1, true);
    }
}
