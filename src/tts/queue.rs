//! Thread-based FIFO TTS playback queue with:
//! - Configurable max queue depth (drops oldest unplayed items to prioritize latest DMs)
//! - Instant playback interruption + queue clearing (`stop_and_clear`)
//! - Connection-failure backoff (10s suppression on repeated VOICEVOX errors; manual test bypasses backoff)
//! - Echo-prevention guard (`IS_TTS_PLAYING` + configurable post-playback tail delay)

use crate::config::DiscordTtsConfig;
use crate::sound;
use crate::tts::mecari::MecariEngine;
use crate::tts::set_tts_playing;
use crate::tts::voicevox::VoicevoxClient;
use rodio::OutputStream;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct TtsStatusUpdate {
    pub connected: bool,
    pub speaking: bool,
    pub queued: usize,
    pub last_error: Option<String>,
    pub is_manual_test: bool,
}

#[derive(Debug, Clone)]
pub struct TtsJob {
    pub text: String,
    pub is_manual_test: bool,
}

struct QueueInner {
    jobs: VecDeque<TtsJob>,
    config: DiscordTtsConfig,
    shutdown: bool,
}

/// VOICEVOX の起動に失敗したあと、次に起動を試すまで待つ時間。
/// 起動待ちは最長 45 秒なので、メッセージのたびに待たせず予備の声ですぐ読む。
const RELAUNCH_WAIT: Duration = Duration::from_secs(120);

/// 予備の声で合成する。声のデータが無ければ先に取得する。
fn backup_wav(text: &str, cfg: &DiscordTtsConfig) -> Result<Vec<u8>, String> {
    let dir = crate::tts::chibi::default_dir();
    if !crate::tts::chibi::is_installed(&dir) {
        crate::tts::chibi::install(&dir)?;
    }
    crate::tts::chibi::synthesize(&dir, text, cfg.voicevox.speed_scale, cfg.voicevox.volume_scale)
}

/// Manages FIFO synthesis & playback on a dedicated background worker thread.
pub struct TtsQueueController {
    shared: Arc<(Mutex<QueueInner>, Condvar)>,
    stop_flag: Arc<AtomicBool>,
    mecari: Arc<Mutex<MecariEngine>>,
}

/// 設定画面に出す Mecari の状態。
#[derive(Debug, Clone)]
pub struct MecariStatus {
    pub installed: bool,
    pub loaded: bool,
    pub memory_bytes: usize,
    pub dir: String,
}

/// Mecari で読みとアクセントを予測し、VOICEVOX に渡すカナを作る。
/// 使わない設定・未導入・失敗のときは None（呼び出し側は通常の読み上げに戻す）。
fn mecari_kana_for(mecari: &Mutex<MecariEngine>, text: &str) -> Option<String> {
    let mut engine = mecari.lock().ok()?;
    if !engine.is_installed() {
        return None;
    }
    match engine.predict_aquestalk(text) {
        Ok(kana) => Some(kana),
        Err(err) => {
            eprintln!("[voxdrop mecari] 予測を使わずに読み上げます: {}", err);
            None
        }
    }
}

impl TtsQueueController {
    pub fn spawn<F>(initial_cfg: DiscordTtsConfig, on_status: F) -> Self
    where
        F: Fn(TtsStatusUpdate) + Send + Sync + 'static,
    {
        let shared = Arc::new((
            Mutex::new(QueueInner {
                jobs: VecDeque::new(),
                config: initial_cfg,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mecari_dir = crate::tts::mecari::default_mecari_dir()
            .unwrap_or_else(|| std::path::PathBuf::from(crate::tts::mecari::MECARI_DIR_NAME));
        let mecari = Arc::new(Mutex::new(MecariEngine::new(mecari_dir)));

        let shared_bg = shared.clone();
        let mecari_bg = mecari.clone();
        let stop_bg = stop_flag.clone();
        let status_cb = Arc::new(on_status);

        thread::spawn(move || {
            struct PlayingResetGuard;
            impl Drop for PlayingResetGuard {
                fn drop(&mut self) {
                    set_tts_playing(false);
                }
            }
            let _reset_on_exit = PlayingResetGuard;

            let engine = VoicevoxClient::new();
            let mut launch_failed_at: Option<Instant> = None;
            let mut audio_out: Option<(OutputStream, rodio::OutputStreamHandle)> = None;

            loop {
                let (job, cfg, remaining_after_pop) = {
                    let (lock, cvar) = &*shared_bg;
                    let mut guard = match lock.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    while guard.jobs.is_empty() && !guard.shutdown {
                        guard = match cvar.wait_timeout(guard, Duration::from_secs(1)) {
                            Ok((g, _)) => g,
                            Err(_) => return,
                        };
                        // 待っている間に、しばらく使っていない Mecari をメモリから外す
                        let idle = Duration::from_secs(guard.config.mecari_idle_unload_sec.max(5));
                        if let Ok(mut m) = mecari_bg.try_lock() {
                            if m.is_loaded() {
                                m.unload_if_idle(idle);
                            }
                        }
                    }
                    if guard.shutdown {
                        set_tts_playing(false);
                        break;
                    }
                    let job = guard.jobs.pop_front().unwrap();
                    let cfg = guard.config.clone();
                    let rem = guard.jobs.len();
                    (job, cfg, rem)
                };

                // Clear any stale stop signal from a previous cancellation before starting this job
                stop_bg.store(false, Ordering::SeqCst);

                // v1.10.0: Mecari で読み・アクセントを予測できればカナ経路で合成する
                let kana = if cfg.use_mecari {
                    mecari_kana_for(&mecari_bg, &job.text)
                } else {
                    None
                };
                let synth = |engine: &VoicevoxClient| {
                    engine
                        .synthesize_with_optional_kana(&job.text, kana.as_deref(), &cfg.voicevox)
                        .map(|(wav, _used_kana)| wav)
                };

                // Synthesize via VOICEVOX Engine (fast TCP/health check & auto-launch if not yet running)
                // 予備の声で読むときは、その理由を入れる
                let mut backup_note: Option<String> = None;
                let wav_bytes = match synth(&engine) {
                    Ok(bytes) => {
                        launch_failed_at = None;
                        bytes
                    }
                    Err(first_err) => {
                        let launch_later = cfg.backup_voice
                            && !job.is_manual_test
                            && launch_failed_at.is_some_and(|t| t.elapsed() < RELAUNCH_WAIT);
                        let retried = if cfg.voicevox.auto_launch && !launch_later {
                            status_cb(TtsStatusUpdate {
                                connected: false,
                                speaking: false,
                                queued: remaining_after_pop + 1,
                                last_error: Some("VOICEVOX をバックグラウンド起動中...".into()),
                                is_manual_test: job.is_manual_test,
                            });
                            match crate::tts::launcher::ensure_running(
                                &cfg.voicevox.base_url,
                                &cfg.voicevox.exe_path,
                            ) {
                                Ok(_) => synth(&engine),
                                Err(launch_err) => {
                                    launch_failed_at = Some(Instant::now());
                                    Err(launch_err)
                                }
                            }
                        } else {
                            Err(first_err)
                        };

                        let spoken = retried.or_else(|err| {
                            if !cfg.backup_voice || stop_bg.load(Ordering::SeqCst) {
                                return Err(err);
                            }
                            match backup_wav(&job.text, &cfg) {
                                Ok(bytes) => {
                                    backup_note = Some(format!("予備の声で読み上げています（{err}）"));
                                    Ok(bytes)
                                }
                                Err(backup_err) => Err(format!("{err} / {backup_err}")),
                            }
                        });
                        match spoken {
                            Ok(bytes) => bytes,
                            Err(err) => {
                                set_tts_playing(false);
                                eprintln!("[voxdrop tts warning] {}", err);
                                status_cb(TtsStatusUpdate {
                                    connected: false,
                                    speaking: false,
                                    queued: remaining_after_pop,
                                    last_error: Some(err),
                                    is_manual_test: job.is_manual_test,
                                });
                                continue;
                            }
                        }
                    }
                };

                if stop_bg.load(Ordering::SeqCst) {
                    set_tts_playing(false);
                    continue;
                }

                // Lazily initialize rodio default output stream on worker thread
                if audio_out.is_none() {
                    match OutputStream::try_default() {
                        Ok(pair) => audio_out = Some(pair),
                        Err(err) => {
                            set_tts_playing(false);
                            let msg = format!("オーディオ出力デバイスの初期化に失敗しました: {}", err);
                            eprintln!("[voxdrop tts audio error] {}", msg);
                            status_cb(TtsStatusUpdate {
                                connected: true,
                                speaking: false,
                                queued: remaining_after_pop,
                                last_error: Some(msg),
                                is_manual_test: job.is_manual_test,
                            });
                            continue;
                        }
                    }
                }

                // 読み上げ自体はできているので、テストのときも失敗としては知らせない
                status_cb(TtsStatusUpdate {
                    connected: backup_note.is_none(),
                    speaking: true,
                    queued: remaining_after_pop,
                    last_error: backup_note.clone(),
                    is_manual_test: job.is_manual_test && backup_note.is_none(),
                });

                if cfg.pause_stt_while_speaking {
                    set_tts_playing(true);
                }

                let mut playback_failed = false;
                if let Some((_, ref handle)) = audio_out {
                    if let Err(err) = sound::play_wav_bytes_blocking(handle, wav_bytes, 1.0, &stop_bg)
                    {
                        eprintln!("[voxdrop tts playback warning] {}", err);
                        playback_failed = true;
                    }
                }

                // Wait echo-guard tail window when no next job is immediately waiting (or stopped)
                let has_more = shared_bg
                    .0
                    .lock()
                    .map(|g| !g.jobs.is_empty() && !g.shutdown)
                    .unwrap_or(false);

                // Drop WASAPI output stream whenever queue drains or on failure so device switches /
                // sleeping wireless headsets NEVER leave audio_out stuck on a dead audio endpoint!
                if !has_more || playback_failed {
                    audio_out = None;
                }

                if cfg.pause_stt_while_speaking && (!has_more || stop_bg.load(Ordering::SeqCst)) {
                    let tail_ms = cfg.echo_guard_tail_ms.min(2000);
                    if tail_ms > 0 {
                        let deadline = Instant::now() + Duration::from_millis(tail_ms);
                        while Instant::now() < deadline {
                            thread::sleep(Duration::from_millis(25));
                        }
                    }
                    set_tts_playing(false);
                } else if !cfg.pause_stt_while_speaking {
                    set_tts_playing(false);
                }

                let queued_now = shared_bg.0.lock().map(|g| g.jobs.len()).unwrap_or(0);
                status_cb(TtsStatusUpdate {
                    connected: backup_note.is_none(),
                    speaking: false,
                    queued: queued_now,
                    last_error: backup_note,
                    is_manual_test: false,
                });
            }
        });

        Self {
            shared,
            stop_flag,
            mecari,
        }
    }

    pub fn mecari_status(&self) -> MecariStatus {
        match self.mecari.lock() {
            Ok(m) => MecariStatus {
                installed: m.is_installed(),
                loaded: m.is_loaded(),
                memory_bytes: m.memory_bytes(),
                dir: m.dir().display().to_string(),
            },
            Err(_) => MecariStatus {
                installed: false,
                loaded: false,
                memory_bytes: 0,
                dir: String::new(),
            },
        }
    }

    /// 別スレッドで Mecari を使うとき用（プレビューなど）。
    pub fn mecari_handle(&self) -> Arc<Mutex<MecariEngine>> {
        self.mecari.clone()
    }

    /// ファイルを入れ直したあとなどに、読み込み済みの Mecari を外す。
    pub fn unload_mecari(&self) {
        if let Ok(mut m) = self.mecari.lock() {
            m.unload();
        }
    }

    pub fn update_config(&self, cfg: DiscordTtsConfig) {
        if let Ok(mut guard) = self.shared.0.lock() {
            let max_q = cfg.max_queue_size.clamp(1, 50);
            while guard.jobs.len() > max_q {
                guard.jobs.pop_front();
            }
            guard.config = cfg;
        }
    }

    /// Enqueues a speech job; drops oldest queued items when `max_queue_size` is exceeded.
    pub fn enqueue(&self, text: String, is_manual_test: bool) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            if guard.shutdown {
                return;
            }
            let max_q = guard.config.max_queue_size.clamp(1, 50);
            while guard.jobs.len() >= max_q {
                guard.jobs.pop_front();
            }
            guard.jobs.push_back(TtsJob {
                text: trimmed.to_string(),
                is_manual_test,
            });
            cvar.notify_one();
        }
    }

    /// Immediately interrupts current playback and clears all pending queued jobs.
    pub fn stop_and_clear(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.shared.0.lock() {
            guard.jobs.clear();
        }
    }

    pub fn shutdown(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock() {
            guard.jobs.clear();
            guard.shutdown = true;
            cvar.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_bounded_fifo<T>(queue: &mut VecDeque<T>, item: T, max_size: usize) {
        let cap = max_size.max(1);
        while queue.len() >= cap {
            queue.pop_front();
        }
        queue.push_back(item);
    }

    /// VOICEVOX が居ないとき、予備の声で最後まで読み上げるか（音量 0。声のデータが無ければ取得する）。
    #[test]
    #[ignore]
    fn live_backup_voice_speaks_when_voicevox_is_down() {
        let mut cfg = DiscordTtsConfig::default();
        cfg.voicevox.base_url = "http://127.0.0.1:18098".into();
        cfg.voicevox.auto_launch = false;
        cfg.voicevox.volume_scale = 0.0;
        for backup in [true, false] {
            cfg.backup_voice = backup;
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let queue = TtsQueueController::spawn(cfg.clone(), move |s| {
                let _ = tx.lock().unwrap().send(s);
            });
            queue.enqueue("はい".into(), false);
            let first = rx.recv_timeout(Duration::from_secs(90)).expect("status");
            println!("backup={backup}: {first:?}");
            assert_eq!(first.speaking, backup);
            assert!(!first.connected);
            assert_eq!(first.last_error.unwrap().contains("予備の声で"), backup);
            queue.shutdown();
        }
    }

    #[test]
    fn fifo_queue_drops_oldest_when_exceeding_max_size() {
        let mut q = VecDeque::new();
        for i in 1..=7 {
            push_bounded_fifo(&mut q, i, 5);
        }
        let items: Vec<i32> = q.into_iter().collect();
        assert_eq!(items, vec![3, 4, 5, 6, 7]);
    }
}
