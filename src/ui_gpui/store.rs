//! 画面の状態。ui/app.js と ui/overlay.html の `onBackendEvent` が DOM に持っていた状態を、
//! `BackendEvent` を型のまま受けて 1 か所に持つ。メイン画面とミニ HUD の両方がこれを読む。

use super::CommandSender;
use crate::app_core::UiTargets;
use crate::config::{ActivationMode, AppConfig, DiscordTarget, DiscordTargetKind, InputMode};
use crate::ipc::{BackendEvent, ClientCommand};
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
#[allow(dead_code)] // overlay_visible などは Phase 4 の詳細設定タブで使う
pub struct StatusView {
    pub listening: bool,
    pub sleeping: bool,
    pub recognizing: bool,
    pub target_active: bool,
    pub active_process: String,
    pub input_mode: InputMode,
    pub activation_mode: ActivationMode,
    pub overlay_visible: bool,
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
    pub last_targets: UiTargets,
    next_id: u64,
    hint_task: Option<Task<()>>,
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
            next_id: 1,
            hint_task: None,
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

    /// app.js の showToast（3.4 秒で消える）
    pub fn show_toast(&mut self, message: impl Into<String>, level: ToastLevel, cx: &mut Context<Self>) {
        let id = self.next_id();
        self.toasts.push(ToastItem {
            id,
            level,
            message: message.into(),
        });
        self.last_targets = UiTargets::MAIN;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(3400)).await;
            let _ = this.update(cx, |store, cx| {
                store.toasts.retain(|t| t.id != id);
                store.last_targets = UiTargets::MAIN;
                cx.notify();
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
        cx.notify();
    }

    /// 画面側で設定を書き換えて保存する（app.js の saveNow）。
    pub fn edit_config_and_save(&mut self, edit: impl FnOnce(&mut AppConfig), cx: &mut Context<Self>) {
        if let Some(cfg) = self.config.as_mut() {
            edit(cfg);
            let cfg = cfg.clone();
            self.send(ClientCommand::SaveConfig { config: cfg });
        }
        self.last_targets = UiTargets::MAIN;
        cx.notify();
    }

    /// 「設定を保存」ボタン
    pub fn save_now(&mut self) {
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
            BackendEvent::ConfigLoaded { config, .. } => {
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
                // app.js と同じく、表示が変わらないときは描き直さない
                let same = next.pct == self.level.pct
                    && next.speaking == self.level.speaking
                    && next.prob_pct == self.level.prob_pct
                    && next.rnnoise_active == self.level.rnnoise_active
                    && format!("{:.3}|{:.3}", next.effective_threshold, next.noise_floor)
                        == format!("{:.3}|{:.3}", self.level.effective_threshold, self.level.noise_floor);
                self.level = next;
                if same {
                    return;
                }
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
            BackendEvent::DiscordScanResult { ok, message, .. } => {
                let msg = if ok || !message.is_empty() {
                    message
                } else {
                    "スキャンに失敗しました".into()
                };
                self.show_toast(msg, if ok { ToastLevel::Ok } else { ToastLevel::Error }, cx);
            }
            BackendEvent::DiscordBotSyncResult { ok, message, .. }
            | BackendEvent::LlmHealthResult { ok, message } => {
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
                    noise_stt_engine,
                    night_mode_active,
                    eco_mode_active,
                    portable_mode,
                };
                // app.js: updateModeButtons / updateActivationButtons は設定側にも反映される
                if let Some(cfg) = self.config.as_mut() {
                    cfg.input_mode = input_mode;
                    cfg.activation_mode = activation_mode;
                }
            }
            BackendEvent::AudioDevices { devices, selected } => {
                self.devices = devices;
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
                    self.show_toast(format!("[PostMessage送信失敗: {code}] {detail}"), ToastLevel::Error, cx);
                }
                self.last_targets = targets;
            }
            BackendEvent::OverlayStyle { opacity } => {
                self.hud_opacity = opacity;
            }
            // Phase 2 以降のタブが受け持つイベント
            _ => return,
        }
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
