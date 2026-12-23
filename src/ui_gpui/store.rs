//! 画面の状態。ui/app.js と ui/overlay.html の `onBackendEvent` が DOM に持っていた状態を、
//! `BackendEvent` を型のまま受けて 1 か所に持つ。メイン画面とミニ HUD の両方がこれを読む。

use super::CommandSender;
use crate::app_core::UiTargets;
use crate::config::{ActivationMode, AppConfig, DiscordTarget, DiscordTargetKind, InputMode};
use super::widgets::PillKind;
use crate::gpu_diag::HardwareProfile;
use crate::ipc::{
    BackendEvent, ClientCommand, ScannedChannelDto, UtteranceDiagnosticDto, VoicevoxSpeakerDto,
};
use crate::stats::{AutoTunerProposal, BenchmarkCase, StatsSummaryDto, ThreeStageBenchmarkReport};
use crate::stt::catalog::{ModelCatalogItemDto, RecommendedBundleDto};
use std::collections::HashMap;
use crate::processor::phonetic::ImeParsedEntry;
use gpui_kit::{Context, Task};
use std::time::Duration;

/// サイドバーの 11 タブ（ui/index.html の data-tab と同じ順）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Channels,
    Friends,
    DiscordLink,
    DmTts,
    Diagnostics,
    LocalLlm,
    Commands,
    Dictionary,
    Guard,
    Settings,
}

#[derive(Debug, Clone, Default)]
pub struct StatusView {
    pub listening: bool,
    pub sleeping: bool,
    pub recognizing: bool,
    pub target_active: bool,
    pub active_process: String,
    pub input_mode: InputMode,
    pub activation_mode: ActivationMode,
    pub stt_ready: bool,
    pub stt_engine: String,
    pub stt_device: String,
    pub last_infer_ms: u64,
    pub last_rtf: f32,
    pub rnnoise_enabled: bool,
    pub active_discord_target_id: Option<String>,
    pub active_discord_target_label: String,
    pub active_profile: Option<String>,
    pub phase: String,
    pub panic_mode: bool,
    pub target_locked: bool,
    pub noise_stt_engine: String,
    pub night_mode_active: bool,
    pub eco_mode_active: bool,
    pub portable_mode: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LevelView {
    /// メーターの幅（0〜100、app.js と同じく rms / 0.2）
    pub pct: u32,
    pub speaking: bool,
    /// AI 発話確率（0〜100）
    pub prob_pct: u32,
    pub rnnoise_active: Option<bool>,
    pub noise_floor: f32,
    pub effective_threshold: f32,
}

#[derive(Debug, Clone)]
pub struct HistoryItem {
    pub id: u64,
    pub text: String,
    pub time: String,
}

#[derive(Debug, Clone)]
pub struct ConfirmView {
    pub title: String,
    pub subtitle: String,
    pub has_next: bool,
}

#[derive(Debug, Clone)]
pub struct CountdownView {
    pub remaining_ms: u64,
    pub total_ms: u64,
    pub preview_text: String,
}

#[derive(Debug, Clone)]
pub struct UrlDetectView {
    pub is_dm: bool,
    pub guild_id: String,
    pub channel_id: String,
}

#[derive(Debug, Clone)]
pub struct UpdateView {
    pub latest_tag: String,
    pub current_tag: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Ok,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub id: u64,
    pub level: ToastLevel,
    pub message: String,
}

/// Discord 画面スキャンの結果（app.js の lastScanData）
#[derive(Debug, Clone)]
pub struct ScanView {
    pub active_server: String,
    pub servers: Vec<String>,
    pub channels: Vec<ScannedChannelDto>,
    pub friends: Vec<String>,
    pub message: String,
}

/// 1 語ずつ追加する入力欄（app.js の phrase-editor）がつながる設定の一覧
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhraseKey {
    TargetPrefixes,
    TargetSuffixes,
    TargetResets,
    CmdSend,
    CmdClearAll,
    CmdUndo,
    CmdNewline,
    CmdMute,
    CmdResume,
}

impl PhraseKey {
    pub fn list(self, c: &mut AppConfig) -> &mut Vec<String> {
        match self {
            PhraseKey::TargetPrefixes => &mut c.discord_targets.switch_prefixes,
            PhraseKey::TargetSuffixes => &mut c.discord_targets.switch_suffixes,
            PhraseKey::TargetResets => &mut c.discord_targets.reset_phrases,
            PhraseKey::CmdSend => &mut c.commands.send,
            PhraseKey::CmdClearAll => &mut c.commands.clear_all,
            PhraseKey::CmdUndo => &mut c.commands.undo,
            PhraseKey::CmdNewline => &mut c.commands.newline,
            PhraseKey::CmdMute => &mut c.commands.mute,
            PhraseKey::CmdResume => &mut c.commands.resume,
        }
    }
}

/// IME ユーザー辞書の取り込みプレビュー（ImeDictionaryPreview）
#[derive(Debug, Clone)]
pub struct ImePreviewView {
    pub ok: bool,
    pub message: String,
    pub entries: Vec<ImeParsedEntry>,
}

/// Mecari の状態（MecariStatus）
#[derive(Debug, Clone, Copy, Default)]
pub struct MecariView {
    pub installed: bool,
    pub loaded: bool,
    pub installing: bool,
    pub memory_mb: f32,
}

/// `.ab-result` の箱（show のとき中身がある。err は赤）
#[derive(Debug, Clone, Default)]
pub struct ResultBox {
    pub text: String,
    pub err: bool,
}

impl ResultBox {
    pub fn info(text: impl Into<String>) -> Self {
        Self { text: text.into(), err: false }
    }
}

/// SttModels（Whisper モデルの一覧と、ローカル LLM の導入状況）
#[derive(Debug, Clone, Default)]
pub struct SttModelsView {
    pub models: Vec<String>,
    pub selected: Option<String>,
    pub qwen3_installed: bool,
    pub llm_models: Vec<String>,
    pub selected_llm_model: Option<String>,
    pub has_server: bool,
}

/// CatalogInventory（おまかせ推奨セットアップ & 統合モデル管理）
#[derive(Debug, Clone)]
pub struct CatalogView {
    pub hardware: HardwareProfile,
    pub items: Vec<ModelCatalogItemDto>,
    pub bundles: Vec<RecommendedBundleDto>,
}

/// 3 段階 補正効果比較の箱（実行中の文言か、結果）
#[derive(Debug, Clone)]
pub enum Bench3View {
    Running(String),
    Report(ThreeStageBenchmarkReport),
}

/// 最適パラメータ探索の箱
#[derive(Debug, Clone)]
pub enum TunerView {
    Running(String),
    Proposal(AutoTunerProposal),
}

/// 15 秒滑舌診断の箱
#[derive(Debug, Clone)]
pub enum CalibrationView {
    Running(String),
    Result {
        note: String,
        vad: f32,
        eq: f32,
        wsola: bool,
        noise_engine: String,
    },
}

/// window.confirm / window.prompt の代わりに出す確認・入力の枠で、OK のときにすること
#[derive(Debug, Clone)]
pub enum DialogAction {
    ClearSpeaker,
    CleanupModels,
    ResetStats,
    DeleteModel(String),
    SaveBench(u64),
}

#[derive(Debug, Clone)]
pub struct DialogView {
    pub message: String,
    /// prompt のときの入力欄の初期値（confirm は None）
    pub prompt: Option<String>,
    pub action: DialogAction,
}

/// ミニ HUD のフッター文言（overlay.html の actionHint）
pub const HUD_DEFAULT_HINT: &str = "「合言葉 〇〇」で宛先切替 / 「送信して」で送信";

pub struct AppStore {
    cmd: CommandSender,
    pub config: Option<AppConfig>,
    pub status: StatusView,
    pub has_status: bool,
    pub level: LevelView,
    pub draft: String,
    /// 下書きが画面の外（認識・コマンド）で変わった回数。入力欄へ書き戻す合図。
    pub draft_rev: u64,
    pub streaming_preview: Option<String>,
    pub history: Vec<HistoryItem>,
    pub confirm: Option<ConfirmView>,
    pub countdown: Option<CountdownView>,
    pub url_detect: Option<UrlDetectView>,
    pub update: Option<UpdateView>,
    pub devices: Vec<String>,
    pub selected_device: String,
    pub devices_rev: u64,
    pub config_rev: u64,
    pub toasts: Vec<ToastItem>,
    pub active_tab: Tab,
    pub hud_hint: String,
    pub hud_hint_err: bool,
    pub hud_opacity: f32,
    /// 直近の変更をどの窓が描き直すべきか（隠れている窓を描き直さないため）
    #[allow(dead_code)]
    pub last_targets: UiTargets,
    /// メイン画面の非 AudioLevel 更新カウンタ（last_targets 上書きによる取りこぼし防止）
    pub main_rev: u64,
    /// ミニ HUD の非 AudioLevel 更新カウンタ
    pub overlay_rev: u64,
    /// AudioLevel 専用カウンタ（非表示タブや他タブの再描画・config.clone を抑止）
    pub level_rev: u64,
    /// 画面の外で設定の入力欄の値が変わった回数（VOICEVOX の自動検出など）。入力欄へ書き戻す合図。
    pub fields_rev: u64,
    /// URL 検出バナーの「登録フォームへ反映」で、チャンネル / フレンドのフォームへ入れる値
    pub url_fill: Option<UrlDetectView>,
    pub url_fill_rev: u64,
    // --- Phase 2: Discord 宛先系タブ
    pub scan: Option<ScanView>,
    pub tts_conn: (String, PillKind),
    pub tts_speaking: (String, PillKind),
    pub voicevox_speakers: Vec<VoicevoxSpeakerDto>,
    pub speakers_rev: u64,
    pub mecari: Option<MecariView>,
    /// Mecari 導入の進み具合（文言, 0〜100）。None で非表示
    pub mecari_progress: Option<(String, u8)>,
    pub mecari_preview: String,
    pub toast_debug: Vec<(String, String)>,
    // --- Phase 3: カスタマイズ系タブ
    /// 1 語ずつ追加する入力欄に打ちかけの語（app.js getPhraseList は保存のたびに拾って一覧へ足す）
    pub phrase_pending: Vec<(PhraseKey, String)>,
    pub ime_preview: Option<ImePreviewView>,
    pub ime_preview_rev: u64,
    // --- Phase 4: 音声診断 / ローカルLLM / 詳細設定
    pub config_path: String,
    pub stt_models: SttModelsView,
    pub stt_models_rev: u64,
    pub diagnostics: Vec<UtteranceDiagnosticDto>,
    pub diagnostics_rev: u64,
    /// 発話診断カードごとの A/B 再推論の箱（診断一覧を描き直すと消える）
    pub ab_results: HashMap<u64, ResultBox>,
    /// モデル管理の取得の進み具合（`[model_id] 文言`, 0〜100）
    pub dl_progress: Option<(String, u8)>,
    /// ローカルLLM タブの取得の進み具合（llm / llama-server のときだけ）
    pub llm_progress: Option<(String, u8)>,
    pub http_asr_badge: (String, PillKind),
    pub llm_badge: (String, PillKind),
    pub catalog: Option<CatalogView>,
    pub catalog_rev: u64,
    pub can_undo_preset: bool,
    /// URL 疎通の結果（モデル ID → 文言）。カタログを描き直すと health_message に戻る
    pub url_health: HashMap<String, String>,
    pub discovery: Option<ResultBox>,
    pub preset_banner: Option<String>,
    pub stats: Option<StatsSummaryDto>,
    pub bench_cases: Option<Vec<BenchmarkCase>>,
    pub bench_result: Option<ResultBox>,
    pub bench3: Option<Bench3View>,
    pub tuner: Option<TunerView>,
    pub calibration: Option<CalibrationView>,
    pub llm_sample: Option<ResultBox>,
    pub ngram_label: String,
    pub speaker_badge: (String, PillKind),
    /// 声紋バッジの説明（title）
    pub speaker_title: String,
    pub hotkey_warning: String,
    pub dialog: Option<DialogView>,
    pub dialog_rev: u64,
    next_id: u64,
    hint_task: Option<Task<()>>,
    mecari_hide_task: Option<Task<()>>,
}

impl AppStore {
    pub fn new(cmd: CommandSender) -> Self {
        Self {
            cmd,
            config: None,
            status: StatusView::default(),
            has_status: false,
            level: LevelView::default(),
            draft: String::new(),
            draft_rev: 0,
            streaming_preview: None,
            history: Vec::new(),
            confirm: None,
            countdown: None,
            url_detect: None,
            update: None,
            devices: Vec::new(),
            selected_device: String::new(),
            devices_rev: 0,
            config_rev: 0,
            toasts: Vec::new(),
            active_tab: Tab::Dashboard,
            hud_hint: HUD_DEFAULT_HINT.to_string(),
            hud_hint_err: false,
            hud_opacity: 1.0,
            last_targets: UiTargets::ALL,
            main_rev: 1,
            overlay_rev: 1,
            level_rev: 0,
            fields_rev: 0,
            url_fill: None,
            url_fill_rev: 0,
            scan: None,
            tts_conn: ("VOICEVOX: 未確認".into(), PillKind::Plain),
            tts_speaking: ("待機中".into(), PillKind::Plain),
            voicevox_speakers: Vec::new(),
            speakers_rev: 0,
            mecari: None,
            mecari_progress: None,
            mecari_preview: String::new(),
            toast_debug: Vec::new(),
            phrase_pending: Vec::new(),
            ime_preview: None,
            ime_preview_rev: 0,
            config_path: String::new(),
            stt_models: SttModelsView::default(),
            stt_models_rev: 0,
            diagnostics: Vec::new(),
            diagnostics_rev: 0,
            ab_results: HashMap::new(),
            dl_progress: None,
            llm_progress: None,
            http_asr_badge: ("未接続確認".into(), PillKind::Plain),
            llm_badge: ("LLM: 未確認".into(), PillKind::Plain),
            catalog: None,
            catalog_rev: 0,
            can_undo_preset: false,
            url_health: HashMap::new(),
            discovery: None,
            preset_banner: None,
            stats: None,
            bench_cases: None,
            bench_result: None,
            bench3: None,
            tuner: None,
            calibration: None,
            llm_sample: None,
            ngram_label: "N-gram: 0件".into(),
            speaker_badge: ("声紋: 未確認".into(), PillKind::Plain),
            speaker_title: String::new(),
            hotkey_warning: String::new(),
            dialog: None,
            dialog_rev: 0,
            next_id: 1,
            hint_task: None,
            mecari_hide_task: None,
        }
    }

    pub fn send(&self, cmd: ClientCommand) {
        self.cmd.send(cmd);
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// メイン画面側のローカル状態変化を通知する（main_rev を必ず進める）
    pub fn notify_main(&mut self, cx: &mut Context<Self>) {
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    /// app.js の showToast（3.4 秒で消える）
    pub fn show_toast(&mut self, message: impl Into<String>, level: ToastLevel, cx: &mut Context<Self>) {
        let id = self.next_id();
        self.toasts.push(ToastItem {
            id,
            level,
            message: message.into(),
        });
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(3400)).await;
            let _ = this.update(cx, |store, cx| {
                store.toasts.retain(|t| t.id != id);
                store.notify_main(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn toast_level(level: &str) -> ToastLevel {
        match level {
            "error" => ToastLevel::Error,
            "ok" => ToastLevel::Ok,
            _ => ToastLevel::Info,
        }
    }

    /// HUD フッターの一時表示（overlay.html の setTimeout と同じ）
    fn set_hud_hint(&mut self, text: String, err: bool, ms: u64, cx: &mut Context<Self>) {
        self.hud_hint = text;
        self.hud_hint_err = err;
        self.hint_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(ms)).await;
            let _ = this.update(cx, |store, cx| {
                store.hud_hint = HUD_DEFAULT_HINT.to_string();
                store.hud_hint_err = false;
                store.last_targets = UiTargets::OVERLAY;
                store.overlay_rev += 1;
                cx.notify();
            });
        }));
    }

    pub fn switch_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        // app.js switchTab: DM読み上げ / 辞書タブを開くと Mecari の状態を取り直す
        if matches!(tab, Tab::DmTts | Tab::Dictionary) {
            self.send(ClientCommand::MecariGetStatus);
        }
        self.active_tab = tab;
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    /// 画面側で設定を書き換えて保存する（app.js の saveNow）。
    pub fn edit_config_and_save(&mut self, edit: impl FnOnce(&mut AppConfig), cx: &mut Context<Self>) {
        if let Some(cfg) = self.config.as_mut() {
            edit(cfg);
        }
        self.flush_pending_phrases();
        if let Some(cfg) = self.config.as_ref() {
            let cfg = cfg.clone();
            self.send(ClientCommand::SaveConfig { config: cfg });
        }
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    /// 宛先一覧を置き換えて保存（app.js saveTargetsList）
    pub fn save_targets(&mut self, targets: Vec<DiscordTarget>, cx: &mut Context<Self>) {
        let cleaned: Vec<_> = targets.into_iter().filter(is_valid_target).collect();
        self.edit_config_and_save(
            |c| {
                let removed_active = c
                    .discord_targets
                    .active_target_id
                    .as_ref()
                    .is_some_and(|id| !cleaned.iter().any(|t| &t.id == id));
                c.discord_targets.targets = cleaned;
                if removed_active {
                    c.discord_targets.active_target_id = None;
                }
            },
            cx,
        );
    }

    /// 「設定を保存」ボタン
    /// 画面側で設定を書き換えるだけで保存はしない（app.js で change に saveNow が付いていない部品。
    /// 次の保存でまとめて送られる）
    pub fn edit_config(&mut self, edit: impl FnOnce(&mut AppConfig), cx: &mut Context<Self>) {
        if let Some(cfg) = self.config.as_mut() {
            edit(cfg);
        }
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    /// 1 語ずつ追加する入力欄の打ちかけの語を覚える（空なら消す）
    pub fn set_phrase_pending(&mut self, key: PhraseKey, text: &str) {
        self.phrase_pending.retain(|(k, _)| *k != key);
        let text = text.trim();
        if !text.is_empty() {
            self.phrase_pending.push((key, text.to_string()));
        }
    }

    /// app.js getPhraseList: 保存のときに打ちかけの語があれば一覧へ足す（すでにある語はそのまま入力欄に残る）
    fn flush_pending_phrases(&mut self) {
        let Some(cfg) = self.config.as_mut() else { return };
        self.phrase_pending.retain(|(key, text)| {
            let list = key.list(cfg);
            if list.iter().any(|x| x == text) {
                true
            } else {
                list.push(text.clone());
                false
            }
        });
    }

    pub fn save_now(&mut self) {
        self.flush_pending_phrases();
        if let Some(cfg) = self.config.as_ref() {
            self.send(ClientCommand::SaveConfig { config: cfg.clone() });
        }
    }

    pub fn targets(&self) -> Vec<DiscordTarget> {
        self.config
            .as_ref()
            .map(|c| {
                c.discord_targets
                    .targets
                    .iter()
                    .filter(|t| is_valid_target(t))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn active_target_id(&self) -> Option<String> {
        self.status.active_discord_target_id.clone().or_else(|| {
            self.config
                .as_ref()
                .and_then(|c| c.discord_targets.active_target_id.clone())
        })
    }

    pub fn add_history(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        let id = self.next_id();
        let time = local_time_hms();
        self.history.insert(0, HistoryItem { id, text, time });
        self.history.truncate(50);
    }

    /// バックエンドからのイベントを状態へ反映する（app.js と overlay.html の onBackendEvent）。
    pub fn apply(&mut self, targets: UiTargets, ev: BackendEvent, cx: &mut Context<Self>) {
        self.last_targets = targets;
        match ev {
            BackendEvent::ConfigLoaded {
                config,
                config_path,
            } => {
                if !config_path.is_empty() {
                    self.config_path = config_path;
                }
                self.config = Some(config);
                self.config_rev += 1;
            }
            BackendEvent::ConfigSaved { ok, message } => {
                let msg = message.unwrap_or_else(|| {
                    if ok {
                        "設定を保存しました".into()
                    } else {
                        "保存に失敗しました".into()
                    }
                });
                self.show_toast(msg, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
                self.last_targets = targets;
            }
            BackendEvent::AudioLevel {
                rms,
                is_speaking,
                vad_prob,
                rnnoise_active,
                noise_floor,
                effective_threshold,
            } => {
                let next = LevelView {
                    pct: ((rms / 0.2) * 100.0).round().clamp(0.0, 100.0) as u32,
                    speaking: is_speaking,
                    prob_pct: (vad_prob * 100.0).round().clamp(0.0, 100.0) as u32,
                    rnnoise_active: Some(rnnoise_active),
                    noise_floor,
                    effective_threshold,
                };
                // app.js と同じく、表示が変わらないときは描き直さない（毎フレーム文字列確保しない）
                let same = next.pct == self.level.pct
                    && next.speaking == self.level.speaking
                    && next.prob_pct == self.level.prob_pct
                    && next.rnnoise_active == self.level.rnnoise_active
                    && (next.effective_threshold * 1000.0).round() as i32
                        == (self.level.effective_threshold * 1000.0).round() as i32
                    && (next.noise_floor * 1000.0).round() as i32
                        == (self.level.noise_floor * 1000.0).round() as i32;
                self.level = next;
                if same {
                    return;
                }
                self.level_rev += 1;
                cx.notify();
                return;
            }
            BackendEvent::TranscriptUpdate {
                text,
                draft,
                is_final,
            } => {
                self.streaming_preview = None;
                if self.draft != draft {
                    self.draft = draft;
                    self.draft_rev += 1;
                }
                if is_final && !text.is_empty() {
                    self.add_history(text);
                }
            }
            BackendEvent::StreamingPreview { draft } => {
                if !draft.trim().is_empty() {
                    self.streaming_preview = Some(draft);
                }
            }
            BackendEvent::CommandExecuted { detail, .. } => {
                self.set_hud_hint(detail.clone(), false, 2600, cx);
                if targets.main {
                    self.show_toast(format!("コマンド実行: {detail}"), ToastLevel::Ok, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::ConfirmationPrompt {
                active,
                has_next,
                title,
                subtitle,
            } => {
                self.confirm = active.then_some(ConfirmView {
                    title,
                    subtitle,
                    has_next,
                });
            }
            BackendEvent::DiscordUrlDetected {
                is_dm,
                guild_id,
                channel_id,
                ..
            } => {
                self.url_detect = Some(UrlDetectView {
                    is_dm,
                    guild_id,
                    channel_id,
                });
            }
            BackendEvent::DiscordScanResult {
                ok,
                active_server,
                servers,
                channels,
                friends,
                message,
            } => {
                if !ok {
                    let msg = if message.is_empty() {
                        "スキャンに失敗しました".to_string()
                    } else {
                        message
                    };
                    self.show_toast(msg, ToastLevel::Error, cx);
                } else {
                    self.scan = Some(ScanView {
                        active_server,
                        servers,
                        channels,
                        friends,
                        message: message.clone(),
                    });
                    self.show_toast(message, ToastLevel::Ok, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::VoicevoxHealthResult { ok, version, message } => {
                if ok {
                    self.tts_conn = (
                        format!("VOICEVOX: 接続OK (v{})", version.unwrap_or_else(|| "?".into())),
                        PillKind::Ok,
                    );
                    self.show_toast(message, ToastLevel::Ok, cx);
                } else {
                    self.tts_conn = ("VOICEVOX: 未接続".into(), PillKind::Warn);
                    self.show_toast(message, ToastLevel::Error, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::VoicevoxSpeakersResult { ok, speakers, message } => {
                if ok {
                    self.voicevox_speakers = speakers;
                    self.speakers_rev += 1;
                    self.show_toast(message, ToastLevel::Ok, cx);
                } else {
                    self.show_toast(message, ToastLevel::Error, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::VoicevoxDetectResult { found, path, message, .. } => {
                if found && !path.is_empty() {
                    // app.js は入力欄に入れるだけ（保存は次の保存で）
                    if let Some(c) = self.config.as_mut() {
                        c.discord_tts.voicevox.exe_path = path;
                        self.fields_rev += 1;
                    }
                    self.show_toast(message, ToastLevel::Ok, cx);
                } else {
                    self.show_toast(message, ToastLevel::Error, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::TtsStatusChanged {
                connected,
                speaking,
                queued,
                last_error,
            } => {
                if !connected && last_error.is_some() {
                    self.tts_conn = ("VOICEVOX: 未接続".into(), PillKind::Warn);
                } else if connected && self.tts_conn.0.contains("未確認") {
                    self.tts_conn = ("VOICEVOX: 接続OK".into(), PillKind::Ok);
                }
                self.tts_speaking = if speaking {
                    (
                        if queued > 0 {
                            format!("読み上げ中 (待機:{queued})")
                        } else {
                            "読み上げ中".into()
                        },
                        PillKind::Active,
                    )
                } else if queued > 0 {
                    (format!("待機中 ({queued}件)"), PillKind::Warn)
                } else {
                    ("待機中".into(), PillKind::Plain)
                };
            }
            BackendEvent::ToastDebugLog { text } => {
                if !text.is_empty() {
                    self.toast_debug.insert(0, (text, local_time_hms()));
                    self.toast_debug.truncate(40);
                }
            }
            BackendEvent::MecariStatus {
                installed,
                loaded,
                installing,
                memory_mb,
                ..
            } => {
                self.mecari = Some(MecariView {
                    installed,
                    loaded,
                    installing,
                    memory_mb,
                });
            }
            BackendEvent::MecariInstallProgress {
                progress,
                message,
                done,
                ok,
            } => {
                self.mecari_progress = Some((message, progress.min(100)));
                if done && ok {
                    self.mecari_hide_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(3000)).await;
                        let _ = this.update(cx, |store, cx| {
                            store.mecari_progress = None;
                            store.last_targets = UiTargets::MAIN;
                            store.main_rev += 1;
                            cx.notify();
                        });
                    }));
                }
            }
            BackendEvent::ImeDictionaryPreview {
                ok,
                entries,
                message,
                ..
            } => {
                if !ok {
                    let msg = if message.is_empty() {
                        "IME辞書解析失敗".to_string()
                    } else {
                        message.clone()
                    };
                    self.show_toast(msg, ToastLevel::Error, cx);
                }
                self.ime_preview = Some(ImePreviewView { ok, message, entries });
                self.ime_preview_rev += 1;
                self.last_targets = targets;
            }
            BackendEvent::MecariPreview { ok, kana, message, .. } => {
                self.mecari_preview = if ok {
                    format!("VOICEVOX に渡す読み: {kana}")
                } else {
                    format!("Mecari では読めませんでした（通常の読み上げになります）: {message}")
                };
            }
            BackendEvent::DiscordBotSyncResult { ok, message, .. } => {
                self.show_toast(message, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
            }
            BackendEvent::StatusChanged {
                listening,
                sleeping,
                recognizing,
                target_active,
                active_process,
                input_mode,
                activation_mode,
                overlay_visible,
                stt_ready,
                stt_engine,
                stt_device,
                last_infer_ms,
                last_rtf,
                rnnoise_enabled,
                active_discord_target_id,
                active_discord_target_label,
                active_profile,
                phase,
                panic_mode,
                target_locked,
                noise_vad_engine: _,
                noise_stt_engine,
                night_mode_active,
                eco_mode_active,
                portable_mode,
            } => {
                self.has_status = true;
                self.status = StatusView {
                    listening,
                    sleeping,
                    recognizing,
                    target_active,
                    active_process,
                    input_mode,
                    activation_mode,
                    stt_ready,
                    stt_engine,
                    stt_device,
                    last_infer_ms,
                    last_rtf,
                    rnnoise_enabled,
                    active_discord_target_id,
                    active_discord_target_label,
                    active_profile,
                    phase,
                    panic_mode,
                    target_locked,
                    noise_stt_engine,
                    night_mode_active,
                    eco_mode_active,
                    portable_mode,
                };
                // app.js: updateModeButtons / updateActivationButtons は設定側にも反映される
                // 「ミニHUDオーバーレイを表示」のチェックも HUD の表示に合わせる（次の保存で設定へ入る）
                if let Some(cfg) = self.config.as_mut() {
                    sync_config_from_status(cfg, &self.status, overlay_visible);
                }
            }
            BackendEvent::AudioDevices { devices, selected } => {
                self.devices = devices;
                if let Some(cfg) = self.config.as_mut() {
                    cfg.audio_device = selected.clone();
                }
                self.selected_device = selected.unwrap_or_default();
                self.devices_rev += 1;
            }
            BackendEvent::Toast { level, message } => {
                self.show_toast(message, Self::toast_level(&level), cx);
            }
            BackendEvent::SendCountdown {
                active,
                remaining_ms,
                total_ms,
                preview_text,
            } => {
                self.countdown = active.then_some(CountdownView {
                    remaining_ms,
                    total_ms,
                    preview_text,
                });
            }
            BackendEvent::AppUpdateAvailable {
                current_tag,
                latest_tag,
                url,
            } => {
                self.update = Some(UpdateView {
                    latest_tag,
                    current_tag,
                    url,
                });
            }
            BackendEvent::PostSendError { code, detail } => {
                self.set_hud_hint(
                    format!(
                        "[{}] {}",
                        if code.is_empty() { "ERR" } else { &code },
                        if detail.is_empty() { "送信エラー" } else { &detail }
                    ),
                    true,
                    4500,
                    cx,
                );
                if targets.main {
                    let msg = if detail.is_empty() {
                        format!("送信失敗 [{code}]")
                    } else {
                        detail
                    };
                    self.show_toast(msg, ToastLevel::Error, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::OverlayStyle { opacity } => {
                self.hud_opacity = opacity;
            }
            ev => {
                if !self.apply_phase4(ev, cx) {
                    return;
                }
            }
        }
        if targets.main {
            self.main_rev += 1;
        }
        if targets.overlay {
            self.overlay_rev += 1;
        }
        cx.notify();
    }

    /// 音声診断 / ローカルLLM / 詳細設定タブのイベント（app.js の同じ case と同じ文言）。
    /// 受け持たないイベントなら false。
    fn apply_phase4(&mut self, ev: BackendEvent, cx: &mut Context<Self>) -> bool {
        match ev {
            BackendEvent::SttModels {
                models,
                selected,
                qwen3_installed,
                llm_models,
                selected_llm_model,
                llama_server_path,
            } => {
                self.stt_models = SttModelsView {
                    models,
                    selected: Some(selected),
                    qwen3_installed,
                    llm_models,
                    selected_llm_model: Some(selected_llm_model),
                    has_server: llama_server_path.is_some(),
                };
                self.stt_models_rev += 1;
            }
            BackendEvent::HotkeyStatus { warnings } => {
                self.hotkey_warning = if warnings.is_empty() {
                    String::new()
                } else {
                    format!("⚠ {}", warnings.join(" / "))
                };
            }
            BackendEvent::DiagnosticsUpdated { items } => {
                self.diagnostics = items;
                self.diagnostics_rev += 1;
                self.ab_results.clear();
            }
            BackendEvent::AbCompareResult {
                id,
                ok,
                engine_label,
                device_name,
                infer_ms,
                rtf,
                text,
                error,
            } => {
                // 箱があるとき（いまの一覧のカード）だけ書く
                if self.diagnostics.iter().any(|d| d.id == id) {
                    let text = if ok {
                        format!(
                            "[{engine_label} | {device_name} | {infer_ms}ms | RTF {:.2}] {}",
                            rtf,
                            if text.is_empty() { "(空)" } else { &text }
                        )
                    } else {
                        format!(
                            "エラー ({engine_label}): {}",
                            error.filter(|e| !e.is_empty()).unwrap_or_else(|| "推論失敗".into())
                        )
                    };
                    self.ab_results.insert(id, ResultBox { text, err: !ok });
                }
            }
            BackendEvent::ModelDownloadProgress {
                model_id,
                progress,
                message,
                done,
                ok,
            } => {
                let line = format!("[{model_id}] {message}");
                let pct = progress.min(100);
                self.dl_progress = Some((line.clone(), pct));
                if !model_id.is_empty()
                    && (model_id.contains("llm") || model_id.contains("llama-server"))
                {
                    self.llm_progress = Some((line, pct));
                }
                if done {
                    let msg = if !message.is_empty() {
                        message
                    } else if ok {
                        "モデル取得完了".into()
                    } else {
                        "取得失敗".into()
                    };
                    self.show_toast(msg, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
                    if ok {
                        self.send(ClientCommand::ListSttModels);
                        self.send(ClientCommand::GetCatalogInventory);
                    }
                }
            }
            BackendEvent::HttpAsrHealthResult { ok, message } => {
                self.http_asr_badge = if ok {
                    ("HTTP ASR: 接続OK".into(), PillKind::Ok)
                } else {
                    ("HTTP ASR: 未接続".into(), PillKind::Warn)
                };
                self.show_toast(message, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
            }
            BackendEvent::LlmHealthResult { ok, message } => {
                self.llm_badge = if ok {
                    ("LLM: 接続OK".into(), PillKind::Ok)
                } else {
                    ("LLM: 未接続".into(), PillKind::Warn)
                };
                self.show_toast(message, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
            }
            BackendEvent::LlmSampleResult {
                ok,
                input,
                output,
                elapsed_ms,
                error,
            } => {
                let text = if ok {
                    format!("入力: 「{input}」 → 補正 ({elapsed_ms}ms): 「{output}」")
                } else {
                    format!(
                        "エラー ({elapsed_ms}ms): {}",
                        error.filter(|e| !e.is_empty()).unwrap_or_else(|| "LLM呼び出し失敗".into())
                    )
                };
                self.llm_sample = Some(ResultBox { text, err: !ok });
            }
            BackendEvent::CatalogInventory {
                hardware,
                items,
                bundles,
                auto_apply_preset_on_download,
                can_undo_preset,
                ..
            } => {
                self.can_undo_preset = can_undo_preset;
                if !can_undo_preset {
                    self.preset_banner = None;
                }
                // app.js: チェックをカタログの値に合わせる（保存はしない）
                if let Some(cfg) = self.config.as_mut() {
                    cfg.auto_apply_preset_on_download = auto_apply_preset_on_download;
                }
                self.url_health.clear();
                self.catalog = Some(CatalogView {
                    hardware,
                    items,
                    bundles,
                });
                self.catalog_rev += 1;
            }
            BackendEvent::ModelUrlHealthUpdated { results } => {
                for r in results {
                    self.url_health.insert(r.model_id, r.message);
                }
            }
            BackendEvent::OnlineCatalogSynced { summary, .. } => {
                let msg = if summary.is_empty() {
                    "カタログを更新しました".to_string()
                } else {
                    summary
                };
                self.show_toast(msg, ToastLevel::Ok, cx);
            }
            BackendEvent::ModelsDiscovered {
                ok,
                added,
                updated,
                summary,
            } => {
                let mut parts = vec![summary];
                if !added.is_empty() {
                    parts.push(format!("追加: {}", added.join(" / ")));
                }
                if !updated.is_empty() {
                    parts.push(format!("更新: {}", updated.join(" / ")));
                }
                // 改行は HTML では空白 1 つになる（white-space の指定なし）
                let text = parts
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                self.discovery = Some(ResultBox { text, err: !ok });
            }
            BackendEvent::PresetAutoApplied {
                summary, can_undo, ..
            } => {
                self.preset_banner = Some(if summary.is_empty() {
                    "推奨プリセットを適用しました".into()
                } else {
                    summary
                });
                self.can_undo_preset = can_undo;
            }
            BackendEvent::StatsUpdated { summary } => {
                self.stats = Some(summary);
            }
            BackendEvent::BenchmarkCasesUpdated { cases } => {
                self.bench_cases = Some(cases);
            }
            BackendEvent::BenchmarkSuiteResult {
                results,
                avg_similarity,
            } => {
                let mut text = format!("平均一致率: {:.1}%", avg_similarity * 100.0);
                for r in results {
                    text.push(' ');
                    text.push_str(&format!(
                        "・{}: 一致 {:.1}% ({}ms) → 「{}」",
                        r.label,
                        r.similarity * 100.0,
                        r.infer_ms,
                        r.actual_text
                    ));
                }
                self.bench_result = Some(ResultBox::info(text));
            }
            BackendEvent::ThreeStageBenchmarkResult { report } => {
                self.bench3 = Some(Bench3View::Report(report));
            }
            BackendEvent::PersonalNgramStatus {
                entry_count,
                total_tokens,
            } => {
                self.ngram_label = format!("N-gram: {entry_count}語 ({total_tokens}件観測)");
            }
            BackendEvent::SpeakerProfileStatus {
                enrolled,
                model_installed,
                enrolling,
                sample_seconds,
                message,
                ..
            } => {
                self.speaker_title = message;
                self.speaker_badge = if enrolling {
                    ("声紋: 録音中...".into(), PillKind::Active)
                } else if enrolled {
                    (format!("声紋: 登録済 ({:.1}s)", sample_seconds), PillKind::Ok)
                } else if model_installed {
                    ("声紋: 未登録 (モデル有)".into(), PillKind::Warn)
                } else {
                    ("声紋: モデル未導入".into(), PillKind::Plain)
                };
            }
            BackendEvent::TaskFailed { task } => match task.as_str() {
                "bench" => self.bench_result = None,
                "bench3" => self.bench3 = None,
                "tuner" => self.tuner = None,
                "calibration" => self.calibration = None,
                _ => {}
            },
            BackendEvent::AutoTunerResult { proposal } => {
                self.tuner = Some(TunerView::Proposal(proposal));
            }
            BackendEvent::CalibrationWizardResult {
                score_note,
                recommended_vad,
                recommended_eq,
                recommended_wsola,
                recommended_noise_engine,
                ..
            } => {
                self.calibration = Some(CalibrationView::Result {
                    note: score_note,
                    vad: if recommended_vad != 0.0 { recommended_vad } else { 0.012 },
                    eq: if recommended_eq != 0.0 { recommended_eq } else { 0.55 },
                    wsola: recommended_wsola,
                    noise_engine: if recommended_noise_engine.is_empty() {
                        "dpdfnet-16k".into()
                    } else {
                        recommended_noise_engine
                    },
                });
                self.show_toast("15秒滑舌診断が完了しました", ToastLevel::Ok, cx);
            }
            BackendEvent::BackupExported { json } => {
                // WebView2 のダウンロードと同じく「ダウンロード」フォルダへ保存する
                let json = if json.is_empty() { "{}".to_string() } else { json };
                match super::win32::save_to_downloads("voxdrop-backup-v1.6.json", json.as_bytes()) {
                    Ok(_) => self.show_toast(
                        "設定と辞書のバックアップJSONをダウンロードしました",
                        ToastLevel::Ok,
                        cx,
                    ),
                    Err(e) => self.show_toast(
                        format!("バックアップの保存に失敗しました: {e}"),
                        ToastLevel::Error,
                        cx,
                    ),
                }
            }
            _ => return false,
        }
        true
    }

    /// 確認・入力の枠を出す（window.confirm / window.prompt）
    pub fn open_dialog(&mut self, message: impl Into<String>, prompt: Option<String>, action: DialogAction, cx: &mut Context<Self>) {
        self.dialog = Some(DialogView {
            message: message.into(),
            prompt,
            action,
        });
        self.dialog_rev += 1;
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    /// 枠の OK（prompt の入力は `text`）
    pub fn confirm_dialog(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(d) = self.dialog.take() else { return };
        match d.action {
            DialogAction::ClearSpeaker => self.send(ClientCommand::ClearSpeakerProfile),
            DialogAction::CleanupModels => self.send(ClientCommand::CleanupUnusedModels),
            DialogAction::ResetStats => self.send(ClientCommand::ResetStats),
            DialogAction::DeleteModel(model_id) => self.send(ClientCommand::DeleteModel { model_id }),
            DialogAction::SaveBench(diag_id) => {
                // prompt でキャンセル・空なら何もしない
                let exp = text.trim();
                if !exp.is_empty() {
                    self.send(ClientCommand::SaveBenchmarkCase {
                        diag_id,
                        expected_text: exp.to_string(),
                    });
                }
            }
        }
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }

    pub fn cancel_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        self.last_targets = UiTargets::MAIN;
        self.main_rev += 1;
        cx.notify();
    }
}

pub fn is_valid_target(t: &DiscordTarget) -> bool {
    !t.name.trim().is_empty()
        || !t.channel_id.trim().is_empty()
        || !t.user_id.trim().is_empty()
        || !t.webhook_url.trim().is_empty()
}

/// app.js targetDisplayName
pub fn target_display_name(t: &DiscordTarget) -> String {
    if !t.name.trim().is_empty() {
        return t.name.trim().to_string();
    }
    if let Some(p) = t.passphrases.first().filter(|p| !p.trim().is_empty()) {
        return p.trim().to_string();
    }
    if !t.channel_id.trim().is_empty() {
        return format!("ID:{}", t.channel_id.trim());
    }
    if !t.user_id.trim().is_empty() {
        return format!("User:{}", t.user_id.trim());
    }
    "名称未設定".into()
}

pub fn is_friend(t: &DiscordTarget) -> bool {
    matches!(t.kind, DiscordTargetKind::Dm | DiscordTargetKind::Mention)
}

/// 現在時刻（ローカル時刻 HH:MM:SS。app.js の toTimeString().slice(0, 8)）
fn local_time_hms() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

/// 本体だけで変わる項目を画面側の設定の控えへ写す。
/// 保存は控えを丸ごと送るので、写し忘れた項目は次の保存で元に戻ってしまう
fn sync_config_from_status(cfg: &mut AppConfig, status: &StatusView, overlay_visible: bool) {
    cfg.input_mode = status.input_mode;
    cfg.activation_mode = status.activation_mode;
    // 配信セーフ中に隠れているだけのときは、設定まで OFF にしない
    if !status.panic_mode {
        cfg.overlay.enabled = overlay_visible;
    }
    cfg.guard.target_locked = status.target_locked;
    cfg.discord_targets.active_target_id = status.active_discord_target_id.clone();
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn lock_target_and_overlay_survive_the_next_save() {
        let mut cfg = AppConfig::default();
        cfg.overlay.enabled = true;
        cfg.discord_targets.active_target_id = Some("old".into());
        let mut status = StatusView {
            target_locked: true,
            active_discord_target_id: Some("new".into()),
            panic_mode: true,
            ..Default::default()
        };
        sync_config_from_status(&mut cfg, &status, false);
        assert!(cfg.guard.target_locked);
        assert_eq!(cfg.discord_targets.active_target_id.as_deref(), Some("new"));
        assert!(cfg.overlay.enabled, "配信セーフで隠れただけなのに設定が OFF になった");

        status.panic_mode = false;
        status.active_discord_target_id = None;
        sync_config_from_status(&mut cfg, &status, false);
        assert!(!cfg.overlay.enabled);
        assert_eq!(cfg.discord_targets.active_target_id, None);
    }
}
