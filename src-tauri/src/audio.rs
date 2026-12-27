use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, Stream, StreamConfig,
};
use serde::Serialize;
use std::{
    borrow::Cow,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    thread::JoinHandle,
    time::Duration,
};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const MAX_RECORDING_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 600; // 10 minutes
pub const STOP_POST_ROLL: Duration = Duration::from_millis(150);
pub const SHORT_CLIP_THRESHOLD_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 3 / 2; // 1.5 s
const SHORT_CLIP_MIN_PAD_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 3 / 10; // 300 ms per side
const SHORT_CLIP_MIN_TOTAL_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 6 / 5; // 1.2 s total
const SHORT_CLIP_EDGE_FADE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 100; // 10 ms edge ramp
const METER_WINDOW_SAMPLES: usize = 512; // ~32 ms at 16 kHz
const CAPTURE_RING_SLOTS: usize = 64;
const CAPTURE_POOL_PREALLOC: usize = 16;
const CAPTURE_CHUNK_CAP: usize = 2048;
const CUE_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MicDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct CapturedAudio {
    pub samples: Vec<i16>,
    pub duration_secs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueKind {
    Start,
    Lock,
    Stop,
    Cancel,
}

impl CueKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "start" => Some(Self::Start),
            "lock" => Some(Self::Lock),
            "stop" => Some(Self::Stop),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// 2nd-order Butterworth low-pass biquad filter (Transposed Direct Form II).
#[derive(Debug, Clone, Copy)]
struct BiquadLowPass {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadLowPass {
    fn new(sample_rate: f64, cutoff_hz: f64) -> Self {
        let clamped_cutoff = cutoff_hz.clamp(100.0, sample_rate * 0.49);
        let omega = 2.0 * std::f64::consts::PI * clamped_cutoff / sample_rate;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 - cos_w) * 0.5) / a0;
        let b1 = (1.0 - cos_w) / a0;
        let b2 = b0;
        let a1 = (-2.0 * cos_w) / a0;
        let a2 = (1.0 - alpha) / a0;
        Self {
            b0: b0 as f32,
            b1: b1 as f32,
            b2: b2 as f32,
            a1: a1 as f32,
            a2: a2 as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Anti-aliased linear resampler converting arbitrary sample-rate mono `f32` audio into 16 kHz `i16`.
#[derive(Debug, Clone)]
pub struct Resampler {
    ratio: f64,
    phase: f64,
    prev: f32,
    has_prev: bool,
    anti_alias: Option<[BiquadLowPass; 2]>,
}

impl Resampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let src = src_rate.max(1) as f64;
        let dst = dst_rate.max(1) as f64;
        let ratio = src / dst;
        // Apply a 4th-order (two cascaded biquads) Butterworth low-pass at 0.42 * dst_rate
        // before decimation to suppress above-Nyquist aliasing into the speech band.
        let anti_alias = if ratio > 1.001 {
            let stage = BiquadLowPass::new(src, dst * 0.42);
            Some([stage, stage])
        } else {
            None
        };
        Self {
            ratio,
            phase: 0.0,
            prev: 0.0,
            has_prev: false,
            anti_alias,
        }
    }

    pub fn push_mono(&mut self, input: &[f32], out: &mut Vec<i16>) {
        if input.is_empty() {
            return;
        }
        if (self.ratio - 1.0).abs() < 1e-6 {
            for &s in input {
                out.push(f32_to_i16(s));
            }
            return;
        }
        for &raw_sample in input {
            let sample = match self.anti_alias.as_mut() {
                Some([s1, s2]) => s2.process(s1.process(raw_sample)),
                None => raw_sample,
            };
            if !self.has_prev {
                self.prev = sample;
                self.has_prev = true;
                self.phase = 0.0;
                out.push(f32_to_i16(sample));
                self.phase += self.ratio;
                continue;
            }
            while self.phase <= 1.0 {
                let interpolated = self.prev + (sample - self.prev) * (self.phase as f32);
                out.push(f32_to_i16(interpolated));
                self.phase += self.ratio;
            }
            self.phase -= 1.0;
            self.prev = sample;
        }
    }
}

fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * 32767.0).round() as i16
}

/// Returns true if any ~32 ms window in the 16 kHz clip exceeds a quiet background-noise floor.
pub fn has_speech_energy(samples: &[i16]) -> bool {
    const WINDOW: usize = METER_WINDOW_SAMPLES;
    // -48 dBFS RMS threshold (~0.004 linear): filters dead silence that causes
    // Whisper hallucinations while still picking up quiet microphones.
    const MIN_RMS_SQ: f64 = 0.000016;
    if samples.is_empty() {
        return false;
    }
    for chunk in samples.chunks(WINDOW) {
        let sum_sq: f64 = chunk
            .iter()
            .map(|&s| {
                let n = f64::from(s) / 32768.0;
                n * n
            })
            .sum();
        if sum_sq / (chunk.len() as f64) >= MIN_RMS_SQ {
            return true;
        }
    }
    false
}

/// Computes an RMS dBFS meter level (0..=255) with asymmetric attack/release smoothing.
#[derive(Debug, Clone)]
pub struct LevelMeter {
    energy_sum: f64,
    count: usize,
    envelope: f64,
}

impl Default for LevelMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl LevelMeter {
    pub fn new() -> Self {
        Self {
            energy_sum: 0.0,
            count: 0,
            envelope: 0.0,
        }
    }

    pub fn push_samples(&mut self, samples: &[i16]) -> Option<u8> {
        let mut emitted = None;
        for &s in samples {
            let norm = f64::from(s) / 32768.0;
            self.energy_sum += norm * norm;
            self.count += 1;
            if self.count >= METER_WINDOW_SAMPLES {
                let rms_sq = (self.energy_sum / (self.count as f64)).max(1e-12);
                let db = 10.0 * rms_sq.log10();
                let target = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
                let coeff = if target > self.envelope { 0.78 } else { 0.28 };
                self.envelope += (target - self.envelope) * coeff;
                emitted = Some((self.envelope * 255.0).round().clamp(0.0, 255.0) as u8);
                self.energy_sum = 0.0;
                self.count = 0;
            }
        }
        emitted
    }
}

/// Pads short 16 kHz clips (< 1.5 s) with clean leading and trailing silence
/// and a brief edge fade so Whisper gets clean speech onset/offset boundaries.
pub fn pad_short_clip(samples: &[i16]) -> Cow<'_, [i16]> {
    if samples.is_empty() || samples.len() >= SHORT_CLIP_THRESHOLD_SAMPLES {
        return Cow::Borrowed(samples);
    }

    let needed_total_pad = SHORT_CLIP_MIN_TOTAL_SAMPLES.saturating_sub(samples.len());
    let pad_each = SHORT_CLIP_MIN_PAD_SAMPLES.max(needed_total_pad.div_ceil(2));
    let mut out = vec![0i16; pad_each + samples.len() + pad_each];
    let body = &mut out[pad_each..pad_each + samples.len()];
    body.copy_from_slice(samples);

    let fade_len = SHORT_CLIP_EDGE_FADE_SAMPLES.min(body.len() / 2);
    if fade_len > 0 {
        let denom = fade_len as f32;
        for i in 0..fade_len {
            let gain = (i as f32) / denom;
            body[i] = (f32::from(body[i]) * gain).round() as i16;
            let tail_idx = body.len() - 1 - i;
            body[tail_idx] = (f32::from(body[tail_idx]) * gain).round() as i16;
        }
    }

    Cow::Owned(out)
}

pub fn encode_wav(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

pub fn list_devices() -> Result<Vec<MicDevice>, String> {
    let host = cpal::default_host();
    let devices = host
        .input_devices()
        .map_err(|e| format!("Could not enumerate microphones: {e}"))?;
    let mut result = Vec::new();
    for device in devices {
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "Unknown microphone".to_owned());
        let id = device
            .id()
            .map(|id| id.to_string())
            .unwrap_or_else(|_| name.clone());
        result.push(MicDevice { id, name });
    }
    Ok(result)
}

type LevelCallback = Arc<dyn Fn(u8) + Send + Sync>;

struct ActiveCapture {
    stream: Stream,
    cancelled: Arc<AtomicBool>,
    processor: JoinHandle<Vec<i16>>,
}

impl ActiveCapture {
    fn stop(self) -> Vec<i16> {
        drop(self.stream);
        self.processor.join().unwrap_or_default()
    }

    fn cancel(self) {
        self.cancelled.store(true, Ordering::Relaxed);
        drop(self.stream);
        let _ = self.processor.join();
    }
}

fn downmix_into(channels: usize, frames: impl Iterator<Item = f32>, dst: &mut Vec<f32>) {
    dst.clear();
    if channels <= 1 {
        dst.extend(frames);
    } else {
        let mut sum = 0.0f32;
        let mut idx = 0usize;
        let inv = 1.0 / (channels as f32);
        for s in frames {
            sum += s;
            idx += 1;
            if idx == channels {
                dst.push(sum * inv);
                sum = 0.0;
                idx = 0;
            }
        }
    }
}

enum AudioCmd {
    Start {
        mic: String,
        on_level: LevelCallback,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
        reply: mpsc::Sender<Result<Option<String>, String>>,
    },
    Stop {
        reply: mpsc::Sender<Result<CapturedAudio, String>>,
    },
    Cancel,
}

#[derive(Clone)]
pub struct AudioController {
    tx: mpsc::Sender<AudioCmd>,
}

impl Default for AudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioController {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<AudioCmd>();
        std::thread::Builder::new()
            .name("zflow-audio".into())
            .spawn(move || audio_worker(rx))
            .expect("failed to spawn audio worker thread");
        Self { tx }
    }

    pub fn start_capture(
        &self,
        mic: String,
        on_level: LevelCallback,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<Option<String>, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(AudioCmd::Start {
                mic,
                on_level,
                on_error,
                reply: reply_tx,
            })
            .map_err(|_| "Audio worker stopped".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "Audio worker did not respond".to_owned())?
    }

    pub fn stop_capture(&self) -> Result<CapturedAudio, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(AudioCmd::Stop { reply: reply_tx })
            .map_err(|_| "Audio worker stopped".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "Audio worker did not respond".to_owned())?
    }

    pub fn cancel_capture(&self) {
        let _ = self.tx.send(AudioCmd::Cancel);
    }
}

fn select_input_device(mic: &str) -> Result<(cpal::Device, Option<String>), String> {
    let host = cpal::default_host();
    let trimmed = mic.trim();
    if !trimmed.is_empty() && trimmed != "default" {
        if let Ok(devices) = host.input_devices() {
            let collected: Vec<_> = devices.collect();
            if let Some(dev) = collected
                .iter()
                .find(|d| d.id().map(|id| id.to_string()).ok().as_deref() == Some(trimmed))
            {
                return Ok((dev.clone(), None));
            }
            if let Some(dev) = collected.iter().find(|d| {
                d.description()
                    .map(|desc| desc.name() == trimmed)
                    .unwrap_or(false)
            }) {
                return Ok((dev.clone(), None));
            }
        }
        let fallback = host
            .default_input_device()
            .ok_or_else(|| "No microphone is available".to_owned())?;
        return Ok((
            fallback,
            Some("selected microphone not found, using default".to_owned()),
        ));
    }
    let dev = host
        .default_input_device()
        .ok_or_else(|| "No microphone is available".to_owned())?;
    Ok((dev, None))
}

fn build_capture_stream(
    device: &cpal::Device,
    on_level: LevelCallback,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<ActiveCapture, String> {
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Could not read microphone format: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = config.channels as usize;
    let src_rate = config.sample_rate;

    // Decouple real-time WASAPI callbacks from resampling, Vec<i16> growth, and IPC metering.
    let (pcm_tx, pcm_rx) = mpsc::sync_channel::<Vec<f32>>(CAPTURE_RING_SLOTS);
    let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<f32>>(CAPTURE_RING_SLOTS);
    for _ in 0..CAPTURE_POOL_PREALLOC {
        let _ = pool_tx.try_send(Vec::with_capacity(CAPTURE_CHUNK_CAP));
    }
    let cancelled = Arc::new(AtomicBool::new(false));

    let err_cb = on_error;
    let err_fn = move |err: cpal::Error| {
        (err_cb)(format!("Microphone stream error: {err}"));
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                let mut buf = pool_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(CAPTURE_CHUNK_CAP));
                downmix_into(channels, data.iter().copied(), &mut buf);
                let _ = pcm_tx.try_send(buf);
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                let mut buf = pool_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(CAPTURE_CHUNK_CAP));
                downmix_into(channels, data.iter().map(|&s| f32::from(s) / 32768.0), &mut buf);
                let _ = pcm_tx.try_send(buf);
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                let mut buf = pool_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(CAPTURE_CHUNK_CAP));
                downmix_into(
                    channels,
                    data.iter().map(|&s| (f32::from(s) - 32768.0) / 32768.0),
                    &mut buf,
                );
                let _ = pcm_tx.try_send(buf);
            },
            err_fn,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _| {
                let mut buf = pool_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(CAPTURE_CHUNK_CAP));
                downmix_into(
                    channels,
                    data.iter().map(|&s| (s as f32) / 2_147_483_648.0),
                    &mut buf,
                );
                let _ = pcm_tx.try_send(buf);
            },
            err_fn,
            None,
        ),
        other => return Err(format!("Unsupported microphone sample format: {other:?}")),
    }
    .map_err(|e| format!("Could not open microphone stream: {e}"))?;

    let proc_cancelled = Arc::clone(&cancelled);
    let processor = std::thread::Builder::new()
        .name("zflow-capture-dsp".into())
        .spawn(move || {
            let mut samples = Vec::with_capacity((TARGET_SAMPLE_RATE as usize) * 8);
            let mut pcm_scratch = Vec::with_capacity(1024);
            let mut resampler = Resampler::new(src_rate, TARGET_SAMPLE_RATE);
            let mut meter = LevelMeter::new();

            while let Ok(buf) = pcm_rx.recv() {
                if proc_cancelled.load(Ordering::Relaxed) {
                    break;
                }
                if samples.len() < MAX_RECORDING_SAMPLES {
                    pcm_scratch.clear();
                    resampler.push_mono(&buf, &mut pcm_scratch);
                    let remaining = MAX_RECORDING_SAMPLES.saturating_sub(samples.len());
                    let take = pcm_scratch.len().min(remaining);
                    let slice = &pcm_scratch[..take];
                    samples.extend_from_slice(slice);
                    if let Some(level) = meter.push_samples(slice) {
                        (on_level)(level);
                    }
                }
                let _ = pool_tx.try_send(buf);
            }
            samples
        })
        .map_err(|e| format!("Could not spawn capture processor: {e}"))?;

    if let Err(err) = stream.play() {
        cancelled.store(true, Ordering::Relaxed);
        drop(stream);
        let _ = processor.join();
        return Err(format!("Could not start microphone capture: {err}"));
    }

    Ok(ActiveCapture {
        stream,
        cancelled,
        processor,
    })
}

fn audio_worker(rx: mpsc::Receiver<AudioCmd>) {
    let mut active: Option<ActiveCapture> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AudioCmd::Start {
                mic,
                on_level,
                on_error,
                reply,
            } => {
                if let Some(stale) = active.take() {
                    stale.cancel();
                }
                let res = select_input_device(&mic).and_then(|(device, warning)| {
                    let capture = build_capture_stream(&device, on_level, on_error)?;
                    active = Some(capture);
                    Ok(warning)
                });
                let _ = reply.send(res);
            }
            AudioCmd::Stop { reply } => {
                let res = match active.take() {
                    Some(capture) => {
                        std::thread::sleep(STOP_POST_ROLL);
                        let samples = capture.stop();
                        let duration_secs = (samples.len() as f64) / (TARGET_SAMPLE_RATE as f64);
                        Ok(CapturedAudio {
                            samples,
                            duration_secs,
                        })
                    }
                    None => Err("No active recording to stop".into()),
                };
                let _ = reply.send(res);
            }
            AudioCmd::Cancel => {
                if let Some(capture) = active.take() {
                    capture.cancel();
                }
            }
        }
    }
    if let Some(capture) = active.take() {
        capture.cancel();
    }
}

struct CueTone {
    f0: f32,
    f1: f32,
    amp: f32,
    total_frames: usize,
    frame: usize,
    phase: f32,
}

impl CueTone {
    fn from_kind(kind: CueKind, sample_rate: f32) -> Self {
        let (f0, f1, dur_ms, amp) = match kind {
            CueKind::Start => (520.0f32, 680.0f32, 50.0f32, 0.09f32),
            CueKind::Lock => (660.0f32, 880.0f32, 55.0f32, 0.08f32),
            CueKind::Stop => (600.0f32, 440.0f32, 55.0f32, 0.09f32),
            CueKind::Cancel => (320.0f32, 260.0f32, 60.0f32, 0.07f32),
        };
        let total_frames = ((sample_rate * dur_ms) / 1000.0) as usize;
        Self {
            f0,
            f1,
            amp,
            total_frames: total_frames.max(1),
            frame: 0,
            phase: 0.0,
        }
    }

    #[inline]
    fn next_sample(&mut self, sample_rate: f32) -> Option<f32> {
        if self.frame >= self.total_frames {
            return None;
        }
        let t = (self.frame as f32) / (self.total_frames as f32);
        let freq = self.f0 + (self.f1 - self.f0) * t;
        let env = (std::f32::consts::PI * t).sin();
        let s = (self.phase * 2.0 * std::f32::consts::PI).sin() * env * self.amp;
        self.phase += freq / sample_rate;
        self.frame += 1;
        Some(s)
    }
}

struct WarmCueStream {
    _stream: Stream,
    tone_tx: mpsc::Sender<CueKind>,
    broken: Arc<AtomicBool>,
}

fn open_cue_stream() -> Option<WarmCueStream> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sr = config.sample_rate as f32;
    let channels = (config.channels as usize).max(1);

    let (tone_tx, tone_rx) = mpsc::channel::<CueKind>();
    let broken = Arc::new(AtomicBool::new(false));
    let err_flag = Arc::clone(&broken);
    let err_fn = move |_| {
        err_flag.store(true, Ordering::Relaxed);
    };

    let mut active_tone: Option<CueTone> = None;
    let mut next_frame = move || -> f32 {
        while let Ok(kind) = tone_rx.try_recv() {
            active_tone = Some(CueTone::from_kind(kind, sr));
        }
        if let Some(tone) = active_tone.as_mut() {
            if let Some(sample) = tone.next_sample(sr) {
                return sample;
            }
            active_tone = None;
        }
        0.0
    };

    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                for chunk in data.chunks_mut(channels) {
                    chunk.fill(next_frame());
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |data: &mut [i16], _| {
                for chunk in data.chunks_mut(channels) {
                    chunk.fill(f32_to_i16(next_frame()));
                }
            },
            err_fn,
            None,
        ),
        _ => return None,
    }
    .ok()?;

    stream.play().ok()?;
    Some(WarmCueStream {
        _stream: stream,
        tone_tx,
        broken,
    })
}

fn cue_worker(rx: mpsc::Receiver<CueKind>) {
    let mut warm: Option<WarmCueStream> = None;
    loop {
        let next = if warm.is_some() {
            match rx.recv_timeout(CUE_IDLE_TIMEOUT) {
                Ok(kind) => Some(kind),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    warm = None;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(kind) => Some(kind),
                Err(_) => break,
            }
        };

        let Some(kind) = next else {
            continue;
        };

        let needs_reopen = match warm.as_ref() {
            Some(w) => w.broken.load(Ordering::Relaxed),
            None => true,
        };
        if needs_reopen {
            warm = open_cue_stream();
        }
        if let Some(w) = warm.as_ref() {
            if w.tone_tx.send(kind).is_err() {
                warm = open_cue_stream();
                if let Some(w2) = warm.as_ref() {
                    let _ = w2.tone_tx.send(kind);
                }
            }
        }
    }
}

static CUE_TX: OnceLock<mpsc::Sender<CueKind>> = OnceLock::new();

pub fn play_cue(kind: CueKind) {
    let tx = CUE_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("zflow-cue".into())
            .spawn(move || cue_worker(rx));
        tx
    });
    let _ = tx.send(kind);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48khz_and_441khz_to_16khz() {
        let mut r48 = Resampler::new(48_000, 16_000);
        let input48: Vec<f32> = (0..4800)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        let mut out48 = Vec::new();
        r48.push_mono(&input48, &mut out48);
        assert!((out48.len() as i32 - 1600).abs() <= 2);

        let mut r44 = Resampler::new(44_100, 16_000);
        let input44: Vec<f32> = (0..4410)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        let mut out44 = Vec::new();
        r44.push_mono(&input44, &mut out44);
        assert!((out44.len() as i32 - 1600).abs() <= 2);
    }

    #[test]
    fn resampler_attenuates_high_frequency_aliasing_while_preserving_speech_band() {
        let mut r_speech = Resampler::new(48_000, 16_000);
        let speech_1khz: Vec<f32> = (0..9600)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48_000.0).sin() * 0.8)
            .collect();
        let mut out_speech = Vec::new();
        r_speech.push_mono(&speech_1khz, &mut out_speech);

        let mut r_alias = Resampler::new(48_000, 16_000);
        // 15 kHz tone at 48 kHz would alias to 1 kHz at 16 kHz without anti-aliasing LPF.
        let high_15khz: Vec<f32> = (0..9600)
            .map(|i| (2.0 * std::f32::consts::PI * 15_000.0 * (i as f32) / 48_000.0).sin() * 0.8)
            .collect();
        let mut out_alias = Vec::new();
        r_alias.push_mono(&high_15khz, &mut out_alias);

        // Measure steady-state RMS (skip initial filter transient).
        let rms = |buf: &[i16]| -> f64 {
            let tail = &buf[buf.len() / 4..];
            let sum_sq: f64 = tail.iter().map(|&s| (f64::from(s) / 32768.0).powi(2)).sum();
            (sum_sq / (tail.len() as f64)).sqrt()
        };
        let speech_rms = rms(&out_speech);
        let alias_rms = rms(&out_alias);
        assert!(speech_rms > 0.5, "1 kHz speech tone lost amplitude: {speech_rms}");
        assert!(
            alias_rms < speech_rms * 0.1,
            "15 kHz alias not sufficiently attenuated: alias={alias_rms}, speech={speech_rms}"
        );
    }

    #[test]
    fn level_meter_silence_full_scale_and_asymmetric_envelope() {
        let mut meter = LevelMeter::new();
        let silence = vec![0i16; METER_WINDOW_SAMPLES];
        assert_eq!(meter.push_samples(&silence), Some(0));

        let full = vec![i16::MAX; METER_WINDOW_SAMPLES];
        let attack = meter.push_samples(&full).unwrap();
        assert!(attack >= 190, "expected fast attack near 199, got {attack}");

        let release = meter.push_samples(&silence).unwrap();
        assert!(
            release > 50 && release < attack,
            "expected slower release than attack ({attack}), got {release}"
        );
    }

    #[test]
    fn encodes_valid_wav_header_and_size() {
        let samples: Vec<i16> = (0..1600)
            .map(|i| ((i as f32 * 0.1).sin() * 12000.0) as i16)
            .collect();
        let wav = encode_wav(&samples);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().unwrap()),
            TARGET_SAMPLE_RATE
        );
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            (samples.len() * 2) as u32
        );
    }

    #[test]
    fn pads_short_clips_with_clean_silence_and_edge_fades() {
        // Very short clip (0.45 s = 7200 samples) expands to at least 1.2 s with symmetric silence.
        let short = vec![10_000i16; 7_200];
        let padded = pad_short_clip(&short);
        assert!(matches!(padded, Cow::Owned(_)));
        assert_eq!(padded.len(), SHORT_CLIP_MIN_TOTAL_SAMPLES);
        let pad_each = (padded.len() - short.len()) / 2;
        assert!(pad_each >= SHORT_CLIP_MIN_PAD_SAMPLES);
        assert!(padded[..pad_each].iter().all(|&s| s == 0));
        assert!(padded[pad_each + short.len()..].iter().all(|&s| s == 0));
        // Edges taper smoothly from 0 while the interior remains untouched.
        assert_eq!(padded[pad_each], 0);
        assert_eq!(padded[pad_each + short.len() - 1], 0);
        assert_eq!(padded[pad_each + SHORT_CLIP_EDGE_FADE_SAMPLES], 10_000);
        assert_eq!(
            padded[pad_each + short.len() - 1 - SHORT_CLIP_EDGE_FADE_SAMPLES],
            10_000
        );

        // Medium short clip (1.0 s = 16000 samples) gets 300 ms silence on each side.
        let one_sec = vec![8_000i16; 16_000];
        let padded_one = pad_short_clip(&one_sec);
        assert_eq!(padded_one.len(), 16_000 + SHORT_CLIP_MIN_PAD_SAMPLES * 2);

        // Clips at or above 1.5 s and empty slices pass through without copying.
        let long = vec![4_000i16; SHORT_CLIP_THRESHOLD_SAMPLES];
        assert!(matches!(pad_short_clip(&long), Cow::Borrowed(_)));
        assert!(matches!(pad_short_clip(&[]), Cow::Borrowed(_)));
    }
}
