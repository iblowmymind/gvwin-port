//! The beep agent's tone, as GVWMAIN made it on the PC speaker (beep.c 0xa0d0, speaker
//! routines 0x13b66 / 0x13bc4): a frequency above 18 Hz programs PIT channel 2 in square-wave
//! mode (0xB6) with divisor 1193180 / frequency (truncated) and opens the speaker gate (port
//! 0x61 bits 0 and 1); 18 Hz or less changes nothing; 0 closes the gate. The speaker so plays
//! a full-amplitude square wave at 1193180 / divisor Hz until it is turned off.
//!
//! Here the square wave goes to the host's default sound output, band-limited (PolyBLEP
//! edges, as an analogue square wave has no content above the output's Nyquist frequency)
//! and without its DC part (the speaker's coupling), opened when the first tone sounds.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// The 8253/8254 timer's input clock.
const PIT_HZ: u32 = 1_193_180;
/// Output level of the square wave (the speaker had no volume control).
const LEVEL: f32 = 0.3;

/// The frequency the speaker plays for a request in Hz (None: GVWMAIN ignores it).
pub fn speaker_hz(hz: u16) -> Option<f32> {
    (hz > 18).then(|| PIT_HZ as f32 / (PIT_HZ / hz as u32) as f32)
}

pub struct Beeper {
    /// the playing frequency as f32 bits, 0 = silent
    freq: Arc<AtomicU32>,
    stream: Option<cpal::Stream>,
    /// opening the output failed: stay silent
    failed: bool,
}

impl Default for Beeper {
    fn default() -> Self {
        Beeper { freq: Arc::new(AtomicU32::new(0)), stream: None, failed: false }
    }
}

/// One output sample at a time: phase-continuous while the tone sounds, restarting from the
/// beginning of a cycle when the gate opens (GVWMAIN reprograms the timer then).
struct Square {
    phase: f32,
    on: bool,
    /// DC blocker state (one-pole high-pass, about 20 Hz)
    x1: f32,
    y1: f32,
    hp: f32,
}

fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

impl Square {
    fn new(rate: f32) -> Square {
        Square { phase: 0.0, on: false, x1: 0.0, y1: 0.0, hp: 1.0 / (1.0 + 2.0 * std::f32::consts::PI * 20.0 / rate) }
    }
    fn next(&mut self, freq: f32, rate: f32) -> f32 {
        let x = if freq <= 0.0 {
            self.on = false;
            0.0
        } else {
            if !self.on {
                self.on = true;
                self.phase = 0.0;
            }
            let dt = (freq / rate).min(0.5);
            let mut v = if self.phase < 0.5 { 1.0 } else { -1.0 };
            v += poly_blep(self.phase, dt);
            v -= poly_blep((self.phase + 0.5) % 1.0, dt);
            self.phase = (self.phase + dt) % 1.0;
            v * LEVEL
        };
        let y = self.hp * (self.y1 + x - self.x1);
        self.x1 = x;
        self.y1 = y;
        y
    }
}

impl Beeper {
    /// The beep agent's request: Hz > 18 starts (or retunes) the tone, 0 stops it.
    pub fn set(&mut self, hz: u16) {
        if hz == 0 {
            self.freq.store(0, Ordering::Relaxed);
            return;
        }
        let Some(f) = speaker_hz(hz) else { return };
        self.freq.store(f.to_bits(), Ordering::Relaxed);
        if self.stream.is_none() && !self.failed {
            self.stream = self.open();
            self.failed = self.stream.is_none();
        }
    }

    fn open(&self) -> Option<cpal::Stream> {
        let dev = cpal::default_host().default_output_device()?;
        let cfg = dev.default_output_config().ok()?;
        let rate = cfg.sample_rate().0 as f32;
        let channels = cfg.channels() as usize;
        let freq = self.freq.clone();
        let mut sq = Square::new(rate);
        let mut next = move || sq.next(f32::from_bits(freq.load(Ordering::Relaxed)), rate);
        let err = |e| eprintln!("gvwin: sound output: {e}");
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [f32], _| {
                    for fr in d.chunks_mut(channels) {
                        fr.fill(next());
                    }
                },
                err,
                None,
            ),
            cpal::SampleFormat::I16 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [i16], _| {
                    for fr in d.chunks_mut(channels) {
                        fr.fill((next() * i16::MAX as f32) as i16);
                    }
                },
                err,
                None,
            ),
            cpal::SampleFormat::U16 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [u16], _| {
                    for fr in d.chunks_mut(channels) {
                        fr.fill(((next() + 1.0) * 0.5 * u16::MAX as f32) as u16);
                    }
                },
                err,
                None,
            ),
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pit_frequencies() {
        assert_eq!(speaker_hz(18), None);
        // 1193180 / 1000 = 1193 -> 1000.15 Hz
        assert!((speaker_hz(1000).unwrap() - 1000.151).abs() < 0.01);
        // 1193180 / 3000 = 397 -> 3005.5 Hz
        assert!((speaker_hz(3000).unwrap() - 3005.49).abs() < 0.01);
    }

    #[test]
    fn square_wave() {
        let mut s = Square::new(48000.0);
        let v: Vec<f32> = (0..4800).map(|_| s.next(1000.0, 48000.0)).collect();
        // a full-level square wave with its DC part removed
        let peak = v.iter().cloned().fold(0f32, f32::max);
        assert!(peak > 0.25 && peak < 0.4, "{peak}");
        let sum: f32 = v[2400..].iter().sum();
        assert!(sum.abs() < 5.0);
        assert_eq!(s.next(0.0, 48000.0).abs() < 0.3, true);
    }
}
