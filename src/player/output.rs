//! Audio output: cpal (WASAPI shared mode on Windows) fed through a lock-free ring buffer.
//!
//! The stream is opened at the track's own sample rate and channel count; cpal asks Windows to
//! convert to the device mix format (AUTOCONVERTPCM), so our code never resamples. Samples are
//! passed through unchanged; the only processing is the user's volume, and at 100 % it is
//! skipped entirely (bit-exact).
//!
//! Pausing pauses the cpal stream itself, so no audio callback runs while paused (idle CPU ~0).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Ring buffer length in seconds of audio.
const BUFFER_SECS: f32 = 0.5;

pub struct OutShared {
    cons: Mutex<rtrb::Consumer<f32>>,
    /// Samples (not frames) handed to the device since this output was created.
    pub played: AtomicU64,
    pub queued: AtomicU64,
    pub underruns: AtomicU64,
    /// Set while we expect data; underruns are only counted then.
    pub expecting: AtomicBool,
    volume_bits: AtomicU32,
    /// Set by the error callback when the device went away.
    pub broken: AtomicBool,
}

impl OutShared {
    pub fn set_volume(&self, v: f32) {
        self.volume_bits.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

pub struct Output {
    #[cfg(windows)]
    endpoint: Option<cpal::DeviceId>,
    #[cfg(windows)]
    last_check: std::time::Instant,
    stream: cpal::Stream,
    pub rate: u32,
    pub channels: u16,
    prod: rtrb::Producer<f32>,
    pub shared: Arc<OutShared>,
    /// Samples written since this output was created.
    pub written: u64,
    playing: bool,
}

impl Output {
    pub fn new(rate: u32, channels: u16, volume: f32) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output device")?;
        let config = cpal::StreamConfig { channels, sample_rate: rate, buffer_size: cpal::BufferSize::Default };
        let cap = ((rate as f32 * BUFFER_SECS) as usize * channels as usize).max(4096);
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(cap);
        let shared = Arc::new(OutShared {
            cons: Mutex::new(cons),
            played: AtomicU64::new(0),
            queued: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            expecting: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            broken: AtomicBool::new(false),
        });
        let sh = shared.clone();
        let sh_err = shared.clone();
        let stream = device
            .build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    // try_lock: the engine only holds this lock for a moment while flushing.
                    let Ok(mut cons) = sh.cons.try_lock() else {
                        out.fill(0.0);
                        return;
                    };
                    let n = out.len().min(cons.slots());
                    if let Ok(chunk) = cons.read_chunk(n) {
                        let (a, b) = chunk.as_slices();
                        out[..a.len()].copy_from_slice(a);
                        out[a.len()..a.len() + b.len()].copy_from_slice(b);
                        chunk.commit_all();
                    }
                    sh.queued.store(cons.slots() as u64, Ordering::Relaxed);
                    drop(cons);
                    let vol = f32::from_bits(sh.volume_bits.load(Ordering::Relaxed));
                    if vol != 1.0 {
                        for s in &mut out[..n] {
                            *s *= vol;
                        }
                    }
                    if n < out.len() {
                        out[n..].fill(0.0);
                        if sh.expecting.load(Ordering::Relaxed) {
                            sh.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    sh.played.fetch_add(n as u64, Ordering::Relaxed);
                },
                move |e| {
                    tracing::warn!("audio output error: {e}");
                    sh_err.broken.store(true, Ordering::Relaxed);
                },
                None,
            )
            .map_err(|e| format!("opening audio output ({rate} Hz, {channels} ch): {e}"))?;
        Ok(Self {
            #[cfg(windows)]
            endpoint: device.id().ok(),
            #[cfg(windows)]
            last_check: std::time::Instant::now(),
            stream, rate, channels, prod, shared, written: 0, playing: false })
    }

    #[cfg(windows)]
    pub fn route_changed(&mut self) -> bool {
        if self.last_check.elapsed().as_secs() < 2 { return false; }
        self.last_check = std::time::Instant::now();
        match (&self.endpoint, cpal::default_host().default_output_device().and_then(|d| d.id().ok())) {
            (Some(old), Some(new)) => old != &new,
            _ => false,
        }
    }

    pub fn play(&mut self) {
        if !self.playing {
            if let Err(e) = self.stream.play() {
                tracing::warn!("audio output play: {e}");
                self.shared.broken.store(true, Ordering::Relaxed);
            }
            self.playing = true;
        }
    }

    pub fn pause(&mut self) {
        if self.playing {
            let _ = self.stream.pause();
            self.playing = false;
        }
    }

    /// Free space in samples.
    pub fn free(&self) -> usize {
        self.prod.slots()
    }

    pub fn capacity(&self) -> usize {
        self.prod.buffer().capacity()
    }

    /// Samples written but not yet played.
    pub fn buffered(&self) -> usize {
        self.capacity() - self.prod.slots()
    }

    /// Write as many samples as fit; returns how many were written.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        let n = self.prod.slots().min(samples.len());
        if n == 0 {
            return 0;
        }
        if let Ok(chunk) = self.prod.write_chunk_uninit(n) {
            let w = chunk.fill_from_iter(samples[..n].iter().copied());
            self.written += w as u64;
            w
        } else {
            0
        }
    }

    /// Drop everything buffered (seek / skip). The dropped samples count as "played" so the
    /// position bookkeeping (written vs played) stays consistent.
    pub fn flush(&mut self) {
        let mut cons = self.shared.cons.lock().unwrap();
        let n = cons.slots();
        if let Ok(c) = cons.read_chunk(n) {
            c.commit_all();
        }
        self.shared.played.fetch_add(n as u64, Ordering::Relaxed);
    }

    pub fn played(&self) -> u64 {
        self.shared.played.load(Ordering::Relaxed)
    }
}
