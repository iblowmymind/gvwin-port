//! The schedule of polled USB devices (`UsbMode::Poll`), without hardware access, so it is
//! tested on the host.
//!
//! A polled device is read by a synchronous interrupt transfer, which blocks the main loop
//! until the device answers or the wait ends: an idle device costs the whole wait every time
//! (the host controller asks the device once per polling interval, so the wait cannot be
//! shorter than the interval). The schedule therefore decides who is read when:
//!
//! * a device in use (a mouse that moves, a keyboard with a key down or just typed on) is
//!   read often, one that has been used less often, one never used rarely;
//! * after a read the bus is left alone for as long as the read took, so that polling takes
//!   at most about half of the time and the machine keeps running; a mouse that is moving is
//!   exempt (the pointer must follow it), and so is any device whose last read brought news
//!   (more may be waiting);
//! * one slow read at most per pass of the main loop.
//!
//! Devices are asked (SET_IDLE) to repeat their report every few milliseconds whether or not
//! anything has changed. A device that does always has a report ready: its reads never run
//! into the end of the wait, which costs the whole wait and, worse, can lose the report that
//! arrives at that very moment (the firmware has given up on the transfer, the device has
//! not), and a lost report is made up for by the next. Repeated reports are not news: only
//! news makes a device count as in use.
//!
//! It also keeps each device's statistics for the log: GVWIN.LOG has to explain a mouse that
//! stutters on a machine nobody can attach a debugger to.

/// Devices scheduled at once (the USB driver's slots).
pub const MAX: usize = 16;

/// EFI_USB_ERR_STALL / EFI_USB_ERR_TIMEOUT in a transfer's USB status.
pub const USB_ERR_STALL: u32 = 0x02;
pub const USB_ERR_TIMEOUT: u32 = 0x40;

const MS: u64 = 1000;
/// A device counts as in use this long after its last news.
const HOT_KEYBOARD: u64 = 400 * MS;
const HOT_MOUSE: u64 = 150 * MS;
/// A pass ends once it has taken this long (so: one slow read, or several quick ones).
const PASS_BUDGET: u64 = 2 * MS;
/// The rest after a read is at most this long.
const REST_MAX: u64 = 16 * MS;
/// Reads of one device per pass (a mouse with reports queued).
const READS_PER_PASS: u32 = 4;
/// Failures in a row after which a device is read less often, and rarely.
pub const ERRORS_SLOW: u32 = 3;
pub const ERRORS_RARE: u32 = 20;
/// The statistics go to the log this long after the start, then at this interval.
const SUMMARY_FIRST: u64 = 10_000 * MS;
const SUMMARY_EVERY: u64 = 60_000 * MS;

/// What a synchronous interrupt transfer came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// a report
    Report,
    /// nothing to report within the wait (the device answered NAK): not an error
    Idle,
    /// the transfer failed
    Error,
}

/// Tell an idle device from a failed transfer. Firmwares differ in how they report the end
/// of the wait: edk2 returns EFI_TIMEOUT or EFI_DEVICE_ERROR with EFI_USB_ERR_TIMEOUT in the
/// USB status; Insyde's xHCI driver returns EFI_TIMEOUT with the USB status
/// EFI_USB_ERR_NOTEXECUTE (1), and uses EFI_USB_ERR_TIMEOUT with EFI_DEVICE_ERROR for a
/// transaction error (which comes back at once, not after the wait). So: EFI_TIMEOUT is
/// idle whatever the USB status; the timeout bit alone only when the wait was really spent.
pub fn classify(error: bool, efi_timeout: bool, usb_status: u32, took_us: u64, wait_ms: u64) -> Outcome {
    if !error {
        Outcome::Report
    } else if usb_status & USB_ERR_STALL != 0 {
        Outcome::Error
    } else if efi_timeout || (usb_status & USB_ERR_TIMEOUT != 0 && took_us >= wait_ms * MS / 2) {
        Outcome::Idle
    } else {
        Outcome::Error
    }
}

/// The wait for a device's report in milliseconds: its polling interval (in milliseconds for
/// low- and full-speed devices, which keyboards and mice are) and a little.
pub fn wait_ms(interval: u8) -> u64 {
    interval.clamp(1, 32) as u64 + 2
}

/// A device's counters between two summaries.
#[derive(Clone, Copy, Default)]
struct Stats {
    polls: u32,
    reports: u32,
    /// reports that repeated the last one (the device's idle rate at work)
    repeats: u32,
    idle: u32,
    errors: u32,
    /// time spent in its reads: total and longest
    took: u64,
    took_max: u64,
    /// the longest time between two of its reads
    pause_max: u64,
}

#[derive(Clone, Copy)]
struct Device {
    present: bool,
    keyboard: bool,
    wait_ms: u64,
    due: u64,
    /// in use until then
    hot_until: u64,
    /// a key or modifier is down (keyboards)
    down: bool,
    /// has reported anything since it was taken
    used: bool,
    /// failures in a row
    errors: u32,
    /// its last read brought a report: more may be waiting
    streak: bool,
    last: [u8; 8],
    last_start: Option<u64>,
    reads_this_pass: u32,
    stats: Stats,
    total_reports: u32,
    total_errors: u32,
}

impl Device {
    const NONE: Device = Device {
        present: false,
        keyboard: false,
        wait_ms: 0,
        due: 0,
        hot_until: 0,
        down: false,
        used: false,
        errors: 0,
        streak: false,
        last: [0; 8],
        last_start: None,
        reads_this_pass: 0,
        stats: Stats { polls: 0, reports: 0, repeats: 0, idle: 0, errors: 0, took: 0, took_max: 0, pause_max: 0 },
        total_reports: 0,
        total_errors: 0,
    };

    fn hot(&self, now: u64) -> bool {
        self.down || now < self.hot_until
    }
}

/// What `Schedule::done` asks the caller to do or to log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    None,
    /// the first failure, or one of the counts at which the device is read less often
    Failing(u32),
    /// a report after this many failures in a row
    Recovered(u32),
}

pub struct Schedule {
    devices: [Device; MAX],
    /// no slow read before this
    rest_until: u64,
    pass_start: u64,
    last_pass: Option<u64>,
    /// since the last summary: the longest time between two passes (the main loop busy with
    /// something else: drawing, the log, the disk), the longest pass, the time spent reading
    loop_pause_max: u64,
    pass_max: u64,
    busy: u64,
    summary_from: u64,
    summary_due: Option<u64>,
}

impl Default for Schedule {
    fn default() -> Schedule {
        Schedule::new()
    }
}

impl Schedule {
    pub const fn new() -> Schedule {
        Schedule {
            devices: [Device::NONE; MAX],
            rest_until: 0,
            pass_start: 0,
            last_pass: None,
            loop_pause_max: 0,
            pass_max: 0,
            busy: 0,
            summary_from: 0,
            summary_due: None,
        }
    }

    /// A device taken into slot `i` (times are microseconds on any steady clock).
    pub fn add(&mut self, i: usize, keyboard: bool, interval: u8, now: u64) {
        self.devices[i] = Device { present: true, keyboard, wait_ms: wait_ms(interval), due: now, ..Device::NONE };
    }

    pub fn remove(&mut self, i: usize) {
        self.devices[i].present = false;
    }

    pub fn wait_ms(&self, i: usize) -> u64 {
        self.devices[i].wait_ms
    }

    /// A pass of the main loop begins.
    pub fn begin(&mut self, now: u64) {
        if let Some(last) = self.last_pass {
            self.loop_pause_max = self.loop_pause_max.max(now.saturating_sub(last));
        } else {
            self.summary_from = now;
            self.summary_due = Some(now + SUMMARY_FIRST);
        }
        self.last_pass = Some(now);
        self.pass_start = now;
        for d in &mut self.devices {
            d.reads_this_pass = 0;
        }
    }

    /// The pass has ended.
    pub fn end(&mut self, now: u64) {
        self.pass_max = self.pass_max.max(now.saturating_sub(self.pass_start));
        // the time spent here is not a pause of the main loop
        self.last_pass = Some(now);
    }

    /// The device to read now, if any: the one longest due.
    pub fn pick(&self, now: u64) -> Option<usize> {
        if now.saturating_sub(self.pass_start) >= PASS_BUDGET {
            return None;
        }
        let resting = now < self.rest_until;
        self.devices
            .iter()
            .enumerate()
            .filter(|&(i, d)| d.present && d.due <= now && d.reads_this_pass < READS_PER_PASS && (!resting || self.exempt(i, now)))
            .min_by_key(|(_, d)| d.due)
            .map(|(i, _)| i)
    }

    /// Read whether or not the bus is resting: a device whose last read brought news, and a
    /// mouse that is moving.
    fn exempt(&self, i: usize, now: u64) -> bool {
        let d = &self.devices[i];
        d.streak || (!d.keyboard && d.hot(now))
    }

    /// How long after a read the device is read again.
    fn period(&self, i: usize, now: u64) -> u64 {
        let d = &self.devices[i];
        if d.errors >= ERRORS_RARE {
            return 1000 * MS;
        }
        if d.errors >= ERRORS_SLOW {
            return 100 * MS;
        }
        if d.errors > 0 {
            return 20 * MS;
        }
        if d.streak || (d.hot(now) && !d.keyboard) {
            // news: more may be waiting already (a mouse in motion; keys typed faster than
            // they are read, which some devices queue and then drop); again at once, in the
            // next pass, or in this one while the reports come quickly
            return 0;
        }
        if d.hot(now) {
            return 8 * MS;
        }
        if !d.used {
            // nobody has touched it yet (many a wireless receiver has a keyboard interface
            // nothing ever comes from): the first touch takes a little longer
            return 16 * d.wait_ms * MS;
        }
        let other_hot = self.devices.iter().enumerate().any(|(j, o)| j != i && o.present && o.hot(now));
        match (d.keyboard, other_hot) {
            (true, false) => 16 * MS,
            (true, true) => 32 * MS,
            (false, false) => 16 * MS,
            (false, true) => 32 * MS,
        }
    }

    /// The read of device `i` from `start` to `end` came to `outcome`, with `report`.
    pub fn done(&mut self, i: usize, start: u64, end: u64, outcome: Outcome, report: &[u8]) -> Note {
        let took = end.saturating_sub(start);
        let mut note = Note::None;
        // a read that did not have to wait for the rest to end does not prolong it either:
        // the other devices would never get their turn while a mouse is moving
        let exempt = self.exempt(i, start);
        {
            let d = &mut self.devices[i];
            d.reads_this_pass += 1;
            d.stats.polls += 1;
            d.stats.took += took;
            d.stats.took_max = d.stats.took_max.max(took);
            if let Some(last) = d.last_start {
                d.stats.pause_max = d.stats.pause_max.max(start.saturating_sub(last));
            }
            d.last_start = Some(start);
            match outcome {
                Outcome::Report => {
                    d.stats.reports += 1;
                    d.total_reports = d.total_reports.wrapping_add(1);
                    if d.errors >= ERRORS_SLOW {
                        note = Note::Recovered(d.errors);
                    }
                    d.errors = 0;
                    let mut r = [0u8; 8];
                    let n = report.len().min(8);
                    r[..n].copy_from_slice(&report[..n]);
                    // news: a keyboard's state has changed; a mouse has moved, turned its
                    // wheel (boot protocol: buttons, X, Y, wheel) or changed its buttons
                    let news = if d.keyboard { r != d.last } else { r[0] != d.last[0] || r[1..4].iter().any(|&b| b != 0) };
                    d.streak = news;
                    if news {
                        d.hot_until = end + if d.keyboard { HOT_KEYBOARD } else { HOT_MOUSE };
                        d.used = true;
                    } else {
                        d.stats.repeats += 1;
                    }
                    d.last = r;
                    d.down = d.keyboard && (r[0] != 0 || r[2..].iter().any(|&k| k != 0));
                }
                Outcome::Idle => {
                    d.stats.idle += 1;
                    d.streak = false;
                }
                Outcome::Error => {
                    d.stats.errors += 1;
                    d.total_errors = d.total_errors.wrapping_add(1);
                    d.errors += 1;
                    d.streak = false;
                    if matches!(d.errors, 1 | ERRORS_SLOW | ERRORS_RARE) {
                        note = Note::Failing(d.errors);
                    }
                    // a keyboard that fails does not keep its keys down for the schedule
                    d.down = false;
                }
            }
        }
        self.busy += took;
        if !exempt {
            self.rest_until = self.rest_until.max(end + took.min(REST_MAX));
        }
        self.devices[i].due = end + self.period(i, end);
        note
    }

    /// The statistics for the log when they are due (or `force`d, at the end): a line per
    /// device read since the last time, and one for the main loop.
    pub fn summary(&mut self, now: u64, force: bool) -> Vec<String> {
        let mut out = Vec::new();
        let Some(due) = self.summary_due else { return out };
        if now < due && !force {
            return out;
        }
        let span = now.saturating_sub(self.summary_from).max(1);
        let ms = |us: u64| format!("{}.{}", us / 1000, us % 1000 / 100);
        for (i, d) in self.devices.iter_mut().enumerate() {
            let s = std::mem::take(&mut d.stats);
            if !d.present || s.polls == 0 {
                continue;
            }
            out.push(format!(
                "usb: device {i} ({}, wait {} ms{}): {} polls in {} s: {} reports ({} repeats), {} idle, {} errors; a poll took {} ms on average, {} ms at most; longest pause between polls {} ms; {} reports and {} errors so far",
                if d.keyboard { "keyboard" } else { "mouse" },
                d.wait_ms,
                if d.used { "" } else { ", not used yet" },
                s.polls,
                span / 1_000_000,
                s.reports,
                s.repeats,
                s.idle,
                s.errors,
                ms(s.took / s.polls as u64),
                ms(s.took_max),
                ms(s.pause_max),
                d.total_reports,
                d.total_errors,
            ));
        }
        if !out.is_empty() {
            out.push(format!(
                "usb: polling took {}% of the time; longest pass {} ms; longest pause of the main loop between passes {} ms",
                self.busy * 100 / span,
                ms(self.pass_max),
                ms(self.loop_pause_max),
            ));
        }
        self.busy = 0;
        self.pass_max = 0;
        self.loop_pause_max = 0;
        self.summary_from = now;
        self.summary_due = Some(now + SUMMARY_EVERY);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_and_errors_are_told_apart() {
        // a report
        assert_eq!(classify(false, false, 0, 500, 4), Outcome::Report);
        // edk2: EFI_TIMEOUT with the timeout bit
        assert_eq!(classify(true, true, USB_ERR_TIMEOUT, 4000, 4), Outcome::Idle);
        // edk2 EHCI / UHCI: EFI_DEVICE_ERROR with the timeout bit, after the wait
        assert_eq!(classify(true, false, USB_ERR_TIMEOUT, 4100, 4), Outcome::Idle);
        // Insyde: EFI_TIMEOUT with EFI_USB_ERR_NOTEXECUTE (with or without "system error")
        assert_eq!(classify(true, true, 1, 4000, 4), Outcome::Idle);
        assert_eq!(classify(true, true, 0x101, 4000, 4), Outcome::Idle);
        // Insyde: a transaction error has the timeout bit but comes back at once
        assert_eq!(classify(true, false, USB_ERR_TIMEOUT, 300, 12), Outcome::Error);
        // a stall, whatever else
        assert_eq!(classify(true, false, USB_ERR_STALL, 100, 4), Outcome::Error);
        assert_eq!(classify(true, true, USB_ERR_STALL | USB_ERR_TIMEOUT, 4000, 4), Outcome::Error);
        // anything else
        assert_eq!(classify(true, false, 0, 100, 4), Outcome::Error);
        assert_eq!(classify(true, false, 0x20, 100, 4), Outcome::Error);
    }

    /// A main loop around the schedule: passes every `step` microseconds of other work, each
    /// device answering through `answer(device, time) -> (outcome, time taken)`.
    fn run(s: &mut Schedule, from: u64, to: u64, step: u64, answer: &mut dyn FnMut(usize, u64) -> (Outcome, u64, [u8; 8])) -> u64 {
        let mut t = from;
        while t < to {
            s.begin(t);
            while let Some(i) = s.pick(t) {
                let (o, took, r) = answer(i, t);
                s.done(i, t, t + took, o, &r);
                t += took;
            }
            s.end(t);
            t += step;
        }
        t
    }

    #[test]
    fn idle_devices_leave_half_of_the_time() {
        // the laptop this was written for: a keyboard (interval 10), a wireless receiver's
        // keyboard and mouse interfaces (interval 2), all used before and idle now
        let mut s = Schedule::new();
        s.add(0, true, 10, 0);
        s.add(1, true, 2, 0);
        s.add(2, false, 2, 0);
        for i in 0..3 {
            s.devices[i].used = true;
        }
        let (mut busy, mut polls) = (0u64, [0u32; 3]);
        let end = run(&mut s, 0, 10_000_000, 4000, &mut |i, _| {
            let w = [12_000, 4000, 4000][i];
            busy += w;
            polls[i] += 1;
            (Outcome::Idle, w, [0; 8])
        });
        assert!(busy * 100 / end <= 55, "polling takes {}%", busy * 100 / end);
        // and each is still read at least 20 times a second
        assert!(polls.iter().all(|&p| p >= 200), "{polls:?}");
    }

    #[test]
    fn a_moving_mouse_is_read_every_pass() {
        let mut s = Schedule::new();
        s.add(0, true, 10, 0);
        s.add(2, false, 2, 0);
        s.devices[0].used = true;
        let mut mouse = Vec::new();
        run(&mut s, 0, 3_000_000, 4000, &mut |i, t| {
            if i == 2 {
                mouse.push(t);
                (Outcome::Report, 1500, [0, 1, 1, 0, 0, 0, 0, 0])
            } else {
                (Outcome::Idle, 12_000, [0; 8])
            }
        });
        let longest = mouse.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        // never further apart than a keyboard read and the passes around it
        assert!(longest <= 25_000, "the mouse was not read for {longest} us");
        assert!(mouse.len() >= 3 * 100, "{} mouse reads in 3 s", mouse.len());
        let lines = s.summary(3_000_000, true);
        assert!(lines.iter().any(|l| l.contains("device 2 (mouse") && l.contains("0 errors")), "{lines:?}");
    }

    #[test]
    fn an_unused_device_costs_little_and_wakes_up() {
        let mut s = Schedule::new();
        s.add(1, true, 2, 0);
        let mut polls = 0;
        run(&mut s, 0, 2_000_000, 4000, &mut |_, _| {
            polls += 1;
            (Outcome::Idle, 4000, [0; 8])
        });
        assert!((20..=32).contains(&polls), "{polls} polls of an unused keyboard in 2 s");
        // a key goes down: read often from then on, also while it is held without news
        let mut polls = 0;
        let mut first = true;
        run(&mut s, 2_000_000, 3_000_000, 4000, &mut |_, _| {
            polls += 1;
            if std::mem::take(&mut first) {
                (Outcome::Report, 1000, [0, 0, 4, 0, 0, 0, 0, 0])
            } else {
                (Outcome::Idle, 4000, [0; 8])
            }
        });
        assert!(polls >= 60, "{polls} polls in a second with a key down");
    }

    #[test]
    fn a_failing_device_is_noted_slowed_down_and_taken_back() {
        let mut s = Schedule::new();
        s.add(0, false, 2, 0);
        s.begin(0);
        let mut t = 0;
        let mut notes = Vec::new();
        for _ in 0..ERRORS_RARE {
            notes.push(s.done(0, t, t + 100, Outcome::Error, &[]));
            t += 100;
        }
        let failing: Vec<_> = notes.iter().filter(|n| **n != Note::None).collect();
        assert_eq!(failing, [&Note::Failing(1), &Note::Failing(ERRORS_SLOW), &Note::Failing(ERRORS_RARE)]);
        // rarely now
        assert!(s.devices[0].due >= t + 900_000);
        // a report: back to normal
        assert_eq!(s.done(0, t, t + 100, Outcome::Report, &[0, 1, 0]), Note::Recovered(ERRORS_RARE));
        assert!(s.devices[0].used);
        assert_eq!(s.devices[0].due, t + 100);
    }

    #[test]
    fn a_streaming_mouse_does_not_starve_the_keyboard() {
        // a mouse with a long interval that always has news, in a loop that comes round at
        // once: the keyboard (with a key held, repeating its report) still gets its turn
        let mut s = Schedule::new();
        s.add(0, true, 8, 0);
        s.add(1, false, 8, 0);
        let mut polls = [0u32; 2];
        run(&mut s, 0, 2_000_000, 1000, &mut |i, _| {
            polls[i] += 1;
            if i == 0 {
                (Outcome::Report, 4000, [0, 0, 5, 0, 0, 0, 0, 0])
            } else {
                (Outcome::Report, 6000, [0, 1, 0, 0, 0, 0, 0, 0])
            }
        });
        assert!(polls[0] >= 60 && polls[1] >= 100, "{polls:?}");
    }

    #[test]
    fn repeated_reports_are_not_news() {
        // devices that honour the idle rate: every read brings a report
        let mut s = Schedule::new();
        s.add(0, true, 10, 0);
        s.add(1, false, 2, 0);
        let mut polls = [0u32; 2];
        let mut busy = 0;
        let end = run(&mut s, 0, 2_000_000, 4000, &mut |i, _| {
            polls[i] += 1;
            let took = [4000, 1000][i];
            busy += took;
            (Outcome::Report, took, [0; 8])
        });
        // still "not used yet", read rarely, never in a streak
        assert!(!s.devices[0].used && !s.devices[1].used);
        assert!(polls[0] <= 15 && polls[1] <= 35, "{polls:?}");
        assert!(busy * 100 / end <= 10);
        // a held key is news once, then repeats: read often while it is down, not at once
        let mut polls = 0;
        run(&mut s, 2_000_000, 3_000_000, 4000, &mut |i, _| {
            if i == 0 {
                polls += 1;
                (Outcome::Report, 4000, [2, 0, 4, 0, 0, 0, 0, 0])
            } else {
                (Outcome::Report, 1000, [0; 8])
            }
        });
        assert!((50..=90).contains(&polls), "{polls} polls in a second with a key held");
        let l = s.summary(3_000_000, true);
        assert!(l[0].contains("repeats"), "{l:?}");
    }

    #[test]
    fn summaries_come_when_due() {
        let mut s = Schedule::new();
        s.add(0, false, 2, 0);
        s.begin(0);
        s.done(0, 0, 4000, Outcome::Idle, &[]);
        s.end(4000);
        assert!(s.summary(1_000_000, false).is_empty());
        let l = s.summary(SUMMARY_FIRST + 1, false);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(l[0].contains("1 polls") && l[0].contains("1 idle") && l[0].contains("not used yet"), "{l:?}");
        // nothing read since: nothing to say
        assert!(s.summary(SUMMARY_FIRST + SUMMARY_EVERY + 2, false).is_empty());
    }
}
