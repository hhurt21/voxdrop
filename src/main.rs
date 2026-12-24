// VoxDrop エントリポイント:
// - tao + wry メインウィンドウ & 透過ミニHUDオーバーレイ & システムトレイ常駐
// - Windows 起動時自動起動（HKCU\...\Run、デフォルトOFF）
// - 純Rust RNNoise 高性能ノイズキャンセリング + 85Hzハイパス + VAD
// - sherpa-onnx-c-api.dll メモリ常駐による超高速オフライン日本語STT（単体EXE自己展開対応）
// - Discord 宛先指定（チャンネルID/DM/ユーザーID/Webhook）＆ 合言葉・フレンド名呼び出し複数候補確認フロー
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod jsonm;
mod ssort;
mod audio;
mod automation;
mod autostart;
mod config;
mod gpu_diag;
mod hotkey;
mod ipc;
mod app_core;
#[cfg(not(feature = "ui-gpui"))]
mod shell_wry;
#[cfg(not(feature = "ui-gpui"))]
mod ui_wry;
#[cfg(feature = "ui-gpui")]
mod ui_gpui;
mod notification;
mod processor;
mod read_schedule;
mod runtime;
mod sound;
mod stats;
mod stt;
mod tray;
mod tts;

use audio::capture::{list_input_devices, AudioController};
use audio::AudioEvent;
use automation::discord;
use automation::input::KeyAction;
use automation::uia;
use config::{
    ActivationMode, AppConfig, DictionaryEntry, DiscordTarget, DiscordTargetKind, GameProfile,
    GuardConfig, InputMode, NoiseEngineKind, SpeechStyle, TextFilterConfig,
};
use hotkey::{HotkeyAction, HotkeyManager};
use ipc::{
    BackendEvent, ClientCommand, ScannedChannelDto, UtteranceDiagnosticDto, VoicevoxSpeakerDto,
};
use notification::{NotificationController, NotificationEvent};
use processor::commands::{
    parse_confirmation_reply, parse_countdown_cancel, parse_special_voice_action,
    ConfirmationReply, SpecialVoiceAction, TargetSwitchAction, VoiceCommand,
};
use sound::{SoundKind, SoundPlayer};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use stt::{SttEngine, TranscribeContext};
use tray::{TrayAction, TrayManager, TrayState};
use tts::queue::{TtsQueueController, TtsStatusUpdate};
use tts::voicevox::{VoicevoxClient, VoicevoxSpeaker};
use app_core::{UiSink, UiTargets, WindowHost};

/// ワーカー・トレイ・ホットキーからイベントループへ UserEvent を送る口（tao 版 / GPUI 版で中身が違う）
type Proxy = app_core::EventProxy<UserEvent>;

// 画面の土台（窓・イベントループ）。既定は tao + wry、`ui-gpui` feature で GPUI 版。
#[cfg(not(feature = "ui-gpui"))]
use shell_wry as shell;
#[cfg(feature = "ui-gpui")]
use ui_gpui as shell;

struct BootLoadingEngine;
impl SttEngine for BootLoadingEngine {
    fn name(&self) -> String {
        "モデル読み込み中...".into()
    }
    fn device_name(&self) -> String {
        "初期化中...".into()
    }
    fn is_ready(&self) -> bool {
        false
    }
    fn transcribe(&self, _samples_16k: &[f32]) -> Result<String, String> {
        Err("STTモデルを初期化中です。数秒お待ちください。".into())
    }
}

pub(crate) enum UserEvent {
    /// WebView の JS から届く操作（JSON）
    #[cfg_attr(feature = "ui-gpui", allow(dead_code))]
    Ipc(String),
    /// 画面から型のまま届く操作（GPUI 版。wry 版は JSON の Ipc を使う）
    #[allow(dead_code)]
    Command(ClientCommand),
    /// メイン画面の×（閉じる）
    MainCloseRequested,
    /// ミニ HUD が閉じられた（GPUI 版の HUD には閉じるボタンが無い）
    #[cfg_attr(feature = "ui-gpui", allow(dead_code))]
    OverlayCloseRequested,
    /// トレイのアイコンを作れなかったときの作り直し（last = これが最後の回）
    RetryTray { last: bool },
    /// ミニ HUD が動かされた（物理座標）
    OverlayMoved { x: i32, y: i32 },
    Tray(TrayAction),
    Hotkey(HotkeyAction),
    Audio(AudioEvent),
    SttEngineLoaded {
        epoch: u64,
        engine: Arc<dyn SttEngine>,
        runtime_dir: Option<PathBuf>,
        error: Option<String>,
    },
    ModelDeleted {
        deleted_was_llm: bool,
        config_before: AppConfig,
        result: Result<u64, String>,
    },
    TranscriptReady {
        samples_16k: Vec<f32>,
        duration_sec: f32,
        peak_dbfs: f32,
        infer_ms: u64,
        rtf: f32,
        engine_label: String,
        device_name: String,
        low_conf_spans: Vec<(usize, usize)>,
        speaker_similarity: Option<f32>,
        speaker_rejected: bool,
        result: Result<String, String>,
    },
    ThreeStageBenchDone(stats::ThreeStageBenchmarkReport),
    BenchSuiteDone {
        results: Vec<stats::BenchmarkCaseResult>,
        avg_similarity: f32,
    },
    AutoTunerDone(Result<stats::AutoTunerProposal, String>),
    SpeakerEnrollDone(Result<audio::speaker_id::SpeakerProfile, String>),
    AbCompareDone {
        id: u64,
        engine_label: String,
        device_name: String,
        infer_ms: u64,
        rtf: f32,
        result: Result<String, String>,
    },
    SendCountdownTick {
        id: u64,
        remaining_ms: u64,
        total_ms: u64,
    },
    SendCountdownFire {
        id: u64,
    },
    SendCountdownCancelEsc {
        id: u64,
    },
    ModelDownloadProgress {
        model_id: String,
        progress: u8,
        message: String,
        done: bool,
        ok: bool,
    },
    UrlHealthCheckDone(Vec<stt::catalog::ModelUrlHealthDto>),
    OnlineCatalogSyncDone(Result<(usize, usize, String), String>),
    ModelsDiscoveredDone(Result<stt::catalog::ModelDiscoveryReport, String>),
    HttpAsrHealthDone(Result<String, String>),
    LlmHealthDone(Result<String, String>),
    LlmSampleDone {
        ok: bool,
        input: String,
        output: String,
        elapsed_ms: u64,
        error: Option<String>,
    },
    PhaseUpdate(String),
    StreamingPreviewReady(String),
    AppUpdateFound {
        latest_tag: String,
        url: String,
    },
    ActiveWindowChanged {
        process: String,
        target_active: bool,
    },
    DiscordUrlCopied {
        url: String,
        is_dm: bool,
        guild_id: String,
        channel_id: String,
    },
    DiscordUiScanDone(Result<uia::DiscordUiScan, String>),
    DiscordBotSyncDone(Result<discord::BotSyncData, String>),
    AutomationResult {
        ok: bool,
        action: String,
        message: String,
    },
    TtsStatus(TtsStatusUpdate),
    Notification(NotificationEvent),
    VoicevoxHealthDone(Result<String, String>),
    VoicevoxSpeakersDone(Result<Vec<VoicevoxSpeaker>, String>),
    MecariInstallProgress {
        progress: u8,
        message: String,
        done: bool,
        ok: bool,
    },
    MecariPreviewDone {
        ok: bool,
        text: String,
        kana: String,
        message: String,
    },
}

enum SttWorkerMsg {
    Transcribe {
        samples: Vec<f32>,
        ctx: TranscribeContext,
        accuracy: config::AccuracyPipelineConfig,
        noise_stt: NoiseEngineKind,
        dpdfnet_limit_db: f32,
        stt_cfg: config::SttConfig,
        runtime_dir: Option<PathBuf>,
        recent_msgs: Vec<String>,
        target_label: String,
        game_name: Option<String>,
        dict: Vec<DictionaryEntry>,
        speech_style: SpeechStyle,
        speaker_profile: Option<audio::speaker_id::SpeakerProfile>,
        personal_ngram: Option<processor::ngram::PersonalNgramModel>,
    },
    TranscribePreview {
        samples: Vec<f32>,
        ctx: TranscribeContext,
    },
    ReloadEngine(Arc<dyn SttEngine>),
    UpdatePromptHints(String),
    ClearCaches,
    UnloadAll,
    UnloadAllSync(mpsc::Sender<()>),
    Shutdown,
}

static AB_ENGINE_CACHE: Mutex<Option<(String, Arc<dyn SttEngine>)>> = Mutex::new(None);

#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

fn current_local_hms() -> String {
    let (_, _, st) = current_local_time_raw();
    format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second)
}

fn current_local_ymd_hour() -> (String, u8) {
    let (ymd, hour, _) = current_local_time_raw();
    (ymd, hour)
}

fn current_local_time_raw() -> (String, u8, WinSystemTime) {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut WinSystemTime);
    }
    let mut st = WinSystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    (
        format!("{:04}-{:02}-{:02}", st.year, st.month, st.day),
        st.hour as u8,
        st,
    )
}

pub fn compute_peak_dbfs(samples: &[f32]) -> f32 {
    let peak = samples
        .iter()
        .fold(0.0f32, |acc, &s| acc.max(s.abs()));
    if peak < 1e-5 {
        -96.0
    } else {
        (20.0 * peak.log10()).clamp(-96.0, 0.0)
    }
}

pub fn find_matching_game_profile<'a>(
    process: &str,
    profiles: &'a [GameProfile],
) -> Option<&'a GameProfile> {
    let proc_trim = process.trim();
    if proc_trim.is_empty() {
        return None;
    }
    profiles.iter().find(|p| {
        p.enabled
            && p.process_names
                .iter()
                .any(|n| !n.trim().is_empty() && n.trim().eq_ignore_ascii_case(proc_trim))
    })
}

pub fn merge_profile_filter(
    base: &TextFilterConfig,
    profile: Option<&GameProfile>,
) -> TextFilterConfig {
    let mut merged = base.clone();
    if let Some(p) = profile {
        for entry in &p.dictionary {
            if !entry.from.trim().is_empty() {
                merged.dictionary.push(entry.clone());
            }
        }
    }
    merged
}

/// 発話の音声に含まれる、話す前（pre-roll）と話し終わりの無音のおおよその長さ。
const VAD_MARGIN_SEC: f32 = 0.7;

fn build_stt_prompt_hints(cfg: &AppConfig, active_profile: Option<&GameProfile>) -> String {
    build_stt_prompt_hints_with_ctx(cfg, active_profile, &[], None)
}

fn build_stt_prompt_hints_with_ctx(
    cfg: &AppConfig,
    active_profile: Option<&GameProfile>,
    recent_msgs: &[String],
    active_target_label: Option<&str>,
) -> String {
    let mut terms: Vec<String> = Vec::new();
    let mut push_term = |s: &str| {
        let t = s.trim();
        if t.is_empty() || (t.starts_with(':') && t.ends_with(':')) {
            return;
        }
        if !terms.iter().any(|existing| existing == t) {
            terms.push(t.to_string());
        }
    };

    for s in ["Discord", "DM", "通話", "ミュート", "テスト"] {
        push_term(s);
    }
    if let Some(lbl) = active_target_label {
        push_term(lbl);
    }
    if let Some(p) = active_profile {
        push_term(&p.name);
        for d in &p.dictionary {
            push_term(&d.to);
        }
    }
    for d in &cfg.speech_habits {
        push_term(&d.to);
    }
    for s in cfg
        .commands
        .send
        .iter()
        .chain(cfg.commands.clear_all.iter())
        .chain(cfg.commands.undo.iter())
        .chain(cfg.commands.newline.iter())
    {
        push_term(s);
    }
    for d in &cfg.filter.dictionary {
        push_term(&d.to);
    }
    for tgt in cfg.discord_targets.targets.iter().take(6) {
        push_term(&tgt.name);
        if let Some(p) = tgt.passphrases.first() {
            push_term(p);
        }
    }
    if cfg.stt.accuracy.context_prompt_injection && !recent_msgs.is_empty() {
        let joined: String = recent_msgs.iter().rev().take(3).cloned().collect::<Vec<_>>().join(" ");
        for kw in processor::phonetic::extract_keywords_for_prompt(&joined, 8) {
            push_term(&kw);
        }
        for msg in recent_msgs.iter().rev().take(1) {
            let short: String = msg.chars().take(18).collect();
            push_term(&short);
        }
    }

    let mut out = String::new();
    for term in terms {
        let add_len = term.chars().count() + if out.is_empty() { 0 } else { 1 };
        if out.chars().count() + add_len > 200 {
            break;
        }
        if !out.is_empty() {
            out.push('、');
        }
        out.push_str(&term);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmFollowUp {
    Chat,
    VoiceCall,
    VoiceChannel,
}

#[derive(Debug, Clone)]
enum PendingConfirmation {
    RegisteredCandidates {
        query: String,
        candidates: Vec<DiscordTarget>,
        index: usize,
        deferred_text: String,
        deferred_cmd: Option<VoiceCommand>,
        follow_up: ConfirmFollowUp,
    },
    QuickSwitcher {
        query: String,
        index: usize,
        deferred_text: String,
        deferred_cmd: Option<VoiceCommand>,
        follow_up: ConfirmFollowUp,
    },
}

impl PendingConfirmation {
    fn prompt_event(&self) -> BackendEvent {
        match self {
            Self::RegisteredCandidates {
                query,
                candidates,
                index,
                follow_up,
                ..
            } => {
                let current = &candidates[*index];
                let label = discord::target_display_label(Some(current));
                let has_next = candidates.len() > 1;
                let question = match follow_up {
                    ConfirmFollowUp::VoiceCall => format!(
                        "発信確認 ({}/{}): 「{}」に電話をかけますか？",
                        index + 1,
                        candidates.len(),
                        label
                    ),
                    ConfirmFollowUp::VoiceChannel => format!(
                        "参加確認 ({}/{}): 「{}」に入りますか？",
                        index + 1,
                        candidates.len(),
                        label
                    ),
                    ConfirmFollowUp::Chat => format!(
                        "確認 ({}/{}): 「{}」で合っていますか？",
                        index + 1,
                        candidates.len(),
                        label
                    ),
                };
                BackendEvent::ConfirmationPrompt {
                    active: true,
                    has_next,
                    title: question,
                    subtitle: if has_next {
                        format!(
                            "検索「{}」 — 「はい」で確定 ・ 「違う/次」で別の候補 ・ 「いいえ」でキャンセル",
                            query
                        )
                    } else {
                        format!(
                            "検索「{}」 — 「はい」で確定 ・ 「いいえ」でキャンセル（このまま通常の会話・操作も可能です）",
                            query
                        )
                    },
                }
            }
            Self::QuickSwitcher {
                query,
                index,
                follow_up,
                ..
            } => match follow_up {
                ConfirmFollowUp::VoiceCall => BackendEvent::ConfirmationPrompt {
                    active: true,
                    has_next: true,
                    title: format!(
                        "Discord検索「{}」({}番目) この人に電話をかけますか？",
                        query, index
                    ),
                    subtitle: "「はい」でDMを開いて通話開始 ・ 「違う/次」で別の候補 ・ 「いいえ」でキャンセル"
                        .into(),
                },
                ConfirmFollowUp::VoiceChannel => BackendEvent::ConfirmationPrompt {
                    active: true,
                    has_next: true,
                    title: format!(
                        "ボイスチャンネル検索「{}」({}番目) ここに入りますか？",
                        query, index
                    ),
                    subtitle: "「はい」でボイスチャンネル参加 ・ 「違う/次」で別の候補 ・ 「いいえ」でキャンセル"
                        .into(),
                },
                ConfirmFollowUp::Chat => BackendEvent::ConfirmationPrompt {
                    active: true,
                    has_next: true,
                    title: format!(
                        "Discord検索「{}」({}番目) この人で合っていますか？",
                        query, index
                    ),
                    subtitle: "「はい」でDM入力欄へ ・ 「違う/次」で別の似た名前へ ・ 「いいえ」でキャンセル"
                        .into(),
                },
            },
        }
    }
}

#[derive(Clone)]
struct UtteranceDiagnostic {
    id: u64,
    timestamp: String,
    samples_16k: Vec<f32>,
    duration_sec: f32,
    peak_dbfs: f32,
    infer_ms: u64,
    rtf: f32,
    device_name: String,
    engine_label: String,
    raw_text: String,
    final_text: String,
    speaker_similarity: Option<f32>,
}

impl UtteranceDiagnostic {
    fn to_dto(&self) -> UtteranceDiagnosticDto {
        UtteranceDiagnosticDto {
            id: self.id,
            timestamp: self.timestamp.clone(),
            duration_sec: self.duration_sec,
            peak_dbfs: self.peak_dbfs,
            infer_ms: self.infer_ms,
            rtf: self.rtf,
            device_name: self.device_name.clone(),
            engine_label: self.engine_label.clone(),
            raw_text: self.raw_text.clone(),
            final_text: self.final_text.clone(),
            speaker_similarity: self.speaker_similarity,
        }
    }
}

struct PendingSendCountdown {
    id: u64,
    text: String,
    press_enter: bool,
    action: &'static str,
    cancel_flag: Arc<AtomicBool>,
}

struct AppState {
    config: AppConfig,
    config_path: PathBuf,
    runtime_dir: Option<PathBuf>,
    shared_guard: Arc<RwLock<GuardConfig>>,
    clipboard_watch_flag: Arc<AtomicBool>,
    stt_ready: bool,
    stt_engine_name: String,
    stt_device_name: String,
    last_infer_ms: u64,
    last_rtf: f32,
    listening: bool,
    sleeping: bool,
    recognizing: bool,
    ptt_active: bool,
    listening_before_ptt: bool,
    target_active: bool,
    active_process: String,
    active_game_profile_id: Option<String>,
    overlay_visible: bool,
    draft_segments: Vec<String>,
    direct_history_lengths: Vec<usize>,
    last_direct_utterance: String,
    pending_confirm: Option<PendingConfirmation>,
    pending_countdown: Option<PendingSendCountdown>,
    next_countdown_id: u64,
    recent_utterances: VecDeque<UtteranceDiagnostic>,
    next_diag_id: u64,
    phase: String,
    panic_mode: bool,
    night_mode_active: bool,
    eco_mode_active: bool,
    vram_eco_offloaded: bool,
    recent_sent_texts: VecDeque<(String, Instant)>,
    last_dm_sender_info: Option<(String, Instant)>,
    last_cancelled_raw: Option<(String, Instant)>,
    calibration_wizard_active: bool,
    /// 軽量版の初回起動で、既定の音声認識モデルを自動ダウンロード中か
    first_run_model_download: bool,
    /// Mecari（読み・アクセント予測）のファイルをダウンロード中か（v1.10.0）
    mecari_installing: bool,
    /// DM 読み上げと共有する Mecari（v1.10.1: 音韻置換の読み補完にも使う。二重に読み込まない）
    mecari_shared: Option<Arc<Mutex<tts::mecari::MecariEngine>>>,
    stats: stats::StatsStore,
    stats_path: PathBuf,
    bench_cases: Vec<stats::BenchmarkCase>,
    win_poll_ticks: u32,
    model_health_map: std::collections::BTreeMap<String, stt::catalog::ModelUrlHealthDto>,
    last_preset_snapshot: Option<stt::catalog::PresetRollbackSnapshot>,
    personal_ngram: processor::ngram::PersonalNgramModel,
    ngram_path: PathBuf,
    speaker_profile: Option<audio::speaker_id::SpeakerProfile>,
    speaker_profile_path: PathBuf,
    speaker_enroll_active: bool,
    speaker_enroll_buf: Vec<f32>,
    pending_low_conf_spans: Vec<(usize, usize)>,
    /// 測定・声紋登録・滑舌診断のためだけに録音を ON にしたか（終わったら OFF へ戻す）
    auto_listen: bool,
    /// 最後に前面だった、VoxDrop 以外のプロセス
    last_external_process: String,
    /// 次の設定保存が成功したときに出す文（既定は「設定を保存しました」）
    pending_save_message: Option<String>,
    /// 実行中のベンチマークの種類（"bench" / "bench3" / "tuner"）
    bench_running: Option<&'static str>,
}

impl AppState {
    fn new(mut config: AppConfig, config_path: PathBuf) -> Self {
        // Keep config auto_start synchronized with actual Windows Registry state
        config.auto_start = autostart::is_auto_start_enabled();
        let overlay_visible = config.overlay.enabled;
        let shared_guard = Arc::new(RwLock::new(config.guard.clone()));
        let clipboard_watch_flag =
            Arc::new(AtomicBool::new(config.discord_integration.clipboard_url_watch));
        let (target_active, active_process) = automation::check_target(&config.guard);
        let active_game_profile_id =
            find_matching_game_profile(&active_process, &config.game_profiles)
                .map(|p| p.id.clone());
        let stats_path = stats::StatsStore::default_path();
        let stats = stats::StatsStore::load_from(&stats_path);
        let bench_cases = stats::load_benchmark_cases(&stats::bench_dir());
        let ngram_path = processor::ngram::PersonalNgramModel::default_path();
        let personal_ngram = processor::ngram::PersonalNgramModel::load_from(&ngram_path);
        let speaker_profile_path = audio::speaker_id::SpeakerProfile::default_path();
        let speaker_profile = audio::speaker_id::SpeakerProfile::load_from(&speaker_profile_path);
        Self {
            config,
            config_path,
            runtime_dir: None,
            shared_guard,
            clipboard_watch_flag,
            stt_ready: false,
            stt_engine_name: "モデル読み込み中...".into(),
            stt_device_name: "初期化中...".into(),
            last_infer_ms: 0,
            last_rtf: 0.0,
            listening: false,
            sleeping: false,
            recognizing: false,
            ptt_active: false,
            listening_before_ptt: false,
            target_active,
            active_process,
            active_game_profile_id,
            overlay_visible,
            draft_segments: Vec::new(),
            direct_history_lengths: Vec::new(),
            last_direct_utterance: String::new(),
            pending_confirm: None,
            pending_countdown: None,
            next_countdown_id: 1,
            recent_utterances: VecDeque::with_capacity(5),
            next_diag_id: 1,
            phase: "idle".into(),
            panic_mode: false,
            night_mode_active: false,
            eco_mode_active: false,
            vram_eco_offloaded: false,
            recent_sent_texts: VecDeque::with_capacity(10),
            last_dm_sender_info: None,
            last_cancelled_raw: None,
            calibration_wizard_active: false,
            first_run_model_download: false,
            mecari_installing: false,
            mecari_shared: None,
            stats,
            stats_path,
            bench_cases,
            win_poll_ticks: 0,
            model_health_map: std::collections::BTreeMap::new(),
            last_preset_snapshot: None,
            personal_ngram,
            ngram_path,
            speaker_profile,
            speaker_profile_path,
            speaker_enroll_active: false,
            speaker_enroll_buf: Vec::new(),
            pending_low_conf_spans: Vec::new(),
            auto_listen: false,
            last_external_process: String::new(),
            pending_save_message: None,
            bench_running: None,
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(AppConfig::app_data_dir)
    }

    fn recent_sent_strings(&self) -> Vec<String> {
        let now = Instant::now();
        self.recent_sent_texts
            .iter()
            .filter(|(_, ts)| now.duration_since(*ts) <= Duration::from_secs(30))
            .map(|(s, _)| s.clone())
            .collect()
    }

    fn record_sent_text(&mut self, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        if self.recent_sent_texts.len() >= 10 {
            self.recent_sent_texts.pop_front();
        }
        self.recent_sent_texts.push_back((t.to_string(), Instant::now()));
        if self.config.stt.accuracy.personal_ngram_enabled {
            self.personal_ngram.observe_text(t);
            self.personal_ngram.save_to(&self.ngram_path);
        }
    }

    fn active_profile(&self) -> Option<&GameProfile> {
        let id = self.active_game_profile_id.as_deref()?;
        self.config
            .game_profiles
            .iter()
            .find(|p| p.enabled && p.id == id)
    }

    fn effective_guard(&self) -> GuardConfig {
        let mut g = self.config.guard.clone();
        if let Some(p) = self.active_profile() {
            if let Some(sm) = p.send_method {
                g.send_method = sm;
            }
        }
        g
    }

    fn effective_vad_for_worker(&self) -> config::VadConfig {
        let mut vad = self.config.vad.clone();
        if self.night_mode_active {
            vad.threshold = vad.threshold.min(0.008);
            vad.silence_ms = vad.silence_ms.max(800);
        }
        vad
    }

    fn effective_tts_for_worker(&self) -> config::DiscordTtsConfig {
        let mut tts = self.config.discord_tts.clone();
        if self.night_mode_active {
            tts.voicevox.volume_scale =
                (tts.voicevox.volume_scale * self.config.night_mode.tts_volume_scale).clamp(0.05, 2.0);
        }
        tts
    }

    fn effective_filter(&self) -> TextFilterConfig {
        let mut f = merge_profile_filter(&self.config.filter, self.active_profile());
        for h in &self.config.speech_habits {
            // 以前の版が覚えてしまった、読みの似ていない組は使わない
            if !processor::phonetic::is_plausible_habit(&h.from, &h.to) {
                continue;
            }
            if !h.from.trim().is_empty() {
                f.dictionary.push(h.clone());
            }
        }
        f
    }

    fn effective_phase(&self) -> String {
        if self.pending_countdown.is_some() {
            "countdown".into()
        } else if self.phase == "rescuing" && self.recognizing {
            "rescuing".into()
        } else if self.recognizing {
            "recognizing".into()
        } else if self.listening && !self.sleeping {
            "listening".into()
        } else {
            "idle".into()
        }
    }

    fn sync_guard(&self) {
        let eff = self.effective_guard();
        if let Ok(mut g) = self.shared_guard.write() {
            *g = eff;
        }
    }

    fn push_diagnostic(
        &mut self,
        samples_16k: Vec<f32>,
        duration_sec: f32,
        peak_dbfs: f32,
        infer_ms: u64,
        rtf: f32,
        device_name: String,
        engine_label: String,
        raw_text: String,
        final_text: String,
        speaker_similarity: Option<f32>,
    ) {
        let id = self.next_diag_id;
        self.next_diag_id += 1;
        if self.recent_utterances.len() >= 5 {
            self.recent_utterances.pop_back();
        }
        self.recent_utterances.push_front(UtteranceDiagnostic {
            id,
            timestamp: current_local_hms(),
            samples_16k,
            duration_sec,
            peak_dbfs,
            infer_ms,
            rtf,
            device_name,
            engine_label,
            raw_text,
            final_text,
            speaker_similarity,
        });
    }

    fn diagnostic_dtos(&self) -> Vec<UtteranceDiagnosticDto> {
        self.recent_utterances.iter().map(|d| d.to_dto()).collect()
    }

    fn speaker_profile_status(&self, model_installed: bool, message: String) -> BackendEvent {
        BackendEvent::SpeakerProfileStatus {
            enrolled: self.speaker_profile.is_some(),
            model_installed,
            enrolling: self.speaker_enroll_active,
            sample_seconds: self
                .speaker_profile
                .as_ref()
                .map(|p| p.sample_seconds)
                .unwrap_or(0.0),
            created_at: self
                .speaker_profile
                .as_ref()
                .map(|p| p.created_at.clone())
                .unwrap_or_default(),
            message,
        }
    }

    fn active_discord_target(&self) -> Option<DiscordTarget> {
        self.config.discord_targets.active_target().cloned()
    }

    fn append_draft(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.draft_segments.push(text.to_string());
    }

    fn draft_text(&self) -> String {
        processor::japanese_fix::join_utterances_smart(
            &self.draft_segments,
            self.config.filter.auto_punctuation,
            self.config.filter.auto_newline,
            self.config.filter.auto_space,
            self.config.filter.strip_punctuation,
        )
    }

    fn tray_state(&self) -> TrayState {
        if !self.listening {
            TrayState::Muted
        } else if self.sleeping {
            TrayState::Sleeping
        } else if self.recognizing {
            TrayState::Speaking
        } else {
            TrayState::Listening
        }
    }

    fn status_event(&self) -> BackendEvent {
        let active_target = self.config.discord_targets.active_target();
        BackendEvent::StatusChanged {
            listening: self.listening,
            sleeping: self.sleeping,
            recognizing: self.recognizing,
            target_active: self.target_active,
            active_process: self.active_process.clone(),
            input_mode: self.config.input_mode,
            activation_mode: self.config.activation_mode,
            overlay_visible: self.overlay_visible,
            stt_ready: self.stt_ready,
            stt_engine: self.stt_engine_name.clone(),
            stt_device: self.stt_device_name.clone(),
            last_infer_ms: self.last_infer_ms,
            last_rtf: self.last_rtf,
            rnnoise_enabled: self.config.noise_cancel.enabled,
            active_discord_target_id: active_target.map(|t| t.id.clone()),
            active_discord_target_label: discord::target_display_label(active_target),
            active_profile: self.active_profile().map(|p| p.name.clone()),
            phase: self.effective_phase(),
            panic_mode: self.panic_mode,
            target_locked: self.config.guard.target_locked,
            noise_vad_engine: self.config.noise_cancel.vad_engine_name().into(),
            noise_stt_engine: self.config.noise_cancel.stt_engine_name().into(),
            night_mode_active: self.night_mode_active,
            eco_mode_active: self.eco_mode_active || self.vram_eco_offloaded,
            portable_mode: AppConfig::portable_dir().is_some(),
        }
    }
}

fn emit_mecari_status(state: &AppState, tts_ctrl: &TtsQueueController, ui: &UiSink) {
    let st = tts_ctrl.mecari_status();
    ui.emit(
        &BackendEvent::MecariStatus {
            installed: st.installed,
            loaded: st.loaded,
            installing: state.mecari_installing,
            memory_mb: st.memory_bytes as f32 / (1024.0 * 1024.0),
            dir: st.dir,
        },
    );
}

fn clear_confirmation_ui(ui: &UiSink) {
    ui.emit_all(
        &BackendEvent::ConfirmationPrompt {
            active: false,
            has_next: false,
            title: String::new(),
            subtitle: String::new(),
        },
    );
}

fn spawn_voicevox_autostart(
    base_url: String,
    exe_path: String,
    proxy: Proxy,
) {
    thread::spawn(move || {
        match tts::launcher::ensure_running(&base_url, &exe_path) {
            Ok(_) => {
                let client = VoicevoxClient::new();
                if let Ok(ver) = client.check_health(&base_url) {
                    let _ = proxy.send_event(UserEvent::VoicevoxHealthDone(Ok(ver)));
                }
                if let Ok(speakers) = client.get_speakers(&base_url) {
                    let _ = proxy.send_event(UserEvent::VoicevoxSpeakersDone(Ok(speakers)));
                }
            }
            Err(err) => {
                let _ = proxy.send_event(UserEvent::VoicevoxHealthDone(Err(err)));
            }
        }
    });
}

fn spawn_http_asr_autostart(
    http_cfg: config::HttpAsrConfig,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let res = stt::http_asr::ensure_http_asr_running(&http_cfg);
        let _ = proxy.send_event(UserEvent::HttpAsrHealthDone(res));
    });
}

fn spawn_stt_worker(
    initial_engine: Arc<dyn SttEngine>,
    proxy: Proxy,
) -> mpsc::Sender<SttWorkerMsg> {
    let (tx, rx) = mpsc::channel::<SttWorkerMsg>();
    thread::spawn(move || {
        let mut engine = initial_engine;
        let mut denoiser_cache: Option<(String, Option<Arc<stt::sherpa_ffi::ResidentSherpaDenoiser>>)> =
            None;
        let mut speaker_cache: Option<(String, Option<Arc<stt::sherpa_ffi::ResidentSpeakerExtractor>>)> =
            None;
        let mut secondary_cache: Option<(String, Arc<dyn SttEngine>)> = None;

        let mut llm_failing = false;
        let mut pending: Option<SttWorkerMsg> = None;
        loop {
            let mut msg = match pending.take() {
                Some(m) => m,
                None => match rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                },
            };
            // Drop stale streaming previews if a newer preview or a final utterance/control message is already queued.
            if matches!(msg, SttWorkerMsg::TranscribePreview { .. }) {
                let mut superseded = false;
                while let Ok(next) = rx.try_recv() {
                    if matches!(next, SttWorkerMsg::TranscribePreview { .. }) {
                        msg = next;
                    } else {
                        pending = Some(next);
                        superseded = true;
                        break;
                    }
                }
                if superseded {
                    continue;
                }
            }
            match msg {
                SttWorkerMsg::Transcribe {
                    samples,
                    ctx,
                    accuracy,
                    noise_stt,
                    dpdfnet_limit_db,
                    stt_cfg,
                    runtime_dir,
                    recent_msgs,
                    target_label,
                    game_name,
                    dict,
                    speech_style,
                    speaker_profile,
                    personal_ngram,
                } => {
                    let duration_sec = samples.len() as f32 / 16_000.0;
                    let peak_dbfs = compute_peak_dbfs(&samples);
                    let t0 = Instant::now();

                    // Layer 1 (#21): Standalone STT-path Neural Speech Enhancement (DPDFNet / GTCRN)
                    let denoised_samples = if noise_stt != NoiseEngineKind::Rnnoise
                        && noise_stt != NoiseEngineKind::OffHpf
                    {
                        let d_key = format!(
                            "{}|{}|{:.1}",
                            noise_stt.as_str(),
                            stt_cfg.model_dir,
                            dpdfnet_limit_db
                        );
                        let den_opt = match denoiser_cache {
                            Some((ref k, ref d)) if k == &d_key => d.clone(),
                            _ => {
                                let loaded = stt::local::discover_stt_denoiser(
                                    noise_stt,
                                    &stt_cfg,
                                    runtime_dir.as_deref(),
                                    dpdfnet_limit_db,
                                );
                                denoiser_cache = Some((d_key, loaded.clone()));
                                loaded
                            }
                        };
                        if let Some(ref den) = den_opt {
                            den.denoise(&samples, 16_000).unwrap_or_else(|_| samples.clone())
                        } else {
                            samples.clone()
                        }
                    } else {
                        samples.clone()
                    };

                    // Layer 1.5 (#8): Own Voiceprint Speaker Verification Filter (optional)
                    let mut speaker_similarity: Option<f32> = None;
                    if accuracy.speaker_verify_enabled {
                        if let Some(ref prof) = speaker_profile {
                            let s_key = format!("{}|{}", stt_cfg.model_dir, accuracy.speaker_model_file);
                            let spk_opt = match speaker_cache {
                                Some((ref k, ref e)) if k == &s_key => e.clone(),
                                _ => {
                                    let loaded = stt::local::discover_speaker_extractor(
                                        &stt_cfg,
                                        runtime_dir.as_deref(),
                                        &accuracy.speaker_model_file,
                                    );
                                    speaker_cache = Some((s_key, loaded.clone()));
                                    loaded
                                }
                            };
                            if let Some(ref spk) = spk_opt {
                                if let Ok(sim) = audio::speaker_id::verify_speaker_similarity(
                                    spk.as_ref(),
                                    prof,
                                    &denoised_samples,
                                ) {
                                    speaker_similarity = Some(sim);
                                    if sim < accuracy.speaker_verify_threshold {
                                        let infer_ms = t0.elapsed().as_millis() as u64;
                                        let rtf = if duration_sec > 0.01 {
                                            (infer_ms as f32 / 1000.0) / duration_sec
                                        } else {
                                            0.0
                                        };
                                        if proxy
                                            .send_event(UserEvent::TranscriptReady {
                                                samples_16k: samples,
                                                duration_sec,
                                                peak_dbfs,
                                                infer_ms,
                                                rtf,
                                                engine_label: engine.name(),
                                                device_name: engine.device_name(),
                                                low_conf_spans: Vec::new(),
                                                speaker_similarity: Some(sim),
                                                speaker_rejected: true,
                                                result: Ok(String::new()),
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                    }

                    // Layer 2 (#1): WSOLA pitch-preserving slow stretch when speech is fast
                    let tempo = crate::audio::enhance::estimate_speech_tempo_score(&denoised_samples);
                    let use_wsola = accuracy.wsola_enabled
                        && (ctx.preset == config::ConversationPreset::Fast
                            || (accuracy.wsola_auto_fast && tempo >= 4.2));
                    let wsola_input = if use_wsola && (accuracy.wsola_rate - 1.0).abs() > 0.02 {
                        crate::audio::enhance::wsola_time_stretch(&denoised_samples, accuracy.wsola_rate)
                    } else {
                        denoised_samples.clone()
                    };

                    // Layer 2+4 (#35 + #38 + #2): Overlap chunking + Beam Search + Per-token Probabilities
                    let primary_res = if accuracy.overlap_chunking_enabled {
                        stt::ensemble::transcribe_with_overlap_confidence(
                            engine.as_ref(),
                            &wsola_input,
                            &ctx,
                            accuracy.overlap_threshold_sec,
                            accuracy.overlap_sec,
                        )
                    } else {
                        engine.transcribe_with_confidence(&wsola_input, &ctx)
                    };

                    // 話した長さではありえない連呼（「送信、送信、送信。」）をここで消す
                    let speech_sec = (duration_sec - VAD_MARGIN_SEC).max(0.3);
                    let primary_res = primary_res.map(|mut r| {
                        if accuracy.stutter_cleanup {
                            let fixed = processor::repetition::collapse_impossible_repeats(
                                &r.text,
                                Some(speech_sec),
                            );
                            if fixed != r.text {
                                r.text = fixed;
                                r.tokens.clear(); // 文と位置が合わなくなるので使わない
                            }
                        }
                        r
                    });
                    let mut final_text_res: Result<String, String> =
                        primary_res.as_ref().map(|r| r.text.clone()).map_err(|e| e.clone());
                    let mut low_conf_spans: Vec<(usize, usize)> = Vec::new();
                    let mut annotated_for_llm: Option<String> = None;
                    let mut secondary_text: Option<String> = None;

                    // Layer 4 (#6, #34, #2, #3): Token confidence + Morpheme ROVER Consensus
                    if let Ok(ref p_conf) = primary_res {
                        let (ann, spans) = stt::whisper_ffi::annotate_low_confidence_tokens(
                            &p_conf.text,
                            &p_conf.tokens,
                            0.65,
                        );
                        low_conf_spans = spans;
                        if ann != p_conf.text {
                            annotated_for_llm = Some(ann);
                        }

                        let needs_rescue = accuracy.two_pass_rescue
                            && ((engine.id() == "whisper-cpp" && p_conf.avg_prob < 0.45)
                                || stt::ensemble::looks_low_confidence(&p_conf.text, duration_sec));
                        if accuracy.ultimate_ensemble || needs_rescue {
                            let _ = proxy.send_event(UserEvent::PhaseUpdate("rescuing".into()));
                            let sec_eng_id = accuracy.secondary_engine.trim();
                            let sec_key = format!(
                                "{}|{}|{}|{}|{}|{}|{}",
                                sec_eng_id,
                                stt_cfg.model_dir,
                                stt_cfg.language,
                                stt_cfg.threads,
                                stt_cfg.haas_mode,
                                stt_cfg.http_asr.base_url,
                                stt_cfg.http_asr.model
                            );
                            let sec_ready = if !sec_eng_id.is_empty() && sec_eng_id != engine.id() {
                                let cached = match secondary_cache {
                                    Some((ref k, ref e)) if k == &sec_key => Some(e.clone()),
                                    _ => {
                                        let mut sec_cfg = stt_cfg.clone();
                                        sec_cfg.engine = sec_eng_id.to_string();
                                        sec_cfg.model_file.clear();
                                        let e = stt::create_engine(&sec_cfg, runtime_dir.as_deref());
                                        if e.is_ready() {
                                            secondary_cache = Some((sec_key, e.clone()));
                                            Some(e)
                                        } else {
                                            None
                                        }
                                    }
                                };
                                cached
                            } else {
                                None
                            };

                            if let Some(sec_eng) = sec_ready {
                                if let Some(ref hints) = ctx.hotwords_prompt {
                                    sec_eng.set_prompt_hints(hints);
                                }
                                if let Ok(s_txt) = sec_eng.transcribe_with_context(&wsola_input, &ctx) {
                                    secondary_text = Some(s_txt.clone());
                                    if !accuracy.llm.enabled {
                                        let picked = stt::ensemble::reconcile_dual_candidates_word_level(
                                            p_conf,
                                            &s_txt,
                                            &dict,
                                            personal_ngram.as_ref(),
                                            duration_sec,
                                        );
                                        if picked != p_conf.text {
                                            low_conf_spans.clear();
                                            annotated_for_llm = None;
                                        }
                                        final_text_res = Ok(picked);
                                    }
                                }
                            } else if needs_rescue {
                                // Fallback rescue pass with stronger 0.85x WSOLA stretch
                                let slow_rescue =
                                    crate::audio::enhance::wsola_time_stretch(&denoised_samples, 0.85);
                                if let Ok(alt) = engine.transcribe_with_context(&slow_rescue, &ctx) {
                                    let picked = stt::ensemble::reconcile_dual_candidates_word_level(
                                        p_conf,
                                        &alt,
                                        &dict,
                                        personal_ngram.as_ref(),
                                        duration_sec,
                                    );
                                    final_text_res = Ok(picked);
                                }
                            }
                        }
                    }

                    // Layer 5 (#3, #11, #2): Local LLM Phonetic & Contextual Post-Correction with [?語句] hints
                    if accuracy.llm.enabled {
                        if let Ok(ref cur_txt) = final_text_res {
                            if !cur_txt.trim().is_empty() {
                                let _ = proxy.send_event(UserEvent::PhaseUpdate("rescuing".into()));
                                let req = stt::llm_corrector::LlmCorrectionRequest {
                                    primary_text: cur_txt,
                                    annotated_primary_text: annotated_for_llm.as_deref(),
                                    secondary_text: secondary_text.as_deref(),
                                    recent_messages: &recent_msgs,
                                    target_label: &target_label,
                                    game_name: game_name.as_deref(),
                                    dictionary: &dict,
                                    style: speech_style,
                                };
                                match stt::llm_corrector::correct_transcript_with_llm(
                                    &accuracy.llm,
                                    &req,
                                ) {
                                    Ok(llm_out) => {
                                        llm_failing = false;
                                        if llm_out != *cur_txt {
                                            low_conf_spans.clear(); // 位置は直す前の文のもの
                                        }
                                        final_text_res = Ok(llm_out);
                                    }
                                    Err(e) => {
                                        eprintln!("[voxdrop llm] 補正できませんでした: {e}");
                                        // 効いていないことに気づけるよう、止まり始めに一度だけ知らせる
                                        if !llm_failing {
                                            llm_failing = true;
                                            let _ = proxy.send_event(UserEvent::Audio(
                                                AudioEvent::Notice(format!(
                                                    "ローカルLLM補正が効いていません（{e}）。認識した文をそのまま使います。"
                                                )),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let infer_ms = t0.elapsed().as_millis() as u64;
                    let rtf = if duration_sec > 0.01 {
                        (infer_ms as f32 / 1000.0) / duration_sec
                    } else {
                        0.0
                    };
                    let engine_label = engine.name();
                    let device_name = engine.device_name();
                    if proxy
                        .send_event(UserEvent::TranscriptReady {
                            samples_16k: samples,
                            duration_sec,
                            peak_dbfs,
                            infer_ms,
                            rtf,
                            engine_label,
                            device_name,
                            low_conf_spans,
                            speaker_similarity,
                            speaker_rejected: false,
                            result: final_text_res,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                SttWorkerMsg::TranscribePreview { samples, ctx } => {
                    // Haas (--live-stdin) runs through a single stdin pipe in ~0.2-0.3s at utterance end,
                    // so skipping mid-speech previews prevents mutex stalls behind preview runs.
                    if engine.is_ready() && engine.id() != "haas-gguf" {
                        if let Ok(pv_txt) = engine.transcribe_with_context(&samples, &ctx) {
                            let clean = pv_txt.trim().to_string();
                            if !clean.is_empty() {
                                let _ = proxy.send_event(UserEvent::StreamingPreviewReady(clean));
                            }
                        }
                    }
                }
                SttWorkerMsg::ReloadEngine(new_engine) => {
                    engine = new_engine;
                }
                SttWorkerMsg::UpdatePromptHints(hints) => {
                    engine.set_prompt_hints(&hints);
                }
                SttWorkerMsg::ClearCaches => {
                    denoiser_cache = None;
                    speaker_cache = None;
                    secondary_cache = None;
                }
                SttWorkerMsg::UnloadAll => {
                    engine = Arc::new(BootLoadingEngine);
                    denoiser_cache = None;
                    speaker_cache = None;
                    secondary_cache = None;
                }
                SttWorkerMsg::UnloadAllSync(done_tx) => {
                    engine = Arc::new(BootLoadingEngine);
                    denoiser_cache = None;
                    speaker_cache = None;
                    secondary_cache = None;
                    let _ = done_tx.send(());
                }
                SttWorkerMsg::Shutdown => break,
            }
        }
    });
    tx
}

/// 軽量版（モデル非同梱）の初回起動で自動ダウンロードする既定モデル。
const FIRST_RUN_MODEL_ID: &str = "whisper-large-v3-turbo-q8";

/// Whisper を使う設定なのに Whisper モデルが1つも無いか（＝軽量版の初回起動）。
/// `"auto"` でも Haas-ja-v1.5 が導入済みならそちらを使うためダウンロード不要。
fn needs_first_run_model(cfg: &config::SttConfig, runtime_dir: Option<&std::path::Path>) -> bool {
    let mode = cfg.engine.trim().to_ascii_lowercase();
    if matches!(mode.as_str(), "" | "auto")
        && stt::haas::is_haas_ready_with_config(cfg, runtime_dir)
    {
        return false;
    }
    let uses_whisper = matches!(
        mode.as_str(),
        "" | "auto" | "whisper" | "whisper-cpp" | "whisper-cli"
    );
    uses_whisper && stt::local::list_available_ggml_models(cfg, runtime_dir).is_empty()
}

fn spawn_model_download(
    model_id: String,
    custom_url: Option<String>,
    custom_filename: Option<String>,
    state: &AppState,
    proxy: Proxy,
) -> bool {
    let resolved = stt::local::resolve_download_model_dir(
        &state.config.stt.model_dir,
        state.runtime_dir.as_deref(),
    );
    let target_dir = if model_id.starts_with("haas-ja-v1.5-")
        && resolved == stt::local::shared_models_dir()
    {
        stt::haas::haas_shared_dir()
    } else {
        resolved
    };
    let data_dir = state.data_dir();
    let key = format!("{}|{}", model_id, custom_filename.as_deref().or(custom_url.as_deref()).unwrap_or(""));
    let Some(guard) = DownloadGuard::acquire(&key) else {
        return false;
    };
    thread::spawn(move || {
        let _guard = guard;
        let res = stt::downloader::download_model_into_with_data(
            &model_id,
            custom_url.as_deref(),
            custom_filename.as_deref(),
            &target_dir,
            &data_dir,
            |mid, pct, msg| {
                let _ = proxy.send_event(UserEvent::ModelDownloadProgress {
                    model_id: mid.to_string(),
                    progress: pct,
                    message: msg.to_string(),
                    done: false,
                    ok: true,
                });
            },
        );
        let ev = match res {
            Ok(path) => UserEvent::ModelDownloadProgress {
                model_id,
                progress: 100,
                message: format!("モデル保存完了: {}", path.display()),
                done: true,
                ok: true,
            },
            Err(err) => UserEvent::ModelDownloadProgress {
                model_id,
                progress: 0,
                message: err,
                done: true,
                ok: false,
            },
        };
        let _ = proxy.send_event(ev);
    });
    true
}

static STT_LOADER_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn spawn_stt_loader(
    stt_cfg: config::SttConfig,
    existing_runtime: Option<PathBuf>,
    proxy: Proxy,
) {
    let epoch = STT_LOADER_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    thread::spawn(move || {
        let (runtime_dir, extract_err) = match existing_runtime {
            Some(dir) => (Some(dir), None),
            None => match runtime::ensure_embedded_runtime_extracted() {
                Ok(dir) => (dir, None),
                Err(err) => (None, Some(err)),
            },
        };
        let engine = stt::create_engine(&stt_cfg, runtime_dir.as_deref());
        let _ = proxy.send_event(UserEvent::SttEngineLoaded {
            epoch,
            engine,
            runtime_dir,
            error: extract_err,
        });
    });
}

fn spawn_active_window_monitor(
    shared_guard: Arc<RwLock<GuardConfig>>,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let mut last_proc = String::new();
        let mut last_allowed = false;
        let mut initialized = false;
        loop {
            let guard = shared_guard
                .read()
                .map(|g| g.clone())
                .unwrap_or_default();
            let (allowed, proc_name) = automation::check_target(&guard);
            if !initialized || proc_name != last_proc || allowed != last_allowed {
                initialized = true;
                last_proc = proc_name.clone();
                last_allowed = allowed;
                if proxy
                    .send_event(UserEvent::ActiveWindowChanged {
                        process: proc_name,
                        target_active: allowed,
                    })
                    .is_err()
                {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
}

fn spawn_clipboard_url_watcher(
    enabled: Arc<AtomicBool>,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let mut last_seen = String::new();
        loop {
            thread::sleep(Duration::from_millis(750));
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            if automation::input::was_clipboard_touched_by_self_recently(1500) {
                continue;
            }
            let Ok(mut cb) = arboard::Clipboard::new() else {
                continue;
            };
            let Ok(text) = cb.get_text() else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == last_seen {
                continue;
            }
            last_seen = trimmed.to_string();
            if let Some((is_dm, guild_id, channel_id)) = discord::parse_discord_channel_url(trimmed)
            {
                if proxy
                    .send_event(UserEvent::DiscordUrlCopied {
                        url: trimmed.to_string(),
                        is_dm,
                        guild_id,
                        channel_id,
                    })
                    .is_err()
                {
                    break;
                }
            }
        }
    });
}

fn spawn_send_for_state(
    text: String,
    press_enter: bool,
    action: &'static str,
    state: &AppState,
    proxy: Proxy,
) {
    let target = state.active_discord_target();
    let auto_nav = state.config.discord_targets.auto_navigate_on_send;
    let nav_delay = state.config.discord_targets.navigate_delay_ms;
    let guard = state.effective_guard();
    let integration = state.config.discord_integration.clone();
    thread::spawn(move || {
        let res = automation::send_to_discord_target(
            &text,
            press_enter,
            target.as_ref(),
            auto_nav,
            nav_delay,
            &guard,
            &integration,
        );
        let _ = proxy.send_event(match res {
            Ok(msg) => UserEvent::AutomationResult {
                ok: true,
                action: action.into(),
                message: msg,
            },
            Err(err) => UserEvent::AutomationResult {
                ok: false,
                action: action.into(),
                message: err,
            },
        });
    });
}

fn start_send_countdown(
    text: String,
    press_enter: bool,
    action: &'static str,
    state: &mut AppState,
    ui: &UiSink,
    proxy: Proxy,
) {
    if let Some(prev) = state.pending_countdown.take() {
        prev.cancel_flag.store(true, Ordering::SeqCst);
    }
    let id = state.next_countdown_id;
    state.next_countdown_id += 1;
    let total_ms = state.config.send_countdown.duration_ms.clamp(300, 10_000);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let preview: String = text.chars().take(60).collect();

    state.pending_countdown = Some(PendingSendCountdown {
        id,
        text,
        press_enter,
        action,
        cancel_flag: cancel_flag.clone(),
    });

    ui.emit_all(
        &BackendEvent::SendCountdown {
            active: true,
            remaining_ms: total_ms,
            total_ms,
            preview_text: preview,
        },
    );

    thread::spawn(move || {
        let mut remaining = total_ms;
        while remaining > 0 {
            let step = remaining.min(100);
            thread::sleep(Duration::from_millis(step));
            if cancel_flag.load(Ordering::SeqCst) {
                return;
            }
            let esc_down = unsafe {
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
                (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0
            };
            if esc_down {
                let _ = proxy.send_event(UserEvent::SendCountdownCancelEsc { id });
                return;
            }
            remaining = remaining.saturating_sub(step);
            if remaining > 0 {
                let _ = proxy.send_event(UserEvent::SendCountdownTick {
                    id,
                    remaining_ms: remaining,
                    total_ms,
                });
            }
        }
        if !cancel_flag.load(Ordering::SeqCst) {
            let _ = proxy.send_event(UserEvent::SendCountdownFire { id });
        }
    });
}

fn cancel_send_countdown(
    state: &mut AppState,
    ui: &UiSink,
    sound: &SoundPlayer,
    reason: &str,
) {
    let Some(pending) = state.pending_countdown.take() else {
        return;
    };
    pending.cancel_flag.store(true, Ordering::SeqCst);
    if state.config.input_mode == InputMode::Draft
        && !pending.text.is_empty()
        && state.draft_segments.is_empty()
    {
        state.draft_segments.push(pending.text);
        let draft = state.draft_text();
        ui.emit_all(
            &BackendEvent::TranscriptUpdate {
                text: String::new(),
                draft,
                is_final: true,
            },
        );
    }
    sound.play(SoundKind::Cancel, &state.config.sound);
    ui.emit_all(
        &BackendEvent::SendCountdown {
            active: false,
            remaining_ms: 0,
            total_ms: 0,
            preview_text: String::new(),
        },
    );
    ui.emit_all(
        &BackendEvent::CommandExecuted {
            action: "countdown_cancelled".into(),
            detail: reason.to_string(),
        },
    );
}

fn spawn_navigate_target(
    target: DiscordTarget,
    guard: GuardConfig,
    navigate_delay_ms: u64,
    proxy: Proxy,
) {
    thread::spawn(move || {
        match automation::navigate_and_focus_discord_target(
            &target,
            &guard,
            navigate_delay_ms,
            false,
        ) {
            Ok(msg) => {
                let _ = proxy.send_event(UserEvent::AutomationResult {
                    ok: true,
                    action: "navigate_target".into(),
                    message: msg,
                });
            }
            Err(err) => {
                let _ = proxy.send_event(UserEvent::AutomationResult {
                    ok: false,
                    action: "navigate_target".into(),
                    message: err,
                });
            }
        }
    });
}

fn spawn_quick_switcher_open(
    query: String,
    guard: GuardConfig,
    nav_delay: u64,
    proxy: Proxy,
) {
    thread::spawn(move || {
        if let Err(err) = discord::open_quick_switcher_search(&query, &guard, nav_delay) {
            let _ = proxy.send_event(UserEvent::AutomationResult {
                ok: false,
                action: "quick_switcher".into(),
                message: err,
            });
        }
    });
}

fn spawn_quick_switcher_raw(
    raw_query: String,
    guard: GuardConfig,
    nav_delay: u64,
    proxy: Proxy,
) {
    thread::spawn(move || {
        if let Err(err) = discord::open_quick_switcher_query(&raw_query, &guard, nav_delay) {
            let _ = proxy.send_event(UserEvent::AutomationResult {
                ok: false,
                action: "quick_switcher".into(),
                message: err,
            });
        }
    });
}

fn spawn_voice_call_target(
    target: Option<DiscordTarget>,
    from_quick_switcher: bool,
    label: String,
    guard: GuardConfig,
    nav_delay: u64,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let res = automation::start_discord_voice_call(
            target.as_ref(),
            from_quick_switcher,
            &label,
            &guard,
            nav_delay,
        );
        let _ = proxy.send_event(match res {
            Ok(msg) => UserEvent::AutomationResult {
                ok: true,
                action: "voice_call".into(),
                message: msg,
            },
            Err(err) => UserEvent::AutomationResult {
                ok: false,
                action: "voice_call".into(),
                message: err,
            },
        });
    });
}

fn spawn_join_voice_channel(
    target: Option<DiscordTarget>,
    from_quick_switcher: bool,
    label: String,
    guard: GuardConfig,
    nav_delay: u64,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let res = automation::join_discord_voice_channel(
            target.as_ref(),
            from_quick_switcher,
            &label,
            &guard,
            nav_delay,
        );
        let _ = proxy.send_event(match res {
            Ok(msg) => UserEvent::AutomationResult {
                ok: true,
                action: "voice_channel_join".into(),
                message: msg,
            },
            Err(err) => UserEvent::AutomationResult {
                ok: false,
                action: "voice_channel_join".into(),
                message: err,
            },
        });
    });
}

fn spawn_key_async(
    key_action: KeyAction,
    action: &'static str,
    guard: GuardConfig,
    proxy: Proxy,
) {
    thread::spawn(move || {
        let res = automation::send_action_guarded(key_action, &guard);
        let _ = proxy.send_event(match res {
            Ok(msg) => UserEvent::AutomationResult {
                ok: true,
                action: action.into(),
                message: msg,
            },
            Err(err) => UserEvent::AutomationResult {
                ok: false,
                action: action.into(),
                message: err,
            },
        });
    });
}

fn set_listening_state(
    enabled: bool,
    play_sound: bool,
    state: &mut AppState,
    audio_ctrl: &AudioController,
    sound: &SoundPlayer,
    ui: &UiSink,
    tray: &Option<TrayManager>,
) {
    // 配信セーフ中に録音だけ ON になると、画面は「録音 ON」なのに何も認識されない
    if enabled && state.panic_mode {
        emit_toast(ui, "info", "配信セーフモード中は録音できません。先にセーフモードを解除してください");
        ui.emit_all(&state.status_event());
        return;
    }
    state.auto_listen = false;
    state.listening = enabled;
    if enabled {
        state.sleeping = false;
    } else {
        state.recognizing = false;
    }
    audio_ctrl.set_listening(enabled);
    if play_sound {
        sound.play(
            if enabled {
                SoundKind::ToggleOn
            } else {
                SoundKind::ToggleOff
            },
            &state.config.sound,
        );
    }
    if let Some(ref t) = tray {
        t.update_state(state.tray_state(), state.overlay_visible);
    }
    ui.emit_all(&state.status_event());
}

/// VoxDrop 自身の実行ファイル名か
fn is_own_process(name: &str) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .is_some_and(|own| own.eq_ignore_ascii_case(name))
}

fn emit_toast(ui: &UiSink, level: &str, message: impl Into<String>) {
    ui.emit(&BackendEvent::Toast {
        level: level.into(),
        message: message.into(),
    });
}

/// 録音ボタン・ホットキー・トレイの共通処理
fn toggle_listening(
    state: &mut AppState,
    audio_ctrl: &AudioController,
    sound: &SoundPlayer,
    ui: &UiSink,
    tray: &Option<TrayManager>,
) {
    let next = !state.listening;
    state.ptt_active = false;
    if !next {
        abort_voice_tasks(state, ui, "録音を止めたため中止しました");
    }
    set_listening_state(next, true, state, audio_ctrl, sound, ui, tray);
}

/// 測定や登録のために録音を ON にする。元が OFF なら finish_temporary_listening で戻す。
/// 録音できる状態になれば true
fn begin_temporary_listening(
    play_sound: bool,
    state: &mut AppState,
    audio_ctrl: &AudioController,
    sound: &SoundPlayer,
    ui: &UiSink,
    tray: &Option<TrayManager>,
) -> bool {
    if !state.listening {
        set_listening_state(true, play_sound, state, audio_ctrl, sound, ui, tray);
        state.auto_listen = state.listening;
    }
    state.listening
}

fn finish_temporary_listening(
    state: &mut AppState,
    audio_ctrl: &AudioController,
    sound: &SoundPlayer,
    ui: &UiSink,
    tray: &Option<TrayManager>,
) {
    if state.auto_listen && !state.calibration_wizard_active && !state.speaker_enroll_active {
        set_listening_state(false, true, state, audio_ctrl, sound, ui, tray);
    }
}

/// 途中の滑舌診断・声紋登録をやめる（残しておくと、次の普通の発話が診断に使われて送信されない）
fn abort_voice_tasks(state: &mut AppState, ui: &UiSink, reason: &str) {
    if state.calibration_wizard_active {
        state.calibration_wizard_active = false;
        ui.emit(&BackendEvent::TaskFailed {
            task: "calibration".into(),
        });
        emit_toast(ui, "info", format!("滑舌診断: {}", reason));
    }
    if state.speaker_enroll_active {
        state.speaker_enroll_active = false;
        state.speaker_enroll_buf.clear();
        let ev = state.speaker_profile_status(true, format!("声紋登録: {}", reason));
        ui.emit(&ev);
        emit_toast(ui, "info", format!("声紋登録: {}", reason));
    }
}

/// ミニ HUD の表示切替（ボタン・ホットキー・トレイ共通）
fn toggle_overlay(
    state: &mut AppState,
    ui: &UiSink,
    host: &dyn WindowHost,
    tray: &Option<TrayManager>,
) {
    if state.panic_mode {
        state.config.overlay.enabled = state.overlay_visible;
        ui.emit_all(&state.status_event());
        ui.emit(&BackendEvent::ConfigLoaded {
            config: state.config.clone(),
            config_path: state.config_path.display().to_string(),
        });
        emit_toast(ui, "info", "配信セーフモード中はミニHUDを表示できません。先にセーフモードを解除してください");
        return;
    }
    state.overlay_visible = !state.overlay_visible;
    state.config.overlay.enabled = state.overlay_visible;
    host.set_overlay_visible(state.overlay_visible);
    let _ = state.config.save_to(&state.config_path);
    if let Some(ref t) = tray {
        t.update_state(state.tray_state(), state.overlay_visible);
    }
    ui.emit_all(&state.status_event());
}

/// ベンチマークを始めてよいか（発話が無い・ほかのベンチマークが実行中なら理由を出して false）
fn begin_bench(kind: &'static str, state: &mut AppState, ui: &UiSink) -> bool {
    let reason = if state.bench_running.is_some() {
        "ほかのベンチマークを実行中です。終わってからもう一度押してください"
    } else if state.bench_cases.is_empty() {
        "ベンチマーク用に保存された発話がありません。音声診断の一覧から保存してください"
    } else {
        state.bench_running = Some(kind);
        return true;
    };
    emit_toast(ui, "error", reason);
    if state.bench_running != Some(kind) {
        ui.emit(&BackendEvent::TaskFailed { task: kind.into() });
    }
    false
}

/// ダウンロード中のモデル。同じファイルへの二重の書き込みを防ぐ
static ACTIVE_DOWNLOADS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct DownloadGuard(String);

impl DownloadGuard {
    fn acquire(key: &str) -> Option<Self> {
        let mut active = ACTIVE_DOWNLOADS.lock().unwrap_or_else(|e| e.into_inner());
        if active.iter().any(|k| k == key) {
            return None;
        }
        active.push(key.to_string());
        Some(Self(key.to_string()))
    }
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        ACTIVE_DOWNLOADS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k| k != &self.0);
    }
}

fn toggle_panic_safe_mode(
    state: &mut AppState,
    audio_ctrl: &AudioController,
    tts_ctrl: &TtsQueueController,
    sound_player: &SoundPlayer,
    ui: &UiSink,
    host: &dyn WindowHost,
    tray: &Option<TrayManager>,
) {
    state.panic_mode = !state.panic_mode;
    if state.panic_mode {
        set_listening_state(
            false,
            false,
            state,
            audio_ctrl,
            sound_player,
            ui,
            tray,
        );
        cancel_send_countdown(
            state,
            ui,
            sound_player,
            "パニックセーフモード発動",
        );
        abort_voice_tasks(state, ui, "配信セーフモードを ON にしたため中止しました");
        if state.pending_confirm.take().is_some() {
            clear_confirmation_ui(ui);
        }
        state.draft_segments.clear();
        // 中身だけ消すと、画面の下書き欄に文が残って見えたままになる
        ui.emit_all(&BackendEvent::TranscriptUpdate {
            text: String::new(),
            draft: String::new(),
            is_final: true,
        });
        tts_ctrl.stop_and_clear();
        state.overlay_visible = false;
        host.set_overlay_visible(false);
    } else {
        state.overlay_visible = state.config.overlay.enabled;
        host.set_overlay_visible(state.overlay_visible);
    }
    if let Some(ref t) = tray {
        t.set_panic_mode(state.panic_mode);
        t.update_state(state.tray_state(), state.overlay_visible);
    }
    ui.emit_all(&state.status_event());
    ui.emit(
        &BackendEvent::Toast {
            level: if state.panic_mode { "warn" } else { "ok" }.into(),
            message: if state.panic_mode {
                "配信・画面共有セーフモード ON（マイク停止・HUD非表示・読み上げ停止・履歴マスク）"
            } else {
                "配信セーフモードを解除しました"
            }
            .into(),
        },
    );
}

fn emit_stt_models(state: &AppState, ui: &UiSink) {
    let eng = state.config.stt.engine.trim().to_ascii_lowercase();
    let haas = stt::haas::list_available_haas_models(
        &state.config.stt,
        state.runtime_dir.as_deref(),
    );
    let ggml = stt::local::list_available_ggml_models(
        &state.config.stt,
        state.runtime_dir.as_deref(),
    );
    let models = if eng == "haas-gguf" || eng == "haas" || eng == "haas-ja" {
        if haas.is_empty() { ggml } else { haas }
    } else if eng.is_empty() || eng == "auto" {
        let mut combined = haas;
        combined.extend(ggml);
        combined
    } else {
        ggml
    };
    let qwen3_installed = stt::local::has_qwen3_asr_model(
        &state.config.stt,
        state.runtime_dir.as_deref(),
    );
    let llm_models = stt::local::list_available_llm_gguf_models(
        &state.config.stt,
        state.runtime_dir.as_deref(),
    );
    let llama_server_path = stt::local::discover_llama_server_exe(
        &state.config.stt,
        state.runtime_dir.as_deref(),
    )
    .map(|p| p.display().to_string());
    ui.emit(
        &BackendEvent::SttModels {
            models,
            selected: state.config.stt.model_file.clone(),
            qwen3_installed,
            llm_models,
            selected_llm_model: state.config.stt.accuracy.llm.model_file.clone(),
            llama_server_path,
        },
    );
}

fn emit_catalog_inventory(state: &AppState, ui: &UiSink) {
    let mut m_dirs = stt::local::resolve_model_search_dirs(
        &state.config.stt.model_dir,
        state.runtime_dir.as_deref(),
    );
    let dl_dir = stt::local::resolve_download_model_dir(
        &state.config.stt.model_dir,
        state.runtime_dir.as_deref(),
    );
    if !m_dirs.iter().any(|d| d == &dl_dir) {
        m_dirs.insert(0, dl_dir);
    }
    let data_dir = state.data_dir();
    let hw = gpu_diag::detect_hardware_profile(state.runtime_dir.as_deref());
    let merged = stt::catalog::load_merged_catalog(&data_dir);
    let bundles = stt::catalog::build_recommended_bundles_in_dirs(&hw, &m_dirs, &merged);
    let items = stt::catalog::build_catalog_inventory_in_dirs(
        &m_dirs,
        &data_dir,
        &state.config,
        &hw,
        &state.model_health_map,
    );
    ui.emit(
        &BackendEvent::CatalogInventory {
            hardware: hw,
            items,
            bundles,
            auto_apply_preset_on_download: state.config.auto_apply_preset_on_download,
            can_undo_preset: state.last_preset_snapshot.is_some(),
            manifest_url: state.config.catalog_manifest_url.clone(),
        },
    );
}

fn apply_model_auto_preset_for_state(
    state: &mut AppState,
    model_id: &str,
    audio_ctrl: &AudioController,
    ui: &UiSink,
    proxy: &Proxy,
) -> bool {
    let data_dir = state.data_dir();
    let mut m_dirs = stt::local::resolve_model_search_dirs(
        &state.config.stt.model_dir,
        state.runtime_dir.as_deref(),
    );
    let dl_dir = stt::local::resolve_download_model_dir(
        &state.config.stt.model_dir,
        state.runtime_dir.as_deref(),
    );
    if !m_dirs.iter().any(|d| d == &dl_dir) {
        m_dirs.insert(0, dl_dir);
    }
    let merged = stt::catalog::load_merged_catalog(&data_dir);
    let Some(resolved) = merged.iter().find(|r| r.entry.id == model_id) else {
        return false;
    };
    let (snap, summary) =
        stt::catalog::apply_preset_with_snapshot_in_dirs(&mut state.config, resolved, &m_dirs);
    state.last_preset_snapshot = Some(snap);
    let _ = state.config.save_to(&state.config_path);

    audio_ctrl.update_vad(state.config.vad.clone());
    audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
    spawn_stt_loader(
        state.config.stt.clone(),
        state.runtime_dir.clone(),
        proxy.clone(),
    );

    ui.emit(
        &BackendEvent::PresetAutoApplied {
            model_id: model_id.to_string(),
            summary: summary.clone(),
            can_undo: true,
        },
    );
    ui.emit(
        &BackendEvent::ConfigLoaded {
            config: state.config.clone(),
            config_path: state.config_path.display().to_string(),
        },
    );
    ui.emit_all(&state.status_event());
    emit_catalog_inventory(state, ui);
    ui.emit(
        &BackendEvent::Toast {
            level: "ok".into(),
            message: summary,
        },
    );
    true
}

fn reload_stt_for_power_or_vram(
    state: &AppState,
    stt_tx: &mpsc::Sender<SttWorkerMsg>,
    proxy: &Proxy,
) {
    let mut cfg = state.config.stt.clone();
    if state.vram_eco_offloaded {
        let _ = stt_tx.send(SttWorkerMsg::ClearCaches);
        let m_dir = stt::local::resolve_download_model_dir(&cfg.model_dir, state.runtime_dir.as_deref());
        let has_parakeet = m_dir
            .join("sherpa-onnx-nemo-parakeet-tdt_ctc-0.6b-ja-35000-int8")
            .is_dir();
        if has_parakeet {
            cfg.engine = "sherpa-onnx".into();
            cfg.model_file.clear();
        }
        cfg.threads = state.config.power_eco.eco_threads.clamp(1, 8);
    } else if state.eco_mode_active {
        cfg.threads = state.config.power_eco.eco_threads.clamp(1, 8);
    }
    spawn_stt_loader(cfg, state.runtime_dir.clone(), proxy.clone());
}

fn activate_registered_target(
    target: DiscordTarget,
    navigate: bool,
    state: &mut AppState,
    ui: &UiSink,
    sound: &SoundPlayer,
    proxy: &Proxy,
) {
    if state.config.discord_targets.active_target_id.as_deref() != Some(target.id.as_str()) {
        state.recent_sent_texts.clear();
    }
    state.config.discord_targets.active_target_id = Some(target.id.clone());
    let _ = state.config.save_to(&state.config_path);
    let label = discord::target_display_label(Some(&target));
    sound.play(SoundKind::ToggleOn, &state.config.sound);
    if navigate
        && state.config.discord_targets.auto_navigate_on_switch
        && target.webhook_url.trim().is_empty()
    {
        spawn_navigate_target(
            target,
            state.effective_guard(),
            state.config.discord_targets.navigate_delay_ms,
            proxy.clone(),
        );
    }
    ui.emit_all(&state.status_event());
    ui.emit_all(
        &BackendEvent::CommandExecuted {
            action: "target_switch".into(),
            detail: format!("宛先を {} に確定しました（そのまま入力できます）", label),
        },
    );
}

fn handle_confirmation_reply(
    reply: ConfirmationReply,
    state: &mut AppState,
    ui: &UiSink,
    tray: &Option<TrayManager>,
    sound: &SoundPlayer,
    proxy: &Proxy,
) {
    let Some(pending) = state.pending_confirm.take() else {
        return;
    };

    match (pending, reply) {
        (
            PendingConfirmation::RegisteredCandidates {
                candidates,
                index,
                deferred_text,
                deferred_cmd,
                follow_up,
                ..
            },
            ConfirmationReply::Yes,
        ) => {
            clear_confirmation_ui(ui);
            let chosen = candidates[index].clone();
            match follow_up {
                ConfirmFollowUp::VoiceCall => {
                    sound.play(SoundKind::Send, &state.config.sound);
                    let label = discord::target_display_label(Some(&chosen));
                    spawn_voice_call_target(
                        Some(chosen),
                        false,
                        label,
                        state.effective_guard(),
                        state.config.discord_targets.navigate_delay_ms,
                        proxy.clone(),
                    );
                }
                ConfirmFollowUp::VoiceChannel => {
                    sound.play(SoundKind::Send, &state.config.sound);
                    let label = discord::target_display_label(Some(&chosen));
                    spawn_join_voice_channel(
                        Some(chosen),
                        false,
                        label,
                        state.effective_guard(),
                        state.config.discord_targets.navigate_delay_ms,
                        proxy.clone(),
                    );
                }
                ConfirmFollowUp::Chat => {
                    let has_send = deferred_cmd == Some(VoiceCommand::Send);
                    activate_registered_target(
                        chosen,
                        !has_send,
                        state,
                        ui,
                        sound,
                        proxy,
                    );
                    execute_text_and_command(
                        deferred_text,
                        deferred_cmd,
                        state,
                        ui,
                        tray,
                        sound,
                        proxy,
                    );
                }
            }
        }
        (
            PendingConfirmation::RegisteredCandidates {
                query,
                candidates,
                index,
                deferred_text,
                deferred_cmd,
                follow_up,
            },
            ConfirmationReply::Next,
        ) => {
            if candidates.len() <= 1 {
                clear_confirmation_ui(ui);
                sound.play(SoundKind::Cancel, &state.config.sound);
                ui.emit_all(
                    &BackendEvent::CommandExecuted {
                        action: "confirm_cancel".into(),
                        detail: "宛先の確認をキャンセルしました".into(),
                    },
                );
                return;
            }
            let next_idx = (index + 1) % candidates.len();
            let next_target = candidates[next_idx].clone();
            if next_target.webhook_url.trim().is_empty() {
                spawn_navigate_target(
                    next_target,
                    state.effective_guard(),
                    state.config.discord_targets.navigate_delay_ms,
                    proxy.clone(),
                );
            }
            let updated = PendingConfirmation::RegisteredCandidates {
                query,
                candidates,
                index: next_idx,
                deferred_text,
                deferred_cmd,
                follow_up,
            };
            sound.play(SoundKind::ToggleOn, &state.config.sound);
            ui.emit_all(&updated.prompt_event());
            state.pending_confirm = Some(updated);
        }
        (
            PendingConfirmation::RegisteredCandidates {
                query,
                candidates,
                index,
                deferred_text,
                deferred_cmd,
                follow_up,
            },
            ConfirmationReply::Prev,
        ) => {
            if candidates.len() <= 1 {
                clear_confirmation_ui(ui);
                sound.play(SoundKind::Cancel, &state.config.sound);
                ui.emit_all(
                    &BackendEvent::CommandExecuted {
                        action: "confirm_cancel".into(),
                        detail: "宛先の確認をキャンセルしました".into(),
                    },
                );
                return;
            }
            let prev_idx = if index == 0 {
                candidates.len() - 1
            } else {
                index - 1
            };
            let prev_target = candidates[prev_idx].clone();
            if prev_target.webhook_url.trim().is_empty() {
                spawn_navigate_target(
                    prev_target,
                    state.effective_guard(),
                    state.config.discord_targets.navigate_delay_ms,
                    proxy.clone(),
                );
            }
            let updated = PendingConfirmation::RegisteredCandidates {
                query,
                candidates,
                index: prev_idx,
                deferred_text,
                deferred_cmd,
                follow_up,
            };
            sound.play(SoundKind::ToggleOn, &state.config.sound);
            ui.emit_all(&updated.prompt_event());
            state.pending_confirm = Some(updated);
        }
        (PendingConfirmation::RegisteredCandidates { .. }, ConfirmationReply::Cancel) => {
            clear_confirmation_ui(ui);
            sound.play(SoundKind::Cancel, &state.config.sound);
            ui.emit_all(
                &BackendEvent::CommandExecuted {
                    action: "confirm_cancel".into(),
                    detail: "宛先の確認をキャンセルしました".into(),
                },
            );
        }
        (
            PendingConfirmation::QuickSwitcher {
                query,
                deferred_text,
                deferred_cmd,
                follow_up,
                ..
            },
            ConfirmationReply::Yes,
        ) => {
            clear_confirmation_ui(ui);
            match follow_up {
                ConfirmFollowUp::VoiceCall => {
                    sound.play(SoundKind::Send, &state.config.sound);
                    spawn_voice_call_target(
                        None,
                        true,
                        query,
                        state.effective_guard(),
                        state.config.discord_targets.navigate_delay_ms,
                        proxy.clone(),
                    );
                }
                ConfirmFollowUp::VoiceChannel => {
                    sound.play(SoundKind::Send, &state.config.sound);
                    spawn_join_voice_channel(
                        None,
                        true,
                        query,
                        state.effective_guard(),
                        state.config.discord_targets.navigate_delay_ms,
                        proxy.clone(),
                    );
                }
                ConfirmFollowUp::Chat => {
                    // Clear fixed target ID so speech goes straight into the newly opened Discord DM!
                    state.config.discord_targets.active_target_id = None;
                    let _ = state.config.save_to(&state.config_path);

                    let guard = state.effective_guard();
                    let nav_delay = state.config.discord_targets.navigate_delay_ms;
                    let press_enter = deferred_cmd == Some(VoiceCommand::Send);

                    if state.config.input_mode == InputMode::Draft && !press_enter {
                        if !deferred_text.is_empty() {
                            state.append_draft(&deferred_text);
                            let draft = state.draft_text();
                            ui.emit_all(&BackendEvent::TranscriptUpdate {
                                text: deferred_text,
                                draft,
                                is_final: true,
                            });
                        }
                        sound.play(SoundKind::ToggleOn, &state.config.sound);
                        ui.emit_all(&state.status_event());
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = automation::send_action_guarded(KeyAction::Enter, &guard);
                            let _ = p.send_event(match res {
                                Ok(_) => UserEvent::AutomationResult {
                                    ok: true,
                                    action: "dm_open".into(),
                                    message: format!("「{}」のDMを開き、下書きへ保持しました", query),
                                },
                                Err(err) => UserEvent::AutomationResult {
                                    ok: false,
                                    action: "dm_open".into(),
                                    message: err,
                                },
                            });
                        });
                    } else {
                        let text_to_send = if state.config.input_mode == InputMode::Draft {
                            if !deferred_text.is_empty() {
                                state.append_draft(&deferred_text);
                            }
                            let full = state.draft_text();
                            state.draft_segments.clear();
                            if !full.is_empty() {
                                state.record_sent_text(&full);
                            }
                            ui.emit_all(&BackendEvent::TranscriptUpdate {
                                text: String::new(),
                                draft: String::new(),
                                is_final: true,
                            });
                            full
                        } else {
                            if !deferred_text.is_empty() {
                                state.record_sent_text(&deferred_text);
                            }
                            deferred_text
                        };
                        sound.play(SoundKind::Send, &state.config.sound);
                        ui.emit_all(&state.status_event());
                        let p = proxy.clone();
                        thread::spawn(move || {
                            // Press Enter in Discord Quick Switcher -> opens DM & focuses message input box!
                            if let Err(err) = automation::send_action_guarded(KeyAction::Enter, &guard) {
                                let _ = p.send_event(UserEvent::AutomationResult {
                                    ok: false,
                                    action: "dm_open".into(),
                                    message: err,
                                });
                                return;
                            }
                            if !text_to_send.is_empty() || press_enter {
                                thread::sleep(Duration::from_millis(nav_delay.clamp(250, 1500)));
                                let res = automation::paste_text_guarded(&text_to_send, press_enter, &guard);
                                let _ = p.send_event(match res {
                                    Ok(msg) => UserEvent::AutomationResult {
                                        ok: true,
                                        action: "send".into(),
                                        message: format!("DM「{}」を開いて入力しました: {}", query, msg),
                                    },
                                    Err(err) => UserEvent::AutomationResult {
                                        ok: false,
                                        action: "send".into(),
                                        message: err,
                                    },
                                });
                            } else {
                                let _ = p.send_event(UserEvent::AutomationResult {
                                    ok: true,
                                    action: "dm_open".into(),
                                    message: format!("「{}」のDMを開きました（そのまま入力できます）", query),
                                });
                            }
                        });
                    }
                }
            }
        }
        (
            PendingConfirmation::QuickSwitcher {
                query,
                index,
                deferred_text,
                deferred_cmd,
                follow_up,
            },
            ConfirmationReply::Next,
        ) => {
            spawn_key_async(
                KeyAction::DownArrow,
                "quick_switcher_next",
                state.effective_guard(),
                proxy.clone(),
            );
            let updated = PendingConfirmation::QuickSwitcher {
                query,
                index: index + 1,
                deferred_text,
                deferred_cmd,
                follow_up,
            };
            sound.play(SoundKind::ToggleOn, &state.config.sound);
            ui.emit_all(&updated.prompt_event());
            state.pending_confirm = Some(updated);
        }
        (
            PendingConfirmation::QuickSwitcher {
                query,
                index,
                deferred_text,
                deferred_cmd,
                follow_up,
            },
            ConfirmationReply::Prev,
        ) => {
            spawn_key_async(
                KeyAction::UpArrow,
                "quick_switcher_prev",
                state.effective_guard(),
                proxy.clone(),
            );
            let updated = PendingConfirmation::QuickSwitcher {
                query,
                index: index.saturating_sub(1).max(1),
                deferred_text,
                deferred_cmd,
                follow_up,
            };
            sound.play(SoundKind::ToggleOn, &state.config.sound);
            ui.emit_all(&updated.prompt_event());
            state.pending_confirm = Some(updated);
        }
        (PendingConfirmation::QuickSwitcher { .. }, ConfirmationReply::Cancel) => {
            clear_confirmation_ui(ui);
            sound.play(SoundKind::Cancel, &state.config.sound);
            spawn_key_async(
                KeyAction::Escape,
                "confirm_cancel",
                state.effective_guard(),
                proxy.clone(),
            );
        }
    }
}

fn execute_text_and_command(
    text: String,
    command: Option<VoiceCommand>,
    state: &mut AppState,
    ui: &UiSink,
    tray: &Option<TrayManager>,
    sound: &SoundPlayer,
    proxy: &Proxy,
) {
    match command {
        Some(VoiceCommand::Mute) => {
            state.sleeping = true;
            sound.play(SoundKind::Sleep, &state.config.sound);
            if let Some(ref t) = tray {
                t.update_state(state.tray_state(), state.overlay_visible);
            }
            ui.emit_all(&state.status_event());
            ui.emit_all(
                &BackendEvent::CommandExecuted {
                    action: VoiceCommand::Mute.as_str().into(),
                    detail: "音声スリープに移行（「認識再開」で復帰）".into(),
                },
            );
        }
        Some(VoiceCommand::Resume) => {
            ui.emit_all(
                &BackendEvent::CommandExecuted {
                    action: VoiceCommand::Resume.as_str().into(),
                    detail: "認識待機中です".into(),
                },
            );
        }
        Some(VoiceCommand::ClearAll) => {
            sound.play(SoundKind::Cancel, &state.config.sound);
            let removed_all = state.draft_text();
            if !removed_all.trim().is_empty() {
                state.last_cancelled_raw = Some((removed_all, Instant::now()));
            }
            let (ymd, _) = current_local_ymd_hour();
            state.stats.record_cancel(&ymd, &state.stt_engine_name);
            state.stats.save_to(&state.stats_path);
            match state.config.input_mode {
                InputMode::Draft => {
                    state.draft_segments.clear();
                    ui.emit_all(
                        &BackendEvent::TranscriptUpdate {
                            text: String::new(),
                            draft: String::new(),
                            is_final: true,
                        },
                    );
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action: VoiceCommand::ClearAll.as_str().into(),
                            detail: "ドラフトを全消去しました".into(),
                        },
                    );
                }
                InputMode::Direct => {
                    state.direct_history_lengths.clear();
                    state.last_direct_utterance.clear();
                    spawn_key_async(
                        KeyAction::ClearAll,
                        VoiceCommand::ClearAll.as_str(),
                        state.effective_guard(),
                        proxy.clone(),
                    );
                }
            }
        }
        Some(VoiceCommand::Undo) => {
            sound.play(SoundKind::Cancel, &state.config.sound);
            let (ymd, _) = current_local_ymd_hour();
            state.stats.record_cancel(&ymd, &state.stt_engine_name);
            state.stats.save_to(&state.stats_path);
            match state.config.input_mode {
                InputMode::Draft => {
                    let removed = state.draft_segments.pop().unwrap_or_default();
                    if !removed.trim().is_empty() {
                        state.last_cancelled_raw = Some((removed.clone(), Instant::now()));
                    }
                    let draft = state.draft_text();
                    ui.emit_all(
                        &BackendEvent::TranscriptUpdate {
                            text: String::new(),
                            draft,
                            is_final: true,
                        },
                    );
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action: VoiceCommand::Undo.as_str().into(),
                            detail: if removed.is_empty() {
                                "取り消すフレーズがありません".into()
                            } else {
                                format!("「{}」を取り消しました", removed)
                            },
                        },
                    );
                }
                InputMode::Direct => {
                    state.last_direct_utterance.clear();
                    let key_action = match state.direct_history_lengths.pop() {
                        Some(n) if n > 0 => KeyAction::BackSpace(n),
                        _ => KeyAction::CtrlZ,
                    };
                    spawn_key_async(
                        key_action,
                        VoiceCommand::Undo.as_str(),
                        state.effective_guard(),
                        proxy.clone(),
                    );
                }
            }
        }
        Some(VoiceCommand::Newline) => match state.config.input_mode {
            InputMode::Draft => {
                if !text.is_empty() {
                    state.append_draft(&text);
                }
                state.append_draft("\n");
                let draft = state.draft_text();
                ui.emit_all(
                    &BackendEvent::TranscriptUpdate {
                        text,
                        draft,
                        is_final: true,
                    },
                );
                ui.emit_all(
                    &BackendEvent::CommandExecuted {
                        action: VoiceCommand::Newline.as_str().into(),
                        detail: "改行を挿入しました".into(),
                    },
                );
            }
            InputMode::Direct => {
                let guard = state.effective_guard();
                let paste_text = if text.is_empty() {
                    String::new()
                } else {
                    let joiner = processor::japanese_fix::compute_utterance_joiner(
                        &state.last_direct_utterance,
                        &text,
                        state.config.filter.auto_punctuation,
                        state.config.filter.auto_newline,
                        state.config.filter.auto_space,
                        state.config.filter.strip_punctuation,
                    );
                    format!("{}{}", joiner, text)
                };
                if !paste_text.is_empty() {
                    state.direct_history_lengths.push(paste_text.chars().count());
                }
                state.last_direct_utterance = "\n".into();
                let text_bg = paste_text;
                let p = proxy.clone();
                thread::spawn(move || {
                    if !text_bg.is_empty() {
                        if let Err(err) = automation::paste_text_guarded(&text_bg, false, &guard) {
                            let _ = p.send_event(UserEvent::AutomationResult {
                                ok: false,
                                action: VoiceCommand::Newline.as_str().into(),
                                message: err,
                            });
                            return;
                        }
                        thread::sleep(Duration::from_millis(30));
                    }
                    let res = automation::send_action_guarded(KeyAction::ShiftEnter, &guard);
                    let _ = p.send_event(match res {
                        Ok(msg) => UserEvent::AutomationResult {
                            ok: true,
                            action: VoiceCommand::Newline.as_str().into(),
                            message: msg,
                        },
                        Err(err) => UserEvent::AutomationResult {
                            ok: false,
                            action: VoiceCommand::Newline.as_str().into(),
                            message: err,
                        },
                    });
                });
                ui.emit_all(
                    &BackendEvent::TranscriptUpdate {
                        text,
                        draft: state.draft_text(),
                        is_final: true,
                    },
                );
            }
        },
        Some(VoiceCommand::Send) => match state.config.input_mode {
            InputMode::Draft => {
                if !text.is_empty() {
                    state.append_draft(&text);
                }
                let full_text = state.draft_text();
                state.draft_segments.clear();
                ui.emit_all(
                    &BackendEvent::TranscriptUpdate {
                        text: full_text.clone(),
                        draft: String::new(),
                        is_final: true,
                    },
                );
                if full_text.is_empty() {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: "送信するテキストがありません".into(),
                        },
                    );
                } else {
                    state.record_sent_text(&full_text);
                    let active_id = state.config.discord_targets.active_target_id.clone();
                    let is_careful = active_id
                        .as_ref()
                        .map(|id| state.config.guard.careful_target_ids.iter().any(|c| c == id))
                        .unwrap_or(false);
                    if (state.config.send_countdown.enabled
                        && state.config.send_countdown.duration_ms >= 300)
                        || is_careful
                    {
                        let dur = if is_careful {
                            state.config.send_countdown.duration_ms.max(2500)
                        } else {
                            state.config.send_countdown.duration_ms
                        };
                        let orig = state.config.send_countdown.duration_ms;
                        state.config.send_countdown.duration_ms = dur;
                        start_send_countdown(
                            full_text,
                            true,
                            VoiceCommand::Send.as_str(),
                            state,
                            ui,
                            proxy.clone(),
                        );
                        state.config.send_countdown.duration_ms = orig;
                    } else {
                        spawn_send_for_state(
                            full_text,
                            true,
                            VoiceCommand::Send.as_str(),
                            state,
                            proxy.clone(),
                        );
                    }
                }
            }
            InputMode::Direct => {
                let paste_text = if text.is_empty() {
                    String::new()
                } else {
                    let joiner = processor::japanese_fix::compute_utterance_joiner(
                        &state.last_direct_utterance,
                        &text,
                        state.config.filter.auto_punctuation,
                        state.config.filter.auto_newline,
                        state.config.filter.auto_space,
                        state.config.filter.strip_punctuation,
                    );
                    format!("{}{}", joiner, text)
                };
                state.direct_history_lengths.clear();
                state.last_direct_utterance.clear();
                ui.emit_all(
                    &BackendEvent::TranscriptUpdate {
                        text: text.clone(),
                        draft: String::new(),
                        is_final: true,
                    },
                );
                if state.config.send_countdown.enabled
                    && state.config.send_countdown.duration_ms >= 300
                    && !paste_text.trim().is_empty()
                {
                    start_send_countdown(
                        paste_text,
                        true,
                        VoiceCommand::Send.as_str(),
                        state,
                        ui,
                        proxy.clone(),
                    );
                } else {
                    spawn_send_for_state(
                        paste_text,
                        true,
                        VoiceCommand::Send.as_str(),
                        state,
                        proxy.clone(),
                    );
                }
            }
        },
        Some(VoiceCommand::DiscordMuteMic) => {
            spawn_key_async(
                KeyAction::DiscordMuteMic,
                "discord_mute_mic",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordUnmuteMic) => {
            spawn_key_async(
                KeyAction::DiscordUnmuteMic,
                "discord_unmute_mic",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordDeafen) => {
            spawn_key_async(
                KeyAction::DiscordDeafen,
                "discord_deafen",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordUndeafen) => {
            spawn_key_async(
                KeyAction::DiscordUndeafen,
                "discord_undeafen",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordNavBack) => {
            spawn_key_async(
                KeyAction::DiscordNavBack,
                "discord_nav_back",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordNavForward) => {
            spawn_key_async(
                KeyAction::DiscordNavForward,
                "discord_nav_forward",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordNextChannel) => {
            spawn_key_async(
                KeyAction::DiscordNextChannel,
                "discord_next_channel",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordPrevChannel) => {
            spawn_key_async(
                KeyAction::DiscordPrevChannel,
                "discord_prev_channel",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordPrevUnread) => {
            spawn_key_async(
                KeyAction::DiscordPrevUnread,
                "discord_prev_unread",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordNextUnread) => {
            spawn_key_async(
                KeyAction::DiscordNextUnread,
                "discord_next_unread",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordNextServer) => {
            spawn_key_async(
                KeyAction::DiscordNextServer,
                "discord_next_server",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordPrevServer) => {
            spawn_key_async(
                KeyAction::DiscordPrevServer,
                "discord_prev_server",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordScrollUp) => {
            spawn_key_async(
                KeyAction::DiscordScrollUp,
                "discord_scroll_up",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordScrollDown) => {
            spawn_key_async(
                KeyAction::DiscordScrollDown,
                "discord_scroll_down",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordJumpPresent) => {
            spawn_key_async(
                KeyAction::DiscordJumpPresent,
                "discord_jump_present",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordEditLast) => {
            spawn_key_async(
                KeyAction::DiscordEditLast,
                "discord_edit_last",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordCancelEscape) => {
            spawn_key_async(
                KeyAction::DiscordCancelEscape,
                "discord_cancel_escape",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordMarkRead) => {
            spawn_key_async(
                KeyAction::DiscordMarkRead,
                "discord_mark_read",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordToggleMembers) => {
            spawn_key_async(
                KeyAction::DiscordToggleMembers,
                "discord_toggle_members",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordTogglePins) => {
            spawn_key_async(
                KeyAction::DiscordTogglePins,
                "discord_toggle_pins",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordToggleInbox) => {
            spawn_key_async(
                KeyAction::DiscordToggleInbox,
                "discord_toggle_inbox",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordSearch) => {
            spawn_key_async(
                KeyAction::DiscordSearch,
                "discord_search",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        Some(VoiceCommand::DiscordQuickSwitcher) => {
            spawn_key_async(
                KeyAction::DiscordQuickSwitcher,
                "discord_quick_switcher",
                state.effective_guard(),
                proxy.clone(),
            );
        }
        None => {
            if text.is_empty() {
                return;
            }
            match state.config.input_mode {
                InputMode::Draft => {
                    state.append_draft(&text);
                    let draft = state.draft_text();
                    ui.emit_all(
                        &BackendEvent::TranscriptUpdate {
                            text,
                            draft,
                            is_final: true,
                        },
                    );
                }
                InputMode::Direct => {
                    let joiner = processor::japanese_fix::compute_utterance_joiner(
                        &state.last_direct_utterance,
                        &text,
                        state.config.filter.auto_punctuation,
                        state.config.filter.auto_newline,
                        state.config.filter.auto_space,
                        state.config.filter.strip_punctuation,
                    );
                    let paste_text = format!("{}{}", joiner, text);
                    state.last_direct_utterance = text.clone();
                    state.record_sent_text(&text);
                    state.direct_history_lengths.push(paste_text.chars().count());
                    ui.emit_all(
                        &BackendEvent::TranscriptUpdate {
                            text,
                            draft: String::new(),
                            is_final: true,
                        },
                    );
                    spawn_send_for_state(paste_text, false, "direct_paste", state, proxy.clone());
                }
            }
        }
    }
}

fn handle_transcript(
    raw: &str,
    state: &mut AppState,
    ui: &UiSink,
    tray: &Option<TrayManager>,
    sound: &SoundPlayer,
    proxy: &Proxy,
) -> String {
    // 0. If a pre-send countdown is active, allow spoken "待って" / "取り消し" / "キャンセル" to abort send!
    if state.pending_countdown.is_some() && parse_countdown_cancel(raw) {
        cancel_send_countdown(
            state,
            ui,
            sound,
            "音声コマンドで送信をキャンセルしました",
        );
        return String::new();
    }

    // 1. If awaiting friend confirmation ("この人で合っていますか？"), handle Yes / No / Next / Prev
    //    if the user spoke a short confirmation reply; otherwise let normal dictation & commands work!
    if state.pending_confirm.is_some() {
        if let Some(reply) = parse_confirmation_reply(raw) {
            handle_confirmation_reply(reply, state, ui, tray, sound, proxy);
            return String::new();
        }
    }

    // 1.5 Handle v1.6.0 special inline voice actions (#13 QuickReply, #14 PartialReplace, #25 Clipboard, #32 Target Lock)
    if !state.sleeping {
        if let Some(special) = parse_special_voice_action(raw) {
            match special {
                SpecialVoiceAction::LockTarget => {
                    state.config.guard.target_locked = true;
                    let _ = state.config.save_to(&state.config_path);
                    ui.emit_all(&state.status_event());
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action: "target_lock".into(),
                            detail: "宛先をロックしました（音声での誤切替を防止）".into(),
                        },
                    );
                    return String::new();
                }
                SpecialVoiceAction::UnlockTarget => {
                    state.config.guard.target_locked = false;
                    let _ = state.config.save_to(&state.config_path);
                    ui.emit_all(&state.status_event());
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action: "target_unlock".into(),
                            detail: "宛先ロックを解除しました".into(),
                        },
                    );
                    return String::new();
                }
                SpecialVoiceAction::PasteClipboard { press_enter } => {
                    spawn_send_for_state(
                        automation::input::copy_clipboard_read_fallback(),
                        press_enter,
                        "clipboard_paste",
                        state,
                        proxy.clone(),
                    );
                    return String::new();
                }
                SpecialVoiceAction::PartialReplace { from, to } => {
                    if let Some(last) = state.draft_segments.last_mut() {
                        if let Some(updated) = processor::phonetic::fuzzy_replace_segment(last, &from, &to) {
                            *last = updated.clone();
                            let draft = state.draft_text();
                            ui.emit_all(
                                &BackendEvent::TranscriptUpdate {
                                    text: String::new(),
                                    draft,
                                    is_final: true,
                                },
                            );
                            ui.emit_all(
                                &BackendEvent::CommandExecuted {
                                    action: "partial_replace".into(),
                                    detail: format!("部分修正: 「{}」→「{}」", from, to),
                                },
                            );
                            return updated;
                        }
                    }
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: format!("ドラフト内に「{}」に一致する部分が見つかりませんでした", from),
                        },
                    );
                    return String::new();
                }
                SpecialVoiceAction::CallFriend { query } => {
                    if state.pending_confirm.take().is_some() {
                        clear_confirmation_ui(ui);
                    }
                    if query.trim().is_empty() {
                        sound.play(SoundKind::Send, &state.config.sound);
                        spawn_voice_call_target(
                            None,
                            false,
                            String::new(),
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                        return String::new();
                    }
                    let (candidates, is_single_exact) =
                        discord::find_matching_targets(&query, &state.config.discord_targets.targets);
                    let dm_cands: Vec<DiscordTarget> = candidates
                        .into_iter()
                        .filter(|t| t.kind == config::DiscordTargetKind::Dm)
                        .collect();
                    if is_single_exact && dm_cands.len() == 1 {
                        sound.play(SoundKind::Send, &state.config.sound);
                        let chosen = dm_cands[0].clone();
                        let label = discord::target_display_label(Some(&chosen));
                        spawn_voice_call_target(
                            Some(chosen),
                            false,
                            label,
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                    } else if !dm_cands.is_empty() {
                        let first = dm_cands[0].clone();
                        if first.webhook_url.trim().is_empty() {
                            spawn_navigate_target(
                                first,
                                state.effective_guard(),
                                state.config.discord_targets.navigate_delay_ms,
                                proxy.clone(),
                            );
                        }
                        let pending = PendingConfirmation::RegisteredCandidates {
                            query,
                            candidates: dm_cands,
                            index: 0,
                            deferred_text: String::new(),
                            deferred_cmd: None,
                            follow_up: ConfirmFollowUp::VoiceCall,
                        };
                        sound.play(SoundKind::ToggleOn, &state.config.sound);
                        ui.emit_all(&pending.prompt_event());
                        state.pending_confirm = Some(pending);
                    } else {
                        spawn_quick_switcher_open(
                            query.clone(),
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                        let pending = PendingConfirmation::QuickSwitcher {
                            query,
                            index: 1,
                            deferred_text: String::new(),
                            deferred_cmd: None,
                            follow_up: ConfirmFollowUp::VoiceCall,
                        };
                        sound.play(SoundKind::ToggleOn, &state.config.sound);
                        ui.emit_all(&pending.prompt_event());
                        state.pending_confirm = Some(pending);
                    }
                    return String::new();
                }
                SpecialVoiceAction::JoinVoiceChannel { query } => {
                    if state.pending_confirm.take().is_some() {
                        clear_confirmation_ui(ui);
                    }
                    let (candidates, is_single_exact) =
                        discord::find_matching_targets(&query, &state.config.discord_targets.targets);
                    let ch_cands: Vec<DiscordTarget> = candidates
                        .into_iter()
                        .filter(|t| t.kind == config::DiscordTargetKind::Channel)
                        .collect();
                    if is_single_exact && ch_cands.len() == 1 {
                        sound.play(SoundKind::Send, &state.config.sound);
                        let chosen = ch_cands[0].clone();
                        let label = discord::target_display_label(Some(&chosen));
                        spawn_join_voice_channel(
                            Some(chosen),
                            false,
                            label,
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                    } else if !ch_cands.is_empty() {
                        let first = ch_cands[0].clone();
                        if first.webhook_url.trim().is_empty() {
                            spawn_navigate_target(
                                first,
                                state.effective_guard(),
                                state.config.discord_targets.navigate_delay_ms,
                                proxy.clone(),
                            );
                        }
                        let pending = PendingConfirmation::RegisteredCandidates {
                            query,
                            candidates: ch_cands,
                            index: 0,
                            deferred_text: String::new(),
                            deferred_cmd: None,
                            follow_up: ConfirmFollowUp::VoiceChannel,
                        };
                        sound.play(SoundKind::ToggleOn, &state.config.sound);
                        ui.emit_all(&pending.prompt_event());
                        state.pending_confirm = Some(pending);
                    } else {
                        let clean_q = discord::strip_honorific(&query).to_string();
                        spawn_quick_switcher_raw(
                            format!("!{}", clean_q),
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                        let pending = PendingConfirmation::QuickSwitcher {
                            query: clean_q,
                            index: 1,
                            deferred_text: String::new(),
                            deferred_cmd: None,
                            follow_up: ConfirmFollowUp::VoiceChannel,
                        };
                        sound.play(SoundKind::ToggleOn, &state.config.sound);
                        ui.emit_all(&pending.prompt_event());
                        state.pending_confirm = Some(pending);
                    }
                    return String::new();
                }
                SpecialVoiceAction::LeaveVoiceCall => {
                    if state.pending_confirm.take().is_some() {
                        clear_confirmation_ui(ui);
                    }
                    sound.play(SoundKind::Cancel, &state.config.sound);
                    let guard = state.effective_guard();
                    let p = proxy.clone();
                    thread::spawn(move || {
                        let res = automation::leave_discord_voice(&guard);
                        let _ = p.send_event(match res {
                            Ok(msg) => UserEvent::AutomationResult {
                                ok: true,
                                action: "voice_leave".into(),
                                message: msg,
                            },
                            Err(err) => UserEvent::AutomationResult {
                                ok: false,
                                action: "voice_leave".into(),
                                message: err,
                            },
                        });
                    });
                    return String::new();
                }
                SpecialVoiceAction::QuickReplyDm(reply_body) => {
                    if let Some((sender, ts)) = state.last_dm_sender_info.clone() {
                        if ts.elapsed() <= Duration::from_secs(60) {
                            let dm_only: Vec<DiscordTarget> = state
                                .config
                                .discord_targets
                                .targets
                                .iter()
                                .filter(|t| t.kind == DiscordTargetKind::Dm)
                                .cloned()
                                .collect();
                            let (cands, _) = discord::find_matching_targets(&sender, &dm_only);
                            if let Some(t) = cands.first().cloned() {
                                let eff_guard = state.effective_guard();
                                let integ = state.config.discord_integration.clone();
                                let delay = state.config.discord_targets.navigate_delay_ms;
                                let p = proxy.clone();
                                let msg_text = reply_body.clone();
                                thread::spawn(move || {
                                    let res = automation::send_to_discord_target(
                                        &msg_text,
                                        true,
                                        Some(&t),
                                        true,
                                        delay,
                                        &eff_guard,
                                        &integ,
                                    );
                                    let _ = p.send_event(match res {
                                        Ok(m) => UserEvent::AutomationResult {
                                            ok: true,
                                            action: "quick_reply".into(),
                                            message: m,
                                        },
                                        Err(e) => UserEvent::AutomationResult {
                                            ok: false,
                                            action: "quick_reply".into(),
                                            message: e,
                                        },
                                    });
                                });
                                return reply_body;
                            }
                        }
                    }
                    // Fallback: avoid silently leaking a DM reply to an active server channel
                    if state
                        .active_discord_target()
                        .is_some_and(|t| t.kind == DiscordTargetKind::Channel)
                    {
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "直近のDM相手が見つからないため送信を中止しました（サーバーチャンネルへの誤送信を防止）".into(),
                            },
                        );
                        return String::new();
                    }
                    spawn_send_for_state(reply_body.clone(), true, "quick_reply", state, proxy.clone());
                    return reply_body;
                }
            }
        }
    }

    let eff_filter = state.effective_filter();
    let active_targets_cfg = if state.config.guard.target_locked {
        // When Target Lock is active (#32), do not allow passphrase target switching!
        let mut locked = state.config.discord_targets.clone();
        locked.switch_prefixes.clear();
        locked.switch_suffixes.clear();
        locked.reset_phrases.clear();
        locked.allow_standalone_passphrase = false;
        locked
    } else {
        state.config.discord_targets.clone()
    };
    // v1.10.1: 音韻置換の読み補完（DM 読み上げと同じ Mecari を借りる）
    let mecari_reading = if state.config.stt.accuracy.phonetic_mecari_reading {
        state.mecari_shared.clone()
    } else {
        None
    };
    let processed = processor::process_transcript_full_v18(
        raw,
        &eff_filter,
        &state.config.commands,
        &active_targets_cfg,
        &state.config.snippets,
        &state.config.emoji_aliases,
        state.config.stt.accuracy.stutter_cleanup,
        state.config.stt.accuracy.phonetic_fuzzy_matching,
        state.config.stt.accuracy.phonetic_dict_enabled,
        &state.pending_low_conf_spans,
        if state.config.stt.accuracy.personal_ngram_enabled {
            Some(&state.personal_ngram)
        } else {
            None
        },
        mecari_reading
            .as_deref()
            .map(|m| m as &dyn processor::phonetic::ReadingCompleter),
    );
    let final_text = processed.text.clone();

    // Auto re-speak habit learning (#5): if user cancelled within last 10s and now says a corrected phrase
    if state.config.stt.accuracy.auto_learn_respeak && !final_text.is_empty() && processed.command.is_none() {
        if let Some((cancelled, ts)) = state.last_cancelled_raw.take() {
            if ts.elapsed() <= Duration::from_secs(10) {
                if let Some(pair) = processor::phonetic::extract_respeak_habit_pair(&cancelled, &final_text) {
                    if !state.config.speech_habits.iter().any(|h| h.from == pair.from) {
                        state.stats.record_learning(&pair.from, &pair.to);
                        state.stats.save_to(&state.stats_path);
                        state.config.speech_habits.push(pair.clone());
                        let _ = state.config.save_to(&state.config_path);
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: format!(
                                    "言い直しから発音クセを学習しました: 「{}」→「{}」",
                                    pair.from, pair.to
                                ),
                            },
                        );
                    }
                }
            }
        }
    }

    if processed.target_switch.is_some() || processed.command == Some(VoiceCommand::ClearAll) {
        if state.pending_confirm.take().is_some() {
            clear_confirmation_ui(ui);
        }
    }

    if state.sleeping {
        if processed.command == Some(VoiceCommand::Resume) {
            state.sleeping = false;
            sound.play(SoundKind::ToggleOn, &state.config.sound);
            if let Some(ref t) = tray {
                t.update_state(state.tray_state(), state.overlay_visible);
            }
            ui.emit_all(&state.status_event());
            ui.emit_all(
                &BackendEvent::CommandExecuted {
                    action: VoiceCommand::Resume.as_str().into(),
                    detail: "音声認識を再開しました".into(),
                },
            );
        }
        return String::new();
    }

    // 2. Handle friend name / passphrase target switching
    if let Some(switch_action) = processed.target_switch {
        match switch_action {
            TargetSwitchAction::Reset => {
                state.config.discord_targets.active_target_id = None;
                state.last_direct_utterance.clear();
                state.recent_sent_texts.clear();
                let _ = state.config.save_to(&state.config_path);
                sound.play(SoundKind::ToggleOff, &state.config.sound);
                ui.emit_all(&state.status_event());
                ui.emit_all(
                    &BackendEvent::CommandExecuted {
                        action: "target_reset".into(),
                        detail: "宛先指定を解除しました（現在の画面へ送信）".into(),
                    },
                );
            }
            TargetSwitchAction::SwitchExact(target_id) => {
                if let Some(target) = state.config.discord_targets.find_by_id(&target_id).cloned() {
                    let has_send = processed.command == Some(VoiceCommand::Send);
                    let direct_will_send = state.config.input_mode == InputMode::Direct
                        && !processed.text.is_empty()
                        && state.config.discord_targets.auto_navigate_on_send;
                    activate_registered_target(
                        target,
                        !has_send && !direct_will_send,
                        state,
                        ui,
                        sound,
                        proxy,
                    );
                }
            }
            TargetSwitchAction::QueryFriend(query) => {
                let (candidates, is_single_exact) =
                    discord::find_matching_targets(&query, &state.config.discord_targets.targets);

                if is_single_exact && candidates.len() == 1 {
                    let has_send = processed.command == Some(VoiceCommand::Send);
                    let direct_will_send = state.config.input_mode == InputMode::Direct
                        && !processed.text.is_empty()
                        && state.config.discord_targets.auto_navigate_on_send;
                    activate_registered_target(
                        candidates[0].clone(),
                        !has_send && !direct_will_send,
                        state,
                        ui,
                        sound,
                        proxy,
                    );
                } else if !candidates.is_empty() {
                    // Multiple (or fuzzy) registered candidates -> show 1st candidate's DM & ask confirmation!
                    let first = candidates[0].clone();
                    if first.webhook_url.trim().is_empty() {
                        spawn_navigate_target(
                            first,
                            state.effective_guard(),
                            state.config.discord_targets.navigate_delay_ms,
                            proxy.clone(),
                        );
                    }
                    let pending = PendingConfirmation::RegisteredCandidates {
                        query,
                        candidates,
                        index: 0,
                        deferred_text: processed.text,
                        deferred_cmd: processed.command,
                        follow_up: ConfirmFollowUp::Chat,
                    };
                    sound.play(SoundKind::ToggleOn, &state.config.sound);
                    ui.emit_all(&pending.prompt_event());
                    state.pending_confirm = Some(pending);
                    return final_text;
                } else if state.config.discord_targets.use_quick_switcher_for_unknown {
                    // Unregistered friend -> open Discord Quick Switcher (Ctrl+K) with @<name> and ask confirmation!
                    spawn_quick_switcher_open(
                        query.clone(),
                        state.effective_guard(),
                        state.config.discord_targets.navigate_delay_ms,
                        proxy.clone(),
                    );
                    let pending = PendingConfirmation::QuickSwitcher {
                        query,
                        index: 1,
                        deferred_text: processed.text,
                        deferred_cmd: processed.command,
                        follow_up: ConfirmFollowUp::Chat,
                    };
                    sound.play(SoundKind::ToggleOn, &state.config.sound);
                    ui.emit_all(&pending.prompt_event());
                    state.pending_confirm = Some(pending);
                    return final_text;
                } else {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: format!("「{}」に一致する宛先が見つかりませんでした", query),
                        },
                    );
                    return final_text;
                }
            }
        }
    }

    execute_text_and_command(
        processed.text,
        processed.command,
        state,
        ui,
        tray,
        sound,
        proxy,
    );
    final_text
}

const MAIN_WINDOW_TITLE: &str = "VoxDrop — ハンズフリー音声チャット支援";

struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const core::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut core::ffi::c_void;
    }

    let mutex_name: Vec<u16> = "Local\\VoxDrop_SingleInstance_Mutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        let raw_handle = CreateMutexW(core::ptr::null(), 0, mutex_name.as_ptr());
        if raw_handle.is_null() {
            return Some(SingleInstanceGuard(HANDLE::default()));
        }
        let handle = HANDLE(raw_handle);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            let title_w: Vec<u16> = format!("{MAIN_WINDOW_TITLE}\0").encode_utf16().collect();
            if let Ok(hwnd) = FindWindowW(None, PCWSTR(title_w.as_ptr())) {
                if !hwnd.0.is_null() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(_instance_guard) = acquire_single_instance() else {
        return Ok(());
    };
    let mut shell = shell::Shell::new();
    let proxy = shell.proxy();

    let (boot_cfg, boot_cfg_path) = AppConfig::load_or_default();
    let mut state = AppState::new(boot_cfg, boot_cfg_path);

    let sound_player = SoundPlayer::new();
    // Start STT worker immediately with lightweight placeholder, then warm-load resident C API DLL in background!
    let stt_tx = spawn_stt_worker(Arc::new(BootLoadingEngine), proxy.clone());
    spawn_stt_loader(state.config.stt.clone(), None, proxy.clone());
    spawn_active_window_monitor(state.shared_guard.clone(), proxy.clone());
    spawn_clipboard_url_watcher(state.clipboard_watch_flag.clone(), proxy.clone());

    let audio_proxy = proxy.clone();
    let audio_ctrl = AudioController::spawn(
        state.config.audio_device.clone(),
        state.config.vad.clone(),
        state.config.noise_cancel.clone(),
        move |ev| {
            let _ = audio_proxy.send_event(UserEvent::Audio(ev));
        },
    );

    let tts_proxy = proxy.clone();
    let tts_ctrl = TtsQueueController::spawn(state.config.discord_tts.clone(), move |status| {
        let _ = tts_proxy.send_event(UserEvent::TtsStatus(status));
    });
    state.mecari_shared = Some(tts_ctrl.mecari_handle());

    let notif_proxy = proxy.clone();
    let notif_ctrl = NotificationController::spawn(state.config.discord_tts.clone(), move |ev| {
        let _ = notif_proxy.send_event(UserEvent::Notification(ev));
    });

    if state.config.discord_tts.enabled && state.config.discord_tts.voicevox.auto_launch {
        spawn_voicevox_autostart(
            state.config.discord_tts.voicevox.base_url.clone(),
            state.config.discord_tts.voicevox.exe_path.clone(),
            proxy.clone(),
        );
    }

    audio_ctrl.set_fallbacks(state.config.audio_device_fallbacks.clone());
    audio_ctrl.set_streaming_preview_ms(if state.config.stt.accuracy.streaming_preview_enabled {
        state.config.stt.accuracy.streaming_interval_ms
    } else {
        0
    });

    if state.config.stt.engine.eq_ignore_ascii_case("local-http")
        && state.config.stt.http_asr.auto_launch
    {
        spawn_http_asr_autostart(state.config.stt.http_asr.clone(), proxy.clone());
    }
    if state.config.stt.accuracy.llm.enabled && state.config.stt.accuracy.llm.auto_launch {
        let lcfg = state.config.stt.accuracy.llm.clone();
        let scfg = state.config.stt.clone();
        let rt_dir = state.runtime_dir.clone();
        let lp = proxy.clone();
        thread::spawn(move || {
            let res = stt::llm_corrector::ensure_llm_server_running_with_dirs(
                &lcfg,
                &scfg,
                rt_dir.as_deref(),
            );
            let _ = lp.send_event(UserEvent::LlmHealthDone(res));
        });
    }
    // Non-intrusive once-per-startup GitHub Releases update check (#33)
    {
        let up_proxy = proxy.clone();
        thread::spawn(move || {
            if let Some((latest_tag, url)) = stats::check_latest_release_non_blocking() {
                let _ = up_proxy.send_event(UserEvent::AppUpdateFound { latest_tag, url });
            }
        });
    }

    let hk_proxy = proxy.clone();
    let (mut hotkey_mgr, initial_hk_warnings) =
        match HotkeyManager::new(&state.config.hotkeys, move |action| {
            let _ = hk_proxy.send_event(UserEvent::Hotkey(action));
        }) {
            Ok((mgr, warns)) => (Some(mgr), warns),
            Err(e) => {
                eprintln!("[hotkey warning] {}", e);
                (None, vec![e])
            }
        };

    // メイン画面とミニ HUD を作り、業務ロジック用の送信口を受け取る（GPUI 移行 Phase 0/1）
    let ui = shell.build_ui(&app_core::ShellConfig {
        start_minimized: state.config.start_minimized,
        overlay_visible: state.overlay_visible,
        overlay_x: state.config.overlay.x,
        overlay_y: state.config.overlay.y,
        overlay_click_through: state.config.overlay.click_through,
    })?;

    let tray_proxy = proxy.clone();
    let mut tray = match TrayManager::new(move |action| {
        let _ = tray_proxy.send_event(UserEvent::Tray(action));
    }) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("[tray warning] {}", e);
            None
        }
    };

    if let Some(ref t) = tray {
        t.update_state(state.tray_state(), state.overlay_visible);
    }

    // PC の起動直後はタスクバーがまだ無く、アイコンを作れないことがある。2秒おきに1分ほど試す
    let tray_retry_proxy = proxy.clone();
    if tray.is_none() {
        let p = proxy.clone();
        thread::spawn(move || {
            for n in 1..=30 {
                thread::sleep(Duration::from_secs(2));
                let _ = p.send_event(UserEvent::RetryTray { last: n == 30 });
            }
        });
    }

    let mut pending_boot_warnings = initial_hk_warnings;

    let mut shutting_down = false;
    shell.run(Box::new(move |event: UserEvent, host: &dyn WindowHost| {

        macro_rules! perform_clean_exit {
            () => {{
                if !shutting_down {
                    shutting_down = true;
                    host.set_main_visible(false);
                    host.set_overlay_visible(false);
                    let _ = tray.take();
                    let _ = hotkey_mgr.take();
                    let _ = state.config.save_to(&state.config_path);
                    notif_ctrl.shutdown();
                    tts_ctrl.shutdown();
                    audio_ctrl.shutdown();
                    let _ = stt_tx.send(SttWorkerMsg::Shutdown);
                    if let Ok(mut g) = AB_ENGINE_CACHE.lock() {
                        *g = None;
                    }

                    let stop_vv = state.config.discord_tts.voicevox.stop_on_exit;
                    let stop_asr = state.config.stt.http_asr.stop_on_exit;
                    let stop_llm = state.config.stt.accuracy.llm.stop_on_exit;
                    if stop_vv || stop_asr || stop_llm {
                        let (done_tx, done_rx) = mpsc::channel::<()>();
                        thread::spawn(move || {
                            let mut handles = Vec::new();
                            if stop_vv {
                                handles.push(thread::spawn(|| {
                                    tts::launcher::stop_if_started_by_us();
                                }));
                            }
                            if stop_asr {
                                handles.push(thread::spawn(|| {
                                    stt::http_asr::stop_http_asr_if_started_by_us();
                                }));
                            }
                            if stop_llm {
                                handles.push(thread::spawn(|| {
                                    stt::llm_corrector::stop_llm_server_if_started_by_us();
                                }));
                            }
                            for h in handles {
                                let _ = h.join();
                            }
                            let _ = done_tx.send(());
                        });
                        let _ = done_rx.recv_timeout(Duration::from_millis(1200));
                    }
                }
                // Bypass blocking WebView2/COM/CPAL drop deadlocks on Windows exit
                std::process::exit(0);
            }};
        }

        match event {
            UserEvent::MainCloseRequested => {
                // If the tray icon is unavailable or the window is already hidden
                // (e.g. Task Manager "End task" sending WM_CLOSE), exit cleanly instead of trapping the process.
                if tray.is_none() || !host.main_visible() {
                    perform_clean_exit!();
                } else {
                    host.set_main_visible(false);
                }
            }
            UserEvent::OverlayCloseRequested => {
                host.set_overlay_visible(false);
                state.overlay_visible = false;
                if let Some(ref t) = tray {
                    t.update_state(state.tray_state(), state.overlay_visible);
                }
                ui.emit_all(&state.status_event());
            }
            UserEvent::RetryTray { last } => {
                if tray.is_none() && !shutting_down {
                    let p = tray_retry_proxy.clone();
                    match TrayManager::new(move |action| {
                        let _ = p.send_event(UserEvent::Tray(action));
                    }) {
                        Ok(t) => {
                            t.update_state(state.tray_state(), state.overlay_visible);
                            tray = Some(t);
                        }
                        // トレイも窓も無いと操作できなくなるので、窓を出す
                        Err(_) if last && !host.main_visible() => {
                            host.set_main_visible(true);
                            host.focus_main();
                        }
                        Err(_) => {}
                    }
                }
            }
            UserEvent::OverlayMoved { x, y } => {
                // Keep user's default HUD coordinates intact while a GameProfile overrides position.
                let profile_overrides_pos = state
                    .active_profile()
                    .is_some_and(|p| p.overlay_x.is_some() && p.overlay_y.is_some());
                if !profile_overrides_pos {
                    state.config.overlay.x = x;
                    state.config.overlay.y = y;
                }
            }
            UserEvent::SttEngineLoaded {
                epoch,
                engine,
                runtime_dir,
                error,
            } => {
                if epoch != STT_LOADER_EPOCH.load(Ordering::SeqCst) {
                    return;
                }
                if runtime_dir.is_some() {
                    state.runtime_dir = runtime_dir;
                    audio_ctrl.set_runtime_dir(state.runtime_dir.clone());
                }
                let hints = build_stt_prompt_hints(&state.config, state.active_profile());
                engine.set_prompt_hints(&hints);
                state.stt_ready = engine.is_ready();
                state.stt_engine_name = engine.name();
                state.stt_device_name = engine.device_name();
                let _ = stt_tx.send(SttWorkerMsg::ReloadEngine(engine));
                emit_stt_models(&state, &ui);
                ui.emit_all(&state.status_event());
                if !state.stt_ready
                    && !state.first_run_model_download
                    && needs_first_run_model(&state.config.stt, state.runtime_dir.as_deref())
                {
                    state.first_run_model_download = true;
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: "初回のみ音声認識モデル（約 830 MB）をダウンロードしています。終わると自動で使えるようになります。".into(),
                        },
                    );
                    spawn_model_download(
                        FIRST_RUN_MODEL_ID.to_string(),
                        None,
                        None,
                        &state,
                        proxy.clone(),
                    );
                } else if let Some(err) = error {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                } else if state.stt_ready {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: format!(
                                "STT準備完了: {} [{}]",
                                state.stt_engine_name, state.stt_device_name
                            ),
                        },
                    );
                }
            }
            UserEvent::Audio(audio_ev) => match audio_ev {
                AudioEvent::Level {
                    rms,
                    is_speaking,
                    vad_prob,
                    rnnoise_active,
                    noise_floor,
                    effective_threshold,
                } => {
                    let main_vis = host.main_visible();
                    let ov_vis = state.overlay_visible;
                    if main_vis || ov_vis {
                        let ev = BackendEvent::AudioLevel {
                            rms,
                            is_speaking,
                            vad_prob,
                            rnnoise_active,
                            noise_floor,
                            effective_threshold,
                        };
                        ui.emit_to(
                            UiTargets {
                                main: main_vis,
                                overlay: ov_vis,
                            },
                            &ev,
                        );
                    }
                }
                AudioEvent::CalibrationDone {
                    noise_floor,
                    threshold,
                } => {
                    state.config.vad.threshold = (threshold * 1000.0).round() / 1000.0;
                    state.config.vad.auto_adjust = true;
                    let _ = state.config.save_to(&state.config_path);
                    finish_temporary_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                    ui.emit(
                        &BackendEvent::ConfigLoaded {
                            config: state.config.clone(),
                            config_path: state.config_path.display().to_string(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: format!(
                                "ノイズ測定完了！環境ノイズ: {:.3} → 自動しきい値: {:.3}",
                                noise_floor, threshold
                            ),
                        },
                    );
                }
                AudioEvent::SpeechStart => {
                    state.recognizing = true;
                    state.phase = "recognizing".into();
                    if let Some(ref t) = tray {
                        t.update_state(state.tray_state(), state.overlay_visible);
                    }
                    ui.emit_all(&state.status_event());
                }
                AudioEvent::SpeechCancelled => {
                    state.recognizing = false;
                    state.phase = "idle".into();
                    if let Some(ref t) = tray {
                        t.update_state(state.tray_state(), state.overlay_visible);
                    }
                    ui.emit_all(&state.status_event());
                }
                AudioEvent::UtterancePreview(samples) => {
                    if !state.panic_mode && !state.sleeping && state.config.stt.accuracy.streaming_preview_enabled {
                        let tgt_label = discord::target_display_label(
                            state.config.discord_targets.active_target(),
                        );
                        let hints = build_stt_prompt_hints_with_ctx(
                            &state.config,
                            state.active_profile(),
                            &state.recent_sent_strings(),
                            Some(&tgt_label),
                        );
                        let ctx = TranscribeContext {
                            language: state.config.stt.language.clone(),
                            hotwords_prompt: if hints.is_empty() { None } else { Some(hints) },
                            preset: state.config.stt.preset,
                            radio_clarity: state.config.noise_cancel.radio_clarity_mode,
                            eq_strength: state.config.noise_cancel.presence_eq_strength,
                            room_debox_strength: state.config.noise_cancel.room_debox_strength,
                            dereverb_enabled: state.config.noise_cancel.dereverb_enabled,
                            head_pad_ms: state.config.stt.accuracy.head_silence_pad_ms,
                            tail_pad_ms: state.config.stt.accuracy.tail_silence_pad_ms,
                            beam_size: 2,
                            temperature_fallback: false,
                        };
                        let _ = stt_tx.send(SttWorkerMsg::TranscribePreview { samples, ctx });
                    }
                }
                AudioEvent::Utterance(samples) => {
                    if state.panic_mode {
                        state.recognizing = false;
                        return;
                    }
                    if state.speaker_enroll_active {
                        state.speaker_enroll_buf.extend_from_slice(&samples);
                        let sec = state.speaker_enroll_buf.len() as f32 / 16_000.0;
                        if sec < 4.2 {
                            state.recognizing = false;
                            state.phase = "idle".into();
                            if let Some(ref t) = tray {
                                t.update_state(state.tray_state(), state.overlay_visible);
                            }
                            ui.emit_all(&state.status_event());
                            let status_ev = state.speaker_profile_status(
                                stt::local::discover_speaker_extractor(
                                    &state.config.stt,
                                    state.runtime_dir.as_deref(),
                                    &state.config.stt.accuracy.speaker_model_file,
                                )
                                .is_some(),
                                format!(
                                    "声紋録音中: {:.1}秒 / 4.5秒（あと {:.1}秒 普段通り話してください）",
                                    sec,
                                    (4.5 - sec).max(0.5)
                                ),
                            );
                            ui.emit(&status_ev);
                            return;
                        }
                        let enroll_samples = std::mem::take(&mut state.speaker_enroll_buf);
                        state.speaker_enroll_active = false;
                        state.recognizing = false;
                        finish_temporary_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                        let stt_cfg = state.config.stt.clone();
                        let rt = state.runtime_dir.clone();
                        let model_file = state.config.stt.accuracy.speaker_model_file.clone();
                        let created_at = format!("{} {}", current_local_ymd_hour().0, current_local_hms());
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = match stt::local::discover_speaker_extractor(
                                &stt_cfg,
                                rt.as_deref(),
                                &model_file,
                            ) {
                                Some(ext) => ext.compute_embedding(&enroll_samples).map(|emb| {
                                    audio::speaker_id::SpeakerProfile {
                                        embedding: emb,
                                        model_name: ext.model_name().to_string(),
                                        sample_seconds: enroll_samples.len() as f32 / 16_000.0,
                                        created_at,
                                    }
                                }),
                                None => Err(
                                    "話者照合モデル (3D-Speaker ONNX) が見つかりません。詳細設定のモデルカタログから導入してください。"
                                        .into(),
                                ),
                            };
                            let _ = p.send_event(UserEvent::SpeakerEnrollDone(res));
                        });
                        return;
                    }
                    let recent_msgs = state.recent_sent_strings();
                    let tgt_label =
                        discord::target_display_label(state.config.discord_targets.active_target());
                    let hints = build_stt_prompt_hints_with_ctx(
                        &state.config,
                        state.active_profile(),
                        &recent_msgs,
                        Some(&tgt_label),
                    );
                    let eff_beam = if state.eco_mode_active || state.vram_eco_offloaded {
                        1
                    } else {
                        state.config.stt.accuracy.beam_size
                    };
                    let eff_preset = if state.night_mode_active {
                        config::ConversationPreset::Slow
                    } else {
                        state.config.stt.preset
                    };
                    let eff_eq = if state.night_mode_active {
                        state.config.noise_cancel.presence_eq_strength.max(0.65)
                    } else {
                        state.config.noise_cancel.presence_eq_strength
                    };
                    let ctx = TranscribeContext {
                        language: state.config.stt.language.clone(),
                        hotwords_prompt: if hints.is_empty() { None } else { Some(hints) },
                        preset: eff_preset,
                        radio_clarity: state.config.noise_cancel.radio_clarity_mode,
                        eq_strength: eff_eq,
                        room_debox_strength: state.config.noise_cancel.room_debox_strength,
                        dereverb_enabled: state.config.noise_cancel.dereverb_enabled,
                        head_pad_ms: state.config.stt.accuracy.head_silence_pad_ms,
                        tail_pad_ms: state.config.stt.accuracy.tail_silence_pad_ms,
                        beam_size: eff_beam,
                        temperature_fallback: state.config.stt.accuracy.temperature_fallback,
                    };
                    let game_name = state.active_profile().map(|p| p.name.clone());
                    let eff_filter = state.effective_filter();
                    let style = state
                        .active_profile()
                        .and_then(|p| p.speech_style)
                        .unwrap_or(state.config.stt.accuracy.llm.style);
                    let personal_ngram = if state.config.stt.accuracy.personal_ngram_enabled {
                        Some(state.personal_ngram.clone())
                    } else {
                        None
                    };
                    let _ = stt_tx.send(SttWorkerMsg::Transcribe {
                        samples,
                        ctx,
                        accuracy: state.config.stt.accuracy.clone(),
                        noise_stt: state.config.noise_cancel.stt_engine,
                        dpdfnet_limit_db: state.config.noise_cancel.dpdfnet_attenuation_limit_db,
                        stt_cfg: state.config.stt.clone(),
                        runtime_dir: state.runtime_dir.clone(),
                        recent_msgs,
                        target_label: tgt_label,
                        game_name,
                        dict: eff_filter.dictionary,
                        speech_style: style,
                        speaker_profile: state.speaker_profile.clone(),
                        personal_ngram,
                    });
                }
                AudioEvent::DeviceSwitched { from, to } => {
                    state.config.audio_device = Some(to.clone());
                    let _ = state.config.save_to(&state.config_path);
                    // 画面にも知らせる（知らせないと、次の設定保存で元のマイクに戻ってしまう）
                    ui.emit(
                        &BackendEvent::AudioDevices {
                            devices: list_input_devices(),
                            selected: state.config.audio_device.clone(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: format!(
                                "マイク自動切替 (#18): {} → {}",
                                from.as_deref().unwrap_or("既定"),
                                to
                            ),
                        },
                    );
                }
                AudioEvent::Notice(message) => {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message,
                        },
                    );
                }
                AudioEvent::Error(err) => {
                    abort_voice_tasks(&mut state, &ui, "マイクのエラーで中止しました");
                    state.auto_listen = false;
                    state.listening = false;
                    state.recognizing = false;
                    state.ptt_active = false;
                    state.phase = "idle".into();
                    if let Some(ref t) = tray {
                        t.update_state(state.tray_state(), state.overlay_visible);
                    }
                    ui.emit_all(&state.status_event());
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::PhaseUpdate(ph) => {
                state.phase = ph;
                ui.emit_all(&state.status_event());
            }
            UserEvent::StreamingPreviewReady(pv_text) => {
                if !state.panic_mode {
                    ui.emit_all(
                        &BackendEvent::StreamingPreview { draft: pv_text },
                    );
                }
            }
            UserEvent::LlmHealthDone(res) => match res {
                Ok(msg) => {
                    ui.emit(&BackendEvent::LlmHealthResult { ok: true, message: msg.clone() });
                    ui.emit(&BackendEvent::Toast { level: "ok".into(), message: msg });
                }
                Err(err) => {
                    ui.emit(&BackendEvent::LlmHealthResult { ok: false, message: err.clone() });
                    ui.emit(&BackendEvent::Toast { level: "error".into(), message: err });
                }
            },
            UserEvent::LlmSampleDone {
                ok,
                input,
                output,
                elapsed_ms,
                error,
            } => {
                ui.emit(
                    &BackendEvent::LlmSampleResult {
                        ok,
                        input,
                        output,
                        elapsed_ms,
                        error,
                    },
                );
            }
            UserEvent::AppUpdateFound { latest_tag, url } => {
                ui.emit(
                    &BackendEvent::AppUpdateAvailable {
                        current_tag: stats::CURRENT_APP_TAG.into(),
                        latest_tag: latest_tag.clone(),
                        url,
                    },
                );
                ui.emit(
                    &BackendEvent::Toast {
                        level: "info".into(),
                        message: format!("新しいバージョン {} が公開されています", latest_tag),
                    },
                );
            }
            UserEvent::TranscriptReady {
                samples_16k,
                duration_sec,
                peak_dbfs,
                infer_ms,
                rtf,
                engine_label,
                device_name,
                low_conf_spans,
                speaker_similarity,
                speaker_rejected,
                result,
            } => {
                state.recognizing = false;
                state.phase = "idle".into();
                if speaker_rejected {
                    if let Some(ref t) = tray {
                        t.update_state(state.tray_state(), state.overlay_visible);
                    }
                    ui.emit_all(&state.status_event());
                    let sim_val = speaker_similarity.unwrap_or(0.0);
                    state.push_diagnostic(
                        samples_16k,
                        duration_sec,
                        peak_dbfs,
                        infer_ms,
                        rtf,
                        device_name,
                        engine_label,
                        format!(
                            "[声紋不一致: 類似度 {:.2} < {:.2} / スキップ]",
                            sim_val, state.config.stt.accuracy.speaker_verify_threshold
                        ),
                        String::new(),
                        speaker_similarity,
                    );
                    ui.emit(
                        &BackendEvent::DiagnosticsUpdated {
                            items: state.diagnostic_dtos(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "info".into(),
                            message: format!(
                                "本人以外の声としてスキップしました（話者類似度 {:.2}）",
                                sim_val
                            ),
                        },
                    );
                    return;
                }
                state.last_infer_ms = infer_ms;
                state.last_rtf = rtf;
                if !device_name.is_empty() {
                    state.stt_device_name = device_name.clone();
                }
                let (ymd, _) = current_local_ymd_hour();
                state
                    .stats
                    .record_utterance(&ymd, &engine_label, &device_name, infer_ms);
                state.stats.save_to(&state.stats_path);
                ui.emit(&BackendEvent::StatsUpdated { summary: state.stats.summary() });

                if let Some(ref t) = tray {
                    t.update_state(state.tray_state(), state.overlay_visible);
                }
                ui.emit_all(&state.status_event());

                match result {
                    Ok(raw) => {
                        let trimmed = raw.trim().to_string();
                        if state.calibration_wizard_active {
                            state.calibration_wizard_active = false;
                            finish_temporary_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                            let tempo = crate::audio::enhance::estimate_speech_tempo_score(&samples_16k);
                            let hw = gpu_diag::detect_hardware_profile(state.runtime_dir.as_deref());
                            let rec_vad = if peak_dbfs < -24.0 { 0.007 } else if peak_dbfs < -14.0 { 0.010 } else { 0.012 };
                            let rec_eq = if peak_dbfs < -18.0 || tempo >= 4.0 { 0.70 } else { 0.55 };
                            let rec_wsola = tempo >= 3.8;
                            let rec_noise = if peak_dbfs < -22.0 && !hw.is_on_battery {
                                "dpdfnet-16k"
                            } else if hw.is_on_battery {
                                "gtcrn-16k"
                            } else {
                                hw.recommended_stt_noise.as_str()
                            }
                            .to_string();
                            let note = format!(
                                "診断完了: ピーク {:.1} dBFS / 話速スコア {:.1} / 認識「{}」",
                                peak_dbfs, tempo, trimmed
                            );
                            ui.emit(
                                &BackendEvent::CalibrationWizardResult {
                                    score_note: note,
                                    recommended_vad: rec_vad,
                                    recommended_eq: rec_eq,
                                    recommended_wsola: rec_wsola,
                                    recommended_model: hw.recommended_stt_model,
                                    recommended_noise_engine: rec_noise,
                                },
                            );
                            return;
                        }
                        let final_text = if !trimmed.is_empty() {
                            state.pending_low_conf_spans = low_conf_spans;
                            let out = handle_transcript(
                                &trimmed,
                                &mut state,
                                &ui,
                                &tray,
                                &sound_player,
                                &proxy,
                            );
                            state.pending_low_conf_spans.clear();
                            out
                        } else {
                            String::new()
                        };
                        state.push_diagnostic(
                            samples_16k,
                            duration_sec,
                            peak_dbfs,
                            infer_ms,
                            rtf,
                            device_name,
                            engine_label,
                            trimmed,
                            final_text,
                            speaker_similarity,
                        );
                        ui.emit(
                            &BackendEvent::DiagnosticsUpdated {
                                items: state.diagnostic_dtos(),
                            },
                        );
                    }
                    Err(err) => {
                        abort_voice_tasks(&mut state, &ui, "認識に失敗したため中止しました");
                        finish_temporary_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                        state.push_diagnostic(
                            samples_16k,
                            duration_sec,
                            peak_dbfs,
                            infer_ms,
                            rtf,
                            device_name,
                            engine_label,
                            format!("[エラー] {}", err),
                            String::new(),
                            speaker_similarity,
                        );
                        ui.emit(
                            &BackendEvent::DiagnosticsUpdated {
                                items: state.diagnostic_dtos(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "error".into(),
                                message: err,
                            },
                        );
                    }
                }
            }
            UserEvent::BenchSuiteDone {
                results,
                avg_similarity,
            } => {
                state.bench_running = None;
                if results.is_empty() {
                    ui.emit(&BackendEvent::TaskFailed { task: "bench".into() });
                    emit_toast(&ui, "error", "保存された発話のWAVを読み込めませんでした");
                } else {
                    ui.emit(
                        &BackendEvent::BenchmarkSuiteResult {
                            results,
                            avg_similarity,
                        },
                    );
                }
            }
            UserEvent::AutoTunerDone(res) => {
                state.bench_running = None;
                match res {
                    Ok(proposal) => ui.emit(&BackendEvent::AutoTunerResult { proposal }),
                    Err(err) => {
                        ui.emit(&BackendEvent::TaskFailed { task: "tuner".into() });
                        emit_toast(&ui, "error", err);
                    }
                }
            }
            UserEvent::ThreeStageBenchDone(report) => {
                state.bench_running = None;
                ui.emit(&BackendEvent::ThreeStageBenchmarkResult { report });
            }
            UserEvent::SpeakerEnrollDone(res) => match res {
                Ok(prof) => {
                    let _ = prof.save_to(&state.speaker_profile_path);
                    let msg = format!(
                        "本人の声紋を登録しました（{:.1}秒 / {}）",
                        prof.sample_seconds, prof.model_name
                    );
                    state.speaker_profile = Some(prof);
                    let status_ev = state.speaker_profile_status(true, msg.clone());
                    ui.emit(&status_ev);
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: msg,
                        },
                    );
                }
                Err(err) => {
                    let status_ev = state.speaker_profile_status(
                        stt::local::discover_speaker_extractor(
                            &state.config.stt,
                            state.runtime_dir.as_deref(),
                            &state.config.stt.accuracy.speaker_model_file,
                        )
                        .is_some(),
                        err.clone(),
                    );
                    ui.emit(&status_ev);
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            }
            UserEvent::AbCompareDone {
                id,
                engine_label,
                device_name,
                infer_ms,
                rtf,
                result,
            } => match result {
                Ok(text) => {
                    ui.emit(
                        &BackendEvent::AbCompareResult {
                            id,
                            ok: true,
                            engine_label,
                            device_name,
                            infer_ms,
                            rtf,
                            text,
                            error: None,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::AbCompareResult {
                            id,
                            ok: false,
                            engine_label,
                            device_name,
                            infer_ms,
                            rtf,
                            text: String::new(),
                            error: Some(err),
                        },
                    );
                }
            },
            UserEvent::SendCountdownTick {
                id,
                remaining_ms,
                total_ms,
            } => {
                if let Some(ref pending) = state.pending_countdown {
                    if pending.id == id {
                        let preview: String = pending.text.chars().take(60).collect();
                        ui.emit_all(
                            &BackendEvent::SendCountdown {
                                active: true,
                                remaining_ms,
                                total_ms,
                                preview_text: preview,
                            },
                        );
                    }
                }
            }
            UserEvent::SendCountdownFire { id } => {
                let matches_id = state
                    .pending_countdown
                    .as_ref()
                    .map(|p| p.id == id)
                    .unwrap_or(false);
                if matches_id {
                    if let Some(pending) = state.pending_countdown.take() {
                        ui.emit_all(
                            &BackendEvent::SendCountdown {
                                active: false,
                                remaining_ms: 0,
                                total_ms: 0,
                                preview_text: String::new(),
                            },
                        );
                        spawn_send_for_state(
                            pending.text,
                            pending.press_enter,
                            pending.action,
                            &state,
                            proxy.clone(),
                        );
                    }
                }
            }
            UserEvent::SendCountdownCancelEsc { id } => {
                let matches_id = state
                    .pending_countdown
                    .as_ref()
                    .map(|p| p.id == id)
                    .unwrap_or(false);
                if matches_id {
                    cancel_send_countdown(
                        &mut state,
                        &ui,
                        &sound_player,
                        "Escキーで送信をキャンセルしました",
                    );
                }
            }
            UserEvent::ModelDownloadProgress {
                model_id,
                progress,
                message,
                done,
                ok,
            } => {
                ui.emit(
                    &BackendEvent::ModelDownloadProgress {
                        model_id: model_id.clone(),
                        progress,
                        message: message.clone(),
                        done,
                        ok,
                    },
                );
                let first_run_done_ok = done
                    && ok
                    && state.first_run_model_download
                    && model_id == FIRST_RUN_MODEL_ID;
                if done && model_id == FIRST_RUN_MODEL_ID {
                    state.first_run_model_download = false;
                }
                if done {
                    if ok {
                        let _ = stt_tx.send(SttWorkerMsg::ClearCaches);
                    }
                    emit_stt_models(&state, &ui);
                    let err_msg = message.clone();
                    ui.emit(
                        &BackendEvent::Toast {
                            level: if ok { "ok" } else { "error" }.into(),
                            message,
                        },
                    );
                    if !ok
                        && (err_msg.contains("404")
                            || err_msg.contains("HTMLエラーページ")
                            || err_msg.contains("未知のモデルID")
                            || err_msg.contains("見つかりません"))
                    {
                        let data_dir = state.data_dir();
                        let broken_id = model_id.clone();
                        let p = proxy.clone();
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: format!(
                                    "「{}」が見つからないため、最新・代替モデルを自動探索しています...",
                                    broken_id
                                ),
                            },
                        );
                        thread::spawn(move || {
                            let res = stt::catalog::discover_latest_and_alternative_models_winhttp(
                                &data_dir,
                                Some(&broken_id),
                            );
                            let _ = p.send_event(UserEvent::ModelsDiscoveredDone(res));
                        });
                    }
                    let mut preset_applied = false;
                    if ok && state.config.auto_apply_preset_on_download {
                        preset_applied = apply_model_auto_preset_for_state(
                            &mut state,
                            &model_id,
                            &audio_ctrl,
                            &ui,
                            &proxy,
                        );
                        if !preset_applied {
                            emit_catalog_inventory(&state, &ui);
                        }
                    } else {
                        emit_catalog_inventory(&state, &ui);
                    }
                    if first_run_done_ok && !preset_applied {
                        // 初回ダウンロードしたモデルでエンジンを読み込み直す
                        spawn_stt_loader(
                            state.config.stt.clone(),
                            state.runtime_dir.clone(),
                            proxy.clone(),
                        );
                    }
                }
            }
            UserEvent::ModelDeleted {
                deleted_was_llm,
                config_before,
                result,
            } => match result {
                Ok(freed) => {
                    let _ = state.config.save_to(&state.config_path);
                    state.stt_ready = false;
                    state.stt_engine_name = "標準モデルへ再読込中...".into();
                    spawn_stt_loader(
                        state.config.stt.clone(),
                        state.runtime_dir.clone(),
                        proxy.clone(),
                    );
                    emit_stt_models(&state, &ui);
                    emit_catalog_inventory(&state, &ui);
                    ui.emit(
                        &BackendEvent::ConfigLoaded {
                            config: state.config.clone(),
                            config_path: state.config_path.display().to_string(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: format!(
                                "モデルを削除し、{} を解放しました",
                                stt::catalog::format_bytes(freed)
                            ),
                        },
                    );
                }
                Err(err) => {
                    state.config = config_before;
                    audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                    let llm = state.config.stt.accuracy.llm.clone();
                    if deleted_was_llm && llm.enabled && llm.auto_launch {
                        let scfg = state.config.stt.clone();
                        let rt_dir = state.runtime_dir.clone();
                        thread::spawn(move || {
                            let _ = stt::llm_corrector::ensure_llm_server_running_with_dirs(
                                &llm,
                                &scfg,
                                rt_dir.as_deref(),
                            );
                        });
                    }
                    spawn_stt_loader(
                        state.config.stt.clone(),
                        state.runtime_dir.clone(),
                        proxy.clone(),
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::UrlHealthCheckDone(results) => {
                let mut ok_cnt = 0usize;
                let mut mir_cnt = 0usize;
                let mut ng_cnt = 0usize;
                for r in &results {
                    match r.status.as_str() {
                        "reachable" => ok_cnt += 1,
                        "mirror_reachable" => mir_cnt += 1,
                        "unreachable" => ng_cnt += 1,
                        _ => {}
                    }
                    state.model_health_map.insert(r.model_id.clone(), r.clone());
                }
                ui.emit(&BackendEvent::ModelUrlHealthUpdated { results });
                emit_catalog_inventory(&state, &ui);
                ui.emit(
                    &BackendEvent::Toast {
                        level: if ng_cnt > 0 { "warn" } else { "ok" }.into(),
                        message: format!(
                            "URL疎通診断完了: 取得可 {}件 / ミラー {}件 / 不可 {}件",
                            ok_cnt, mir_cnt, ng_cnt
                        ),
                    },
                );
            }
            UserEvent::OnlineCatalogSyncDone(res) => match res {
                Ok((updated_urls, added_models, summary)) => {
                    ui.emit(
                        &BackendEvent::OnlineCatalogSynced {
                            updated_urls,
                            added_models,
                            summary: summary.clone(),
                        },
                    );
                    emit_catalog_inventory(&state, &ui);
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: summary,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::ModelsDiscoveredDone(res) => match res {
                Ok(report) => {
                    ui.emit(
                        &BackendEvent::ModelsDiscovered {
                            ok: true,
                            added: report.added_models.clone(),
                            updated: report.updated_models.clone(),
                            summary: report.summary.clone(),
                        },
                    );
                    emit_catalog_inventory(&state, &ui);
                    emit_stt_models(&state, &ui);
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: report.summary,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::ModelsDiscovered {
                            ok: false,
                            added: Vec::new(),
                            updated: Vec::new(),
                            summary: err.clone(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::HttpAsrHealthDone(res) => match res {
                Ok(msg) => {
                    ui.emit(
                        &BackendEvent::HttpAsrHealthResult {
                            ok: true,
                            message: msg.clone(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "ok".into(),
                            message: msg,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::HttpAsrHealthResult {
                            ok: false,
                            message: err.clone(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::ActiveWindowChanged {
                process,
                target_active,
            } => {
                state.active_process = process.clone();
                state.target_active = target_active;
                if !process.is_empty() && !is_own_process(&process) {
                    state.last_external_process = process.clone();
                }
                let prev_profile = state.active_game_profile_id.clone();
                if let Some(matched) =
                    find_matching_game_profile(&process, &state.config.game_profiles)
                {
                    state.active_game_profile_id = Some(matched.id.clone());
                } else if !target_active {
                    state.active_game_profile_id = None;
                }
                if state.active_game_profile_id != prev_profile {
                    state.sync_guard();
                    let hints = build_stt_prompt_hints_with_ctx(
                        &state.config,
                        state.active_profile(),
                        &state.recent_sent_strings(),
                        None,
                    );
                    let _ = stt_tx.send(SttWorkerMsg::UpdatePromptHints(hints));
                    if let Some(p) = state.active_profile().cloned() {
                        if let (Some(x), Some(y)) = (p.overlay_x, p.overlay_y) {
                            host.set_overlay_position(x as f64, y as f64);
                        }
                        if let Some(op) = p.overlay_opacity {
                            ui.emit_overlay(
                                &BackendEvent::OverlayStyle {
                                    opacity: op.clamp(0.2, 1.0),
                                },
                            );
                        }
                    } else {
                        host.restore_overlay_position(
                            state.config.overlay.x,
                            state.config.overlay.y,
                        );
                        ui.emit_overlay(
                            &BackendEvent::OverlayStyle {
                                opacity: state.config.overlay.opacity.clamp(0.2, 1.0),
                            },
                        );
                    }
                }
                // #26 Night Mode Auto-Schedule + #16/#30 Periodic VRAM Watchdog & Battery Eco
                state.win_poll_ticks = state.win_poll_ticks.wrapping_add(1);
                if state.config.night_mode.enabled {
                    let (_, hour) = current_local_ymd_hour();
                    let s = state.config.night_mode.start_hour;
                    let e = state.config.night_mode.end_hour;
                    let in_night = if s <= e {
                        hour >= s && hour < e
                    } else {
                        hour >= s || hour < e
                    };
                    if in_night != state.night_mode_active {
                        state.night_mode_active = in_night;
                        audio_ctrl.update_vad(state.effective_vad_for_worker());
                        tts_ctrl.update_config(state.effective_tts_for_worker());
                    }
                } else {
                    if state.night_mode_active {
                        state.night_mode_active = false;
                        audio_ctrl.update_vad(state.config.vad.clone());
                        tts_ctrl.update_config(state.config.discord_tts.clone());
                    }
                }
                if state.win_poll_ticks % 20 == 1 {
                    let prev_eco = state.eco_mode_active;
                    let prev_vram = state.vram_eco_offloaded;
                    if state.config.power_eco.auto_battery_eco {
                        let (on_bat, _) = gpu_diag::query_power_status();
                        state.eco_mode_active = on_bat;
                    } else {
                        state.eco_mode_active = false;
                    }
                    if state.config.power_eco.vram_watchdog_enabled {
                        if let Some(adp) = gpu_diag::query_best_dxgi_adapter() {
                            if let Some(pct) = adp.vram_usage_pct {
                                let th = state.config.power_eco.vram_threshold_pct;
                                state.vram_eco_offloaded = if prev_vram {
                                    pct >= th.saturating_sub(10)
                                } else {
                                    pct >= th
                                };
                            }
                        }
                    } else {
                        state.vram_eco_offloaded = false;
                    }
                    if prev_eco != state.eco_mode_active || prev_vram != state.vram_eco_offloaded {
                        reload_stt_for_power_or_vram(&state, &stt_tx, &proxy);
                        let msg = if state.vram_eco_offloaded {
                            "VRAM高負荷を検知：STTを軽量/省メモリ構成へ退避しました"
                        } else if state.eco_mode_active {
                            "バッテリー駆動を検知：省電力Ecoスレッド設定へ切り替えました"
                        } else {
                            "電源/VRAM回復：通常STT構成へ復帰しました"
                        };
                        ui.emit(
                            &BackendEvent::Toast {
                                level: if state.vram_eco_offloaded || state.eco_mode_active {
                                    "warn"
                                } else {
                                    "ok"
                                }
                                .into(),
                                message: msg.into(),
                            },
                        );
                    }
                }
                ui.emit_all(&state.status_event());
            }
            UserEvent::DiscordUrlCopied {
                url,
                is_dm,
                guild_id,
                channel_id,
            } => {
                ui.emit(
                    &BackendEvent::DiscordUrlDetected {
                        url,
                        is_dm,
                        guild_id,
                        channel_id,
                    },
                );
            }
            UserEvent::DiscordUiScanDone(res) => match res {
                Ok(scan) => {
                    let channels_dto: Vec<ScannedChannelDto> = scan
                        .channels
                        .into_iter()
                        .map(|c| ScannedChannelDto {
                            server_name: c.server_name,
                            name: c.name,
                        })
                        .collect();
                    let msg = format!(
                        "スキャン完了: サーバー{}件 / チャンネル{}件 / フレンド{}人",
                        scan.servers.len(),
                        channels_dto.len(),
                        scan.friends.len()
                    );
                    ui.emit(
                        &BackendEvent::DiscordScanResult {
                            ok: true,
                            active_server: scan.active_server,
                            servers: scan.servers,
                            channels: channels_dto,
                            friends: scan.friends,
                            message: msg,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::DiscordScanResult {
                            ok: false,
                            active_server: String::new(),
                            servers: Vec::new(),
                            channels: Vec::new(),
                            friends: Vec::new(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::DiscordBotSyncDone(res) => match res {
                Ok(data) => {
                    let mut added_ch = 0usize;
                    let mut added_mem = 0usize;
                    let targets = &mut state.config.discord_targets.targets;

                    for ch in data.channels {
                        let exists = targets.iter().any(|t| {
                            t.kind == DiscordTargetKind::Channel && t.channel_id == ch.channel_id
                        });
                        if !exists {
                            targets.push(DiscordTarget {
                                id: format!("bot_ch_{}", ch.channel_id),
                                name: ch.name.clone(),
                                server_name: ch.server_name,
                                passphrases: vec![ch.name],
                                kind: DiscordTargetKind::Channel,
                                guild_id: ch.guild_id,
                                channel_id: ch.channel_id,
                                user_id: String::new(),
                                prepend_mention: false,
                                webhook_url: String::new(),
                            });
                            added_ch += 1;
                        }
                    }

                    for m in data.members {
                        let exists = targets.iter().any(|t| t.user_id == m.user_id);
                        if !exists {
                            targets.push(DiscordTarget {
                                id: format!("bot_u_{}", m.user_id),
                                name: m.name.clone(),
                                server_name: String::new(),
                                passphrases: vec![m.name],
                                kind: DiscordTargetKind::Mention,
                                guild_id: String::new(),
                                channel_id: String::new(),
                                user_id: m.user_id,
                                prepend_mention: true,
                                webhook_url: String::new(),
                            });
                            added_mem += 1;
                        }
                    }

                    let _ = state.config.save_to(&state.config_path);
                    let mut msg = format!(
                        "公式Bot同期完了: 新規チャンネル {}件 / メンバー {}人を追加しました",
                        added_ch, added_mem
                    );
                    if let Some(note) = data.member_note {
                        msg.push_str(" ");
                        msg.push_str(&note);
                    }
                    ui.emit(
                        &BackendEvent::ConfigLoaded {
                            config: state.config.clone(),
                            config_path: state.config_path.display().to_string(),
                        },
                    );
                    ui.emit(
                        &BackendEvent::DiscordBotSyncResult {
                            ok: true,
                            added_channels: added_ch,
                            added_members: added_mem,
                            message: msg,
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::DiscordBotSyncResult {
                            ok: false,
                            added_channels: 0,
                            added_members: 0,
                            message: err,
                        },
                    );
                }
            },
            UserEvent::AutomationResult {
                ok,
                action,
                message,
            } => {
                if ok {
                    if action == "send" || action == "send_draft" {
                        sound_player.play(SoundKind::Send, &state.config.sound);
                    }
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action,
                            detail: message,
                        },
                    );
                } else {
                    sound_player.play(SoundKind::Cancel, &state.config.sound);
                    let mut emitted_post_send_error = false;
                    for code in [
                        "profile_modal_stuck",
                        "composer_not_found",
                        "focus_failed",
                        "text_not_inserted",
                        "enter_not_sent",
                    ] {
                        if message.contains(code) {
                            ui.emit_all(
                                &BackendEvent::PostSendError {
                                    code: code.into(),
                                    detail: message.clone(),
                                },
                            );
                            emitted_post_send_error = true;
                            break;
                        }
                    }
                    if !emitted_post_send_error {
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "error".into(),
                                message,
                            },
                        );
                    }
                }
            }
            UserEvent::TtsStatus(status) => {
                if status.is_manual_test {
                    if let Some(ref err) = status.last_error {
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "error".into(),
                                message: format!("テスト読み上げ失敗: {}", err),
                            },
                        );
                    }
                }
                ui.emit(
                    &BackendEvent::TtsStatusChanged {
                        connected: status.connected,
                        speaking: status.speaking,
                        queued: status.queued,
                        last_error: status.last_error,
                    },
                );
            }
            UserEvent::Notification(ev) => match ev {
                NotificationEvent::SpeakText {
                    sender,
                    body,
                    speech_text,
                } => {
                    state.last_dm_sender_info = Some((sender.clone(), Instant::now()));
                    // 読み上げ時間帯の外なら読み上げずに捨てる（時間帯が始まってから読むことはしない）
                    let in_read_window = {
                        let (_, _, st) = current_local_time_raw();
                        state
                            .config
                            .discord_tts
                            .read_schedule
                            .allows_at(st.hour as u8, st.minute as u8)
                    };
                    if !state.panic_mode && in_read_window {
                        tts_ctrl.enqueue(speech_text, false);
                    }
                    if state.config.discord_tts.debug_log_toasts && !state.panic_mode {
                        let tag = if in_read_window {
                            "読み上げキュー追加"
                        } else {
                            "読み上げ時間外のためスキップ"
                        };
                        ui.emit(
                            &BackendEvent::ToastDebugLog {
                                text: format!("[{}] {}: {}", tag, sender, body),
                            },
                        );
                    }
                }
                NotificationEvent::DebugToast(line) => {
                    ui.emit(&BackendEvent::ToastDebugLog { text: line });
                }
            },
            UserEvent::MecariInstallProgress {
                progress,
                message,
                done,
                ok,
            } => {
                ui.emit(
                    &BackendEvent::MecariInstallProgress {
                        progress,
                        message: message.clone(),
                        done,
                        ok,
                    },
                );
                if done {
                    state.mecari_installing = false;
                    // 入れ直したファイルを次の読み上げで読み込み直す
                    tts_ctrl.unload_mecari();
                    processor::reading_completion::clear_cache();
                    ui.emit(
                        &BackendEvent::Toast {
                            level: if ok { "ok" } else { "error" }.into(),
                            message,
                        },
                    );
                    emit_mecari_status(&state, &tts_ctrl, &ui);
                }
            }
            UserEvent::MecariPreviewDone {
                ok,
                text,
                kana,
                message,
            } => {
                ui.emit(
                    &BackendEvent::MecariPreview {
                        ok,
                        text,
                        kana,
                        message,
                    },
                );
                emit_mecari_status(&state, &tts_ctrl, &ui);
            }
            UserEvent::VoicevoxHealthDone(res) => match res {
                Ok(ver) => {
                    ui.emit(
                        &BackendEvent::VoicevoxHealthResult {
                            ok: true,
                            version: Some(ver.clone()),
                            message: format!("VOICEVOX 接続OK (v{})", ver),
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::VoicevoxHealthResult {
                            ok: false,
                            version: None,
                            message: err,
                        },
                    );
                }
            },
            UserEvent::VoicevoxSpeakersDone(res) => match res {
                Ok(speakers) => {
                    let count = speakers.len();
                    let dto: Vec<VoicevoxSpeakerDto> = speakers
                        .into_iter()
                        .map(|s| VoicevoxSpeakerDto {
                            id: s.id,
                            name: s.name,
                            style_name: s.style_name,
                        })
                        .collect();
                    ui.emit(
                        &BackendEvent::VoicevoxSpeakersResult {
                            ok: true,
                            speakers: dto,
                            message: format!("VOICEVOX 話者リストを {} 件取得しました", count),
                        },
                    );
                }
                Err(err) => {
                    ui.emit(
                        &BackendEvent::VoicevoxSpeakersResult {
                            ok: false,
                            speakers: Vec::new(),
                            message: err,
                        },
                    );
                }
            },
            UserEvent::Hotkey(hk_action) => match hk_action {
                HotkeyAction::ToggleListening => {
                    toggle_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                }
                HotkeyAction::PushToTalkDown => {
                    if !state.ptt_active {
                        state.listening_before_ptt = state.listening && !state.auto_listen;
                        state.ptt_active = true;
                        set_listening_state(
                            true,
                            true,
                            &mut state,
                            &audio_ctrl,
                            &sound_player,
                            &ui,
                            &tray,
                        );
                    }
                }
                HotkeyAction::PushToTalkUp => {
                    if state.ptt_active {
                        state.ptt_active = false;
                        audio_ctrl.flush();
                        let restore = state.listening_before_ptt;
                        set_listening_state(
                            restore,
                            !restore,
                            &mut state,
                            &audio_ctrl,
                            &sound_player,
                            &ui,
                            &tray,
                        );
                    }
                }
                HotkeyAction::ClearDraft => {
                    state.draft_segments.clear();
                    if state.pending_confirm.take().is_some() {
                        clear_confirmation_ui(&ui);
                    }
                    sound_player.play(SoundKind::Cancel, &state.config.sound);
                    ui.emit_all(
                        &BackendEvent::TranscriptUpdate {
                            text: String::new(),
                            draft: String::new(),
                            is_final: true,
                        },
                    );
                    ui.emit_all(
                        &BackendEvent::CommandExecuted {
                            action: "clear_draft".into(),
                            detail: "ホットキーでドラフトを消去しました".into(),
                        },
                    );
                }
                HotkeyAction::ToggleOverlay => {
                    toggle_overlay(&mut state, &ui, host, &tray);
                }
                HotkeyAction::TogglePanicSafeMode => {
                    toggle_panic_safe_mode(
                        &mut state,
                        &audio_ctrl,
                        &tts_ctrl,
                        &sound_player,
                        &ui,
                        host,
                        &tray,
                    );
                }
            },
            UserEvent::Tray(action) => match action {
                TrayAction::ToggleListening => {
                    toggle_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                }
                TrayAction::ToggleOverlay => {
                    toggle_overlay(&mut state, &ui, host, &tray);
                }
                TrayAction::TogglePanicSafeMode => {
                    toggle_panic_safe_mode(
                        &mut state,
                        &audio_ctrl,
                        &tts_ctrl,
                        &sound_player,
                        &ui,
                        host,
                        &tray,
                    );
                }
                TrayAction::ShowMainWindow => {
                    host.set_main_visible(true);
                    host.focus_main();
                }
                TrayAction::Quit => {
                    perform_clean_exit!();
                }
            },
            ipc_event @ (UserEvent::Ipc(_) | UserEvent::Command(_)) => match match ipc_event {
                UserEvent::Ipc(raw) => ClientCommand::parse(&raw),
                UserEvent::Command(cmd) => Ok(cmd),
                _ => unreachable!(),
            } {
                Ok(cmd) => match cmd {
                    ClientCommand::GetConfig => {
                        state.config.auto_start = autostart::is_auto_start_enabled();
                        ui.emit(
                            &BackendEvent::ConfigLoaded {
                                config: state.config.clone(),
                                config_path: state.config_path.display().to_string(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::DiagnosticsUpdated {
                                items: state.diagnostic_dtos(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::StatsUpdated {
                                summary: state.stats.summary(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::BenchmarkCasesUpdated {
                                cases: state.bench_cases.clone(),
                            },
                        );
                        emit_catalog_inventory(&state, &ui);
                        ui.emit_overlay(
                            &BackendEvent::OverlayStyle {
                                opacity: state.config.overlay.opacity.clamp(0.2, 1.0),
                            },
                        );
                        ui.emit_all(&state.status_event());
                        if let Some(ref pending) = state.pending_confirm {
                            ui.emit_all(&pending.prompt_event());
                        }
                        let boot_hk_warnings: Vec<String> = pending_boot_warnings.drain(..).collect();
                        for w in &boot_hk_warnings {
                            eprintln!("[hotkey] {}", w);
                        }
                        ui.emit(
                            &BackendEvent::HotkeyStatus {
                                warnings: boot_hk_warnings,
                            },
                        );
                    }
                    ClientCommand::SaveConfig { config } => {
                        let stt_changed = state.config.stt.engine != config.stt.engine
                            || state.config.stt.model_dir != config.stt.model_dir
                            || state.config.stt.model_file != config.stt.model_file
                            || state.config.stt.cli_path != config.stt.cli_path
                            || state.config.stt.language != config.stt.language
                            || state.config.stt.threads != config.stt.threads
                            || state.config.stt.haas_mode != config.stt.haas_mode
                            || state.config.stt.http_asr != config.stt.http_asr;
                        let prev_llm_enabled = state.config.stt.accuracy.llm.enabled;
                        let hotkeys_changed = state.config.hotkeys != config.hotkeys;
                        let autostart_changed = state.config.auto_start != config.auto_start;
                        let should_launch_http_asr = config.stt.engine.eq_ignore_ascii_case("local-http")
                            && config.stt.http_asr.auto_launch
                            && (!state.config.stt.engine.eq_ignore_ascii_case("local-http")
                                || !state.config.stt.http_asr.auto_launch
                                || state.config.stt.http_asr.server_exe_path
                                    != config.stt.http_asr.server_exe_path
                                || state.config.stt.http_asr.base_url
                                    != config.stt.http_asr.base_url);
                        let should_launch_voicevox = config.discord_tts.enabled
                            && config.discord_tts.voicevox.auto_launch
                            && (!state.config.discord_tts.enabled
                                || !state.config.discord_tts.voicevox.auto_launch
                                || state.config.discord_tts.voicevox.exe_path
                                    != config.discord_tts.voicevox.exe_path
                                || state.config.discord_tts.voicevox.base_url
                                    != config.discord_tts.voicevox.base_url);
                        // ミニ HUD の位置は本体だけが知っている（画面の控えは古い）
                        let overlay_pos = (state.config.overlay.x, state.config.overlay.y);
                        state.config = config;
                        (state.config.overlay.x, state.config.overlay.y) = overlay_pos;
                        // 配信セーフ中は、設定を保存してもミニ HUD を出さない
                        state.overlay_visible = state.config.overlay.enabled && !state.panic_mode;
                        host.set_overlay_visible(state.overlay_visible);
                        host.set_overlay_click_through(state.config.overlay.click_through);
                        ui.emit_overlay(
                            &BackendEvent::OverlayStyle {
                                opacity: state.config.overlay.opacity.clamp(0.2, 1.0),
                            },
                        );
                        state.active_game_profile_id = find_matching_game_profile(
                            &state.active_process,
                            &state.config.game_profiles,
                        )
                        .map(|p| p.id.clone());
                        state.sync_guard();
                        state.clipboard_watch_flag.store(
                            state.config.discord_integration.clipboard_url_watch,
                            Ordering::Relaxed,
                        );
                        audio_ctrl.set_device(state.config.audio_device.clone());
                        audio_ctrl.set_fallbacks(state.config.audio_device_fallbacks.clone());
                        audio_ctrl.update_vad(state.effective_vad_for_worker());
                        audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                        audio_ctrl.set_streaming_preview_ms(
                            if state.config.stt.accuracy.streaming_preview_enabled {
                                state.config.stt.accuracy.streaming_interval_ms
                            } else {
                                0
                            },
                        );
                        tts_ctrl.update_config(state.effective_tts_for_worker());
                        notif_ctrl.update_config(state.config.discord_tts.clone());
                        if should_launch_voicevox {
                            spawn_voicevox_autostart(
                                state.config.discord_tts.voicevox.base_url.clone(),
                                state.config.discord_tts.voicevox.exe_path.clone(),
                                proxy.clone(),
                            );
                        }
                        if should_launch_http_asr {
                            spawn_http_asr_autostart(state.config.stt.http_asr.clone(), proxy.clone());
                        }
                        if state.config.stt.accuracy.llm.enabled
                            && state.config.stt.accuracy.llm.auto_launch
                        {
                            let lcfg = state.config.stt.accuracy.llm.clone();
                            let scfg = state.config.stt.clone();
                            let rt_dir = state.runtime_dir.clone();
                            let lp = proxy.clone();
                            thread::spawn(move || {
                                let res = stt::llm_corrector::ensure_llm_server_running_with_dirs(
                                    &lcfg,
                                    &scfg,
                                    rt_dir.as_deref(),
                                );
                                let _ = lp.send_event(UserEvent::LlmHealthDone(res));
                            });
                        } else if prev_llm_enabled && !state.config.stt.accuracy.llm.enabled {
                            thread::spawn(|| {
                                stt::llm_corrector::stop_llm_server_if_started_by_us();
                            });
                        }

                        if autostart_changed {
                            if let Err(err) = autostart::set_auto_start(state.config.auto_start) {
                                state.config.auto_start = autostart::is_auto_start_enabled();
                                ui.emit(
                                    &BackendEvent::Toast {
                                        level: "error".into(),
                                        message: err,
                                    },
                                );
                            }
                        }

                        if stt_changed {
                            state.stt_ready = false;
                            state.stt_engine_name = "モデル再読み込み中...".into();
                            spawn_stt_loader(
                                state.config.stt.clone(),
                                state.runtime_dir.clone(),
                                proxy.clone(),
                            );
                        } else {
                            let hints =
                                build_stt_prompt_hints(&state.config, state.active_profile());
                            let _ = stt_tx.send(SttWorkerMsg::UpdatePromptHints(hints));
                        }

                        if hotkeys_changed {
                            if let Some(ref mut mgr) = hotkey_mgr {
                                let warns = mgr.reload(&state.config.hotkeys);
                                ui.emit(
                                    &BackendEvent::HotkeyStatus {
                                        warnings: warns.clone(),
                                    },
                                );
                                if let Some(first) = warns.first() {
                                    let msg = if warns.len() > 1 {
                                        format!("{}（ほか {} 件の競合があります）", first, warns.len() - 1)
                                    } else {
                                        first.clone()
                                    };
                                    ui.emit(
                                        &BackendEvent::Toast {
                                            level: "error".into(),
                                            message: msg,
                                        },
                                    );
                                }
                            }
                        }

                        match state.config.save_to(&state.config_path) {
                            Ok(()) => {
                                ui.emit(
                                    &BackendEvent::ConfigLoaded {
                                        config: state.config.clone(),
                                        config_path: state.config_path.display().to_string(),
                                    },
                                );
                                ui.emit(
                                    &BackendEvent::ConfigSaved {
                                        ok: true,
                                        message: Some(
                                            state
                                                .pending_save_message
                                                .take()
                                                .unwrap_or_else(|| "設定を保存しました".into()),
                                        ),
                                    },
                                );
                            }
                            Err(err) => {
                                state.pending_save_message = None;
                                ui.emit(
                                    &BackendEvent::ConfigSaved {
                                        ok: false,
                                        message: Some(err),
                                    },
                                );
                            }
                        }
                        if state.config.activation_mode == ActivationMode::PushToTalk
                            && !state.ptt_active
                            && state.listening
                        {
                            set_listening_state(
                                false,
                                false,
                                &mut state,
                                &audio_ctrl,
                                &sound_player,
                                &ui,
                                &tray,
                            );
                        }
                        if let Some(ref t) = tray {
                            t.update_state(state.tray_state(), state.overlay_visible);
                        }
                        ui.emit_all(&state.status_event());
                    }
                    ClientCommand::ConfirmTargetReply { reply } => {
                        let parsed = match reply.as_str() {
                            "yes" => Some(ConfirmationReply::Yes),
                            "next" => Some(ConfirmationReply::Next),
                            "prev" => Some(ConfirmationReply::Prev),
                            "cancel" => Some(ConfirmationReply::Cancel),
                            other => parse_confirmation_reply(other),
                        };
                        if let Some(r) = parsed {
                            handle_confirmation_reply(
                                r,
                                &mut state,
                                &ui,
                                &tray,
                                &sound_player,
                                &proxy,
                            );
                        }
                    }
                    ClientCommand::SelectDiscordTarget {
                        target_id,
                        navigate,
                    } => match target_id {
                        Some(id) if !id.trim().is_empty() => {
                            if let Some(t) = state.config.discord_targets.find_by_id(&id).cloned() {
                                activate_registered_target(
                                    t,
                                    navigate,
                                    &mut state,
                                    &ui,
                                    &sound_player,
                                    &proxy,
                                );
                            } else {
                                emit_toast(&ui, "error", "宛先が見つかりません。登録し直してください");
                            }
                        }
                        _ => {
                            state.config.discord_targets.active_target_id = None;
                            state.recent_sent_texts.clear();
                            let _ = state.config.save_to(&state.config_path);
                            sound_player.play(SoundKind::ToggleOff, &state.config.sound);
                            ui.emit_all(&state.status_event());
                        }
                    },
                    ClientCommand::NavigateDiscordTarget { target_id } => {
                        if let Some(t) = state.config.discord_targets.find_by_id(&target_id).cloned()
                        {
                            spawn_navigate_target(
                                t,
                                state.effective_guard(),
                                state.config.discord_targets.navigate_delay_ms,
                                proxy.clone(),
                            );
                        } else {
                            emit_toast(&ui, "error", "宛先が見つかりません。登録し直してください");
                        }
                    }
                    ClientCommand::ScanDiscordUi => {
                        let allowed = state.config.guard.allowed_processes.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = uia::scan_discord_window(&allowed);
                            let _ = p.send_event(UserEvent::DiscordUiScanDone(res));
                        });
                    }
                    ClientCommand::SyncDiscordBot { bot_token } => {
                        state.config.discord_integration.bot_token = bot_token.clone();
                        let _ = state.config.save_to(&state.config_path);
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = discord::sync_with_bot_token(&bot_token);
                            let _ = p.send_event(UserEvent::DiscordBotSyncDone(res));
                        });
                    }
                    ClientCommand::DiscordRemoteAction { action, delay_ms } => {
                        let key_action = match action.as_str() {
                            "mute_mic" => KeyAction::DiscordMuteMic,
                            "unmute_mic" => KeyAction::DiscordUnmuteMic,
                            "deafen" => KeyAction::DiscordDeafen,
                            "undeafen" => KeyAction::DiscordUndeafen,
                            "nav_back" => KeyAction::DiscordNavBack,
                            "nav_forward" => KeyAction::DiscordNavForward,
                            "next_channel" => KeyAction::DiscordNextChannel,
                            "prev_channel" => KeyAction::DiscordPrevChannel,
                            "prev_unread" => KeyAction::DiscordPrevUnread,
                            "next_unread" => KeyAction::DiscordNextUnread,
                            "next_server" => KeyAction::DiscordNextServer,
                            "prev_server" => KeyAction::DiscordPrevServer,
                            "scroll_up" => KeyAction::DiscordScrollUp,
                            "scroll_down" => KeyAction::DiscordScrollDown,
                            "jump_present" => KeyAction::DiscordJumpPresent,
                            "edit_last" => KeyAction::DiscordEditLast,
                            "enter" => KeyAction::Enter,
                            "cancel_escape" => KeyAction::DiscordCancelEscape,
                            "mark_read" => KeyAction::DiscordMarkRead,
                            "toggle_members" => KeyAction::DiscordToggleMembers,
                            "toggle_pins" => KeyAction::DiscordTogglePins,
                            "toggle_inbox" => KeyAction::DiscordToggleInbox,
                            "quick_switcher" => KeyAction::DiscordQuickSwitcher,
                            "search" => KeyAction::DiscordSearch,
                            _ => KeyAction::DiscordMuteMic,
                        };
                        let delay = delay_ms.unwrap_or(0).min(10_000);
                        let guard = state.effective_guard();
                        let p = proxy.clone();
                        if delay > 0 {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: format!(
                                        "{:.1}秒後にDiscord操作を実行します（Discord画面をフォーカスしてください）",
                                        delay as f64 / 1000.0
                                    ),
                                },
                            );
                        }
                        thread::spawn(move || {
                            if delay > 0 {
                                thread::sleep(Duration::from_millis(delay));
                            }
                            let res = automation::send_action_guarded(key_action, &guard);
                            let _ = p.send_event(match res {
                                Ok(msg) => UserEvent::AutomationResult {
                                    ok: true,
                                    action,
                                    message: msg,
                                },
                                Err(err) => UserEvent::AutomationResult {
                                    ok: false,
                                    action,
                                    message: err,
                                },
                            });
                        });
                    }
                    ClientCommand::ToggleListening => {
                        toggle_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                    }
                    ClientCommand::SetInputMode { mode } => {
                        state.config.input_mode = mode;
                        state.last_direct_utterance.clear();
                        let _ = state.config.save_to(&state.config_path);
                        ui.emit_all(&state.status_event());
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: match mode {
                                    InputMode::Draft => "ドラフトモードに切り替えました".into(),
                                    InputMode::Direct => "ダイレクト入力モードに切り替えました".into(),
                                },
                            },
                        );
                    }
                    ClientCommand::ClearDraft => {
                        state.draft_segments.clear();
                        if state.pending_confirm.take().is_some() {
                            clear_confirmation_ui(&ui);
                        }
                        sound_player.play(SoundKind::Cancel, &state.config.sound);
                        ui.emit_all(
                            &BackendEvent::TranscriptUpdate {
                                text: String::new(),
                                draft: String::new(),
                                is_final: true,
                            },
                        );
                        ui.emit_all(
                            &BackendEvent::CommandExecuted {
                                action: "clear_draft".into(),
                                detail: "ドラフトをクリアしました".into(),
                            },
                        );
                    }
                    ClientCommand::UpdateDraft { draft } => {
                        state.draft_segments.clear();
                        if !draft.is_empty() {
                            state.draft_segments.push(draft.clone());
                        }
                        ui.emit_overlay(
                            &BackendEvent::TranscriptUpdate {
                                text: String::new(),
                                draft,
                                is_final: false,
                            },
                        );
                    }
                    ClientCommand::ForceSendDraft => {
                        let text = state.draft_text();
                        if text.is_empty() {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: "送信するドラフトがありません".into(),
                                },
                            );
                        } else {
                            state.draft_segments.clear();
                            state.record_sent_text(&text);
                            ui.emit_all(
                                &BackendEvent::TranscriptUpdate {
                                    text: text.clone(),
                                    draft: String::new(),
                                    is_final: true,
                                },
                            );
                            if state.config.send_countdown.enabled
                                && state.config.send_countdown.duration_ms >= 300
                            {
                                start_send_countdown(
                                    text,
                                    true,
                                    "send_draft",
                                    &mut state,
                                    &ui,
                                    proxy.clone(),
                                );
                            } else {
                                spawn_send_for_state(text, true, "send_draft", &state, proxy.clone());
                            }
                        }
                    }
                    ClientCommand::CalibrateVad => {
                        if !begin_temporary_listening(
                            false, &mut state, &audio_ctrl, &sound_player, &ui, &tray,
                        ) {
                            return;
                        }
                        audio_ctrl.calibrate_noise(2000);
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "2秒間、話さずにそのままお待ちください（環境ノイズを測定中...）".into(),
                            },
                        );
                    }
                    ClientCommand::SimulateTranscript { text } => {
                        handle_transcript(
                            &text,
                            &mut state,
                            &ui,
                            &tray,
                            &sound_player,
                            &proxy,
                        );
                    }
                    ClientCommand::GetActiveWindow => {
                        let (mut allowed, mut proc_name) =
                            automation::check_target(&state.config.guard);
                        // ボタンを押した時点で最前面は必ず VoxDrop になるので、直前の画面を答える
                        let previous = is_own_process(&proc_name)
                            && !state.last_external_process.is_empty();
                        if previous {
                            proc_name = state.last_external_process.clone();
                            allowed = automation::window::is_process_allowed(
                                &proc_name,
                                &state.config.guard.allowed_processes,
                                state.config.guard.enabled,
                            );
                        } else {
                            state.active_process = proc_name.clone();
                            state.target_active = allowed;
                        }
                        ui.emit_all(&state.status_event());
                        emit_toast(
                            &ui,
                            if allowed { "ok" } else { "info" },
                            format!(
                                "{}: {} ({})",
                                if previous { "直前の最前面プロセス" } else { "最前面プロセス" },
                                if proc_name.is_empty() { "不明" } else { &proc_name },
                                if allowed { "許可対象" } else { "ガード対象外" }
                            ),
                        );
                    }
                    ClientCommand::TestPaste {
                        text,
                        press_enter,
                        delay_ms,
                    } => {
                        let delay = delay_ms.unwrap_or(0).min(15_000);
                        let guard = state.config.guard.clone();
                        let integration = state.config.discord_integration.clone();
                        let target = state.active_discord_target();
                        let auto_nav = state.config.discord_targets.auto_navigate_on_send;
                        let nav_delay = state.config.discord_targets.navigate_delay_ms;
                        let p = proxy.clone();
                        if delay > 0 {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: format!(
                                        "{:.1}秒後にテスト入力を実行します（対象ウィンドウをフォーカスしてください）",
                                        delay as f64 / 1000.0
                                    ),
                                },
                            );
                        }
                        thread::spawn(move || {
                            if delay > 0 {
                                thread::sleep(Duration::from_millis(delay));
                            }
                            let res = automation::send_to_discord_target(
                                &text,
                                press_enter,
                                target.as_ref(),
                                auto_nav,
                                nav_delay,
                                &guard,
                                &integration,
                            );
                            let _ = p.send_event(match res {
                                Ok(msg) => UserEvent::AutomationResult {
                                    ok: true,
                                    action: "test_paste".into(),
                                    message: msg,
                                },
                                Err(err) => UserEvent::AutomationResult {
                                    ok: false,
                                    action: "test_paste".into(),
                                    message: err,
                                },
                            });
                        });
                    }
                    ClientCommand::TestKeyAction { action, delay_ms } => {
                        let delay = delay_ms.unwrap_or(0).min(15_000);
                        let key_action = match action.as_str() {
                            "newline" => KeyAction::ShiftEnter,
                            "undo" => KeyAction::CtrlZ,
                            "clear_all" => KeyAction::ClearAll,
                            "enter" => KeyAction::Enter,
                            _ => KeyAction::ShiftEnter,
                        };
                        let guard = state.config.guard.clone();
                        let p = proxy.clone();
                        if delay > 0 {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: format!(
                                        "{:.1}秒後にキー送信テスト({})を実行します",
                                        delay as f64 / 1000.0,
                                        action
                                    ),
                                },
                            );
                        }
                        thread::spawn(move || {
                            if delay > 0 {
                                thread::sleep(Duration::from_millis(delay));
                            }
                            let res = automation::send_action_guarded(key_action, &guard);
                            let _ = p.send_event(match res {
                                Ok(msg) => UserEvent::AutomationResult {
                                    ok: true,
                                    action,
                                    message: msg,
                                },
                                Err(err) => UserEvent::AutomationResult {
                                    ok: false,
                                    action,
                                    message: err,
                                },
                            });
                        });
                    }
                    ClientCommand::ListAudioDevices => {
                        let devices = list_input_devices();
                        ui.emit(
                            &BackendEvent::AudioDevices {
                                devices,
                                selected: state.config.audio_device.clone(),
                            },
                        );
                    }
                    ClientCommand::ListSttModels => {
                        emit_stt_models(&state, &ui);
                    }
                    ClientCommand::ReplayUtterance { id } => {
                        if let Some(entry) = state.recent_utterances.iter().find(|u| u.id == id) {
                            let wav = stt::local::encode_wav_16k_mono(&entry.samples_16k);
                            sound_player.play_wav_bytes(wav, 1.0);
                        } else {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: "指定された音声データはメモリにありません".into(),
                                },
                            );
                        }
                    }
                    ClientCommand::AbCompareUtterance {
                        id,
                        engine,
                        model_file,
                    } => {
                        if let Some(entry) = state.recent_utterances.iter().find(|u| u.id == id) {
                            let samples = entry.samples_16k.clone();
                            let duration_sec = entry.duration_sec;
                            let mut ab_cfg = state.config.stt.clone();
                            ab_cfg.engine = engine.clone();
                            ab_cfg.model_file = model_file.clone();
                            let rt_dir = state.runtime_dir.clone();
                            let hints =
                                build_stt_prompt_hints(&state.config, state.active_profile());
                            let ctx = TranscribeContext {
                                language: ab_cfg.language.clone(),
                                hotwords_prompt: if hints.is_empty() {
                                    None
                                } else {
                                    Some(hints.clone())
                                },
                                preset: ab_cfg.preset,
                                radio_clarity: state.config.noise_cancel.radio_clarity_mode,
                                ..Default::default()
                            };
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let cache_key = format!(
                                    "{}|{}|{}|{}|{}|{}",
                                    ab_cfg.engine,
                                    ab_cfg.model_file,
                                    ab_cfg.model_dir,
                                    ab_cfg.language,
                                    ab_cfg.haas_mode,
                                    ab_cfg.http_asr.base_url
                                );
                                let eng = {
                                    let mut cache = AB_ENGINE_CACHE.lock().ok();
                                    let hit = cache
                                        .as_ref()
                                        .and_then(|g| g.as_ref())
                                        .filter(|(k, _)| k == &cache_key)
                                        .map(|(_, e)| e.clone());
                                    if let Some(e) = hit {
                                        e
                                    } else {
                                        let created = stt::create_engine(&ab_cfg, rt_dir.as_deref());
                                        if let Some(ref mut g) = cache {
                                            **g = Some((cache_key, created.clone()));
                                        }
                                        created
                                    }
                                };
                                eng.set_prompt_hints(&hints);
                                let engine_label = eng.name();
                                let device_name = eng.device_name();
                                let t0 = Instant::now();
                                let res = eng.transcribe_with_context(&samples, &ctx);
                                let infer_ms = t0.elapsed().as_millis() as u64;
                                let rtf = if duration_sec > 0.01 {
                                    (infer_ms as f32 / 1000.0) / duration_sec
                                } else {
                                    0.0
                                };
                                let _ = p.send_event(UserEvent::AbCompareDone {
                                    id,
                                    engine_label,
                                    device_name,
                                    infer_ms,
                                    rtf,
                                    result: res,
                                });
                            });
                        } else {
                            ui.emit(
                                &BackendEvent::AbCompareResult {
                                    id,
                                    ok: false,
                                    engine_label: engine,
                                    device_name: String::new(),
                                    infer_ms: 0,
                                    rtf: 0.0,
                                    text: String::new(),
                                    error: Some("音声データが残っていません".into()),
                                },
                            );
                            emit_toast(&ui, "error", "この発話の音声はもう残っていません（保存されるのは直近5件です）");
                        }
                    }
                    ClientCommand::ClearDiagnostics => {
                        state.recent_utterances.clear();
                        ui.emit(
                            &BackendEvent::DiagnosticsUpdated { items: Vec::new() },
                        );
                    }
                    ClientCommand::QuickLearnCorrection { from, to } => {
                        let f = from.trim().to_string();
                        let t = to.trim().to_string();
                        if f.is_empty() || t.is_empty() {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "error".into(),
                                    message: "誤認識語句と正しい表記の両方を入力してください".into(),
                                },
                            );
                        } else {
                            if let Some(existing) = state
                                .config
                                .filter
                                .dictionary
                                .iter_mut()
                                .find(|e| e.from.trim() == f)
                            {
                                existing.to = t.clone();
                            } else {
                                state.config.filter.dictionary.push(DictionaryEntry {
                                    from: f.clone(),
                                    to: t.clone(),
                                });
                            }
                            let _ = state.config.save_to(&state.config_path);
                            let hints =
                                build_stt_prompt_hints(&state.config, state.active_profile());
                            let _ = stt_tx.send(SttWorkerMsg::UpdatePromptHints(hints));
                            ui.emit(
                                &BackendEvent::ConfigLoaded {
                                    config: state.config.clone(),
                                    config_path: state.config_path.display().to_string(),
                                },
                            );
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "ok".into(),
                                    message: format!("辞書＆ヒントに登録しました: 「{}」→「{}」", f, t),
                                },
                            );
                        }
                    }
                    ClientCommand::CancelSendCountdown => {
                        cancel_send_countdown(
                            &mut state,
                            &ui,
                            &sound_player,
                            "送信前カウントダウンを中止しました",
                        );
                    }
                    ClientCommand::DownloadModel {
                        model_id,
                        custom_url,
                        custom_filename,
                    } => {
                        if !spawn_model_download(
                            model_id,
                            custom_url,
                            custom_filename,
                            &state,
                            proxy.clone(),
                        ) {
                            emit_toast(&ui, "info", "このモデルはすでにダウンロード中です");
                        }
                    }
                    ClientCommand::TestHttpAsr { base_url } => {
                        let mut cfg = state.config.stt.http_asr.clone();
                        if let Some(u) = base_url {
                            if !u.trim().is_empty() {
                                cfg.base_url = u.trim().to_string();
                            }
                        }
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::http_asr::check_http_asr_health(&cfg);
                            let _ = p.send_event(UserEvent::HttpAsrHealthDone(res));
                        });
                    }
                    ClientCommand::LaunchHttpAsr => {
                        let cfg = state.config.stt.http_asr.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::http_asr::ensure_http_asr_running(&cfg);
                            let _ = p.send_event(UserEvent::HttpAsrHealthDone(res));
                        });
                    }
                    ClientCommand::TestLlmCorrector { base_url } => {
                        let mut u = state.config.stt.accuracy.llm.base_url.clone();
                        if let Some(ov) = base_url {
                            if !ov.trim().is_empty() {
                                u = ov.trim().to_string();
                            }
                        }
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::llm_corrector::check_llm_health(&u);
                            let _ = p.send_event(UserEvent::LlmHealthDone(res));
                        });
                    }
                    ClientCommand::LaunchLlmServer => {
                        let cfg = state.config.stt.accuracy.llm.clone();
                        let scfg = state.config.stt.clone();
                        let rt_dir = state.runtime_dir.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::llm_corrector::ensure_llm_server_running_with_dirs(
                                &cfg,
                                &scfg,
                                rt_dir.as_deref(),
                            );
                            let _ = p.send_event(UserEvent::LlmHealthDone(res));
                        });
                    }
                    ClientCommand::TestLlmSample { text } => {
                        let mut cfg = state.config.stt.accuracy.llm.clone();
                        cfg.enabled = true;
                        let dict = state.effective_filter().dictionary;
                        let tgt_label = discord::target_display_label(
                            state.config.discord_targets.active_target(),
                        );
                        let game_name = state.active_profile().map(|p| p.name.clone());
                        let recent = state.recent_sent_strings();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let t0 = Instant::now();
                            let req = stt::llm_corrector::LlmCorrectionRequest {
                                primary_text: &text,
                                annotated_primary_text: None,
                                secondary_text: None,
                                recent_messages: &recent,
                                target_label: &tgt_label,
                                game_name: game_name.as_deref(),
                                dictionary: &dict,
                                style: cfg.style,
                            };
                            match stt::llm_corrector::correct_transcript_with_llm(&cfg, &req) {
                                Ok(out) => {
                                    let _ = p.send_event(UserEvent::LlmSampleDone {
                                        ok: true,
                                        input: text,
                                        output: out,
                                        elapsed_ms: t0.elapsed().as_millis() as u64,
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = p.send_event(UserEvent::LlmSampleDone {
                                        ok: false,
                                        input: text,
                                        output: String::new(),
                                        elapsed_ms: t0.elapsed().as_millis() as u64,
                                        error: Some(err),
                                    });
                                }
                            }
                        });
                    }
                    ClientCommand::GetCatalogInventory => {
                        emit_catalog_inventory(&state, &ui);
                    }
                    ClientCommand::CheckModelUrl { model_id, test_url } => {
                        let data_dir = state.data_dir();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let merged = stt::catalog::load_merged_catalog(&data_dir);
                            let res = if let Some(u) = test_url.filter(|s| !s.trim().is_empty()) {
                                let probe = stt::downloader::probe_url_health_winhttp(&u);
                                vec![stt::catalog::ModelUrlHealthDto {
                                    model_id,
                                    status: if probe.ok { "reachable" } else { "unreachable" }.into(),
                                    http_code: probe.status_code,
                                    content_length: probe.content_length,
                                    active_url: u,
                                    message: probe.message,
                                }]
                            } else if let Some(resolved) = merged.iter().find(|r| r.entry.id == model_id) {
                                vec![stt::downloader::check_model_url_health(resolved)]
                            } else {
                                Vec::new()
                            };
                            let _ = p.send_event(UserEvent::UrlHealthCheckDone(res));
                        });
                    }
                    ClientCommand::CheckAllModelUrls => {
                        let data_dir = state.data_dir();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let merged = stt::catalog::load_merged_catalog(&data_dir);
                            let mut results = Vec::new();
                            for item in merged {
                                if !item.entry.primary_url.trim().is_empty() {
                                    results.push(stt::downloader::check_model_url_health(&item));
                                }
                            }
                            let _ = p.send_event(UserEvent::UrlHealthCheckDone(results));
                        });
                    }
                    ClientCommand::SaveModelUrlOverride {
                        model_id,
                        primary_url,
                        skip_sha256,
                    } => {
                        let data_dir = state.data_dir();
                        match stt::catalog::save_catalog_override(
                            &data_dir,
                            &model_id,
                            &primary_url,
                            skip_sha256,
                        ) {
                            Ok(()) => {
                                state.model_health_map.remove(&model_id);
                                emit_catalog_inventory(&state, &ui);
                                ui.emit(
                                    &BackendEvent::Toast {
                                        level: "ok".into(),
                                        message: format!("{} のURL修正を保存しました", model_id),
                                    },
                                );
                            }
                            Err(err) => {
                                ui.emit(
                                    &BackendEvent::Toast {
                                        level: "error".into(),
                                        message: err,
                                    },
                                );
                            }
                        }
                    }
                    ClientCommand::ResetModelUrlOverride { model_id } => {
                        let data_dir = state.data_dir();
                        let _ = stt::catalog::reset_catalog_override(&data_dir, &model_id);
                        state.model_health_map.remove(&model_id);
                        emit_catalog_inventory(&state, &ui);
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: format!("{} のURLをデフォルトへ戻しました", model_id),
                            },
                        );
                    }
                    ClientCommand::SyncOnlineCatalog => {
                        let data_dir = state.data_dir();
                        let url = state.config.catalog_manifest_url.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::catalog::sync_online_catalog_winhttp(&url, &data_dir);
                            let _ = p.send_event(UserEvent::OnlineCatalogSyncDone(res));
                        });
                    }
                    ClientCommand::DiscoverLatestModels { broken_model_id } => {
                        let data_dir = state.data_dir();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = stt::catalog::discover_latest_and_alternative_models_winhttp(
                                &data_dir,
                                broken_model_id.as_deref(),
                            );
                            let _ = p.send_event(UserEvent::ModelsDiscoveredDone(res));
                        });
                    }
                    ClientCommand::DownloadBundle { bundle_id } => {
                        let m_dir = stt::local::resolve_download_model_dir(
                            &state.config.stt.model_dir,
                            state.runtime_dir.as_deref(),
                        );
                        let mut m_dirs = stt::local::resolve_model_search_dirs(
                            &state.config.stt.model_dir,
                            state.runtime_dir.as_deref(),
                        );
                        if !m_dirs.iter().any(|d| d == &m_dir) {
                            m_dirs.insert(0, m_dir.clone());
                        }
                        let data_dir = state.data_dir();
                        let hw = gpu_diag::detect_hardware_profile(state.runtime_dir.as_deref());
                        let merged = stt::catalog::load_merged_catalog(&data_dir);
                        let bundles = stt::catalog::build_recommended_bundles_in_dirs(&hw, &m_dirs, &merged);
                        if let Some(bundle) = bundles.into_iter().find(|b| b.id == bundle_id) {
                            let p = proxy.clone();
                            let to_download: Vec<String> = bundle
                                .model_ids
                                .iter()
                                .filter(|mid| {
                                    merged
                                        .iter()
                                        .find(|r| &r.entry.id == *mid)
                                        .map(|r| {
                                            !r.entry.bundled_default
                                                && stt::catalog::find_matched_path_in_dirs(&m_dirs, &r.entry)
                                                    .is_none()
                                        })
                                        .unwrap_or(false)
                                })
                                .cloned()
                                .collect();
                            if to_download.is_empty() {
                                for mid in &bundle.model_ids {
                                    let _ = apply_model_auto_preset_for_state(
                                        &mut state,
                                        mid,
                                        &audio_ctrl,
                                        &ui,
                                        &proxy,
                                    );
                                }
                            } else if let Some(bundle_guard) =
                                DownloadGuard::acquire(&format!("bundle:{}", bundle_id))
                            {
                                ui.emit(
                                    &BackendEvent::Toast {
                                        level: "info".into(),
                                        message: format!(
                                            "「{}」のモデル {}件を順次ダウンロード開始します...",
                                            bundle.title,
                                            to_download.len()
                                        ),
                                    },
                                );
                                thread::spawn(move || {
                                    let _bundle_guard = bundle_guard;
                                    for mid in to_download {
                                        // 個別のボタンですでに取得中のものは二重に取らない
                                        let Some(_guard) = DownloadGuard::acquire(&format!("{}|", mid))
                                        else {
                                            continue;
                                        };
                                        let dest_dir = if mid.starts_with("haas-ja-v1.5-")
                                            && m_dir == stt::local::shared_models_dir()
                                        {
                                            stt::haas::haas_shared_dir()
                                        } else {
                                            m_dir.clone()
                                        };
                                        let res = stt::downloader::download_model_into_with_data(
                                            &mid,
                                            None,
                                            None,
                                            &dest_dir,
                                            &data_dir,
                                            |id, pct, msg| {
                                                let _ = p.send_event(UserEvent::ModelDownloadProgress {
                                                    model_id: id.to_string(),
                                                    progress: pct,
                                                    message: msg.to_string(),
                                                    done: false,
                                                    ok: true,
                                                });
                                            },
                                        );
                                        match res {
                                            Ok(path) => {
                                                let _ = p.send_event(UserEvent::ModelDownloadProgress {
                                                    model_id: mid,
                                                    progress: 100,
                                                    message: format!("セット構成モデル完了: {}", path.display()),
                                                    done: true,
                                                    ok: true,
                                                });
                                            }
                                            Err(err) => {
                                                let _ = p.send_event(UserEvent::ModelDownloadProgress {
                                                    model_id: mid,
                                                    progress: 0,
                                                    message: err,
                                                    done: true,
                                                    ok: false,
                                                });
                                                break;
                                            }
                                        }
                                    }
                                });
                            } else {
                                emit_toast(&ui, "info", "このセットはすでにダウンロード中です");
                            }
                        } else {
                            emit_toast(&ui, "error", format!("推奨セットが見つかりません: {}", bundle_id));
                        }
                    }
                    ClientCommand::ApplyModelAutoPreset { model_id } => {
                        if !apply_model_auto_preset_for_state(
                            &mut state,
                            &model_id,
                            &audio_ctrl,
                            &ui,
                            &proxy,
                        ) {
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "error".into(),
                                    message: format!("推奨プリセットが見つかりません: {}", model_id),
                                },
                            );
                        }
                    }
                    ClientCommand::UndoAutoPreset => {
                        if let Some(snap) = state.last_preset_snapshot.take() {
                            stt::catalog::restore_preset_snapshot(&mut state.config, snap);
                            let _ = state.config.save_to(&state.config_path);
                            audio_ctrl.update_vad(state.config.vad.clone());
                            audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                            spawn_stt_loader(
                                state.config.stt.clone(),
                                state.runtime_dir.clone(),
                                proxy.clone(),
                            );
                            ui.emit(
                                &BackendEvent::ConfigLoaded {
                                    config: state.config.clone(),
                                    config_path: state.config_path.display().to_string(),
                                },
                            );
                            ui.emit_all(&state.status_event());
                            emit_catalog_inventory(&state, &ui);
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "ok".into(),
                                    message: "プリセット自動適用前の設定へ戻しました".into(),
                                },
                            );
                        } else {
                            emit_toast(&ui, "info", "元に戻せる変更がありません（すでに戻したか、アプリを再起動しています）");
                        }
                    }
                    ClientCommand::CleanupUnusedModels => {
                        let m_dirs = stt::local::resolve_model_search_dirs(
                            &state.config.stt.model_dir,
                            state.runtime_dir.as_deref(),
                        );
                        let data_dir = state.data_dir();
                        let hw = gpu_diag::detect_hardware_profile(state.runtime_dir.as_deref());
                        let items = stt::catalog::build_catalog_inventory_in_dirs(
                            &m_dirs,
                            &data_dir,
                            &state.config,
                            &hw,
                            &state.model_health_map,
                        );
                        // 共有フォルダのモデルは SERAPHIM PULSE など他のアプリも使う。
                        // VoxDrop が使っていないだけで、まとめて消してはいけない
                        let own_dirs = stt::local::without_shared_dirs(&m_dirs);
                        let mut freed_total = 0u64;
                        let mut del_count = 0usize;
                        let mut kept_count = 0usize;
                        for item in items {
                            if item.can_delete && !item.in_use {
                                match stt::catalog::delete_model_from_disk_in_dirs(&own_dirs, &data_dir, &item.id) {
                                    Ok(f) => {
                                        freed_total = freed_total.saturating_add(f);
                                        del_count += 1;
                                    }
                                    Err(_) => kept_count += 1,
                                }
                            }
                        }
                        let kept_note = if kept_count > 0 {
                            format!(
                                "（他のアプリと共有・使用中などの {}件 は残しました。不要なら個別に削除できます）",
                                kept_count
                            )
                        } else {
                            String::new()
                        };
                        emit_catalog_inventory(&state, &ui);
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: if del_count > 0 {
                                    format!(
                                        "未使用モデル {}件を削除し、{} を解放しました{}",
                                        del_count,
                                        stt::catalog::format_bytes(freed_total),
                                        kept_note
                                    )
                                } else {
                                    format!("削除対象の未使用モデルはありません{}", kept_note)
                                },
                            },
                        );
                    }
                    ClientCommand::DeleteModel { model_id } => {
                        let data_dir = state.data_dir();
                        // Safe unload BEFORE deleting files on Windows (Section 3.0 & 6.2)!
                        // 削除に失敗したら設定を元へ戻すための控え
                        let config_before = state.config.clone();
                        // 使っていない LLM を消しただけで、いまの補正まで止めない
                        let deleted_was_llm = model_id == "llama-server-vulkan"
                            || stt::catalog::is_selected_llm_entry(&model_id, &state.config)
                            || state
                                .config
                                .stt
                                .accuracy
                                .llm
                                .model_file
                                .eq_ignore_ascii_case(model_id.trim_start_matches("custom:"));
                        let deleted_was_http = model_id == "qwen3-asr-1.7b-gguf";
                        let deleted_was_vad_nc = model_id
                            == state.config.noise_cancel.vad_engine_name()
                            || model_id == state.config.noise_cancel.stt_engine_name();

                        let _ = stt_tx.send(SttWorkerMsg::UnloadAll);
                        if let Ok(mut g) = AB_ENGINE_CACHE.lock() {
                            *g = None;
                        }
                        if deleted_was_http {
                            stt::http_asr::stop_http_asr_if_started_by_us();
                            if state.config.stt.engine == "local-http" {
                                state.config.stt.engine = "auto".into();
                            }
                        }
                        if deleted_was_llm {
                            stt::llm_corrector::stop_llm_server_if_started_by_us();
                            state.config.stt.accuracy.llm.enabled = false;
                            // 実行役（llama-server）だけを消したときは、選んだモデル名は残す
                            if model_id != "llama-server-vulkan" {
                                state.config.stt.accuracy.llm.model_file.clear();
                            }
                        }
                        if deleted_was_vad_nc {
                            if state.config.noise_cancel.vad_engine_name() == model_id {
                                state.config.noise_cancel.vad_engine = NoiseEngineKind::Rnnoise;
                            }
                            if state.config.noise_cancel.stt_engine_name() == model_id {
                                state.config.noise_cancel.stt_engine = NoiseEngineKind::OffHpf;
                            }
                            audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                        }
                        if !state.config.stt.model_file.is_empty()
                            && (model_id == state.config.stt.model_file
                                || model_id == format!("custom:{}", state.config.stt.model_file)
                                || (model_id == "whisper-large-v3-q8"
                                    && state.config.stt.model_file.contains("large-v3-q8")))
                        {
                            state.config.stt.model_file.clear();
                            state.config.stt.engine = "auto".into();
                        }
                        if model_id.starts_with("whisper-")
                            && !state.config.stt.model_file.is_empty()
                            && stt::catalog::is_model_in_use(&data_dir, &model_id, &state.config)
                        {
                            state.config.stt.model_file.clear();
                            state.config.stt.engine = "auto".into();
                        }
                        if (model_id == "haas-ja-v1.5-q4k" || model_id == "haas-ja-v1.5-q8")
                            && state.config.stt.engine == "haas-gguf"
                        {
                            state.config.stt.model_file.clear();
                            state.config.stt.engine = "auto".into();
                        }
                        if model_id == "qwen3-asr-0.6b-int8" && state.config.stt.engine == "sherpa-qwen3" {
                            state.config.stt.engine = "auto".into();
                        }
                        if model_id == "parakeet-ja-int8" && state.config.stt.engine == "sherpa-onnx" {
                            state.config.stt.engine = "auto".into();
                        }

                        let stt_tx_bg = stt_tx.clone();
                        let stt_cfg_for_dirs = state.config.stt.clone();
                        let rt_dir = state.runtime_dir.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let (done_tx, done_rx) = mpsc::channel();
                            if stt_tx_bg.send(SttWorkerMsg::UnloadAllSync(done_tx)).is_ok() {
                                let _ = done_rx.recv_timeout(Duration::from_secs(3));
                            }
                            let m_dirs = stt::local::resolve_model_search_dirs(
                                &stt_cfg_for_dirs.model_dir,
                                rt_dir.as_deref(),
                            );
                            let result = stt::catalog::delete_model_from_disk_in_dirs(
                                &m_dirs,
                                &data_dir,
                                &model_id,
                            );
                            let _ = p.send_event(UserEvent::ModelDeleted {
                                deleted_was_llm,
                                config_before,
                                result,
                            });
                        });
                    }
                    ClientCommand::ApplyWizardRecommendation => {
                        let hw = gpu_diag::detect_hardware_profile(state.runtime_dir.as_deref());
                        state.config.stt.engine = hw.recommended_stt_engine.clone();
                        if hw.recommended_stt_engine == "haas-gguf" {
                            let avail = stt::haas::list_available_haas_models(
                                &state.config.stt,
                                state.runtime_dir.as_deref(),
                            );
                            if avail.iter().any(|m| m.eq_ignore_ascii_case(&hw.recommended_stt_model)) {
                                state.config.stt.model_file = hw.recommended_stt_model.clone();
                            } else {
                                state.config.stt.model_file.clear();
                            }
                        } else if state.config.stt.model_file.to_ascii_lowercase().contains("haas") {
                            state.config.stt.model_file.clear();
                        }
                        state.config.noise_cancel.vad_engine = match hw.recommended_vad_noise.as_str() {
                            "gtcrn-16k" => NoiseEngineKind::Gtcrn16k,
                            _ => NoiseEngineKind::Rnnoise,
                        };
                        state.config.noise_cancel.stt_engine = match hw.recommended_stt_noise.as_str() {
                            "dpdfnet-16k" => NoiseEngineKind::DpdfNet16k,
                            _ => NoiseEngineKind::OffHpf,
                        };
                        state.config.wizard_completed = true;
                        let _ = state.config.save_to(&state.config_path);
                        audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                        spawn_stt_loader(
                            state.config.stt.clone(),
                            state.runtime_dir.clone(),
                            proxy.clone(),
                        );
                        emit_catalog_inventory(&state, &ui);
                        ui.emit(
                            &BackendEvent::ConfigLoaded {
                                config: state.config.clone(),
                                config_path: state.config_path.display().to_string(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: format!("PC最適化構成を適用しました: {}", hw.summary_note),
                            },
                        );
                    }
                    ClientCommand::SaveBenchmarkCase {
                        diag_id,
                        expected_text,
                    } => {
                        if let Some(d) = state
                            .recent_utterances
                            .iter()
                            .find(|x| x.id == diag_id)
                            .cloned()
                        {
                            let id = format!("b_{}", d.id);
                            let dir = stats::bench_dir();
                            let wav_path = dir.join(format!("{}.wav", id));
                            match stats::write_f32_wav_16k(&wav_path, &d.samples_16k) {
                                Ok(()) => {
                                    let exp = if expected_text.trim().is_empty() {
                                        d.final_text.clone()
                                    } else {
                                        expected_text.trim().to_string()
                                    };
                                    state.bench_cases.retain(|c| c.id != id);
                                    state.bench_cases.push(stats::BenchmarkCase {
                                        id,
                                        label: format!("{} ({:.1}s)", d.timestamp, d.duration_sec),
                                        expected_text: exp,
                                        wav_path: wav_path.to_string_lossy().into_owned(),
                                        duration_sec: d.duration_sec,
                                    });
                                    stats::save_benchmark_cases(&dir, &state.bench_cases);
                                    ui.emit(
                                        &BackendEvent::BenchmarkCasesUpdated {
                                            cases: state.bench_cases.clone(),
                                        },
                                    );
                                    ui.emit(
                                        &BackendEvent::Toast {
                                            level: "ok".into(),
                                            message: "ベンチマークWAVとして保存しました".into(),
                                        },
                                    );
                                }
                                Err(err) => ui.emit(
                                    &BackendEvent::Toast {
                                        level: "error".into(),
                                        message: err,
                                    },
                                ),
                            }
                        } else {
                            emit_toast(&ui, "error", "この発話の音声はもう残っていません（保存されるのは直近5件です）");
                        }
                    }
                    ClientCommand::DeleteBenchmarkCase { id } => {
                        if let Some(pos) = state.bench_cases.iter().position(|c| c.id == id) {
                            let c = state.bench_cases.remove(pos);
                            let _ = std::fs::remove_file(&c.wav_path);
                            stats::save_benchmark_cases(&stats::bench_dir(), &state.bench_cases);
                            ui.emit(
                                &BackendEvent::BenchmarkCasesUpdated {
                                    cases: state.bench_cases.clone(),
                                },
                            );
                        }
                    }
                    ClientCommand::RunBenchmarkSuite => {
                        if !begin_bench("bench", &mut state, &ui) {
                            return;
                        }
                        let cases = state.bench_cases.clone();
                        let stt_cfg = state.config.stt.clone();
                        let rt = state.runtime_dir.clone();
                        let ctx = TranscribeContext {
                            language: stt_cfg.language.clone(),
                            hotwords_prompt: None,
                            preset: stt_cfg.preset,
                            radio_clarity: state.config.noise_cancel.radio_clarity_mode,
                            eq_strength: state.config.noise_cancel.presence_eq_strength,
                            room_debox_strength: state.config.noise_cancel.room_debox_strength,
                            dereverb_enabled: state.config.noise_cancel.dereverb_enabled,
                            head_pad_ms: stt_cfg.accuracy.head_silence_pad_ms,
                            tail_pad_ms: stt_cfg.accuracy.tail_silence_pad_ms,
                            beam_size: stt_cfg.accuracy.beam_size,
                            temperature_fallback: stt_cfg.accuracy.temperature_fallback,
                        };
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let mut results = Vec::new();
                            let eng = stt::create_engine(&stt_cfg, rt.as_deref());
                            let mut sum_sim = 0.0f32;
                            for c in &cases {
                                let Ok(s) =
                                    stats::read_f32_wav_16k(std::path::Path::new(&c.wav_path))
                                else {
                                    continue;
                                };
                                let t0 = Instant::now();
                                let actual = eng.transcribe_with_context(&s, &ctx).unwrap_or_default();
                                let ms = t0.elapsed().as_millis() as u64;
                                let sim = processor::phonetic::phonetic_similarity(
                                    &actual,
                                    &c.expected_text,
                                );
                                sum_sim += sim;
                                results.push(stats::BenchmarkCaseResult {
                                    id: c.id.clone(),
                                    label: c.label.clone(),
                                    expected_text: c.expected_text.clone(),
                                    actual_text: actual,
                                    similarity: sim,
                                    infer_ms: ms,
                                });
                            }
                            let avg_similarity = if results.is_empty() {
                                0.0
                            } else {
                                sum_sim / results.len() as f32
                            };
                            let _ = p.send_event(UserEvent::BenchSuiteDone {
                                results,
                                avg_similarity,
                            });
                        });
                    }
                    ClientCommand::RunThreeStageBenchmark => {
                        if !begin_bench("bench3", &mut state, &ui) {
                            return;
                        }
                        let cases = state.bench_cases.clone();
                        let stt_cfg = state.config.stt.clone();
                        let nc_cfg = state.config.noise_cancel.clone();
                        let rt = state.runtime_dir.clone();
                        let eff_filter = state.effective_filter();
                        let cmds = state.config.commands.clone();
                        let tgts = state.config.discord_targets.clone();
                        let snips = state.config.snippets.clone();
                        let emojis = state.config.emoji_aliases.clone();
                        let ngram = if stt_cfg.accuracy.personal_ngram_enabled {
                            Some(state.personal_ngram.clone())
                        } else {
                            None
                        };
                        let mecari_reading = if stt_cfg.accuracy.phonetic_mecari_reading {
                            state.mecari_shared.clone()
                        } else {
                            None
                        };
                        let tgt_label =
                            discord::target_display_label(state.config.discord_targets.active_target());
                        let game_name = state.active_profile().map(|p| p.name.clone());
                        let style = state
                            .active_profile()
                            .and_then(|p| p.speech_style)
                            .unwrap_or(stt_cfg.accuracy.llm.style);
                        let recent = state.recent_sent_strings();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let eng = stt::create_engine(&stt_cfg, rt.as_deref());
                            let mut llm_cfg = stt_cfg.accuracy.llm.clone();
                            llm_cfg.enabled = true;
                            let llm_available =
                                stt::llm_corrector::check_llm_health(&llm_cfg.base_url).is_ok();
                            let ctx = TranscribeContext {
                                language: stt_cfg.language.clone(),
                                hotwords_prompt: None,
                                preset: stt_cfg.preset,
                                radio_clarity: nc_cfg.radio_clarity_mode,
                                eq_strength: nc_cfg.presence_eq_strength,
                                room_debox_strength: nc_cfg.room_debox_strength,
                                dereverb_enabled: nc_cfg.dereverb_enabled,
                                head_pad_ms: stt_cfg.accuracy.head_silence_pad_ms,
                                tail_pad_ms: stt_cfg.accuracy.tail_silence_pad_ms,
                                beam_size: stt_cfg.accuracy.beam_size,
                                temperature_fallback: stt_cfg.accuracy.temperature_fallback,
                            };
                            let mut out_cases = Vec::new();
                            for c in &cases {
                                if let Ok(samples) =
                                    stats::read_f32_wav_16k(std::path::Path::new(&c.wav_path))
                                {
                                    let t1 = Instant::now();
                                    let p_conf = eng
                                        .transcribe_with_confidence(&samples, &ctx)
                                        .unwrap_or_else(|_| stt::TranscriptWithConfidence {
                                            text: String::new(),
                                            tokens: Vec::new(),
                                            avg_prob: 1.0,
                                        });
                                    let raw_ms = t1.elapsed().as_millis() as u64;
                                    let raw_text = p_conf.text.trim().to_string();
                                    let raw_cer = stats::char_error_rate(&raw_text, &c.expected_text);

                                    let t2 = Instant::now();
                                    let (ann, spans) = stt::whisper_ffi::annotate_low_confidence_tokens(
                                        &p_conf.text,
                                        &p_conf.tokens,
                                        0.65,
                                    );
                                    let processed = processor::process_transcript_full_v18(
                                        &raw_text,
                                        &eff_filter,
                                        &cmds,
                                        &tgts,
                                        &snips,
                                        &emojis,
                                        stt_cfg.accuracy.stutter_cleanup,
                                        stt_cfg.accuracy.phonetic_fuzzy_matching,
                                        true,
                                        &spans,
                                        ngram.as_ref(),
                                        mecari_reading.as_deref().map(|m| {
                                            m as &dyn processor::phonetic::ReadingCompleter
                                        }),
                                    );
                                    let non_llm_text = processed.text;
                                    let non_llm_ms = raw_ms + t2.elapsed().as_millis() as u64;
                                    let non_llm_cer =
                                        stats::char_error_rate(&non_llm_text, &c.expected_text);
                                    let non_llm_delta =
                                        stats::stage_delta_label(raw_cer, non_llm_cer);

                                    let (llm_text, llm_ms) = if llm_available
                                        && !non_llm_text.trim().is_empty()
                                    {
                                        let t3 = Instant::now();
                                        let req = stt::llm_corrector::LlmCorrectionRequest {
                                            primary_text: &non_llm_text,
                                            annotated_primary_text: if ann != p_conf.text {
                                                Some(ann.as_str())
                                            } else {
                                                None
                                            },
                                            secondary_text: None,
                                            recent_messages: &recent,
                                            target_label: &tgt_label,
                                            game_name: game_name.as_deref(),
                                            dictionary: &eff_filter.dictionary,
                                            style,
                                        };
                                        let out = stt::llm_corrector::correct_transcript_with_llm(
                                            &llm_cfg, &req,
                                        )
                                        .unwrap_or_else(|_| non_llm_text.clone());
                                        (out, non_llm_ms + t3.elapsed().as_millis() as u64)
                                    } else {
                                        (non_llm_text.clone(), non_llm_ms)
                                    };
                                    let llm_cer =
                                        stats::char_error_rate(&llm_text, &c.expected_text);
                                    let llm_delta = stats::stage_delta_label(non_llm_cer, llm_cer);

                                    out_cases.push(stats::ThreeStageBenchCaseResult {
                                        id: c.id.clone(),
                                        label: c.label.clone(),
                                        expected_text: c.expected_text.clone(),
                                        raw_text,
                                        raw_cer,
                                        raw_ms,
                                        non_llm_text,
                                        non_llm_cer,
                                        non_llm_ms,
                                        non_llm_delta,
                                        llm_text,
                                        llm_cer,
                                        llm_ms,
                                        llm_delta,
                                    });
                                }
                            }
                            let report =
                                stats::compute_three_stage_report(out_cases, llm_available);
                            let _ = p.send_event(UserEvent::ThreeStageBenchDone(report));
                        });
                    }
                    ClientCommand::RunAutoTuner => {
                        if !begin_bench("tuner", &mut state, &ui) {
                            return;
                        }
                        let ctx = TranscribeContext {
                            language: state.config.stt.language.clone(),
                            hotwords_prompt: None,
                            preset: state.config.stt.preset,
                            radio_clarity: state.config.noise_cancel.radio_clarity_mode,
                            eq_strength: state.config.noise_cancel.presence_eq_strength,
                            room_debox_strength: state.config.noise_cancel.room_debox_strength,
                            dereverb_enabled: state.config.noise_cancel.dereverb_enabled,
                            head_pad_ms: state.config.stt.accuracy.head_silence_pad_ms,
                            tail_pad_ms: state.config.stt.accuracy.tail_silence_pad_ms,
                            beam_size: state.config.stt.accuracy.beam_size,
                            temperature_fallback: state.config.stt.accuracy.temperature_fallback,
                        };
                        let cases = state.bench_cases.clone();
                        let stt_cfg = state.config.stt.clone();
                        let noise_engine = state.config.noise_cancel.stt_engine;
                        let limit_db = state.config.noise_cancel.dpdfnet_attenuation_limit_db;
                        let rt = state.runtime_dir.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let eng = stt::create_engine(&stt_cfg, rt.as_deref());
                            let den_opt = stt::local::discover_stt_denoiser(
                                noise_engine,
                                &stt_cfg,
                                rt.as_deref(),
                                limit_db,
                            );
                            let res = stats::run_auto_parameter_tuner(
                                &cases,
                                eng.as_ref(),
                                &ctx,
                                den_opt.as_deref(),
                            );
                            let _ = p.send_event(UserEvent::AutoTunerDone(res));
                        });
                    }
                    ClientCommand::ApplyAutoTuner {
                        eq_strength,
                        wsola_rate,
                        beam_size,
                        dpdfnet_db,
                        room_debox_strength,
                    } => {
                        state.config.noise_cancel.presence_eq_strength = eq_strength.clamp(0.0, 1.0);
                        state.config.stt.accuracy.wsola_rate = wsola_rate.clamp(0.75, 1.0);
                        state.config.stt.accuracy.beam_size = beam_size.clamp(1, 5);
                        if let Some(db) = dpdfnet_db {
                            state.config.noise_cancel.dpdfnet_attenuation_limit_db =
                                db.abs().clamp(0.0, 60.0);
                        }
                        if let Some(debox) = room_debox_strength {
                            state.config.noise_cancel.room_debox_strength = debox.clamp(0.0, 1.0);
                        }
                        audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                        let _ = state.config.save_to(&state.config_path);
                        ui.emit(
                            &BackendEvent::ConfigLoaded {
                                config: state.config.clone(),
                                config_path: state.config_path.display().to_string(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: "自動探索パラメータを適用しました".into(),
                            },
                        );
                    }
                    ClientCommand::PreviewImeDictionary { raw_text_b64 } => {
                        let ev = match processor::phonetic::decode_base64_bytes(&raw_text_b64)
                            .and_then(|bytes| processor::phonetic::decode_ime_text_bytes(&bytes))
                        {
                            Ok((text, enc)) => {
                                let (entries, dup_count) =
                                    processor::phonetic::parse_ime_dictionary_text(
                                        &text,
                                        &state.config.filter.dictionary,
                                    );
                                BackendEvent::ImeDictionaryPreview {
                                    ok: true,
                                    encoding: enc.to_string(),
                                    duplicate_count: dup_count,
                                    message: format!(
                                        "{} を解析: {}件検出（既存と重複 {}件）",
                                        enc,
                                        entries.len(),
                                        dup_count
                                    ),
                                    entries,
                                }
                            }
                            Err(err) => BackendEvent::ImeDictionaryPreview {
                                ok: false,
                                encoding: String::new(),
                                entries: Vec::new(),
                                duplicate_count: 0,
                                message: err,
                            },
                        };
                        ui.emit(&ev);
                    }
                    ClientCommand::ImportImeEntries { entries } => {
                        let mut added = 0usize;
                        for entry in entries {
                            let from = entry.from.trim().to_string();
                            let to = entry.to.trim().to_string();
                            if from.is_empty() || to.is_empty() {
                                continue;
                            }
                            if !state
                                .config
                                .filter
                                .dictionary
                                .iter()
                                .any(|d| d.from.trim() == from && d.to.trim() == to)
                            {
                                state.config.filter.dictionary.push(DictionaryEntry { from, to });
                                added += 1;
                            }
                        }
                        let _ = state.config.save_to(&state.config_path);
                        let hints = build_stt_prompt_hints(&state.config, state.active_profile());
                        let _ = stt_tx.send(SttWorkerMsg::UpdatePromptHints(hints));
                        ui.emit(
                            &BackendEvent::ConfigLoaded {
                                config: state.config.clone(),
                                config_path: state.config_path.display().to_string(),
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: format!("IME辞書から {}件 を追加しました", added),
                            },
                        );
                    }
                    ClientCommand::GetNgramStatus => {
                        ui.emit(
                            &BackendEvent::PersonalNgramStatus {
                                entry_count: state.personal_ngram.entry_count(),
                                total_tokens: state.personal_ngram.total_tokens,
                            },
                        );
                    }
                    ClientCommand::ClearPersonalNgram => {
                        state.personal_ngram.clear();
                        state.personal_ngram.save_to(&state.ngram_path);
                        ui.emit(
                            &BackendEvent::PersonalNgramStatus {
                                entry_count: 0,
                                total_tokens: 0,
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "個人N-gram単語頻度キャッシュを消去しました".into(),
                            },
                        );
                    }
                    ClientCommand::StartSpeakerEnroll => {
                        let model_ok = stt::local::discover_speaker_extractor(
                            &state.config.stt,
                            state.runtime_dir.as_deref(),
                            &state.config.stt.accuracy.speaker_model_file,
                        )
                        .is_some();
                        if !model_ok {
                            let ev = state.speaker_profile_status(
                                false,
                                "先に話者照合モデル (3D-Speaker ONNX) をダウンロードしてください".into(),
                            );
                            ui.emit(&ev);
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "error".into(),
                                    message: "話者照合モデルが見つかりません。モデル管理から導入してください。".into(),
                                },
                            );
                        } else {
                            state.speaker_enroll_buf.clear();
                            if !begin_temporary_listening(
                                true, &mut state, &audio_ctrl, &sound_player, &ui, &tray,
                            ) {
                                return;
                            }
                            state.speaker_enroll_active = true;
                            let ev = state.speaker_profile_status(
                                true,
                                "声紋登録開始: 普段の声で5秒ほど話してください…".into(),
                            );
                            ui.emit(&ev);
                            ui.emit(
                                &BackendEvent::Toast {
                                    level: "info".into(),
                                    message: "声紋登録開始：普段の話し方で約5秒話してください".into(),
                                },
                            );
                        }
                    }
                    ClientCommand::ClearSpeakerProfile => {
                        state.speaker_enroll_active = false;
                        state.speaker_enroll_buf.clear();
                        finish_temporary_listening(&mut state, &audio_ctrl, &sound_player, &ui, &tray);
                        state.speaker_profile = None;
                        audio::speaker_id::SpeakerProfile::remove_file(&state.speaker_profile_path);
                        let model_ok = stt::local::discover_speaker_extractor(
                            &state.config.stt,
                            state.runtime_dir.as_deref(),
                            &state.config.stt.accuracy.speaker_model_file,
                        )
                        .is_some();
                        let ev = state.speaker_profile_status(model_ok, "登録済み声紋を削除しました".into());
                        ui.emit(&ev);
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "登録済み声紋データを削除しました".into(),
                            },
                        );
                    }
                    ClientCommand::GetSpeakerProfileStatus => {
                        let model_ok = stt::local::discover_speaker_extractor(
                            &state.config.stt,
                            state.runtime_dir.as_deref(),
                            &state.config.stt.accuracy.speaker_model_file,
                        )
                        .is_some();
                        let msg = if state.speaker_profile.is_some() {
                            "本人声紋が登録されています".to_string()
                        } else if model_ok {
                            "声紋モデル導入済み（未登録）".to_string()
                        } else {
                            "話者照合モデル未導入（詳細設定から導入可能）".to_string()
                        };
                        let ev = state.speaker_profile_status(model_ok, msg);
                        ui.emit(&ev);
                    }
                    ClientCommand::ApplyCalibrationResult {
                        vad_threshold,
                        eq_strength,
                        wsola_enabled,
                        noise_engine,
                    } => {
                        state.config.vad.threshold = vad_threshold.clamp(0.002, 0.20);
                        state.config.noise_cancel.presence_eq_strength = eq_strength.clamp(0.0, 1.0);
                        state.config.stt.accuracy.wsola_enabled = wsola_enabled;
                        state.config.noise_cancel.stt_engine = match noise_engine.as_str() {
                            "dpdfnet-48k" => NoiseEngineKind::DpdfNet48k,
                            "gtcrn-16k" => NoiseEngineKind::Gtcrn16k,
                            "deepfilternet3" => NoiseEngineKind::DeepFilterNet3,
                            "rnnoise" => NoiseEngineKind::Rnnoise,
                            "off-hpf" => NoiseEngineKind::OffHpf,
                            _ => NoiseEngineKind::DpdfNet16k,
                        };
                        audio_ctrl.update_vad(state.config.vad.clone());
                        audio_ctrl.update_noise_cancel(state.config.noise_cancel.clone());
                        let _ = state.config.save_to(&state.config_path);
                        ui.emit(
                            &BackendEvent::ConfigLoaded {
                                config: state.config.clone(),
                                config_path: state.config_path.display().to_string(),
                            },
                        );
                        ui.emit_all(&state.status_event());
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: "15秒滑舌診断の推奨パラメータを適用しました".into(),
                            },
                        );
                    }
                    ClientCommand::StartCalibrationWizard => {
                        if !begin_temporary_listening(
                            true, &mut state, &audio_ctrl, &sound_player, &ui, &tray,
                        ) {
                            ui.emit(&BackendEvent::TaskFailed { task: "calibration".into() });
                            return;
                        }
                        state.calibration_wizard_active = true;
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "15秒滑舌診断開始：普段通りの速さで「今日は天気がいいのでDiscordで連絡します」と話してください".into(),
                            },
                        );
                    }
                    ClientCommand::TogglePanicSafeMode => {
                        toggle_panic_safe_mode(
                            &mut state,
                            &audio_ctrl,
                            &tts_ctrl,
                            &sound_player,
                            &ui,
                            host,
                            &tray,
                        );
                    }
                    ClientCommand::ToggleTargetLock => {
                        state.config.guard.target_locked = !state.config.guard.target_locked;
                        let _ = state.config.save_to(&state.config_path);
                        ui.emit_all(&state.status_event());
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "ok".into(),
                                message: if state.config.guard.target_locked {
                                    "宛先ロック ON（誤宛先切替を防止）"
                                } else {
                                    "宛先ロック OFF"
                                }
                                .into(),
                            },
                        );
                    }
                    ClientCommand::ExportBackup => {
                        match stats::export_backup_json(&state.config, &state.stats) {
                            Ok(json) => ui.emit(&BackendEvent::BackupExported { json }),
                            Err(err) => ui.emit(
                                &BackendEvent::Toast {
                                    level: "error".into(),
                                    message: err,
                                },
                            ),
                        }
                    }
                    ClientCommand::ImportBackup { json } => {
                        match stats::import_backup_json(&json) {
                            Ok((new_cfg, new_stats)) => {
                                if let Some(ns) = new_stats {
                                    state.stats = ns;
                                    state.stats.save_to(&state.stats_path);
                                    ui.emit(
                                        &BackendEvent::StatsUpdated {
                                            summary: state.stats.summary(),
                                        },
                                    );
                                }
                                state.config.overlay.x = new_cfg.overlay.x;
                                state.config.overlay.y = new_cfg.overlay.y;
                                host.restore_overlay_position(new_cfg.overlay.x, new_cfg.overlay.y);
                                state.pending_save_message =
                                    Some("バックアップから設定・辞書を復元しました".into());
                                // 反映は通常の保存と同じ道を通す（認識エンジン・ホットキー・マイク・
                                // 読み上げ・自動起動まで、再起動なしで切り替わる）
                                let _ = proxy.send_event(UserEvent::Command(
                                    ClientCommand::SaveConfig { config: new_cfg },
                                ));
                            }
                            Err(err) => ui.emit(
                                &BackendEvent::Toast {
                                    level: "error".into(),
                                    message: err,
                                },
                            ),
                        }
                    }
                    ClientCommand::GetStats => {
                        ui.emit(
                            &BackendEvent::StatsUpdated {
                                summary: state.stats.summary(),
                            },
                        );
                    }
                    ClientCommand::ResetStats => {
                        state.stats = stats::StatsStore::default();
                        state.stats.save_to(&state.stats_path);
                        ui.emit(
                            &BackendEvent::StatsUpdated {
                                summary: state.stats.summary(),
                            },
                        );
                    }
                    ClientCommand::CheckAppUpdate => {
                        let up_p = proxy.clone();
                        thread::spawn(move || {
                            if let Some((latest_tag, url)) = stats::check_latest_release_non_blocking() {
                                let _ = up_p.send_event(UserEvent::AppUpdateFound { latest_tag, url });
                            }
                        });
                    }
                    ClientCommand::ToggleOverlay => {
                        toggle_overlay(&mut state, &ui, host, &tray);
                    }
                    ClientCommand::SetOverlayClickThrough { click_through } => {
                        state.config.overlay.click_through = click_through;
                        host.set_overlay_click_through(click_through);
                        let _ = state.config.save_to(&state.config_path);
                    }
                    ClientCommand::DragOverlay => {
                        if !state.config.overlay.click_through {
                            host.drag_overlay();
                        }
                    }
                    ClientCommand::PlayTestSound { kind } => {
                        let mut preview_cfg = state.config.sound.clone();
                        preview_cfg.enabled = true;
                        sound_player.play(SoundKind::from_name(&kind), &preview_cfg);
                    }
                    ClientCommand::VoicevoxCheckHealth { base_url } => {
                        let url = base_url
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| state.config.discord_tts.voicevox.base_url.clone());
                        let auto_launch = state.config.discord_tts.voicevox.auto_launch;
                        let exe_path = state.config.discord_tts.voicevox.exe_path.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let client = VoicevoxClient::new();
                            let res = match client.check_health(&url) {
                                Ok(v) => Ok(v),
                                Err(err) => {
                                    if auto_launch
                                        && tts::launcher::ensure_running(&url, &exe_path).is_ok()
                                    {
                                        client.check_health(&url)
                                    } else {
                                        Err(err)
                                    }
                                }
                            };
                            let _ = p.send_event(UserEvent::VoicevoxHealthDone(res));
                        });
                    }
                    ClientCommand::VoicevoxGetSpeakers { base_url } => {
                        let url = base_url
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| state.config.discord_tts.voicevox.base_url.clone());
                        let auto_launch = state.config.discord_tts.voicevox.auto_launch;
                        let exe_path = state.config.discord_tts.voicevox.exe_path.clone();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let client = VoicevoxClient::new();
                            let res = match client.get_speakers(&url) {
                                Ok(list) => Ok(list),
                                Err(err) => {
                                    if auto_launch
                                        && tts::launcher::ensure_running(&url, &exe_path).is_ok()
                                    {
                                        client.get_speakers(&url)
                                    } else {
                                        Err(err)
                                    }
                                }
                            };
                            let _ = p.send_event(UserEvent::VoicevoxSpeakersDone(res));
                        });
                    }
                    ClientCommand::VoicevoxDetectPath => {
                        match tts::launcher::detect_voicevox_path() {
                            Some((path, headless)) => {
                                let path_str = path.to_string_lossy().into_owned();
                                state.config.discord_tts.voicevox.exe_path = path_str.clone();
                                let _ = state.config.save_to(&state.config_path);
                                tts_ctrl.update_config(state.effective_tts_for_worker());
                                ui.emit(
                                    &BackendEvent::VoicevoxDetectResult {
                                        found: true,
                                        path: path_str,
                                        headless,
                                        message: if headless {
                                            "VOICEVOX エンジン（窓なしバックグラウンド起動対応）を検出しました".into()
                                        } else {
                                            "VOICEVOX 本体を検出しました".into()
                                        },
                                    },
                                );
                            }
                            None => {
                                ui.emit(
                                    &BackendEvent::VoicevoxDetectResult {
                                        found: false,
                                        path: String::new(),
                                        headless: false,
                                        message: "VOICEVOX が見つかりませんでした（インストール済みなら実行ファイルパスを手動入力してください）".into(),
                                    },
                                );
                            }
                        }
                    }
                    ClientCommand::VoicevoxTestSpeak { text } => {
                        let msg = text
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "テスト読み上げです".to_string());
                        tts_ctrl.enqueue(msg, true);
                    }
                    ClientCommand::MecariGetStatus => {
                        emit_mecari_status(&state, &tts_ctrl, &ui);
                    }
                    ClientCommand::MecariInstall => {
                        if !state.mecari_installing {
                            state.mecari_installing = true;
                            let dir = PathBuf::from(tts_ctrl.mecari_status().dir);
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let res = tts::mecari_install::install_mecari(&dir, |_id, pct, msg| {
                                    let _ = p.send_event(UserEvent::MecariInstallProgress {
                                        progress: pct,
                                        message: msg.to_string(),
                                        done: false,
                                        ok: true,
                                    });
                                });
                                let ev = match res {
                                    Ok(()) => UserEvent::MecariInstallProgress {
                                        progress: 100,
                                        message: "Mecari の準備ができました".into(),
                                        done: true,
                                        ok: true,
                                    },
                                    Err(err) => UserEvent::MecariInstallProgress {
                                        progress: 0,
                                        message: format!("Mecari の導入に失敗しました: {}", err),
                                        done: true,
                                        ok: false,
                                    },
                                };
                                let _ = p.send_event(ev);
                            });
                        }
                        emit_mecari_status(&state, &tts_ctrl, &ui);
                    }
                    ClientCommand::MecariPreview { text } => {
                        let raw = text.trim().to_string();
                        let text = if state.config.discord_tts.slang_normalize {
                            notification::discord_filter::normalize_discord_slang(&raw)
                        } else {
                            raw
                        };
                        let handle = tts_ctrl.mecari_handle();
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let res = match handle.lock() {
                                Ok(mut m) if m.is_installed() => m.predict_aquestalk(&text),
                                Ok(_) => Err("Mecari のファイルがまだ入っていません".into()),
                                Err(_) => Err("Mecari の状態を読めませんでした".into()),
                            };
                            let ev = match res {
                                Ok(kana) => UserEvent::MecariPreviewDone {
                                    ok: true,
                                    text,
                                    kana,
                                    message: String::new(),
                                },
                                Err(err) => UserEvent::MecariPreviewDone {
                                    ok: false,
                                    text,
                                    kana: String::new(),
                                    message: err,
                                },
                            };
                            let _ = p.send_event(ev);
                        });
                    }
                    ClientCommand::TtsStop => {
                        tts_ctrl.stop_and_clear();
                        ui.emit(
                            &BackendEvent::TtsStatusChanged {
                                // 接続は確かめていない（true だと「未確認」が「接続OK」に変わる）
                                connected: false,
                                speaking: false,
                                queued: 0,
                                last_error: None,
                            },
                        );
                        ui.emit(
                            &BackendEvent::Toast {
                                level: "info".into(),
                                message: "読み上げを停止し、キューをクリアしました".into(),
                            },
                        );
                    }
                },
                Err(err) => {
                    eprintln!("[ipc parse error] {}", err);
                    ui.emit(
                        &BackendEvent::Toast {
                            level: "error".into(),
                            message: err,
                        },
                    );
                }
            },
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_peak_dbfs_and_matches_game_profiles() {
        assert!((compute_peak_dbfs(&[0.0, 0.0]) - (-96.0)).abs() < 1e-4);
        assert!((compute_peak_dbfs(&[0.5, -0.25]) - (-6.0206)).abs() < 0.05);

        let profiles = vec![GameProfile {
            id: "ow2".into(),
            name: "Overwatch 2".into(),
            enabled: true,
            process_names: vec!["Overwatch.exe".into()],
            dictionary: vec![DictionaryEntry {
                from: "うると".into(),
                to: "ウルト".into(),
            }],
            send_method: Some(config::SendMethod::SafeWhenGameActive),
            ..Default::default()
        }];

        let matched = find_matching_game_profile("overwatch.exe", &profiles).unwrap();
        assert_eq!(matched.id, "ow2");
        assert!(find_matching_game_profile("Discord.exe", &profiles).is_none());

        let base_filter = TextFilterConfig::default();
        let merged = merge_profile_filter(&base_filter, Some(matched));
        assert!(merged.dictionary.iter().any(|d| d.to == "ウルト"));
    }
}
