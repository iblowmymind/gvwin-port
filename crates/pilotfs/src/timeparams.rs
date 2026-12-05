//! Pilot's local time parameters (time zone and daylight-saving days), as GVWin Setup wrote
//! them: GVEXTRAS SetMesaTimeParameters parses a TIMEZONE.TXT entry such as
//! `PST+08:00DST+07:00:00,M4.1.0/02:00,M10.5.0/02:00` (0x53cd), turns each `Mm.w.d` rule into
//! a day of the year for the year Setup runs in (0x63d2, 0x6239), and NATIVINS
//! SetTimeParameters (0x6320) stores them in both physical-volume roots (pages 0 and 5):
//! word 0x1f8 = 1 (valid), long 0x1fa =
//! `((((minutes << 9) + endDST) * 2 + direction) << 4 + zone) << 11 + beginDST`.
//! Direction 0 is west of Greenwich (`+` in the entry), 1 east; without a DST part both days
//! are 0 (no daylight-saving time).
use crate::page::{PageStore, PAGE};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeParams {
    /// 0 west of Greenwich, 1 east
    pub direction: u32,
    /// hours from Greenwich (0..12)
    pub zone: u32,
    /// additional minutes (0..59)
    pub minutes: u32,
    /// days of the year on which daylight-saving time begins and ends (0: none)
    pub begin_dst: u32,
    pub end_dst: u32,
}

impl TimeParams {
    /// The LONG NATIVINS stores at 0x1fa.
    pub fn packed(&self) -> u32 {
        ((((self.minutes << 9) + self.end_dst) * 2 + (self.direction != 0) as u32) << 4).wrapping_add(self.zone) << 11 | self.begin_dst
    }

    /// Parse a time-zone rule in the POSIX `TZ` form, which TIMEZONE.TXT entries also follow:
    /// `std offset [dst [offset] [,rule,rule]]`, e.g. `EST5EDT,M3.2.0,M11.1.0`,
    /// `CET-1CEST,M3.5.0,M10.5.0/3` or `PST+08:00DST+07:00:00,M4.1.0/02:00,M10.5.0/02:00`.
    /// Rules are days for `year`: `Mm.w.d` (week w of month m, day d, Sunday 0; week 5 = the
    /// last), `Jn` (1..365, no February 29) or `n` (0..365).
    pub fn parse(tz: &str, year: i32) -> Option<TimeParams> {
        let mut s = tz.trim().trim_start_matches(':');
        s = skip_name(s)?;
        let (secs, rest) = offset(s)?;
        let (direction, a) = if secs < 0 { (1, -secs) } else { (0, secs) };
        let mut p = TimeParams { direction, zone: (a / 3600) as u32, minutes: (a / 60 % 60) as u32, begin_dst: 0, end_dst: 0 };
        if p.zone > 12 {
            return None;
        }
        if rest.is_empty() {
            return Some(p);
        }
        let rest = skip_name(rest)?;
        let rest = match offset(rest) {
            Some((_, r)) => r,
            None => rest,
        };
        let Some(rules) = rest.strip_prefix(',') else {
            // DST without rules: the US rules POSIX assumes
            p.begin_dst = mrule(year, 3, 2, 0);
            p.end_dst = mrule(year, 11, 1, 0);
            return Some(p);
        };
        let mut it = rules.split(',');
        p.begin_dst = rule(it.next()?, year)?;
        p.end_dst = rule(it.next()?, year)?;
        Some(p)
    }
}

/// A zone name: letters, or `<...>`.
fn skip_name(s: &str) -> Option<&str> {
    if let Some(r) = s.strip_prefix('<') {
        return r.find('>').map(|i| &r[i + 1..]);
    }
    let n = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    (n >= 3).then(|| &s[n..])
}

/// `[+|-]hh[:mm[:ss]]` in seconds west of Greenwich, and the rest.
fn offset(s: &str) -> Option<(i64, &str)> {
    let (sign, mut r) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        b'0'..=b'9' => (1, s),
        _ => return None,
    };
    let mut secs = 0i64;
    for (i, unit) in [3600i64, 60, 1].iter().enumerate() {
        if i > 0 {
            match r.strip_prefix(':') {
                Some(x) => r = x,
                None => break,
            }
        }
        let n = r.bytes().take_while(|b| b.is_ascii_digit()).count();
        if n == 0 {
            return None;
        }
        secs += r[..n].parse::<i64>().ok()? * unit;
        r = &r[n..];
    }
    Some((sign * secs, r))
}

fn rule(r: &str, year: i32) -> Option<u32> {
    let r = r.split('/').next()?;
    if let Some(m) = r.strip_prefix('M') {
        let v: Vec<u32> = m.split('.').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        let [m, w, d] = v[..] else { return None };
        ((1..=12).contains(&m) && (1..=5).contains(&w) && d <= 6).then(|| mrule(year, m, w, d))
    } else if let Some(j) = r.strip_prefix('J') {
        j.parse().ok()
    } else {
        r.parse::<u32>().ok().map(|n| n + 1)
    }
}

fn leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// Days from 1 January 1970 to the first of `month` (1..12) of `year`.
fn days_to(year: i32, month: u32) -> i64 {
    let mut d = 0i64;
    for y in 1970..year {
        d += if leap(y) { 366 } else { 365 };
    }
    for y in year..1970 {
        d -= if leap(y) { 366 } else { 365 };
    }
    for m in 1..month {
        d += month_len(year, m) as i64;
    }
    d
}

fn month_len(y: i32, m: u32) -> u32 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// GVEXTRAS 0x6239: the day of the year (1-based) of weekday `d` (Sunday 0) in week `w` of
/// `month` (week 5: the last one in the month).
pub fn mrule(year: i32, month: u32, w: u32, d: u32) -> u32 {
    let first = days_to(year, month);
    // 1 January 1970 was a Thursday (4)
    let wd = (first + 4).rem_euclid(7) as u32;
    let mut day = 1 + (d + 7 - wd) % 7 + 7 * (w - 1);
    while day > month_len(year, month) {
        day -= 7;
    }
    (first - days_to(year, 1)) as u32 + day
}

/// Store the parameters in both physical-volume roots (NATIVINS 0x6320).
pub fn set_time_parameters(disk: &mut dyn PageStore, p: &TimeParams) -> io::Result<()> {
    for page in [0u64, 5] {
        let mut b = [0u8; PAGE];
        disk.read_page(page, &mut b)?;
        b[0x1f8..0x1fa].copy_from_slice(&1u16.to_le_bytes());
        b[0x1fa..0x1fe].copy_from_slice(&p.packed().to_le_bytes());
        disk.write_page(page, &b)?;
    }
    disk.flush()
}

/// The parameters stored on a disk, if valid.
pub fn time_parameters(disk: &mut dyn PageStore) -> io::Result<Option<TimeParams>> {
    let mut b = [0u8; PAGE];
    disk.read_page(0, &mut b)?;
    if u16::from_le_bytes([b[0x1f8], b[0x1f9]]) != 1 {
        return Ok(None);
    }
    let v = u32::from_le_bytes(b[0x1fa..0x1fe].try_into().unwrap());
    Ok(Some(TimeParams {
        begin_dst: v & 0x7ff,
        zone: (v >> 11) & 15,
        direction: (v >> 15) & 1,
        end_dst: (v >> 16) & 0x1ff,
        minutes: v >> 25,
    }))
}

/// The host's time-zone rule in POSIX form: `TZ`, else the rule at the end of the TZif file
/// /etc/localtime (or the zoneinfo file `TZ` names).
#[cfg(unix)]
pub fn host_tz() -> Option<String> {
    let footer = |p: &std::path::Path| -> Option<String> {
        let d = std::fs::read(p).ok()?;
        if !d.starts_with(b"TZif") {
            return None;
        }
        let t = d.strip_suffix(b"\n")?;
        let i = t.iter().rposition(|&c| c == b'\n')?;
        let s = String::from_utf8(t[i + 1..].to_vec()).ok()?;
        (!s.is_empty()).then_some(s)
    };
    match std::env::var("TZ").ok().filter(|t| !t.is_empty()) {
        Some(t) => {
            let name = t.trim_start_matches(':');
            for dir in ["/usr/share/zoneinfo", "/usr/lib/zoneinfo", "/var/db/timezone/zoneinfo"] {
                let p = if name.starts_with('/') { std::path::PathBuf::from(name) } else { std::path::Path::new(dir).join(name) };
                if let Some(f) = footer(&p) {
                    return Some(f);
                }
            }
            Some(t)
        }
        None => footer(std::path::Path::new("/etc/localtime")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_entries() {
        // MakeVolume's own default is zone 8 west with DST days 98..305
        let p = TimeParams::parse("PST+08:00DST+07:00:00,M4.1.0/02:00,M10.5.0/02:00", 1996).unwrap();
        assert_eq!(p, TimeParams { direction: 0, zone: 8, minutes: 0, begin_dst: 98, end_dst: 301 });
        let p = TimeParams::parse("JPT-09:00", 1996).unwrap();
        assert_eq!((p.direction, p.zone, p.begin_dst, p.end_dst), (1, 9, 0, 0));
        let p = TimeParams::parse("AUN-09:30", 1996).unwrap();
        assert_eq!((p.direction, p.zone, p.minutes), (1, 9, 30));
    }

    #[test]
    fn posix_rules() {
        // 2026: DST from 8 March (day 67) to 1 November (day 305)
        let p = TimeParams::parse("EST5EDT,M3.2.0,M11.1.0", 2026).unwrap();
        assert_eq!(p, TimeParams { direction: 0, zone: 5, minutes: 0, begin_dst: 67, end_dst: 305 });
        // last Sundays of March and October 2026: 29 March (88), 25 October (298)
        let p = TimeParams::parse("CET-1CEST,M3.5.0,M10.5.0/3", 2026).unwrap();
        assert_eq!(p, TimeParams { direction: 1, zone: 1, minutes: 0, begin_dst: 88, end_dst: 298 });
        assert_eq!(TimeParams::parse("<+0530>-5:30", 2026).unwrap().minutes, 30);
        assert_eq!(TimeParams::parse("UTC0", 2026).unwrap().zone, 0);
    }

    #[test]
    fn packing_roundtrip() {
        let p = TimeParams { direction: 1, zone: 9, minutes: 30, begin_dst: 280, end_dst: 95 };
        let v = p.packed();
        assert_eq!(v & 0x7ff, 280);
        assert_eq!((v >> 11) & 15, 9);
        assert_eq!((v >> 15) & 1, 1);
        assert_eq!((v >> 16) & 0x1ff, 95);
        assert_eq!(v >> 25, 30);
    }
}
