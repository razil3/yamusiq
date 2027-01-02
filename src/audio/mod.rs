//! Real playback: FFmpeg decodes the source to raw float PCM, cpal plays it,
//! and the output callback taps exactly what is sent to the speakers for the
//! visualiser — so spectrum, waveform, position and lyrics stay in sync with
//! what the listener hears.

mod analysis;

/// Analyse arbitrary mono samples (used by live tests outside this module).
#[cfg(test)]
pub fn analyze_for_test(samples: &[f32], rate: u32) -> crate::player::Analysis {
    analysis::Analyzer::default().analyze(samples, rate, 48)
}

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::model::Track;
use crate::player::{Analysis, Player, PlayerState, SimPlayer};
use analysis::{Analyzer, WINDOW};

/// Decoded audio kept ahead of the speakers.
const BUFFER_SECS: usize = 4;
/// Mono samples kept for analysis.
const TAP_LEN: usize = WINDOW * 2;

/// State shared between the UI thread, the decoder thread and the audio
/// callback.
#[derive(Default)]
struct Shared {
    /// Interleaved samples waiting to be played.
    queue: Mutex<VecDeque<f32>>,
    /// Mono copy of what was just played (pre-volume), newest last.
    tap: Mutex<VecDeque<f32>>,
    /// Frames played since the current decode started.
    played: AtomicU64,
    paused: AtomicBool,
    /// Output gain as f32 bits.
    gain: AtomicU32,
    /// The current decoder reached end of input.
    eof: AtomicBool,
    /// Serializes generation checks with queue/EOF updates.
    protocol: Mutex<()>,
    /// Bumped on every (re)start while holding `protocol`.
    generation: AtomicU64,
    /// Safe playback failure for the UI; never contains decoder stderr/URL.
    error: Mutex<Option<String>>,
}

pub struct AudioPlayer {
    shared: Arc<Shared>,
    _stream: cpal::Stream,
    rate: u32,
    channels: u16,
    child: Mutex<Option<crate::detach::Proc>>,
    source: Option<String>,
    start: Duration,
    duration: Duration,
    loaded: bool,
    /// Tracks without a source (shouldn't happen with a real backend) are
    /// timed by a simulated clock instead of failing outright.
    sim: SimPlayer,
    simulated: bool,
    analyzer: Analyzer,
}

impl AudioPlayer {
    pub fn new() -> Result<Self> {
        let ffmpeg_ok = Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status();
        if !ffmpeg_ok.is_ok_and(|s| s.success()) {
            bail!("ffmpeg не найден в PATH (brew install ffmpeg)");
        }
        let device = cpal::default_host().default_output_device().context("нет устройства вывода звука")?;
        let configs = device.supported_output_configs().context("устройство вывода не отдаёт конфигурации")?;
        let mut configs: Vec<_> = configs.collect();
        configs.sort_by_key(|c| sample_rank(c.sample_format()));
        let shared = Arc::new(Shared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        let mut opened = None;
        for supported in configs {
            let config = supported.with_max_sample_rate().config();
            if let Ok(stream) = build_stream(&device, config, supported.sample_format(), Arc::clone(&shared))
                && stream.play().is_ok()
            {
                opened = Some((stream, config.sample_rate, config.channels));
                break;
            }
        }
        let (stream, rate, channels) = opened.context("не удалось открыть и запустить поддерживаемый аудиоформат")?;

        Ok(Self {
            shared,
            _stream: stream,
            rate,
            channels,
            child: Mutex::new(None),
            source: None,
            start: Duration::ZERO,
            duration: Duration::ZERO,
            loaded: false,
            sim: SimPlayer::default(),
            simulated: false,
            analyzer: Analyzer::default(),
        })
    }

    fn kill_decoder(&mut self) {
        let _protocol = self.shared.protocol.lock().unwrap();
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().unwrap().take() {
            child.kill();
        }
        self.shared.queue.lock().unwrap().clear();
        self.shared.eof.store(false, Ordering::SeqCst);
        *self.shared.error.lock().unwrap() = None;
    }

    /// (Re)start decoding the current source at `at`.
    fn restart(&mut self, at: Duration) {
        self.kill_decoder();
        let Some(source) = self.source.clone() else { return };
        let generation = self.shared.generation.load(Ordering::SeqCst);
        self.shared.eof.store(false, Ordering::SeqCst);
        *self.shared.error.lock().unwrap() = None;
        self.shared.played.store(0, Ordering::SeqCst);
        self.shared.tap.lock().unwrap().clear();
        self.start = at;
        match spawn_decoder(&source, at, self.rate, self.channels, Arc::clone(&self.shared), generation) {
            Ok(child) => *self.child.lock().unwrap() = Some(child),
            Err(_) => {
                *self.shared.error.lock().unwrap() = Some("не удалось запустить декодер аудио".into());
                self.shared.eof.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.kill_decoder();
    }
}

fn sample_rank(format: cpal::SampleFormat) -> u8 {
    match format {
        cpal::SampleFormat::F32 => 0, cpal::SampleFormat::F64 => 1,
        cpal::SampleFormat::I16 => 2, cpal::SampleFormat::U16 => 3,
        cpal::SampleFormat::I32 => 4, cpal::SampleFormat::U32 => 5,
        cpal::SampleFormat::I8 => 6, cpal::SampleFormat::U8 => 7,
        cpal::SampleFormat::I64 => 8, cpal::SampleFormat::U64 => 9,
        _ => 20,
    }
}

fn build_typed_stream<T>(device: &cpal::Device, config: cpal::StreamConfig, shared: Arc<Shared>) -> Result<cpal::Stream>
where T: cpal::SizedSample + cpal::FromSample<f32> {
    let channels = usize::from(config.channels);
    Ok(device.build_output_stream::<T, _, _>(
        config,
        move |out: &mut [T], _| fill_output(&shared, out, channels),
        |_err| {},
        None,
    )?)
}

fn build_stream(device: &cpal::Device, config: cpal::StreamConfig, format: cpal::SampleFormat, shared: Arc<Shared>) -> Result<cpal::Stream> {
    macro_rules! build { ($t:ty) => { build_typed_stream::<$t>(device, config, shared) }; }
    match format {
        cpal::SampleFormat::F32 => build!(f32), cpal::SampleFormat::F64 => build!(f64),
        cpal::SampleFormat::I16 => build!(i16), cpal::SampleFormat::U16 => build!(u16),
        cpal::SampleFormat::I32 => build!(i32), cpal::SampleFormat::U32 => build!(u32),
        cpal::SampleFormat::I8 => build!(i8), cpal::SampleFormat::U8 => build!(u8),
        cpal::SampleFormat::I64 => build!(i64), cpal::SampleFormat::U64 => build!(u64),
        _ => bail!("unsupported audio format"),
    }
}

/// Audio callback: pull from the queue, apply gain, tap a mono copy.
fn fill_output<T: cpal::SizedSample + cpal::FromSample<f32>>(shared: &Shared, out: &mut [T], ch: usize) {
    if shared.paused.load(Ordering::Relaxed) {
        out.fill(T::from_sample(0.0));
        return;
    }
    let gain = f32::from_bits(shared.gain.load(Ordering::Relaxed));
    let mut queue = shared.queue.lock().unwrap();
    let frames = (out.len() / ch).min(queue.len() / ch);
    let mut tap = shared.tap.lock().unwrap();
    for f in 0..frames {
        let mut mono = 0.0;
        for c in 0..ch {
            let s = queue.pop_front().unwrap_or(0.0);
            out[f * ch + c] = T::from_sample(s * gain);
            mono += s;
        }
        tap.push_back(mono / ch as f32);
    }
    out[frames * ch..].fill(T::from_sample(0.0));
    let excess = tap.len().saturating_sub(TAP_LEN);
    tap.drain(..excess);
    shared.played.fetch_add(frames as u64, Ordering::Relaxed);
}

/// Atomically checks the generation and publishes PCM to its queue.
fn publish_pcm(shared: &Shared, generation: u64, samples: impl IntoIterator<Item = f32>) -> bool {
    let _protocol = shared.protocol.lock().unwrap();
    if shared.generation.load(Ordering::SeqCst) != generation { return false; }
    shared.queue.lock().unwrap().extend(samples);
    true
}

/// Atomically marks EOF only if this decoder still owns the active generation.
fn publish_eof(shared: &Shared, generation: u64) -> bool {
    let _protocol = shared.protocol.lock().unwrap();
    if shared.generation.load(Ordering::SeqCst) != generation { return false; }
    shared.eof.store(true, Ordering::SeqCst);
    true
}

/// Runs `ffmpeg … -f f32le -` and feeds its output into `shared.queue` from a
/// background thread, with back-pressure so only a few seconds are buffered.
fn spawn_decoder(source: &str, at: Duration, rate: u32, channels: u16, shared: Arc<Shared>, generation: u64) -> Result<crate::detach::Proc> {
    let started = Instant::now();
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    if source.starts_with("http://") || source.starts_with("https://") {
        cmd.args(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "4"]);
    }
    if !at.is_zero() {
        cmd.args(["-ss", &format!("{:.3}", at.as_secs_f64())]);
    }
    cmd.args(["-i", source, "-vn", "-f", "f32le", "-ac", &channels.to_string(), "-ar", &rate.to_string(), "-"]);
    // Detached from the controlling terminal, but retained as an owned child
    // so the player can safely terminate and reap this decoder.
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let (child, stdout) = crate::detach::Proc::spawn(&mut cmd, true).context("запуск ffmpeg")?;
    let mut stdout = stdout.context("ffmpeg без stdout")?;
    let max_queued = rate as usize * usize::from(channels) * BUFFER_SECS;

    thread::spawn(move || {
        let mut buf = vec![0u8; 32 * 1024];
        let mut carry: Vec<u8> = Vec::with_capacity(4);
        let mut first_pcm = true;
        let current = || shared.generation.load(Ordering::SeqCst) == generation;
        loop {
            if !current() {
                return;
            }
            if shared.queue.lock().unwrap().len() >= max_queued {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            match stdout.read(&mut buf) {
                Ok(0) => {
                    publish_eof(&shared, generation);
                    return;
                }
                Err(_) => {
                    let _protocol = shared.protocol.lock().unwrap();
                    if current() {
                        *shared.error.lock().unwrap() = Some("ошибка чтения аудиодекодера".into());
                        shared.eof.store(true, Ordering::SeqCst);
                    }
                    return;
                }
                Ok(n) => {
                    carry.extend_from_slice(&buf[..n]);
                    let whole = carry.len() / 4 * 4;
                    let samples = carry[..whole].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b));
                    if !publish_pcm(&shared, generation, samples) { return; }
                    if whole > 0 && first_pcm {
                        first_pcm = false;
                        crate::timing::record("audio.first_pcm", started.elapsed());
                    }
                    carry.drain(..whole);
                }
            }
        }
    });
    Ok(child)
}

impl Player for AudioPlayer {
    fn play(&mut self, track: &Track, source: Option<&str>) {
        self.duration = track.duration();
        self.loaded = true;
        self.shared.paused.store(false, Ordering::SeqCst);
        match source {
            Some(src) => {
                self.simulated = false;
                self.sim.stop();
                self.source = Some(src.to_string());
                self.restart(Duration::ZERO);
            }
            None => {
                self.kill_decoder();
                self.source = None;
                self.simulated = true;
                self.sim.play(track, None);
            }
        }
    }

    fn toggle_pause(&mut self) {
        if self.simulated {
            self.sim.toggle_pause();
        } else if self.loaded {
            let p = self.shared.paused.load(Ordering::SeqCst);
            self.shared.paused.store(!p, Ordering::SeqCst);
        }
    }

    fn stop(&mut self) {
        self.kill_decoder();
        self.sim.stop();
        self.loaded = false;
        self.simulated = false;
        self.source = None;
        self.shared.tap.lock().unwrap().clear();
    }

    fn set_volume(&mut self, volume: u8) {
        // Perceptual curve: halfway on the slider sounds roughly half as loud.
        let gain = (f32::from(volume.min(100)) / 100.0).powf(1.7);
        self.shared.gain.store(gain.to_bits(), Ordering::Relaxed);
        self.sim.set_volume(volume);
    }

    fn is_simulated_output(&self) -> bool { false }

    fn state(&self) -> PlayerState {
        if self.simulated {
            return self.sim.state();
        }
        match (self.loaded, self.shared.paused.load(Ordering::SeqCst)) {
            (false, _) => PlayerState::Stopped,
            (true, true) => PlayerState::Paused,
            (true, false) => PlayerState::Playing,
        }
    }

    fn position(&self) -> Duration {
        if self.simulated {
            return self.sim.position();
        }
        let played = self.shared.played.load(Ordering::Relaxed) as f64 / f64::from(self.rate.max(1));
        let position = self.start + Duration::from_secs_f64(played);
        if self.duration.is_zero() { position } else { position.min(self.duration.max(self.start)) }
    }

    fn finished(&self) -> bool {
        if self.simulated {
            return self.sim.finished();
        }
        if !self.loaded || !self.shared.eof.load(Ordering::SeqCst) || !self.shared.queue.lock().unwrap().is_empty() {
            return false;
        }
        let mut child = self.child.lock().unwrap();
        let Some(proc) = child.as_mut() else { return false };
        match proc.try_wait() {
            Ok(Some(status)) if status.success() => true,
            Ok(Some(_)) | Err(_) => {
                *self.shared.error.lock().unwrap() = Some("декодер завершился с ошибкой; проверьте аудиофайл или поток".into());
                false
            }
            Ok(None) => false,
        }
    }

    fn playback_error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    fn seek(&mut self, to: Duration) {
        if self.simulated {
            self.sim.seek(to);
        } else if self.loaded {
            let target = if self.duration.is_zero() { to } else { to.min(self.duration.saturating_sub(Duration::from_secs(1))) };
            self.restart(target);
        }
    }

    fn analysis(&self, bands: usize) -> Option<Analysis> {
        if self.simulated || !self.loaded {
            return None;
        }
        let tap: Vec<f32> = self.shared.tap.lock().unwrap().iter().copied().collect();
        if tap.is_empty() {
            return None; // still buffering
        }
        Some(self.analyzer.analyze(&tap, self.rate, bands))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes a generated 440 Hz tone through the same ffmpeg pipeline the
    /// player uses (no audio device needed) and checks the analyser sees it.
    #[test]
    fn decoder_pipeline_feeds_queue_and_analysis_finds_the_tone() {
        if Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).status().is_err() {
            eprintln!("ffmpeg not installed; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("yamusiq-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let ok = Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
            .arg(&wav)
            .status()
            .unwrap();
        assert!(ok.success());

        let shared = Arc::new(Shared::default());
        let mut child = spawn_decoder(wav.to_str().unwrap(), Duration::from_millis(200), 48_000, 2, Arc::clone(&shared), 0).unwrap();
        // The decoder remains our owned child but runs in another session,
        // so it has no controlling terminal and the PID stays waitable.
        let ppid = {
            let out = Command::new("ps").args(["-o", "ppid=", "-p", &child.id().to_string()]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        if !ppid.is_empty() {
            assert_eq!(ppid, std::process::id().to_string(), "ffmpeg remains an owned child");
        }
        let ps = |field: &str, pid: u32| {
            let out = Command::new("ps").args(["-o", &format!("{field}="), "-p", &pid.to_string()]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let child_group = ps("pgid", child.id());
        if !child_group.is_empty() {
            assert_ne!(child_group, ps("pgid", std::process::id()), "ffmpeg is in another session");
            let (ours, theirs) = (ps("tty", std::process::id()), ps("tty", child.id()));
            // Only meaningful when the test itself runs on a terminal.
            if !matches!(ours.as_str(), "?" | "??" | "") {
                assert!(matches!(theirs.as_str(), "?" | "??"), "ffmpeg has no controlling terminal (ours: {ours}, theirs: {theirs})");
            }
        }
        for _ in 0..200 {
            if shared.eof.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.reap();
        assert!(shared.eof.load(Ordering::SeqCst), "decoder reaches end of input");
        let queued: Vec<f32> = shared.queue.lock().unwrap().iter().copied().collect();
        // 0.8 s of stereo at 48 kHz (seeked 0.2 s into a 1 s tone).
        let frames = queued.len() / 2;
        assert!((37_000..=40_000).contains(&frames), "got {frames} frames");

        let mono: Vec<f32> = queued.as_chunks::<2>().0.iter().map(|[l, r]| (l + r) / 2.0).collect();
        let a = Analyzer::default().analyze(&mono, 48_000, 48);
        let peak = a.bands.iter().enumerate().max_by(|x, y| x.1.total_cmp(y.1)).unwrap().0;
        assert!((20..=28).contains(&peak), "440 Hz should sit mid-low, got band {peak}");
        assert!(a.level > 0.3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stale_generation_cannot_publish_pcm_or_eof_after_restart() {
        let shared = Shared::default();
        let old = shared.generation.load(Ordering::SeqCst);
        {
            let _protocol = shared.protocol.lock().unwrap();
            shared.generation.fetch_add(1, Ordering::SeqCst);
            shared.queue.lock().unwrap().clear();
            shared.eof.store(false, Ordering::SeqCst);
        }
        assert!(!publish_pcm(&shared, old, [0.25, 0.5]));
        assert!(!publish_eof(&shared, old));
        assert!(shared.queue.lock().unwrap().is_empty());
        assert!(!shared.eof.load(Ordering::SeqCst));
        let current = shared.generation.load(Ordering::SeqCst);
        assert!(publish_pcm(&shared, current, [0.75]));
        assert!(publish_eof(&shared, current));
        assert_eq!(shared.queue.lock().unwrap().as_slices().0, [0.75]);
        assert!(shared.eof.load(Ordering::SeqCst));
    }

    #[test]
    fn output_conversion_handles_common_integer_and_float_formats() {
        let shared = Shared::default();
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.queue.lock().unwrap().extend([-1.0, 0.0, 1.0]);
        let mut i16_out = [0i16; 3];
        fill_output(&shared, &mut i16_out, 1);
        assert_eq!(i16_out, [i16::MIN, 0, i16::MAX]);

        shared.queue.lock().unwrap().extend([-1.0, 0.0, 1.0]);
        let mut u16_out = [0u16; 3];
        fill_output(&shared, &mut u16_out, 1);
        assert_eq!(u16_out, [0, u16::MAX / 2 + 1, u16::MAX]);

        shared.queue.lock().unwrap().extend([-0.25, 0.5]);
        let mut f64_out = [0.0f64; 2];
        fill_output(&shared, &mut f64_out, 1);
        assert_eq!(f64_out, [-0.25, 0.5]);
    }

    #[test]
    fn output_callback_applies_gain_taps_and_counts() {
        let shared = Shared::default();
        shared.gain.store(0.5f32.to_bits(), Ordering::Relaxed);
        shared.queue.lock().unwrap().extend([1.0, -1.0, 0.5, 0.5, 0.2, 0.2]);
        let mut out = [9.0f32; 8];
        fill_output(&shared, &mut out, 2);
        assert_eq!(out, [0.5, -0.5, 0.25, 0.25, 0.1, 0.1, 0.0, 0.0]);
        assert_eq!(shared.played.load(Ordering::Relaxed), 3);
        assert_eq!(shared.tap.lock().unwrap().iter().copied().collect::<Vec<_>>(), [0.0, 0.5, 0.2]);

        shared.paused.store(true, Ordering::Relaxed);
        shared.queue.lock().unwrap().extend([1.0, 1.0]);
        let mut out = [9.0f32; 2];
        fill_output(&shared, &mut out, 2);
        assert_eq!(out, [0.0, 0.0], "paused outputs silence and keeps the queue");
        assert_eq!(shared.queue.lock().unwrap().len(), 2);
    }
}
