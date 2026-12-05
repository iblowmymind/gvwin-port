//! The beep agent's tone (GVWMAIN beep.c 0xa0d0): a non-zero frequency from Pilot starts a
//! continuous tone through the PC speaker, frequency 0 stops it. Here it is a square wave (the
//! speaker's shape) on the host's default sound output, opened when the first tone sounds.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

pub struct Beeper {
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

impl Beeper {
    /// Start (Hz > 0) or stop (0) the tone.
    pub fn set(&mut self, hz: u16) {
        self.freq.store(hz as u32, Ordering::Relaxed);
        if hz != 0 && self.stream.is_none() && !self.failed {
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
        let mut phase = 0f32;
        let mut next = move || {
            let f = freq.load(Ordering::Relaxed) as f32;
            if f == 0.0 {
                phase = 0.0;
                return 0.0;
            }
            phase = (phase + f / rate) % 1.0;
            if phase < 0.5 { 0.15 } else { -0.15 }
        };
        let err = |e| eprintln!("gvwin: sound output: {e}");
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [f32], _| {
                    for fr in d.chunks_mut(channels) {
                        let v = next();
                        fr.fill(v);
                    }
                },
                err,
                None,
            ),
            cpal::SampleFormat::I16 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [i16], _| {
                    for fr in d.chunks_mut(channels) {
                        let v = (next() * i16::MAX as f32) as i16;
                        fr.fill(v);
                    }
                },
                err,
                None,
            ),
            cpal::SampleFormat::U16 => dev.build_output_stream(
                &cfg.into(),
                move |d: &mut [u16], _| {
                    for fr in d.chunks_mut(channels) {
                        let v = ((next() + 1.0) * 0.5 * u16::MAX as f32) as u16;
                        fr.fill(v);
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
