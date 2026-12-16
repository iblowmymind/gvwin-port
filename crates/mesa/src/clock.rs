//! Monotonic time for the processor's interval timer, the 20 ms tick and key pacing.
//!
//! Hosted builds use `std::time::Instant`. UEFI's std `Instant` needs the firmware's Timestamp
//! protocol or CPUID leaf 0x15, which many machines (AMD processors, QEMU's OVMF) lack, and it
//! looks the protocol up on every call. On UEFI the clock is the time-stamp counter instead,
//! calibrated once against the boot services' Stall.
#[cfg(not(target_os = "uefi"))]
pub use std::time::Instant;

#[cfg(target_os = "uefi")]
pub use tsc::Instant;

#[cfg(target_os = "uefi")]
mod tsc {
    use std::sync::OnceLock;
    use std::time::Duration;

    /// TSC ticks per microsecond (as ticks per 2^20 us for precision).
    fn ticks_per_us_q20() -> u64 {
        static FREQ: OnceLock<u64> = OnceLock::new();
        *FREQ.get_or_init(|| {
            // two Stall()s; the second measurement is used (the first warms the code paths)
            let mut q = 0;
            for _ in 0..2 {
                let t0 = rdtsc();
                std::thread::sleep(Duration::from_millis(20));
                let t1 = rdtsc();
                q = ((t1 - t0) << 20) / 20_000;
            }
            q.max(1 << 20)
        })
    }

    fn rdtsc() -> u64 {
        // SAFETY: RDTSC is available on every x86-64 processor.
        unsafe { core::arch::x86_64::_rdtsc() }
    }

    /// A point in time: nanoseconds since the TSC was reset.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct Instant(u64);

    impl Instant {
        pub fn now() -> Instant {
            let q = ticks_per_us_q20();
            let t = rdtsc() as u128;
            Instant(((t << 20) * 1000 / q as u128) as u64)
        }
        pub fn duration_since(&self, earlier: Instant) -> Duration {
            Duration::from_nanos(self.0.saturating_sub(earlier.0))
        }
        pub fn saturating_duration_since(&self, earlier: Instant) -> Duration {
            self.duration_since(earlier)
        }
        pub fn elapsed(&self) -> Duration {
            Instant::now().duration_since(*self)
        }
        pub fn checked_add(&self, d: Duration) -> Option<Instant> {
            self.0
                .checked_add(d.as_nanos().try_into().ok()?)
                .map(Instant)
        }
    }

    impl core::ops::Add<Duration> for Instant {
        type Output = Instant;
        fn add(self, d: Duration) -> Instant {
            self.checked_add(d)
                .expect("overflow when adding duration to instant")
        }
    }

    impl core::ops::Sub<Duration> for Instant {
        type Output = Instant;
        fn sub(self, d: Duration) -> Instant {
            Instant(self.0.saturating_sub(d.as_nanos().min(u64::MAX as u128) as u64))
        }
    }

    impl core::ops::Sub<Instant> for Instant {
        type Output = Duration;
        fn sub(self, other: Instant) -> Duration {
            self.duration_since(other)
        }
    }
}
