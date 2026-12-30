//! play-file <path> [seconds]
//!
//! Decodes the file with symphonia and plays it through the default output device.
//! The output stream is opened at the track's own sample rate and channel count;
//! cpal's WASAPI backend asks Windows to convert to the device mix format
//! (AUTOCONVERTPCM), so this program never resamples. Samples are passed to the
//! audio callback through a lock-free ring buffer, unchanged (f32).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: play-file <path> [seconds]");
    let limit = args.get(2).and_then(|s| s.parse::<u64>().ok()).map(Duration::from_secs);

    let src = std::fs::File::open(path).expect("open");
    let mss = MediaSourceStream::new(Box::new(src), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path).extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .expect("unsupported container");
    let track = format.default_track(TrackType::Audio).expect("no audio track");
    let track_id = track.id;
    let params = track.codec_params.as_ref().expect("no codec params").audio().expect("not audio").clone();
    let mut codecs = symphonia::core::codecs::registry::CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
    let mut decoder = codecs
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .expect("unsupported codec");
    let rate = params.sample_rate.expect("no sample rate");
    let channels = params.channels.as_ref().map(|c| c.count()).expect("no channel info") as u16;
    println!("codec {:?}, {} Hz, {} ch", params.codec, rate, channels);

    let host = cpal::default_host();
    let device = host.default_output_device().expect("no output device");
    println!("device mix format: {:?}", device.default_output_config().ok());
    let config = cpal::StreamConfig { channels, sample_rate: rate, buffer_size: cpal::BufferSize::Default };

    // ~0.5 s of audio buffered between decoder and callback.
    let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * channels as usize / 2);
    let played = Arc::new(AtomicU64::new(0));
    let underruns = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicBool::new(false));
    let (p2, u2, d2) = (played.clone(), underruns.clone(), done.clone());
    let stream = device
        .build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let n = out.len().min(cons.slots());
                if let Ok(chunk) = cons.read_chunk(n) {
                    let (a, b) = chunk.as_slices();
                    out[..a.len()].copy_from_slice(a);
                    out[a.len()..a.len() + b.len()].copy_from_slice(b);
                    chunk.commit_all();
                }
                if n < out.len() {
                    out[n..].fill(0.0);
                    if !d2.load(Ordering::Relaxed) {
                        u2.fetch_add(1, Ordering::Relaxed);
                    }
                }
                p2.fetch_add(n as u64, Ordering::Relaxed);
            },
            |e| eprintln!("stream error: {e}"),
            None,
        )
        .expect("build output stream");
    stream.play().expect("play");

    let start = Instant::now();
    let mut buf: Vec<f32> = Vec::new();
    let mut decode_time = Duration::ZERO;
    let mut last_report = Instant::now();
    'outer: loop {
        let t = Instant::now();
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => {
                eprintln!("demux error: {e}");
                break;
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => audio.copy_to_vec_interleaved(&mut buf),
            Err(Error::DecodeError(e)) => {
                eprintln!("decode error (skipped): {e}");
                continue;
            }
            Err(e) => {
                eprintln!("fatal decode error: {e}");
                break;
            }
        }
        decode_time += t.elapsed();
        let mut off = 0;
        while off < buf.len() {
            let free = prod.slots().min(buf.len() - off);
            if free == 0 {
                std::thread::sleep(Duration::from_millis(20));
            } else if let Ok(chunk) = prod.write_chunk_uninit(free) {
                off += chunk.fill_from_iter(buf[off..off + free].iter().copied());
            }
            if limit.is_some_and(|l| start.elapsed() >= l) {
                break 'outer;
            }
        }
        if last_report.elapsed() >= Duration::from_secs(5) {
            last_report = Instant::now();
            let secs = played.load(Ordering::Relaxed) as f64 / rate as f64 / channels as f64;
            println!("played {secs:6.1} s, decode CPU so far {:.0} ms, underruns {}", decode_time.as_secs_f64() * 1000.0, underruns.load(Ordering::Relaxed));
        }
    }
    done.store(true, Ordering::Relaxed);
    // Let the ring buffer drain.
    while prod.slots() < prod.buffer().capacity() && limit.is_none_or(|l| start.elapsed() < l) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let secs = played.load(Ordering::Relaxed) as f64 / rate as f64 / channels as f64;
    println!(
        "finished: played {secs:.1} s in {:.1} s wall, total decode time {:.0} ms ({:.2}% of real time), underruns {}",
        start.elapsed().as_secs_f64(),
        decode_time.as_secs_f64() * 1000.0,
        decode_time.as_secs_f64() / secs.max(0.001) * 100.0,
        underruns.load(Ordering::Relaxed)
    );
}
