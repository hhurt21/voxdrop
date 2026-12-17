use crate::config::SoundConfig;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const SOUND_SEND: &[u8] = include_bytes!("../assets/sounds/send.wav");
const SOUND_CANCEL: &[u8] = include_bytes!("../assets/sounds/cancel.wav");
const SOUND_TOGGLE: &[u8] = include_bytes!("../assets/sounds/toggle.wav");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    Send,
    Cancel,
    ToggleOn,
    ToggleOff,
    Sleep,
}

impl SoundKind {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "send" => Self::Send,
            "cancel" => Self::Cancel,
            "toggle_off" => Self::ToggleOff,
            "sleep" => Self::Sleep,
            _ => Self::ToggleOn,
        }
    }

    fn wav_bytes_and_speed(&self) -> (&'static [u8], f32) {
        match self {
            Self::Send => (SOUND_SEND, 1.0),
            Self::Cancel => (SOUND_CANCEL, 1.0),
            Self::ToggleOn => (SOUND_TOGGLE, 1.15),
            Self::ToggleOff => (SOUND_TOGGLE, 0.85),
            Self::Sleep => (SOUND_CANCEL, 0.9),
        }
    }
}

enum PlayRequest {
    Builtin { kind: SoundKind, volume: f32 },
    RawWav { wav_bytes: Vec<u8>, volume: f32 },
}

/// Non-blocking audio feedback player backed by a dedicated `rodio` worker thread.
pub struct SoundPlayer {
    tx: mpsc::Sender<PlayRequest>,
}

impl SoundPlayer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<PlayRequest>();
        thread::spawn(move || {
            let mut output: Option<(OutputStream, rodio::OutputStreamHandle)> = None;
            loop {
                let req = match rx.recv_timeout(Duration::from_secs(10)) {
                    Ok(r) => r,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Drop idle stream so device switches / sleeping headsets never stick.
                        output = None;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if output.is_none() {
                    if let Ok(pair) = OutputStream::try_default() {
                        output = Some(pair);
                    }
                }
                let try_play = |out: &Option<(OutputStream, rodio::OutputStreamHandle)>,
                                req: &PlayRequest| -> bool {
                    let Some((_, ref handle)) = out else {
                        return false;
                    };
                    match req {
                        PlayRequest::Builtin { kind, volume } => {
                            let (bytes, speed) = kind.wav_bytes_and_speed();
                            if let (Ok(sink), Ok(source)) =
                                (Sink::try_new(handle), Decoder::new(Cursor::new(bytes)))
                            {
                                sink.set_volume(volume.clamp(0.0, 1.0));
                                sink.set_speed(speed);
                                sink.append(source);
                                sink.detach();
                                true
                            } else {
                                false
                            }
                        }
                        PlayRequest::RawWav { wav_bytes, volume } => {
                            if let (Ok(sink), Ok(source)) = (
                                Sink::try_new(handle),
                                Decoder::new(Cursor::new(wav_bytes.clone())),
                            ) {
                                sink.set_volume(volume.clamp(0.0, 1.5));
                                sink.append(source);
                                sink.detach();
                                true
                            } else {
                                false
                            }
                        }
                    }
                };
                if !try_play(&output, &req) {
                    output = OutputStream::try_default().ok();
                    let _ = try_play(&output, &req);
                }
            }
        });
        Self { tx }
    }

    pub fn play(&self, kind: SoundKind, cfg: &SoundConfig) {
        if !cfg.enabled || cfg.volume <= 0.001 {
            return;
        }
        let _ = self.tx.send(PlayRequest::Builtin {
            kind,
            volume: cfg.volume,
        });
    }

    /// Plays an in-memory WAV buffer (e.g. recorded 16 kHz utterance replay in Diagnostics).
    pub fn play_wav_bytes(&self, wav_bytes: Vec<u8>, volume: f32) {
        if wav_bytes.is_empty() {
            return;
        }
        let _ = self.tx.send(PlayRequest::RawWav { wav_bytes, volume });
    }
}

/// Plays in-memory WAV bytes synchronously on a given `OutputStreamHandle`, polling `stop_flag`
/// every 25ms so TTS playback can be interrupted immediately without leaking audio.
pub fn play_wav_bytes_blocking(
    handle: &OutputStreamHandle,
    wav_bytes: Vec<u8>,
    volume: f32,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    if stop_flag.load(Ordering::SeqCst) {
        return Ok(());
    }
    let sink = Sink::try_new(handle)
        .map_err(|e| format!("オーディオ出力 Sink の作成に失敗しました: {}", e))?;
    let approx_secs = (wav_bytes.len() as f64 / 32_000.0).clamp(2.0, 180.0);
    let source = Decoder::new(Cursor::new(wav_bytes))
        .map_err(|e| format!("WAV データのデコードに失敗しました: {}", e))?;
    let max_wait = source
        .total_duration()
        .unwrap_or_else(|| Duration::from_secs_f64(approx_secs))
        + Duration::from_secs(5);
    sink.set_volume(volume.clamp(0.0, 2.0));
    sink.append(source);
    let started = Instant::now();
    while !sink.empty() {
        if stop_flag.load(Ordering::SeqCst) {
            sink.stop();
            break;
        }
        if started.elapsed() > max_wait {
            sink.stop();
            return Err("オーディオ再生がタイムアウトしました（出力デバイス切断の可能性）".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_wav_assets_decode_cleanly() {
        for kind in [
            SoundKind::Send,
            SoundKind::Cancel,
            SoundKind::ToggleOn,
            SoundKind::ToggleOff,
            SoundKind::Sleep,
        ] {
            let (bytes, _) = kind.wav_bytes_and_speed();
            assert!(bytes.len() > 44);
            let decoded = Decoder::new(Cursor::new(bytes));
            assert!(decoded.is_ok(), "failed to decode {:?}", kind);
        }
    }
}
