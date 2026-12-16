//! The host's time zone as Pilot time parameters (pilotfs::timeparams), the way GVWin Setup
//! set them from the time zone chosen during installation.
use pilotfs::TimeParams;

/// The current year (UTC).
pub fn current_year() -> i32 {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0) as i64;
    // civil-from-days (H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64) as i32
}

/// Parameters for a GVWIN.INI / command-line value: a POSIX TZ rule (or a TIMEZONE.TXT
/// entry), or "host".
pub fn params(spec: &str) -> Option<TimeParams> {
    if spec.eq_ignore_ascii_case("host") {
        host()
    } else {
        TimeParams::parse(spec, current_year())
    }
}

/// The host's time zone.
#[cfg(unix)]
pub fn host() -> Option<TimeParams> {
    pilotfs::timeparams::host_tz().and_then(|tz| TimeParams::parse(&tz, current_year()))
}

/// The host's time zone (GetTimeZoneInformation: the bias is minutes west of Greenwich,
/// DaylightDate / StandardDate the "week w of month m, day d" DST changes).
#[cfg(windows)]
pub fn host() -> Option<TimeParams> {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetTimeZoneInformation(&mut tz) } == u32::MAX {
        return None;
    }
    let bias = tz.Bias as i64;
    let a = bias.abs();
    let mut p = TimeParams { direction: (bias < 0) as u32, zone: (a / 60) as u32, minutes: (a % 60) as u32, begin_dst: 0, end_dst: 0 };
    let (b, e) = (tz.DaylightDate, tz.StandardDate);
    if b.wMonth != 0 && e.wMonth != 0 && b.wYear == 0 && e.wYear == 0 {
        let y = current_year();
        p.begin_dst = pilotfs::timeparams::mrule(y, b.wMonth as u32, (b.wDay as u32).clamp(1, 5), b.wDayOfWeek as u32);
        p.end_dst = pilotfs::timeparams::mrule(y, e.wMonth as u32, (e.wDay as u32).clamp(1, 5), e.wDayOfWeek as u32);
    }
    Some(p)
}

/// No host time zone (UEFI: the firmware clock's zone is usually unspecified).
#[cfg(not(any(unix, windows)))]
pub fn host() -> Option<TimeParams> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn year() {
        assert!(super::current_year() >= 2024);
    }
}
