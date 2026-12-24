use crate::audio::aec::{start_loopback_reference_stream, LoopbackRefBuffer, NlmsEchoCanceller};
use crate::audio::denoise::{AudioDenoiser, RNNOISE_SAMPLE_RATE};
use crate::audio::silero_vad::SileroVadDetector;
use crate::audio::vad::{VadEvent, VadSegmenter};
use crate::audio::AudioEvent;
use crate::config::{NoiseCancelConfig, VadConfig};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// 聞き取りを止めてからマイクを実際に閉じるまでの時間。
const MIC_IDLE_CLOSE: Duration = Duration::from_secs(45);

/// Bluetooth の通話用（ハンズフリー）マイクらしい名前か。Windows は
/// 「ヘッドセット (XXX Hands-Free AG Audio)」のような名前を付ける。
pub fn looks_like_bluetooth_handsfree(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("hands-free")
        || l.contains("handsfree")
        || l.contains("ハンズフリー")
        || l.contains("ag audio")
        || l.contains("bluetooth")
}

/// Lists available audio input device names on the default host (WASAPI on Windows).
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    match host.input_devices() {
        Ok(devices) => devices.filter_map(|d| d.name().ok()).collect(),
        Err(_) => Vec::new(),
    }
}

/// Smart multi-channel -> mono downmixer specifically designed for 2-channel USB audio interfaces
/// (like Steinberg UR22mkII / Scarlett 2i2) where a mono mic is plugged into Input 1 (Left)
/// and Input 2 (Right) is empty: automatically locks onto the active mic channel at 100% full gain
/// instead of halving the voice amplitude (-6 dB) and mixing in empty-channel noise!
pub struct SmartDownmixer {
    ch_energy: [f32; 2],
}

impl SmartDownmixer {
    pub fn new() -> Self {
        Self {
            ch_energy: [0.0, 0.0],
        }
    }

    pub fn process(&mut self, samples: &[f32], channels: usize) -> Vec<f32> {
        if channels <= 1 {
            return samples.to_vec();
        }
        if channels == 2 {
            let frames = samples.len() / 2;
            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;
            for chunk in samples.chunks_exact(2) {
                sum_l += chunk[0] * chunk[0];
                sum_r += chunk[1] * chunk[1];
            }
            let rms_l = (sum_l / frames.max(1) as f32).sqrt();
            let rms_r = (sum_r / frames.max(1) as f32).sqrt();
            // Smooth rolling channel activity estimate
            self.ch_energy[0] = self.ch_energy[0] * 0.92 + rms_l * 0.08;
            self.ch_energy[1] = self.ch_energy[1] * 0.92 + rms_r * 0.08;

            let mut out = Vec::with_capacity(frames);
            if self.ch_energy[0] > self.ch_energy[1] * 2.2 && self.ch_energy[0] > 0.0005 {
                for chunk in samples.chunks_exact(2) {
                    out.push(chunk[0]);
                }
            } else if self.ch_energy[1] > self.ch_energy[0] * 2.2 && self.ch_energy[1] > 0.0005 {
                for chunk in samples.chunks_exact(2) {
                    out.push(chunk[1]);
                }
            } else {
                for chunk in samples.chunks_exact(2) {
                    out.push((chunk[0] + chunk[1]) * 0.5);
                }
            }
            return out;
        }
        downmix_to_mono(samples, channels)
    }
}

/// Converts interleaved multi-channel PCM into mono `f32`.
pub fn downmix_to_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }
    let frames = samples.len() / channels;
    let mut out = Vec::with_capacity(frames);
    let inv = 1.0 / channels as f32;
    for chunk in samples.chunks_exact(channels) {
        let sum: f32 = chunk.iter().copied().sum();
        out.push(sum * inv);
    }
    out
}

/// Anti-aliasing 3x decimator from 48 kHz -> 16 kHz (31-tap Blackman-windowed sinc LPF, fc = 7.45 kHz @ 48 kHz)
/// with flat passband through 6.5 kHz so Japanese high-frequency sibilants ('さ', 'し', 'す', 'せ', 'そ')
/// stay crystal-clear without aliasing!
pub struct Decimator48To16 {
    history: [f32; 31],
    phase: usize,
}

// Symmetric 31-tap Blackman-windowed low-pass FIR (fc = 7.45 kHz @ 48 kHz, exact unity gain sum = 1.000000)
const LPF_TAPS: [f32; 31] = [
    0.0, 0.000081, 0.000046, -0.000811, -0.002151, -0.001330, 0.004286, 0.011503, 0.009262,
    -0.011324, -0.039575, -0.040879, 0.019312, 0.137534, 0.258823, 0.310446, 0.258823, 0.137534,
    0.019312, -0.040879, -0.039575, -0.011324, 0.009262, 0.011503, 0.004286, -0.001330, -0.002151,
    -0.000811, 0.000046, 0.000081, 0.0,
];

impl Decimator48To16 {
    pub fn new() -> Self {
        Self {
            history: [0.0; 31],
            phase: 0,
        }
    }

    pub fn process(&mut self, input_48k: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input_48k.len() / 3 + 1);
        for &s in input_48k {
            // Shift delay line
            self.history.copy_within(1..31, 0);
            self.history[30] = s;
            self.phase += 1;
            if self.phase >= 3 {
                self.phase = 0;
                let mut acc = 0.0f32;
                for (h, &t) in self.history.iter().zip(LPF_TAPS.iter()) {
                    acc += h * t;
                }
                out.push(acc);
            }
        }
        out
    }
}

/// Stateful 4-point Catmull-Rom cubic resampler from `in_rate` Hz mono `f32` to `out_rate` Hz mono `f32`.
/// Eliminates linear-interpolation high-frequency smearing on 44.1 kHz -> 48 kHz interfaces (e.g. Steinberg UR22mkII)
/// so Japanese plosives ('て', 'き', 'か') stay crisp and never turn into fricatives ('ちぇ', 'し')!
pub struct LinearResampler {
    in_rate: f64,
    out_rate: f64,
    pos: f64,
    hist: [f32; 3],
    has_hist: bool,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(1) as f64,
            out_rate: out_rate.max(1) as f64,
            pos: 0.0,
            hist: [0.0; 3],
            has_hist: false,
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if (self.in_rate - self.out_rate).abs() < 1.0 {
            let n = input.len();
            self.hist[2] = input[n - 1];
            self.hist[1] = if n >= 2 { input[n - 2] } else { input[n - 1] };
            self.hist[0] = if n >= 3 { input[n - 3] } else { self.hist[1] };
            self.has_hist = true;
            return input.to_vec();
        }

        let step = self.in_rate / self.out_rate;
        let est_len = ((input.len() as f64) / step).ceil() as usize + 2;
        let mut out = Vec::with_capacity(est_len);

        let sample_at = |idx: isize, hist: &[f32; 3], has_hist: bool, input: &[f32]| -> f32 {
            if idx < 0 {
                if !has_hist {
                    input[0]
                } else {
                    match idx {
                        -1 => hist[2],
                        -2 => hist[1],
                        _ => hist[0],
                    }
                }
            } else if (idx as usize) < input.len() {
                input[idx as usize]
            } else {
                input[input.len() - 1]
            }
        };

        while self.pos < input.len() as f64 {
            let idx = self.pos.floor() as isize;
            let t = (self.pos - idx as f64) as f32;

            let y0 = sample_at(idx - 1, &self.hist, self.has_hist, input);
            let y1 = sample_at(idx, &self.hist, self.has_hist, input);
            let y2 = sample_at(idx + 1, &self.hist, self.has_hist, input);
            let y3 = sample_at(idx + 2, &self.hist, self.has_hist, input);

            // Catmull-Rom cubic spline (C1 continuous, crisp transient preservation!)
            let t2 = t * t;
            let t3 = t2 * t;
            let val = 0.5
                * ((2.0 * y1)
                    + (-y0 + y2) * t
                    + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
                    + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3);
            out.push(val.clamp(-1.0, 1.0));
            self.pos += step;
        }

        self.pos -= input.len() as f64;
        let n = input.len();
        if n >= 3 {
            self.hist = [input[n - 3], input[n - 2], input[n - 1]];
        } else if n == 2 {
            self.hist = [self.hist[2], input[0], input[1]];
        } else {
            self.hist = [self.hist[1], self.hist[2], input[0]];
        }
        self.has_hist = true;
        out
    }
}

enum ControlMsg {
    SetListening(bool),
    SetDevice(Option<String>),
    SetFallbacks(Vec<String>),
    SetRuntimeDir(Option<PathBuf>),
    UpdateVad(VadConfig),
    UpdateNoiseCancel(NoiseCancelConfig),
    SetStreamingPreview(u64),
    CalibrateNoise(u64),
    RecoverOnError,
    Flush,
    Shutdown,
}

/// Manages microphone capture + RNNoise denoising + Silero/Adaptive VAD on a dedicated thread.
pub struct AudioController {
    tx: mpsc::Sender<ControlMsg>,
}

impl AudioController {
    pub fn spawn<F>(
        initial_device: Option<String>,
        initial_vad: VadConfig,
        initial_nc: NoiseCancelConfig,
        on_event: F,
    ) -> Self
    where
        F: Fn(AudioEvent) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel::<ControlMsg>();
        let thread_tx = tx.clone();
        let callback = Arc::new(on_event);

        thread::spawn(move || {
            let mut active = false;
            let mut device_name = initial_device;
            let mut fallbacks: Vec<String> = Vec::new();
            let mut runtime_dir: Option<PathBuf> = None;
            let mut silero_model_path = initial_vad.silero_model_path.clone();
            let vad_shared = Arc::new(Mutex::new(VadSegmenter::new(initial_vad)));
            let aec_enabled_flag = Arc::new(AtomicBool::new(initial_nc.aec_enabled));
            let aec_strength_val = initial_nc.aec_strength;
            let denoiser_shared = Arc::new(Mutex::new(AudioDenoiser::new(initial_nc)));
            let silero_shared = Arc::new(Mutex::new(SileroVadDetector::discover(
                &silero_model_path,
                runtime_dir.as_deref(),
            )));
            let listening_flag = Arc::new(AtomicBool::new(false));
            let preview_interval_ms = Arc::new(std::sync::atomic::AtomicU64::new(1700));
            let mut active_stream: Option<Stream> = None;
            let mut loopback_stream: Option<Stream> = None;
            let aec_ref_buf = Arc::new(Mutex::new(LoopbackRefBuffer::default()));
            let aec_vad = Arc::new(Mutex::new(NlmsEchoCanceller::new(aec_strength_val)));
            let aec_stt = Arc::new(Mutex::new(NlmsEchoCanceller::new(aec_strength_val)));
            let self_tx = thread_tx.clone();

            let open_with_fallback = |pref: Option<&str>, fbs: &[String]| -> Result<(Stream, String), String> {
                match start_stream(
                    pref,
                    vad_shared.clone(),
                    denoiser_shared.clone(),
                    silero_shared.clone(),
                    listening_flag.clone(),
                    preview_interval_ms.clone(),
                    aec_enabled_flag.clone(),
                    aec_ref_buf.clone(),
                    aec_vad.clone(),
                    aec_stt.clone(),
                    callback.clone(),
                    self_tx.clone(),
                ) {
                    Ok(res) => Ok(res),
                    Err(first_err) => {
                        for fb in fbs {
                            if Some(fb.as_str()) == pref {
                                continue;
                            }
                            if let Ok((s, actual)) = start_stream(
                                Some(fb.as_str()),
                                vad_shared.clone(),
                                denoiser_shared.clone(),
                                silero_shared.clone(),
                                listening_flag.clone(),
                                preview_interval_ms.clone(),
                                aec_enabled_flag.clone(),
                                aec_ref_buf.clone(),
                                aec_vad.clone(),
                                aec_stt.clone(),
                                callback.clone(),
                                self_tx.clone(),
                            ) {
                                callback(AudioEvent::DeviceSwitched {
                                    from: pref.map(|x| x.to_string()),
                                    to: actual.clone(),
                                });
                                return Ok((s, actual));
                            }
                        }
                        if pref.is_some() {
                            if let Ok((s, actual)) = start_stream(
                                None,
                                vad_shared.clone(),
                                denoiser_shared.clone(),
                                silero_shared.clone(),
                                listening_flag.clone(),
                                preview_interval_ms.clone(),
                                aec_enabled_flag.clone(),
                                aec_ref_buf.clone(),
                                aec_vad.clone(),
                                aec_stt.clone(),
                                callback.clone(),
                                self_tx.clone(),
                            ) {
                                callback(AudioEvent::DeviceSwitched {
                                    from: pref.map(|x| x.to_string()),
                                    to: actual.clone(),
                                });
                                return Ok((s, actual));
                            }
                        }
                        Err(first_err)
                    }
                }
            };

            // 聞き取りを止めてもマイクはすぐ閉じない。Bluetooth イヤホンはマイクを開くたびに
            // 「音楽用 ⇔ 通話用」へ切り替わり、接続音やブツブツの原因になるため。
            let mut idle_close_at: Option<Instant> = None;
            let mut warned_bt_device: Option<String> = None;
            loop {
                let msg = match idle_close_at {
                    Some(at) => {
                        match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                            Ok(m) => m,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                idle_close_at = None;
                                if !active {
                                    drop(loopback_stream.take());
                                    drop(active_stream.take());
                                }
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match rx.recv() {
                        Ok(m) => m,
                        Err(_) => break,
                    },
                };
                match msg {
                    ControlMsg::SetListening(enable) => {
                        if active == enable {
                            continue;
                        }
                        active = enable;
                        listening_flag.store(enable, Ordering::SeqCst);
                        if enable && active_stream.is_some() {
                            // 閉じる前のマイクをそのまま使う（開き直さない）
                            idle_close_at = None;
                            if let Ok(mut v) = vad_shared.lock() {
                                v.reset();
                            }
                            if let Ok(mut d) = denoiser_shared.lock() {
                                d.reset();
                            }
                            if let Ok(mut s) = silero_shared.lock() {
                                if let Some(ref mut det) = *s {
                                    det.reset();
                                }
                            }
                            if let Ok(mut rb) = aec_ref_buf.lock() {
                                rb.clear();
                            }
                            if aec_enabled_flag.load(Ordering::Relaxed) && loopback_stream.is_none() {
                                loopback_stream =
                                    start_loopback_reference_stream(aec_ref_buf.clone());
                            }
                        } else if enable {
                            idle_close_at = None;
                            if let Ok(mut v) = vad_shared.lock() {
                                v.reset();
                            }
                            if let Ok(mut d) = denoiser_shared.lock() {
                                d.reset();
                            }
                            if let Ok(mut s) = silero_shared.lock() {
                                if s.is_none() {
                                    *s = SileroVadDetector::discover(
                                        &silero_model_path,
                                        runtime_dir.as_deref(),
                                    );
                                }
                                if let Some(ref mut det) = *s {
                                    det.reset();
                                }
                            }
                            match open_with_fallback(device_name.as_deref(), &fallbacks) {
                                Ok((s, actual)) => {
                                    drop(active_stream.replace(s));
                                    if looks_like_bluetooth_handsfree(&actual)
                                        && warned_bt_device.as_deref() != Some(actual.as_str())
                                    {
                                        warned_bt_device = Some(actual.clone());
                                        callback(AudioEvent::Notice(format!(
                                            "Bluetooth イヤホンのマイク（{}）を使っています。マイクを開いている間はイヤホンが通話用の接続になり、音質が落ちたり接続音が鳴ったりします。PC やカメラのマイクを選ぶと防げます。",
                                            actual
                                        )));
                                    }
                                    if aec_enabled_flag.load(Ordering::Relaxed)
                                        && loopback_stream.is_none()
                                    {
                                        loopback_stream =
                                            start_loopback_reference_stream(aec_ref_buf.clone());
                                    }
                                }
                                Err(err) => {
                                    active = false;
                                    listening_flag.store(false, Ordering::SeqCst);
                                    callback(AudioEvent::Error(err));
                                }
                            }
                        } else {
                            if let Ok(mut v) = vad_shared.lock() {
                                if let Some(buf) = v.flush() {
                                    callback(AudioEvent::Utterance(buf));
                                }
                                v.reset();
                            }
                            if let Ok(mut s) = silero_shared.lock() {
                                if let Some(ref mut det) = *s {
                                    det.reset();
                                }
                            }
                            if let Ok(mut rb) = aec_ref_buf.lock() {
                                rb.clear();
                            }
                            if active_stream.is_some() {
                                idle_close_at = Some(Instant::now() + MIC_IDLE_CLOSE);
                            }
                            let rn_enabled = denoiser_shared
                                .lock()
                                .map(|d| d.is_rnnoise_enabled())
                                .unwrap_or(false);
                            callback(AudioEvent::Level {
                                rms: 0.0,
                                is_speaking: false,
                                vad_prob: 0.0,
                                rnnoise_active: rn_enabled,
                                noise_floor: 0.0,
                                effective_threshold: 0.0,
                            });
                        }
                    }
                    ControlMsg::SetDevice(new_dev) => {
                        if device_name == new_dev {
                            continue;
                        }
                        device_name = new_dev;
                        if !active {
                            // 閉じ待ちの古いマイクは捨てる（次に聞くとき新しいマイクで開く）
                            idle_close_at = None;
                            drop(loopback_stream.take());
                            drop(active_stream.take());
                        }
                        if active {
                            drop(active_stream.take());
                            if let Ok(mut v) = vad_shared.lock() {
                                v.reset();
                            }
                            if let Ok(mut d) = denoiser_shared.lock() {
                                d.reset();
                            }
                            if let Ok(mut s) = silero_shared.lock() {
                                if let Some(ref mut det) = *s {
                                    det.reset();
                                }
                            }
                            match open_with_fallback(device_name.as_deref(), &fallbacks) {
                                Ok((s, actual)) => {
                                    device_name = Some(actual);
                                    drop(active_stream.replace(s));
                                }
                                Err(err) => {
                                    active = false;
                                    listening_flag.store(false, Ordering::SeqCst);
                                    callback(AudioEvent::Error(err));
                                }
                            }
                        }
                    }
                    ControlMsg::SetFallbacks(new_fbs) => {
                        fallbacks = new_fbs;
                    }
                    ControlMsg::SetStreamingPreview(ms) => {
                        preview_interval_ms.store(ms, Ordering::Relaxed);
                    }
                    ControlMsg::RecoverOnError => {
                        if !active {
                            // 閉じ待ちのマイクが落ちただけなら開き直さない
                            idle_close_at = None;
                            drop(loopback_stream.take());
                            drop(active_stream.take());
                        }
                        if active {
                            drop(active_stream.take());
                            thread::sleep(Duration::from_millis(120));
                            match open_with_fallback(device_name.as_deref(), &fallbacks) {
                                Ok((s, actual)) => {
                                    device_name = Some(actual);
                                    drop(active_stream.replace(s));
                                }
                                Err(err) => {
                                    active = false;
                                    listening_flag.store(false, Ordering::SeqCst);
                                    callback(AudioEvent::Error(err));
                                }
                            }
                        }
                    }
                    ControlMsg::SetRuntimeDir(dir) => {
                        runtime_dir = dir;
                        if let Ok(mut s) = silero_shared.lock() {
                            if s.is_none() {
                                *s = SileroVadDetector::discover(
                                    &silero_model_path,
                                    runtime_dir.as_deref(),
                                );
                            }
                        }
                    }
                    ControlMsg::UpdateVad(cfg) => {
                        let path_changed = silero_model_path != cfg.silero_model_path;
                        silero_model_path = cfg.silero_model_path.clone();
                        if path_changed {
                            if let Ok(mut s) = silero_shared.lock() {
                                *s = SileroVadDetector::discover(
                                    &silero_model_path,
                                    runtime_dir.as_deref(),
                                );
                            }
                        }
                        if let Ok(mut v) = vad_shared.lock() {
                            v.update_config(cfg);
                        }
                    }
                    ControlMsg::UpdateNoiseCancel(cfg) => {
                        aec_enabled_flag.store(cfg.aec_enabled, Ordering::Relaxed);
                        if let Ok(mut a) = aec_vad.lock() {
                            a.set_strength(cfg.aec_strength);
                            if !cfg.aec_enabled {
                                a.reset();
                            }
                        }
                        if let Ok(mut a) = aec_stt.lock() {
                            a.set_strength(cfg.aec_strength);
                            if !cfg.aec_enabled {
                                a.reset();
                            }
                        }
                        if cfg.aec_enabled && active && loopback_stream.is_none() {
                            loopback_stream = start_loopback_reference_stream(aec_ref_buf.clone());
                        } else if !cfg.aec_enabled {
                            drop(loopback_stream.take());
                            if let Ok(mut rb) = aec_ref_buf.lock() {
                                rb.clear();
                            }
                        }
                        if let Ok(mut d) = denoiser_shared.lock() {
                            d.update_config(cfg);
                        }
                    }
                    ControlMsg::CalibrateNoise(duration_ms) => {
                        if let Ok(mut v) = vad_shared.lock() {
                            v.start_calibration(duration_ms);
                        }
                    }
                    ControlMsg::Flush => {
                        if let Ok(mut v) = vad_shared.lock() {
                            if let Some(buf) = v.flush() {
                                callback(AudioEvent::Utterance(buf));
                            }
                        }
                    }
                    ControlMsg::Shutdown => {
                        listening_flag.store(false, Ordering::SeqCst);
                        drop(loopback_stream.take());
                        drop(active_stream.take());
                        break;
                    }
                }
            }
        });

        Self { tx }
    }

    pub fn set_listening(&self, listening: bool) {
        let _ = self.tx.send(ControlMsg::SetListening(listening));
    }

    pub fn set_device(&self, device: Option<String>) {
        let _ = self.tx.send(ControlMsg::SetDevice(device));
    }

    pub fn set_fallbacks(&self, fallbacks: Vec<String>) {
        let _ = self.tx.send(ControlMsg::SetFallbacks(fallbacks));
    }

    pub fn set_streaming_preview_ms(&self, ms: u64) {
        let _ = self.tx.send(ControlMsg::SetStreamingPreview(ms));
    }

    pub fn set_runtime_dir(&self, dir: Option<PathBuf>) {
        let _ = self.tx.send(ControlMsg::SetRuntimeDir(dir));
    }

    pub fn update_vad(&self, cfg: VadConfig) {
        let _ = self.tx.send(ControlMsg::UpdateVad(cfg));
    }

    pub fn update_noise_cancel(&self, cfg: NoiseCancelConfig) {
        let _ = self.tx.send(ControlMsg::UpdateNoiseCancel(cfg));
    }

    pub fn calibrate_noise(&self, duration_ms: u64) {
        let _ = self.tx.send(ControlMsg::CalibrateNoise(duration_ms));
    }

    pub fn flush(&self) {
        let _ = self.tx.send(ControlMsg::Flush);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(ControlMsg::Shutdown);
    }
}

fn find_input_device(preferred_name: Option<&str>) -> Result<Device, String> {
    let host = cpal::default_host();
    if let Some(name) = preferred_name {
        if !name.trim().is_empty() {
            if let Ok(mut devices) = host.input_devices() {
                if let Some(found) = devices.find(|d| d.name().ok().as_deref() == Some(name)) {
                    return Ok(found);
                }
            }
            return Err(format!("指定マイク '{}' が見つかりません", name));
        }
    }
    host.default_input_device()
        .ok_or_else(|| "利用可能なマイク入力デバイスが見つかりません".to_string())
}

#[allow(clippy::too_many_arguments)]
fn start_stream<F>(
    preferred_device: Option<&str>,
    vad_shared: Arc<Mutex<VadSegmenter>>,
    denoiser_shared: Arc<Mutex<AudioDenoiser>>,
    silero_shared: Arc<Mutex<Option<SileroVadDetector>>>,
    listening_flag: Arc<AtomicBool>,
    preview_interval_ms: Arc<std::sync::atomic::AtomicU64>,
    aec_enabled_flag: Arc<AtomicBool>,
    aec_ref_buf: Arc<Mutex<LoopbackRefBuffer>>,
    aec_vad: Arc<Mutex<NlmsEchoCanceller>>,
    aec_stt: Arc<Mutex<NlmsEchoCanceller>>,
    callback: Arc<F>,
    ctrl_tx: mpsc::Sender<ControlMsg>,
) -> Result<(Stream, String), String>
where
    F: Fn(AudioEvent) + Send + Sync + 'static,
{
    let device = find_input_device(preferred_device)?;
    let actual_name = device.name().unwrap_or_else(|_| "既定のマイク".into());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("マイク設定の取得に失敗しました: {}", e))?;

    let sample_format = supported.sample_format();
    let stream_config: StreamConfig = supported.into();
    let channels = stream_config.channels as usize;
    let in_rate = stream_config.sample_rate.0;

    // Dual-path pipeline:
    // Mic -> 48kHz -> RNNoise dual-path -> 16kHz FIR (VAD path + clean STT path) -> Silero+Adaptive VAD -> STT
    let downmixer = Arc::new(Mutex::new(SmartDownmixer::new()));
    let to_48k = Arc::new(Mutex::new(LinearResampler::new(in_rate, RNNOISE_SAMPLE_RATE)));
    let to_16k_vad = Arc::new(Mutex::new(Decimator48To16::new()));
    let to_16k_stt = Arc::new(Mutex::new(Decimator48To16::new()));
    // (last_sent, last_rms, last_speaking, last_vad_prob)
    let last_meter = Arc::new(Mutex::new((
        Instant::now() - Duration::from_millis(100),
        -1.0f32,
        false,
        -1.0f32,
    )));
    let tts_echo_muted = Arc::new(AtomicBool::new(false));

    let process_f32 = {
        let vad_shared = vad_shared.clone();
        let denoiser_shared = denoiser_shared.clone();
        let silero_shared = silero_shared.clone();
        let listening_flag = listening_flag.clone();
        let callback = callback.clone();
        let downmixer = downmixer.clone();
        let to_48k = to_48k.clone();
        let to_16k_vad = to_16k_vad.clone();
        let to_16k_stt = to_16k_stt.clone();
        let last_meter = last_meter.clone();
        let tts_echo_muted = tts_echo_muted.clone();
        let aec_enabled_flag = aec_enabled_flag.clone();
        let aec_ref_buf = aec_ref_buf.clone();
        let aec_vad = aec_vad.clone();
        let aec_stt = aec_stt.clone();
        move |interleaved: &[f32]| {
            if !listening_flag.load(Ordering::Relaxed) {
                return;
            }
            // Echo-prevention guard: while VOICEVOX TTS is speaking, pause VAD/STT input
            // so speaker output is never picked up by the mic and sent back to Discord.
            if crate::tts::is_tts_playing() {
                if !tts_echo_muted.swap(true, Ordering::SeqCst) {
                    if let Ok(mut v) = vad_shared.lock() {
                        v.reset();
                    }
                    if let Ok(mut s) = silero_shared.lock() {
                        if let Some(ref mut det) = *s {
                            det.reset();
                        }
                    }
                    callback(AudioEvent::SpeechCancelled);
                }
                if let Ok(mut last) = last_meter.lock() {
                    if last.0.elapsed() >= Duration::from_millis(100)
                        && (last.1 > 0.0 || last.2 || last.3 > 0.0)
                    {
                        *last = (Instant::now(), 0.0, false, 0.0);
                        callback(AudioEvent::Level {
                            rms: 0.0,
                            is_speaking: false,
                            vad_prob: 0.0,
                            rnnoise_active: false,
                            noise_floor: 0.0,
                            effective_threshold: 0.0,
                        });
                    }
                }
                return;
            } else if tts_echo_muted.swap(false, Ordering::SeqCst) {
                if let Ok(mut v) = vad_shared.lock() {
                    v.reset();
                }
                if let Ok(mut s) = silero_shared.lock() {
                    if let Some(ref mut det) = *s {
                        det.reset();
                    }
                }
            }
            let mono = match downmixer.lock() {
                Ok(mut dm) => dm.process(interleaved, channels),
                Err(_) => return,
            };
            let pcm_48k = match to_48k.lock() {
                Ok(mut r) => r.process(&mono),
                Err(_) => return,
            };
            if pcm_48k.is_empty() {
                return;
            }

            let (vad_48k, stt_48k, vad_prob, rnnoise_active) = match denoiser_shared.lock() {
                Ok(mut d) => d.process_dual(&pcm_48k),
                Err(_) => return,
            };
            if vad_48k.is_empty() {
                return;
            }

            let mut vad_16k = match to_16k_vad.lock() {
                Ok(mut r) => r.process(&vad_48k),
                Err(_) => return,
            };
            let mut stt_16k = match to_16k_stt.lock() {
                Ok(mut r) => r.process(&stt_48k),
                Err(_) => return,
            };
            if vad_16k.is_empty() {
                return;
            }

            if aec_enabled_flag.load(Ordering::Relaxed) {
                let ref_tail = aec_ref_buf
                    .lock()
                    .ok()
                    .map(|mut b| b.take_tail_aligned(vad_16k.len()))
                    .unwrap_or_default();
                if !ref_tail.is_empty() {
                    if let Ok(mut a) = aec_vad.lock() {
                        a.process_in_place(&mut vad_16k, &ref_tail);
                    }
                    if let Ok(mut a) = aec_stt.lock() {
                        a.process_in_place(&mut stt_16k, &ref_tail);
                    }
                }
            }

            let silero_speech = match silero_shared.lock() {
                Ok(mut guard) => guard.as_mut().map(|det| det.accept_and_detect(&vad_16k)),
                Err(_) => None,
            };

            let pv_ms = preview_interval_ms.load(Ordering::Relaxed);
            let (rms, is_speaking, events, preview_opt, noise_floor, effective_threshold) = match vad_shared.lock()
            {
                Ok(mut v) => {
                    let (r, sp, evs) = v.push_frame_dual(
                        &vad_16k,
                        &stt_16k,
                        vad_prob,
                        rnnoise_active,
                        silero_speech,
                    );
                    let pv = if pv_ms >= 900 && evs.is_empty() {
                        v.take_streaming_preview_if_ready(pv_ms)
                    } else {
                        None
                    };
                    (r, sp, evs, pv, v.noise_floor(), v.effective_start_threshold())
                }
                Err(_) => return,
            };

            if let Some(pv_samples) = preview_opt {
                callback(AudioEvent::UtterancePreview(pv_samples));
            }

            let display_vad_prob = if silero_speech == Some(true) {
                vad_prob.max(0.85)
            } else {
                vad_prob
            };

            // Throttle UI meter updates to ~12.5 fps (every 80ms) and skip near-identical idle frames
            if let Ok(mut last) = last_meter.lock() {
                let elapsed = last.0.elapsed();
                let changed = is_speaking != last.2
                    || (rms - last.1).abs() >= 0.002
                    || (display_vad_prob - last.3).abs() >= 0.02;
                if elapsed >= Duration::from_millis(80) && (changed || elapsed >= Duration::from_millis(500)) {
                    *last = (Instant::now(), rms, is_speaking, display_vad_prob);
                    callback(AudioEvent::Level {
                        rms,
                        is_speaking,
                        vad_prob: display_vad_prob,
                        rnnoise_active,
                        noise_floor,
                        effective_threshold,
                    });
                }
            }

            for ev in events {
                match ev {
                    VadEvent::SpeechStart => callback(AudioEvent::SpeechStart),
                    VadEvent::SpeechCancelled => callback(AudioEvent::SpeechCancelled),
                    VadEvent::SpeechEnd(samples) => callback(AudioEvent::Utterance(samples)),
                    VadEvent::CalibrationDone {
                        noise_floor,
                        threshold,
                    } => callback(AudioEvent::CalibrationDone {
                        noise_floor,
                        threshold,
                    }),
                }
            }
        }
    };

    let err_cb = {
        let callback = callback.clone();
        let ctrl_tx = ctrl_tx.clone();
        move |err: cpal::StreamError| {
            // ここで Error を出すと本体は「聞き取り停止」にするが、実際は開き直して聞き続けるので食い違う。
            // 開き直しに失敗したときだけ RecoverOnError 側が Error を出す。
            callback(AudioEvent::Notice(format!(
                "マイクが一瞬途切れたので開き直します: {}",
                err
            )));
            let _ = ctrl_tx.send(ControlMsg::RecoverOnError);
        }
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &stream_config,
            move |data: &[f32], _| {
                if data.iter().all(|s| s.is_finite()) {
                    process_f32(data);
                } else {
                    let clean: Vec<f32> = data
                        .iter()
                        .map(|&s| if s.is_finite() { s } else { 0.0 })
                        .collect();
                    process_f32(&clean);
                }
            },
            err_cb,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &stream_config,
            move |data: &[i16], _| {
                let converted: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                process_f32(&converted);
            },
            err_cb,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            &stream_config,
            move |data: &[u16], _| {
                let converted: Vec<f32> =
                    data.iter().map(|&s| (s as f32 - 32768.0) / 32768.0).collect();
                process_f32(&converted);
            },
            err_cb,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            &stream_config,
            move |data: &[i32], _| {
                let converted: Vec<f32> = data.iter().map(|&s| s as f32 / 2147483648.0).collect();
                process_f32(&converted);
            },
            err_cb,
            None,
        ),
        other => {
            return Err(format!("未対応の音声サンプル形式です: {:?}", other));
        }
    }
    .map_err(|e| format!("マイクストリームの構築に失敗しました: {}", e))?;

    stream
        .play()
        .map_err(|e| format!("マイクストリームの開始に失敗しました: {}", e))?;

    Ok((stream, actual_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_downmixer_preserves_full_gain_on_single_channel_usb_interface() {
        let mut dm = SmartDownmixer::new();
        // Simulate Steinberg UR22mkII: Left channel (Input 1) = mic 0.4, Right channel (Input 2) = silent 0.0
        let mut stereo = Vec::new();
        for _ in 0..480 {
            stereo.push(0.4);
            stereo.push(0.0);
        }
        let mut mono = Vec::new();
        for _ in 0..5 {
            mono = dm.process(&stereo, 2);
        }
        assert_eq!(mono.len(), 480);
        assert!(
            (mono[0] - 0.4).abs() < 1e-5,
            "expected full 100% mic gain (0.4), got {}",
            mono[0]
        );
    }

    #[test]
    fn downmix_stereo_averages_channels() {
        let stereo = vec![0.2, 0.6, -0.4, 0.4];
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.4).abs() < 1e-6);
        assert!((mono[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn resampler_48k_to_16k_preserves_length_ratio() {
        let mut r = LinearResampler::new(48_000, 16_000);
        let input = vec![0.5f32; 4800];
        let out = r.process(&input);
        assert_eq!(out.len(), 1600);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!((out[1599] - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod bt_name_tests {
    use super::looks_like_bluetooth_handsfree;

    #[test]
    fn detects_bluetooth_handsfree_mic_names() {
        assert!(looks_like_bluetooth_handsfree(
            "ヘッドセット (WH-1000XM4 Hands-Free AG Audio)"
        ));
        assert!(looks_like_bluetooth_handsfree("Headset (AirPods Pro Hands-Free)"));
        assert!(!looks_like_bluetooth_handsfree("マイク (Realtek(R) Audio)"));
        assert!(!looks_like_bluetooth_handsfree("Microphone (USB Audio Device)"));
    }
}
