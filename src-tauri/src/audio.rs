use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, Stream, StreamConfig,
};
use serde::Serialize;
use std::sync::{mpsc, Arc, Mutex};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const MAX_RECORDING_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 600; // 10 minutes
const METER_WINDOW_SAMPLES: usize = 512; // ~32 ms at 16 kHz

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

/// Linear resampler converting arbitrary sample-rate mono `f32` audio into 16 kHz `i16`.
#[derive(Debug, Clone)]
pub struct Resampler {
    ratio: f64,
    phase: f64,
    prev: f32,
    has_prev: bool,
}

impl Resampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let ratio = (src_rate.max(1) as f64) / (dst_rate.max(1) as f64);
        Self {
            ratio,
            phase: 0.0,
            prev: 0.0,
            has_prev: false,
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
        for &sample in input {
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

pub fn encode_flac(samples: &[i16]) -> Result<Vec<u8>, String> {
    use flacenc::{bitsink::ByteSink, component::BitRepr, error::Verify};

    if samples.is_empty() {
        return Err("Cannot encode empty audio as FLAC".into());
    }
    let wide: Vec<i32> = samples.iter().map(|&s| i32::from(s)).collect();
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, err)| format!("Invalid FLAC encoder config: {err:?}"))?;
    let source =
        flacenc::source::MemSource::from_samples(&wide, 1, 16, TARGET_SAMPLE_RATE as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|err| format!("FLAC encoding failed: {err:?}"))?;
    let mut sink = ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|err| format!("FLAC serialization failed: {err:?}"))?;
    Ok(sink.as_slice().to_vec())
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

struct CaptureState {
    samples: Vec<i16>,
    mono_scratch: Vec<f32>,
    pcm_scratch: Vec<i16>,
    resampler: Resampler,
    meter: LevelMeter,
    on_level: LevelCallback,
}

impl CaptureState {
    fn new(src_rate: u32, on_level: LevelCallback) -> Self {
        Self {
            samples: Vec::with_capacity((TARGET_SAMPLE_RATE as usize) * 8),
            mono_scratch: Vec::with_capacity(2048),
            pcm_scratch: Vec::with_capacity(1024),
            resampler: Resampler::new(src_rate, TARGET_SAMPLE_RATE),
            meter: LevelMeter::new(),
            on_level,
        }
    }

    fn ingest_mono(&mut self, channels: usize, frames: impl Iterator<Item = f32>) {
        if self.samples.len() >= MAX_RECORDING_SAMPLES {
            return;
        }
        self.mono_scratch.clear();
        if channels <= 1 {
            self.mono_scratch.extend(frames);
        } else {
            let mut sum = 0.0f32;
            let mut idx = 0usize;
            let inv = 1.0 / (channels as f32);
            for s in frames {
                sum += s;
                idx += 1;
                if idx == channels {
                    self.mono_scratch.push(sum * inv);
                    sum = 0.0;
                    idx = 0;
                }
            }
        }
        self.pcm_scratch.clear();
        self.resampler
            .push_mono(&self.mono_scratch, &mut self.pcm_scratch);
        let remaining = MAX_RECORDING_SAMPLES.saturating_sub(self.samples.len());
        let take = self.pcm_scratch.len().min(remaining);
        let slice = &self.pcm_scratch[..take];
        self.samples.extend_from_slice(slice);
        if let Some(level) = self.meter.push_samples(slice) {
            (self.on_level)(level);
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
) -> Result<(Stream, Arc<Mutex<CaptureState>>), String> {
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Could not read microphone format: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = config.channels as usize;
    let state = Arc::new(Mutex::new(CaptureState::new(config.sample_rate, on_level)));

    let err_cb = on_error.clone();
    let err_fn = move |err: cpal::Error| {
        (err_cb)(format!("Microphone stream error: {err}"));
    };

    let st = Arc::clone(&state);
    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                if let Ok(mut guard) = st.lock() {
                    guard.ingest_mono(channels, data.iter().copied());
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                if let Ok(mut guard) = st.lock() {
                    guard.ingest_mono(channels, data.iter().map(|&s| f32::from(s) / 32768.0));
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                if let Ok(mut guard) = st.lock() {
                    guard.ingest_mono(
                        channels,
                        data.iter().map(|&s| (f32::from(s) - 32768.0) / 32768.0),
                    );
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _| {
                if let Ok(mut guard) = st.lock() {
                    guard.ingest_mono(channels, data.iter().map(|&s| (s as f32) / 2_147_483_648.0));
                }
            },
            err_fn,
            None,
        ),
        other => return Err(format!("Unsupported microphone sample format: {other:?}")),
    }
    .map_err(|e| format!("Could not open microphone stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Could not start microphone capture: {e}"))?;
    Ok((stream, state))
}

fn audio_worker(rx: mpsc::Receiver<AudioCmd>) {
    let mut active: Option<(Stream, Arc<Mutex<CaptureState>>)> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AudioCmd::Start {
                mic,
                on_level,
                on_error,
                reply,
            } => {
                // Drop any stale stream before starting a fresh one.
                active.take();
                let res = select_input_device(&mic).and_then(|(device, warning)| {
                    let (stream, state) = build_capture_stream(&device, on_level, on_error)?;
                    active = Some((stream, state));
                    Ok(warning)
                });
                let _ = reply.send(res);
            }
            AudioCmd::Stop { reply } => {
                let res = match active.take() {
                    Some((stream, state)) => {
                        drop(stream);
                        let samples = state
                            .lock()
                            .map(|mut s| std::mem::take(&mut s.samples))
                            .unwrap_or_default();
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
                active.take();
            }
        }
    }
}

pub fn play_cue(kind: CueKind) {
    std::thread::spawn(move || {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            return;
        };
        let Ok(supported) = device.default_output_config() else {
            return;
        };
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let sr = config.sample_rate as f32;
        let channels = config.channels as usize;
        let (f0, f1, dur_ms, amp) = match kind {
            CueKind::Start => (520.0f32, 680.0f32, 50.0f32, 0.09f32),
            CueKind::Lock => (660.0f32, 880.0f32, 55.0f32, 0.08f32),
            CueKind::Stop => (600.0f32, 440.0f32, 55.0f32, 0.09f32),
            CueKind::Cancel => (320.0f32, 260.0f32, 60.0f32, 0.07f32),
        };
        let total_frames = ((sr * dur_ms) / 1000.0) as usize;
        let mut frame = 0usize;
        let mut phase = 0.0f32;
        let mut next_sample = move || {
            if frame >= total_frames {
                return 0.0f32;
            }
            let t = (frame as f32) / (total_frames.max(1) as f32);
            let freq = f0 + (f1 - f0) * t;
            let env = (std::f32::consts::PI * t).sin();
            let s = (phase * 2.0 * std::f32::consts::PI).sin() * env * amp;
            phase += freq / sr;
            frame += 1;
            s
        };
        let stream = match format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    for chunk in data.chunks_mut(channels.max(1)) {
                        let s = next_sample();
                        chunk.fill(s);
                    }
                },
                |_| {},
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    for chunk in data.chunks_mut(channels.max(1)) {
                        let s = f32_to_i16(next_sample());
                        chunk.fill(s);
                    }
                },
                |_| {},
                None,
            ),
            _ => return,
        };
        if let Ok(stream) = stream {
            if stream.play().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis((dur_ms as u64) + 35));
            }
        }
    });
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
    fn encodes_flac_smaller_than_wav_with_magic_header() {
        let samples: Vec<i16> = (0..16_000)
            .map(|i| ((i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 16_000.0).sin() * 10000.0) as i16)
            .collect();
        let wav = encode_wav(&samples);
        let flac = encode_flac(&samples).expect("FLAC encode should succeed");
        assert_eq!(&flac[0..4], b"fLaC");
        assert!(
            flac.len() < wav.len(),
            "FLAC ({}) should be smaller than WAV ({})",
            flac.len(),
            wav.len()
        );
    }
}
