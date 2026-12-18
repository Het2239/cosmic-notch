//! Mic capture and speaker playback for voice (plan.md 4.5), through cpal.
//! cpal talks to ALSA, which PipeWire serves on Pop!_OS, so no extra system
//! libraries are needed.
//!
//! - Mic: mono 16 kHz 16-bit chunks of 40 ms, sent to an async channel.
//! - Speaker: 24 kHz 16-bit samples pushed in, played from a small buffer
//!   that can be flushed at once (barge-in).
//!
//! We ask the device for exactly those formats (PipeWire converts); if it
//! refuses, we use its own format and resample here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub const MIC_RATE: u32 = 16_000;
pub const SPEAKER_RATE: u32 = 24_000;
/// 40 ms of mic audio per chunk.
const MIC_CHUNK: usize = (MIC_RATE as usize) / 25;

/// Loudness of the mic and the speaker, 0..1, for the voice orb.
#[derive(Debug, Default)]
pub struct Levels {
    mic: AtomicU32,
    out: AtomicU32,
}

impl Levels {
    pub fn mic(&self) -> f32 {
        f32::from_bits(self.mic.load(Ordering::Relaxed))
    }
    pub fn out(&self) -> f32 {
        f32::from_bits(self.out.load(Ordering::Relaxed))
    }
    fn set_mic(&self, v: f32) {
        self.mic.store(v.to_bits(), Ordering::Relaxed);
    }
    fn set_out(&self, v: f32) {
        self.out.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// Where spoken answers go. Cheap to clone; all clones share one buffer.
#[derive(Clone)]
pub struct Speaker {
    inner: Arc<Mutex<SpeakerBuf>>,
}

struct SpeakerBuf {
    /// Mono samples at the device rate.
    samples: VecDeque<f32>,
    resampler: Resampler,
}

impl Speaker {
    /// Queues 24 kHz samples for playback.
    pub fn push(&self, pcm: &[i16]) {
        let mut b = self.inner.lock().unwrap();
        let input: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        let SpeakerBuf { samples, resampler } = &mut *b;
        resampler.process(&input, |s| samples.push_back(s));
    }

    /// Drops everything not yet played (the user started talking).
    pub fn flush(&self) {
        self.inner.lock().unwrap().samples.clear();
    }

    /// True while there's speech left to play.
    pub fn busy(&self) -> bool {
        !self.inner.lock().unwrap().samples.is_empty()
    }
}

/// Running mic and speaker. Dropping it closes both.
pub struct Audio {
    pub speaker: Speaker,
    pub levels: Arc<Levels>,
    /// Mic chunks are dropped (not sent) while this is set.
    pub mic_muted: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

/// Opens the default mic and speaker. Mic chunks go to `mic_tx`.
/// Blocks briefly while the devices open.
pub fn start(mic_tx: tokio::sync::mpsc::Sender<Vec<i16>>) -> Result<Audio, String> {
    let levels = Arc::new(Levels::default());
    let mic_muted = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<Speaker, String>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();

    // cpal streams aren't Send everywhere: one thread owns them for their
    // whole life and closes them when told to stop.
    let (lv, muted) = (levels.clone(), mic_muted.clone());
    std::thread::Builder::new()
        .name("cosmic-notch-audio".into())
        .spawn(move || {
            let host = cpal::default_host();
            let opened = open_mic(&host, mic_tx, lv.clone(), muted)
                .and_then(|mic| open_speaker(&host, lv).map(|(out, speaker)| (mic, out, speaker)));
            match opened {
                Ok((mic, out, speaker)) => {
                    let _ = ready_tx.send(Ok(speaker));
                    let _ = stop_rx.recv(); // until Audio is dropped
                    drop(mic);
                    drop(out);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(|e| format!("audio thread: {e}"))?;

    let speaker = ready_rx.recv().map_err(|_| "audio thread ended".to_string())??;
    Ok(Audio { speaker, levels, mic_muted, stop: stop_tx })
}

fn open_mic(
    host: &cpal::Host,
    tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    levels: Arc<Levels>,
    muted: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let dev = host.default_input_device().ok_or("no microphone found")?;
    let wanted = cpal::StreamConfig { channels: 1, sample_rate: MIC_RATE, buffer_size: cpal::BufferSize::Default };
    let make = |cfg: cpal::StreamConfig| {
        let channels = cfg.channels.max(1) as usize;
        let mut resampler = Resampler::new(cfg.sample_rate, MIC_RATE);
        let mut chunk: Vec<i16> = Vec::with_capacity(MIC_CHUNK);
        let (tx, levels, muted) = (tx.clone(), levels.clone(), muted.clone());
        dev.build_input_stream::<f32, _, _>(
            cfg,
            move |data, _| {
                let mono: Vec<f32> = data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
                resampler.process(&mono, |s| {
                    chunk.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
                    if chunk.len() == MIC_CHUNK {
                        levels.set_mic(level(&chunk));
                        let full = std::mem::replace(&mut chunk, Vec::with_capacity(MIC_CHUNK));
                        if !muted.load(Ordering::Relaxed) {
                            let _ = tx.try_send(full); // drop if the network is behind
                        }
                    }
                });
            },
            |e| eprintln!("[cosmic-notch] mic: {e}"),
            None,
        )
    };
    let stream = match make(wanted) {
        Ok(s) => s,
        Err(_) => {
            let native = dev.default_input_config().map_err(|e| format!("microphone: {e}"))?;
            make(native.config()).map_err(|e| format!("microphone: {e}"))?
        }
    };
    stream.play().map_err(|e| format!("microphone: {e}"))?;
    Ok(stream)
}

fn open_speaker(host: &cpal::Host, levels: Arc<Levels>) -> Result<(cpal::Stream, Speaker), String> {
    let dev = host.default_output_device().ok_or("no speaker found")?;
    let wanted = cpal::StreamConfig { channels: 1, sample_rate: SPEAKER_RATE, buffer_size: cpal::BufferSize::Default };
    let make = |cfg: cpal::StreamConfig| {
        let channels = cfg.channels.max(1) as usize;
        let speaker = Speaker {
            inner: Arc::new(Mutex::new(SpeakerBuf {
                samples: VecDeque::new(),
                resampler: Resampler::new(SPEAKER_RATE, cfg.sample_rate),
            })),
        };
        let (buf, levels) = (speaker.inner.clone(), levels.clone());
        dev.build_output_stream::<f32, _, _>(
            cfg,
            move |out, _| {
                let mut b = buf.lock().unwrap();
                let mut sum = 0.0f32;
                let mut n = 0usize;
                for frame in out.chunks_mut(channels) {
                    let s = b.samples.pop_front().unwrap_or(0.0);
                    sum += s * s;
                    n += 1;
                    frame.fill(s);
                }
                levels.set_out(scale_level((sum / n.max(1) as f32).sqrt()));
            },
            |e| eprintln!("[cosmic-notch] speaker: {e}"),
            None,
        )
        .map(|s| (s, speaker))
    };
    let (stream, speaker) = match make(wanted) {
        Ok(s) => s,
        Err(_) => {
            let native = dev.default_output_config().map_err(|e| format!("speaker: {e}"))?;
            make(native.config()).map_err(|e| format!("speaker: {e}"))?
        }
    };
    stream.play().map_err(|e| format!("speaker: {e}"))?;
    Ok((stream, speaker))
}

/// Whether the AI's voice can't reach the mic: headphones or a Bluetooth
/// headset are the output, or the mic is PipeWire's echo-cancelled source.
/// Asks PipeWire through `pactl`; false if that fails.
pub fn echo_safe() -> bool {
    let run = |args: &[&str]| {
        std::process::Command::new("pactl")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    if run(&["get-default-source"]).is_some_and(|s| s.contains("echo")) {
        return true;
    }
    let Some(sink) = run(&["get-default-sink"]).map(|s| s.trim().to_owned()) else { return false };
    if sink.starts_with("bluez") || sink.contains("echo") {
        return true;
    }
    let Some(list) = run(&["list", "sinks"]) else { return false };
    active_port_is_headphones(&list, &sink)
}

/// In `pactl list sinks` output, is `sink`'s active port headphones?
fn active_port_is_headphones(list: &str, sink: &str) -> bool {
    let mut in_sink = false;
    for line in list.lines() {
        let l = line.trim();
        if let Some(name) = l.strip_prefix("Name: ") {
            in_sink = name == sink;
        } else if in_sink && let Some(port) = l.strip_prefix("Active Port: ") {
            let p = port.to_lowercase();
            return p.contains("headphone") || p.contains("headset");
        }
    }
    false
}

/// RMS of a chunk, mapped to 0..1 for display.
fn level(chunk: &[i16]) -> f32 {
    let sum: f64 = chunk.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
    scale_level((sum / chunk.len().max(1) as f64).sqrt() as f32)
}

/// Speech RMS sits around 0.01–0.2: a log scale makes the orb lively.
fn scale_level(rms: f32) -> f32 {
    if rms <= 1e-4 {
        return 0.0;
    }
    ((20.0 * rms.log10() + 50.0) / 40.0).clamp(0.0, 1.0)
}

/// Streaming linear resampler. When shrinking the rate it averages the
/// input over each output step first, which keeps aliasing down enough
/// for speech.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Position of the next output sample, in input samples from `prev`.
    pos: f64,
    prev: f32,
    /// Box filter for downsampling.
    acc: f32,
    acc_n: u32,
    smooth: bool,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        let step = from as f64 / to as f64;
        Self { step, pos: 0.0, prev: 0.0, acc: 0.0, acc_n: 0, smooth: step > 1.0 }
    }

    fn process(&mut self, input: &[f32], mut out: impl FnMut(f32)) {
        if (self.step - 1.0).abs() < 1e-9 {
            input.iter().for_each(|&s| out(s));
            return;
        }
        for &raw in input {
            let s = if self.smooth {
                // Running average over the last ~step samples.
                self.acc += raw;
                self.acc_n += 1;
                let avg = self.acc / self.acc_n as f32;
                if self.acc_n as f64 >= self.step.ceil() {
                    self.acc = avg;
                    self.acc_n = 1;
                }
                avg
            } else {
                raw
            };
            // Emit every output sample that falls between prev and s.
            while self.pos < 1.0 {
                out(self.prev + (s - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = s;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(from: u32, to: u32, n: usize) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut out = Vec::new();
        // In uneven pieces, as audio callbacks deliver it.
        for piece in input.chunks(97) {
            r.process(piece, |s| out.push(s));
        }
        out
    }

    #[test]
    fn resampler_keeps_duration() {
        let out = run(48_000, 16_000, 48_000);
        assert!((out.len() as i64 - 16_000).abs() <= 2, "{}", out.len());
        let out = run(24_000, 48_000, 24_000);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
        let out = run(24_000, 44_100, 24_000);
        assert!((out.len() as i64 - 44_100).abs() <= 2, "{}", out.len());
        assert_eq!(run(16_000, 16_000, 1000).len(), 1000);
    }

    #[test]
    fn resampler_follows_signal() {
        // A slow sine stays a slow sine (no wild values).
        let out = run(24_000, 48_000, 2400);
        assert!(out.iter().all(|s| s.abs() <= 1.0));
        let max = out.iter().cloned().fold(0.0f32, f32::max);
        assert!(max > 0.9);
    }

    /// Opens the real mic and speaker (needs audio devices, so it's opt-in:
    /// `cargo test -- --ignored`). Plays silence; nothing leaves the machine.
    #[test]
    #[ignore]
    fn opens_devices() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (tx, mut rx) = tokio::sync::mpsc::channel(64);
            let t0 = std::time::Instant::now();
            let audio = tokio::task::spawn_blocking(move || start(tx)).await.unwrap().expect("audio opens");
            let opened = t0.elapsed();
            audio.speaker.push(&vec![0i16; SPEAKER_RATE as usize / 2]); // 0.5 s of silence
            let mut chunks = 0;
            let mut peak = 0.0f32;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
            while let Ok(Some(c)) = tokio::time::timeout_at(deadline, rx.recv()).await {
                assert_eq!(c.len(), MIC_CHUNK);
                chunks += 1;
                peak = peak.max(audio.levels.mic());
            }
            let busy_after = audio.speaker.busy();
            drop(audio);
            println!("opened in {opened:?}; {chunks} mic chunks in 1.5 s (expect ~37); mic peak level {peak:.2}; speaker drained: {}", !busy_after);
            assert!(chunks >= 25, "too few mic chunks: {chunks}");
            assert!(!busy_after, "speaker didn't play its buffer");
        });
    }

    #[test]
    fn finds_headphone_port() {
        let list = "Sink #1\n\tName: a\n\tActive Port: analog-output-headphones\nSink #2\n\tName: b\n\tActive Port: analog-output-speaker\n";
        assert!(active_port_is_headphones(list, "a"));
        assert!(!active_port_is_headphones(list, "b"));
        assert!(!active_port_is_headphones(list, "c"));
    }

    #[test]
    fn levels_scale() {
        assert_eq!(scale_level(0.0), 0.0);
        assert!(scale_level(0.05) > 0.3 && scale_level(0.05) < 0.8);
        assert_eq!(scale_level(1.0), 1.0);
    }
}
