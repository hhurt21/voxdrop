//! ダッシュボード（ui/index.html の #tab-dashboard）。Gate 1 の対象画面。
//! バナー 4 種 + ①入力モード & 送信先 ②マイク入力 & VAD ③ドラフト（下書き）バッファ ④認識履歴ログ。
//! 操作と送るコマンドは ui/app.js と同じ（保存のタイミングも同じ: スライダーは離したとき）。

use super::store::{is_friend, target_display_name, AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, pill, BtnKind, PillKind};
use crate::config::{
    ActivationMode, ConversationPreset, DiscordTargetKind, InputMode, NoiseEngineKind,
};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::select::{
    SearchableVec, Select, SelectEvent, SelectItem, SelectState,
};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, AnyElement, ClipboardItem, Context, Div, Entity, FontWeight,
    SharedString, Subscription, Window,
};
use std::collections::HashMap;

/// select の部品（Opt）から、その select のいまの値を読むための手がかり
type SelHandle = std::rc::Rc<std::cell::RefCell<Option<gpui_kit::WeakEntity<OptSelect>>>>;

thread_local! {
    static SELECT_HANDLES: std::cell::RefCell<HashMap<gpui_kit::EntityId, SelHandle>> =
        std::cell::RefCell::new(HashMap::new());
}

/// `<option>` 1 つ分
#[derive(Clone)]
pub struct Opt {
    value: String,
    label: SharedString,
    /// `<optgroup>` の見出し（選べない）
    header: bool,
    /// `<optgroup>` の中の項目（一覧で字下げする）
    in_group: bool,
    sel: Option<SelHandle>,
}

impl Opt {
    pub fn new(value: impl Into<String>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            header: false,
            in_group: false,
            sel: None,
        }
    }
    fn header(label: impl Into<SharedString>) -> Self {
        let label: SharedString = label.into();
        Self {
            value: format!("\u{0}group:{label}"),
            label,
            header: true,
            in_group: false,
            sel: None,
        }
    }
}

/// 項目に select の手がかりを付け、見出しの後ろの項目を「グループの中」にする
fn bind_items(items: Vec<Opt>, handle: &SelHandle) -> SearchableVec<Opt> {
    let mut in_group = false;
    SearchableVec::new(
        items
            .into_iter()
            .map(|mut o| {
                if o.header {
                    in_group = true;
                } else {
                    o.in_group = in_group;
                }
                o.sel = Some(handle.clone());
                o
            })
            .collect::<Vec<_>>(),
    )
}

/// `<select class="input">` の状態を作る（一覧は Chromium の標準の見た目で描く）
pub(super) fn new_opt_select<V: 'static>(
    items: Vec<Opt>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<OptSelect> {
    let handle: SelHandle = Default::default();
    let list = bind_items(items, &handle);
    let state = cx.new(|cx| SelectState::new(list, None, window, cx));
    *handle.borrow_mut() = Some(state.downgrade());
    SELECT_HANDLES.with(|m| m.borrow_mut().insert(state.entity_id(), handle));
    state
}

/// select の項目を入れ替えるときの一覧（set_items に渡す）
pub(super) fn opts_for(state: &Entity<OptSelect>, items: Vec<Opt>) -> SearchableVec<Opt> {
    let handle = SELECT_HANDLES
        .with(|m| m.borrow().get(&state.entity_id()).cloned())
        .unwrap_or_default();
    bind_items(items, &handle)
}

impl SelectItem for Opt {
    type Value = String;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &String {
        &self.value
    }
    fn disabled(&self) -> bool {
        self.header
    }
    /// 開いたときの一覧は Chromium の標準（白地・黒字・選択中とマウスの乗った行は青地に白字・
    /// optgroup の見出しは太字・中の項目は字下げ）
    fn render(&self, _: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let selected = !self.header
            && self
                .sel
                .as_ref()
                .and_then(|h| h.borrow().clone())
                .and_then(|w| w.upgrade())
                .map(|st| st.read(cx).selected_value() == Some(&self.value))
                .unwrap_or(false);
        let fg: gpui_kit::Hsla = if selected {
            gpui_kit::rgb(0xffffff).into()
        } else {
            gpui_kit::rgb(0x000000).into()
        };
        // 行の余白（px 12 / py 4）を打ち消して、行全体で字の色を切り替える
        div()
            .mx(px(-12.))
            .my(px(-4.))
            .py(px(1.))
            .pr(px(4.))
            .pl(px(if self.in_group { 24. } else { 4. }))
            .text_size(px(13.))
            .text_color(fg)
            .when(self.header, |d| d.font_weight(FontWeight::BOLD))
            .when(!self.header, |d| d.hover(|s| s.text_color(gpui_kit::rgb(0xffffff))))
            .child(self.label.clone())
    }
}

pub(super) type OptSelect = SelectState<SearchableVec<Opt>>;

/// app.js の VAD_PRESETS
struct VadPreset {
    key: ConversationPreset,
    label: &'static str,
    threshold: f32,
    silence_ms: u64,
    min_speech_ms: u64,
    pre_roll_ms: u64,
}

const VAD_PRESETS: [VadPreset; 3] = [
    VadPreset {
        key: ConversationPreset::Normal,
        label: "通常会話（推奨）",
        threshold: 0.012,
        silence_ms: 400,
        min_speech_ms: 100,
        pre_roll_ms: 450,
    },
    VadPreset {
        key: ConversationPreset::Fast,
        label: "早口・連続",
        threshold: 0.010,
        silence_ms: 300,
        min_speech_ms: 80,
        pre_roll_ms: 400,
    },
    VadPreset {
        key: ConversationPreset::Slow,
        label: "ゆっくり・小声",
        threshold: 0.007,
        silence_ms: 680,
        min_speech_ms: 100,
        pre_roll_ms: 550,
    },
];

const NC_VAD_OPTIONS: [(&str, &str); 4] = [
    ("gtcrn-16k", "GTCRN 16kHz (最軽量・高速)"),
    ("dpdfnet-16k", "DPDFNet2 16kHz (高精度・DirectML/CPU)"),
    ("rnnoise", "RNNoise 48kHz (同梱標準)"),
    ("off-hpf", "バイパス (85Hzハイパスのみ)"),
];
const NC_STT_OPTIONS: [(&str, &str); 6] = [
    ("dpdfnet-16k", "DPDFNet2 16kHz (推奨・DirectML/CPU)"),
    ("dpdfnet-48k", "DPDFNet 48kHz (最高音質・外部)"),
    ("gtcrn-16k", "GTCRN 16kHz (軽量AI)"),
    ("deepfilternet3", "DeepFilterNet3 (外部ONNX)"),
    ("rnnoise", "RNNoise 48kHz (同梱標準)"),
    ("off-hpf", "バイパス (85Hzハイパスのみ)"),
];

fn engine_str(kind: NoiseEngineKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn engine_from(s: &str) -> Option<NoiseEngineKind> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

/// スライダー 1 本（範囲は index.html の min/max/step と同じ）
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SliderId {
    VadThreshold,
    NcStrength,
    NcDpdfLimit,
    NcPresenceEq,
    NcRoomDebox,
    AecStrength,
}

struct LearnForm {
    from: Entity<InputState>,
    to: Entity<InputState>,
    open: bool,
}

pub struct Dashboard {
    store: Entity<AppStore>,
    device_select: Entity<OptSelect>,
    target_select: Entity<OptSelect>,
    nc_vad_select: Entity<OptSelect>,
    nc_stt_select: Entity<OptSelect>,
    sliders: HashMap<SliderId, Entity<SliderState>>,
    draft: Entity<TextareaState>,
    sim: Entity<InputState>,
    learn: HashMap<u64, LearnForm>,
    seen_main_rev: u64,
    seen_level_rev: u64,
    seen_config_rev: u64,
    seen_devices_rev: u64,
    seen_draft_rev: u64,
    seen_targets_key: String,
    /// 下書きを画面の外から書き戻している最中（UpdateDraft を送り返さない）
    syncing_draft: bool,
    _subs: Vec<Subscription>,
}

impl Dashboard {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();

        let device_select = new_opt_select(vec![Opt::new("", "デフォルトマイク")], window, cx);
        let target_select =
            new_opt_select(vec![Opt::new("", "現在の画面（宛先未指定）")], window, cx);
        let nc_vad_select = new_opt_select(
            NC_VAD_OPTIONS.iter().map(|(v, l)| Opt::new(*v, *l)).collect(),
            window,
            cx,
        );
        let nc_stt_select = new_opt_select(
            NC_STT_OPTIONS.iter().map(|(v, l)| Opt::new(*v, *l)).collect(),
            window,
            cx,
        );

        // select の変更（app.js の change ハンドラ）
        subs.push(cx.subscribe_in(
            &device_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = v.clone().unwrap_or_default();
                this.store.update(cx, |s, cx| {
                    s.edit_config_and_save(
                        |c| c.audio_device = if v.is_empty() { None } else { Some(v.clone()) },
                        cx,
                    )
                });
            },
        ));
        subs.push(cx.subscribe_in(
            &target_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let id = v.clone().filter(|s| !s.is_empty() && !s.starts_with('\u{0}'));
                this.store.update(cx, |s, _| {
                    s.send(ClientCommand::SelectDiscordTarget {
                        navigate: id.is_some(),
                        target_id: id,
                    })
                });
            },
        ));
        subs.push(cx.subscribe_in(
            &nc_vad_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(Some(v)) = ev else { return };
                if let Some(kind) = engine_from(v) {
                    this.store.update(cx, |s, cx| {
                        s.edit_config_and_save(|c| c.noise_cancel.vad_engine = kind, cx)
                    });
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &nc_stt_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(Some(v)) = ev else { return };
                if let Some(kind) = engine_from(v) {
                    this.store.update(cx, |s, cx| {
                        s.edit_config_and_save(|c| c.noise_cancel.stt_engine = kind, cx)
                    });
                }
            },
        ));

        // スライダー（index.html の min / max / step / value）
        let mut sliders = HashMap::new();
        for (id, min, max, step, value) in [
            (SliderId::VadThreshold, 0.002, 0.20, 0.001, 0.012),
            (SliderId::NcStrength, 0.0, 1.0, 0.05, 1.0),
            (SliderId::NcDpdfLimit, 0.0, 40.0, 1.0, 12.0),
            (SliderId::NcPresenceEq, 0.0, 1.0, 0.05, 0.55),
            (SliderId::NcRoomDebox, 0.0, 1.0, 0.05, 0.35),
            (SliderId::AecStrength, 0.2, 1.0, 0.05, 0.75),
        ] {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(value)
            });
            subs.push(cx.subscribe_in(&state, window, move |this, _, ev: &SliderEvent, _, cx| {
                match ev {
                    // 動かしている間は数値表示だけ（input イベント）
                    SliderEvent::Change(_) => cx.notify(),
                    // 離したら保存（change イベント）
                    SliderEvent::Release(v) => this.save_slider(id, v.end(), cx),
                }
            }));
            sliders.insert(id, state);
        }

        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("ここに認識テキストが溜まります（直接編集も可能）...")
        });
        subs.push(cx.subscribe_in(&draft, window, |this, state, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                if this.syncing_draft {
                    return;
                }
                let text = state.read(cx).value().to_string();
                this.store.update(cx, |s, _| {
                    s.draft = text.clone();
                    s.send(ClientCommand::UpdateDraft { draft: text });
                });
            }
        }));
        let sim = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("認識テスト入力（例: たろうにDM / 合言葉 雑談、こんにちは送信して）")
        });
        subs.push(cx.subscribe_in(&sim, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.simulate(window, cx);
            }
        }));

        // ストアの変化（設定の読み込み・マイク一覧・下書き）を部品へ書き戻す
        subs.push(cx.observe_in(&store, window, |this, store, window, cx| {
            let (main_rev, level_rev, active) = {
                let s = store.read(cx);
                (s.main_rev, s.level_rev, s.active_tab == Tab::Dashboard)
            };
            let main_dirty = main_rev != this.seen_main_rev;
            let level_dirty = level_rev != this.seen_level_rev;
            if main_dirty {
                this.seen_main_rev = main_rev;
                this.sync_from_store(window, cx);
            }
            if active && (main_dirty || level_dirty) {
                this.seen_level_rev = level_rev;
                cx.notify();
            }
        }));

        let mut this = Self {
            store,
            device_select,
            target_select,
            nc_vad_select,
            nc_stt_select,
            sliders,
            draft,
            sim,
            learn: HashMap::new(),
            seen_main_rev: 0,
            seen_level_rev: 0,
            seen_config_rev: 0,
            seen_devices_rev: 0,
            seen_draft_rev: 0,
            seen_targets_key: String::new(),
            syncing_draft: false,
            _subs: subs,
        };
        this.seen_main_rev = this.store.read(cx).main_rev;
        this.seen_level_rev = this.store.read(cx).level_rev;
        this.sync_from_store(window, cx);
        this
    }

    fn slider_value(&self, id: SliderId, cx: &gpui_kit::App) -> f32 {
        self.sliders[&id].read(cx).value().end()
    }

    fn set_slider(&self, id: SliderId, v: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.sliders[&id].update(cx, |s, cx| s.set_value(v, window, cx));
    }

    fn save_slider(&mut self, id: SliderId, v: f32, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.edit_config_and_save(
                |c| match id {
                    SliderId::VadThreshold => c.vad.threshold = v,
                    SliderId::NcStrength => c.noise_cancel.strength = v,
                    SliderId::NcDpdfLimit => c.noise_cancel.dpdfnet_attenuation_limit_db = v.abs(),
                    SliderId::NcPresenceEq => c.noise_cancel.presence_eq_strength = v,
                    SliderId::NcRoomDebox => c.noise_cancel.room_debox_strength = v,
                    SliderId::AecStrength => c.noise_cancel.aec_strength = v,
                },
                cx,
            )
        });
    }

    /// app.js の applyConfigToUi / AudioDevices / TranscriptUpdate のうち、部品の中身を書き換える部分
    fn sync_from_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (config_rev, devices_rev, draft_rev) = {
            let store = self.store.read(cx);
            (store.config_rev, store.devices_rev, store.draft_rev)
        };

        if config_rev != self.seen_config_rev {
            self.seen_config_rev = config_rev;
            if let Some(cfg) = self.store.read(cx).config.clone() {
                self.set_slider(SliderId::VadThreshold, cfg.vad.threshold, window, cx);
                let nc = &cfg.noise_cancel;
                self.set_slider(SliderId::NcStrength, nc.strength, window, cx);
                self.set_slider(SliderId::NcDpdfLimit, nc.dpdfnet_attenuation_limit_db.abs(), window, cx);
                self.set_slider(SliderId::NcPresenceEq, nc.presence_eq_strength, window, cx);
                self.set_slider(SliderId::NcRoomDebox, nc.room_debox_strength, window, cx);
                self.set_slider(SliderId::AecStrength, nc.aec_strength, window, cx);
                let vad_engine = engine_str(nc.vad_engine);
                let stt_engine = engine_str(nc.stt_engine);
                self.nc_vad_select
                    .update(cx, |s, cx| s.set_selected_value(&vad_engine, window, cx));
                self.nc_stt_select
                    .update(cx, |s, cx| s.set_selected_value(&stt_engine, window, cx));
            }
        }

        if devices_rev != self.seen_devices_rev {
            self.seen_devices_rev = devices_rev;
            let (devices, selected_device) = {
                let store = self.store.read(cx);
                (store.devices.clone(), store.selected_device.clone())
            };
            let mut items = vec![Opt::new("", "デフォルトマイク")];
            items.extend(devices.iter().map(|d| Opt::new(d.clone(), d.clone())));
            let list = opts_for(&self.device_select, items);
            self.device_select.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&selected_device, window, cx);
            });
        }

        let (targets, active_target) = {
            let store = self.store.read(cx);
            (store.targets(), store.active_target_id().unwrap_or_default())
        };

        // 宛先の select（app.js renderQuickTargets: フレンド / DM と サーバー / チャンネル の 2 グループ）
        let key = format!(
            "{}|{}",
            active_target,
            targets
                .iter()
                .map(|t| format!("{}:{}:{}:{:?}", t.id, t.name, t.server_name, t.passphrases.first()))
                .collect::<Vec<_>>()
                .join(",")
        );
        if key != self.seen_targets_key {
            self.seen_targets_key = key;
            let friends: Vec<_> = targets.iter().filter(|t| is_friend(t)).collect();
            let channels: Vec<_> = targets
                .iter()
                .filter(|t| t.kind == DiscordTargetKind::Channel)
                .collect();
            let mut items = vec![Opt::new("", "現在の画面（宛先未指定）")];
            if !friends.is_empty() {
                items.push(Opt::header("フレンド / DM"));
                for f in friends {
                    let prefix = if f.kind == DiscordTargetKind::Mention { "@" } else { "DM: " };
                    let pass = f
                        .passphrases
                        .first()
                        .map(|p| format!(" [合言葉: {p}]"))
                        .unwrap_or_default();
                    items.push(Opt::new(
                        f.id.clone(),
                        format!("{prefix}{}{pass}", target_display_name(f)),
                    ));
                }
            }
            if !channels.is_empty() {
                items.push(Opt::header("サーバー / チャンネル"));
                for c in channels {
                    let srv = if c.server_name.trim().is_empty() {
                        String::new()
                    } else {
                        format!("[{}] ", c.server_name.trim())
                    };
                    let pass = c
                        .passphrases
                        .first()
                        .map(|p| format!(" [合言葉: {p}]"))
                        .unwrap_or_default();
                    items.push(Opt::new(
                        c.id.clone(),
                        format!("{srv}#{}{pass}", target_display_name(c)),
                    ));
                }
            }
            let list = opts_for(&self.target_select, items);
            self.target_select.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&active_target, window, cx);
            });
        }

        if draft_rev != self.seen_draft_rev {
            self.seen_draft_rev = draft_rev;
            let draft = self.store.read(cx).draft.clone();
            let current = self.draft.read(cx).value().to_string();
            if current != draft {
                self.syncing_draft = true;
                self.draft.update(cx, |s, cx| s.set_value(draft, window, cx));
                self.syncing_draft = false;
            }
        }
    }

    fn simulate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.sim.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.store
            .update(cx, |s, _| s.send(ClientCommand::SimulateTranscript { text }));
        self.sim.update(cx, |s, cx| s.set_value("", window, cx));
    }

    // ---------------------------------------------------------------- banners

    fn render_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = self.store.read(cx);
        let mut out = Vec::new();

        if let Some(up) = store.update.clone() {
            let url = if up.url.is_empty() {
                "https://github.com/hhurt21/voxdrop/releases".to_string()
            } else {
                up.url.clone()
            };
            let s = self.store.clone();
            out.push(
                banner(BannerKind::Url)
                    .child(confirm_text(
                        format!("VoxDrop {} が利用可能です（現在: {}）", up.latest_tag, up.current_tag),
                        up.url.clone(),
                    ))
                    .child(
                        widgets::row()
                            .flex_none()
                            .child(widgets::button(
                                "updateOpenLink",
                                "リリースページを開く",
                                BtnKind::Primary,
                                true,
                                move |_, _, cx| cx.open_url(&url),
                            ))
                            .child(widgets::button(
                                "btnDismissUpdate",
                                "閉じる",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    s.update(cx, |s, cx| {
                                        s.update = None;
                                        s.notify_main(cx);
                                    })
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }

        if let Some(d) = store.url_detect.clone() {
            let (title, sub) = if d.is_dm {
                (
                    "Discord の DM リンクを検出しました".to_string(),
                    format!("DMチャンネルID: {}", d.channel_id),
                )
            } else {
                (
                    "Discord のチャンネルリンクを検出しました".to_string(),
                    format!("サーバーID: {} / チャンネルID: {}", d.guild_id, d.channel_id),
                )
            };
            let s1 = self.store.clone();
            let s2 = self.store.clone();
            let is_dm = d.is_dm;
            let fill = d.clone();
            out.push(
                banner(BannerKind::Url)
                    .child(confirm_text(title, sub))
                    .child(
                        widgets::row()
                            .flex_none()
                            .child(widgets::button(
                                "btnUrlApply",
                                "登録フォームへ反映",
                                BtnKind::Primary,
                                true,
                                move |_, _, cx| {
                                    // app.js btnUrlApply: タブを切り替え、フォームを空にして ID を入れる
                                    s1.update(cx, |s, cx| {
                                        s.url_detect = None;
                                        s.url_fill = Some(fill.clone());
                                        s.url_fill_rev += 1;
                                        s.switch_tab(if is_dm { Tab::Friends } else { Tab::Channels }, cx);
                                        s.show_toast(
                                            if is_dm {
                                                "DMチャンネルIDを自動入力しました！フレンド名を入れて登録してください。"
                                            } else {
                                                "サーバーID・チャンネルIDを自動入力しました！チャンネル名を入れて登録してください。"
                                            },
                                            ToastLevel::Ok,
                                            cx,
                                        );
                                    })
                                },
                            ))
                            .child(widgets::button(
                                "btnUrlDismiss",
                                "閉じる",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    s2.update(cx, |s, cx| {
                                        s.url_detect = None;
                                        s.notify_main(cx);
                                    })
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }

        if let Some(c) = store.confirm.clone() {
            let s1 = self.store.clone();
            let s2 = self.store.clone();
            let s3 = self.store.clone();
            out.push(
                banner(BannerKind::Confirm)
                    .child(confirm_text(c.title.clone(), c.subtitle.clone()))
                    .child(
                        widgets::row()
                            .flex_none()
                            .child(widgets::button(
                                "btnConfirmYes",
                                "はい（この人）",
                                BtnKind::Success,
                                true,
                                move |_, _, cx| {
                                    s1.read(cx).send(ClientCommand::ConfirmTargetReply {
                                        reply: "yes".into(),
                                    })
                                },
                            ))
                            .when(c.has_next, |r| {
                                r.child(widgets::button(
                                    "btnConfirmNext",
                                    "違う（次の人）",
                                    BtnKind::Primary,
                                    true,
                                    move |_, _, cx| {
                                        s2.read(cx).send(ClientCommand::ConfirmTargetReply {
                                            reply: "next".into(),
                                        })
                                    },
                                ))
                            })
                            .child(widgets::button(
                                "btnConfirmCancel",
                                "いいえ（キャンセル）",
                                BtnKind::Danger,
                                true,
                                move |_, _, cx| {
                                    s3.read(cx).send(ClientCommand::ConfirmTargetReply {
                                        reply: "cancel".into(),
                                    })
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }

        if let Some(cd) = store.countdown.clone() {
            let sec = cd.remaining_ms as f64 / 1000.0;
            let pct = (cd.remaining_ms as f32 / cd.total_ms.max(1) as f32 * 100.).clamp(0., 100.);
            let s = self.store.clone();
            out.push(
                banner(BannerKind::Countdown)
                    .mb(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(widgets::strong(format!(
                                "送信まで {sec:.1}秒（「待って」/「取り消し」/ Esc で中止）: {}",
                                cd.preview_text
                            )))
                            .child(
                                // .countdown-track / .countdown-fill
                                div()
                                    .w_full()
                                    .h(px(6.))
                                    .bg(t::bg_darkest())
                                    .rounded_full()
                                    .overflow_hidden()
                                    .mt(px(6.))
                                    .child(div().h_full().w(relative(pct / 100.)).bg(t::amber())),
                            ),
                    )
                    .child(widgets::button(
                        "btnCancelCountdown",
                        "送信中止 (Esc)",
                        BtnKind::Danger,
                        true,
                        move |_, _, cx| s.read(cx).send(ClientCommand::CancelSendCountdown),
                    ))
                    .into_any_element(),
            );
        }
        out
    }

    // ---------------------------------------------------------------- card 1

    fn render_mode_card(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let cfg = store.config.as_ref();
        let mode = cfg.map(|c| c.input_mode).unwrap_or_default();
        let activation = cfg.map(|c| c.activation_mode).unwrap_or_default();
        let targets = store.targets();
        let active = store.active_target_id().unwrap_or_default();

        let s_mode = self.store.clone();
        let s_act = self.store.clone();
        let mode_seg = widgets::segmented(
            "modeSegmented",
            [
                ("ドラフトバッファ（推奨）", mode == InputMode::Draft),
                ("ダイレクト入力", mode == InputMode::Direct),
            ],
            move |i, _, cx| {
                let m = if i == 0 { InputMode::Draft } else { InputMode::Direct };
                s_mode.update(cx, |s, cx| {
                    if let Some(c) = s.config.as_mut() {
                        c.input_mode = m;
                    }
                    s.send(ClientCommand::SetInputMode { mode: m });
                    s.notify_main(cx);
                });
            },
        );
        let mode_hint = if mode == InputMode::Draft {
            "認識テキストを下書きに溜め、「送信して」の発話で一括ペースト＆送信します。"
        } else {
            "発話が確定するたびに、カーソル位置へ即座にペーストします。"
        };
        let act_seg = widgets::segmented(
            "activationSegmented",
            [
                ("VAD 常時待機", activation == ActivationMode::Vad),
                ("Push-to-Talk (押下中のみ)", activation == ActivationMode::PushToTalk),
            ],
            move |i, _, cx| {
                let a = if i == 0 { ActivationMode::Vad } else { ActivationMode::PushToTalk };
                s_act.update(cx, |s, cx| s.edit_config_and_save(|c| c.activation_mode = a, cx));
            },
        );

        // 宛先チップ（app.js makeChip）
        let mut chips = div().flex().flex_row().flex_wrap().gap(px(6.)).mt(px(10.));
        let mut chip_list: Vec<(String, String, bool)> = vec![(String::new(), "現在の画面".into(), false)];
        for f in targets.iter().filter(|t| is_friend(t)) {
            let prefix = if f.kind == DiscordTargetKind::Mention { "@" } else { "DM:" };
            chip_list.push((f.id.clone(), format!("{prefix}{}", target_display_name(f)), true));
        }
        for c in targets.iter().filter(|t| t.kind == DiscordTargetKind::Channel) {
            chip_list.push((c.id.clone(), format!("#{}", target_display_name(c)), false));
        }
        for (i, (id, label, dm)) in chip_list.into_iter().enumerate() {
            let is_active = id == active;
            let s = self.store.clone();
            let (bg, border, fg) = if is_active {
                if dm {
                    (t::chip_dm_active_bg(), t::green(), t::white())
                } else {
                    (t::chip_active_bg(), t::accent(), t::white())
                }
            } else {
                (t::bg_darkest(), t::border(), t::text_muted())
            };
            chips = chips.child(
                div()
                    .id(("quick-chip", i))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_color(fg)
                    .rounded_full()
                    .py(px(4.))
                    .px(px(10.))
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .when(is_active, |c| c.font_weight(FontWeight::SEMIBOLD))
                    .when(!is_active, |c| {
                        c.hover(|st| st.border_color(t::accent()).text_color(t::text()))
                    })
                    .child(label)
                    .tab_index(0)
                    .focus_visible(|s| s.shadow(widgets::focus_ring()))
                    .on_click(move |_, _, cx| {
                        let target_id = if id.is_empty() { None } else { Some(id.clone()) };
                        s.read(cx).send(ClientCommand::SelectDiscordTarget {
                            navigate: target_id.is_some(),
                            target_id,
                        });
                    }),
            );
        }

        let s_f = self.store.clone();
        let s_c = self.store.clone();
        let s_open = self.store.clone();
        let target_select = self.target_select.clone();
        widgets::card()
            .child(widgets::card_title("入力モード & 送信先（喋る相手）"))
            .child(mode_seg)
            .child(widgets::hint(mode_hint))
            .child(act_seg.mt(px(8.)))
            .child(widgets::hint(
                "Push-to-Talk を選ぶとホットキーまたはマウスサイドボタン (Mouse4/Mouse5) を押している間だけ録音します。",
            ))
            .child(
                // .quick-dest-section
                div()
                    .mt(px(12.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(t::border())
                    .child(
                        widgets::row()
                            .justify_between()
                            .child(widgets::small_label().child("送信先を選択（フレンド / チャンネル）"))
                            .child(
                                widgets::row()
                                    .gap(px(5.))
                                    .child(widgets::link_button("jump-friends", "+ フレンド管理", move |_, _, cx| {
                                        s_f.update(cx, |s, cx| s.switch_tab(Tab::Friends, cx))
                                    }))
                                    .child(div().text_color(t::sep()).text_size(px(11.)).child("|"))
                                    .child(widgets::link_button("jump-channels", "+ チャンネル管理", move |_, _, cx| {
                                        s_c.update(cx, |s, cx| s.switch_tab(Tab::Channels, cx))
                                    })),
                            ),
                    )
                    .child(
                        widgets::row()
                            .mt(px(6.))
                            .child(div().flex_1().min_w_0().child(input_select(&self.target_select)))
                            .child(widgets::button(
                                "btnQuickNavTarget",
                                "開く",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    let id = target_select
                                        .read(cx)
                                        .selected_value()
                                        .cloned()
                                        .filter(|v| !v.is_empty() && !v.starts_with('\u{0}'));
                                    s_open.update(cx, |s, cx| match id {
                                        Some(target_id) => {
                                            s.send(ClientCommand::NavigateDiscordTarget { target_id })
                                        }
                                        None => s.show_toast("宛先が選択されていません", ToastLevel::Info, cx),
                                    });
                                },
                            )),
                    )
                    .child(chips),
            )
    }

    // ---------------------------------------------------------------- card 2

    fn render_mic_card(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let cfg = store.config.clone();
        let level = store.level;
        let auto_adjust = cfg.as_ref().map(|c| c.vad.auto_adjust).unwrap_or(true);
        let preset_label_active = cfg.as_ref().map(|c| c.stt.preset);
        let _ = preset_label_active;
        let nc = cfg.as_ref().map(|c| c.noise_cancel.clone());

        let slider_th = self.slider_value(SliderId::VadThreshold, cx);
        let auto = auto_adjust && level.effective_threshold > 0.0;
        let (th_text, marker_th, floor_hint) = if auto {
            (
                format!("{:.3} (自動)", level.effective_threshold),
                level.effective_threshold,
                format!("(ノイズ床: {:.3})", level.noise_floor),
            )
        } else {
            (format!("{slider_th:.3}"), slider_th, String::new())
        };

        let speaking = level.speaking;
        let badge = div()
            .text_size(px(11.))
            .py(px(2.))
            .px(px(8.))
            .rounded(px(4.))
            .map(|b| {
                if speaking {
                    b.bg(t::green()).text_color(t::white())
                } else {
                    b.bg(t::bg_darkest()).text_color(t::text_muted())
                }
            })
            .child(if speaking { "発話検知" } else { "無音" });

        let s_refresh = self.store.clone();
        let s_cal = self.store.clone();
        let mut presets = widgets::row()
            .gap(px(5.))
            .mt(px(6.))
            .flex_wrap()
            .child(widgets::small_label().child("会話プリセット:"));
        for (i, p) in VAD_PRESETS.iter().enumerate() {
            let s = self.store.clone();
            let key = p.key;
            presets = presets.child(widgets::button(
                ("vad-preset", i),
                p.label,
                BtnKind::Secondary,
                true,
                cx.listener(move |this, _, window, cx| this.apply_preset(key, window, cx)),
            ));
            let _ = s;
        }

        let nc_enabled = nc.as_ref().map(|n| n.enabled).unwrap_or(true);
        let (live_text, live_kind) = match level.rnnoise_active {
            None => ("待機", PillKind::Plain),
            Some(true) => ("RNNoise 稼働中", PillKind::Ok),
            Some(false) => ("RNNoise OFF", PillKind::Plain),
        };
        let strength = self.slider_value(SliderId::NcStrength, cx);
        let dpdf = self.slider_value(SliderId::NcDpdfLimit, cx);
        let eq = self.slider_value(SliderId::NcPresenceEq, cx);
        let debox = self.slider_value(SliderId::NcRoomDebox, cx);
        let aec = self.slider_value(SliderId::AecStrength, cx);

        let check = |id: &'static str,
                     label: &'static str,
                     checked: bool,
                     small: bool,
                     edit: fn(&mut crate::config::AppConfig, bool),
                     store: Entity<AppStore>| {
            widgets::checkbox_row(id, label, checked, small, move |v: &bool, _, cx| {
                let v = *v;
                store.update(cx, |s, cx| s.edit_config_and_save(|c| edit(c, v), cx));
            })
        };
        let n = nc.clone().unwrap_or_default();

        widgets::card()
            .child(widgets::card_title("マイク入力 & VAD"))
            .child(
                widgets::row()
                    .child(div().flex_1().min_w_0().child(input_select(&self.device_select)))
                    .child(widgets::button(
                        "btnRefreshDevices",
                        "更新",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| s_refresh.read(cx).send(ClientCommand::ListAudioDevices),
                    )),
            )
            .child(widgets::meter(
                level.pct as f32,
                false,
                false,
                Some(marker_th / 0.2 * 100.),
            ))
            .child(
                widgets::row()
                    .justify_between()
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(4.))
                            .child("VAD しきい値:")
                            .child(widgets::strong(th_text))
                            .child(widgets::hint_inline(floor_hint)),
                    )
                    .child(badge),
            )
            .child(range(&self.sliders[&SliderId::VadThreshold]))
            .child(
                widgets::row()
                    .justify_between()
                    .mt(px(6.))
                    .mb(px(4.))
                    .child(check(
                        "chkVadAutoAdjust",
                        "自動調整（声とノイズを自動判別）",
                        auto_adjust,
                        true,
                        |c, v| c.vad.auto_adjust = v,
                        self.store.clone(),
                    ))
                    .child(widgets::button(
                        "btnCalibrateVad",
                        "ノイズ2秒測定",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| s_cal.read(cx).send(ClientCommand::CalibrateVad),
                    )),
            )
            .child(presets)
            .child(
                // .nc-box
                div()
                    .mt(px(10.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(t::border())
                    .child(
                        widgets::row()
                            .justify_between()
                            .child(check(
                                "chkNcEnabled",
                                "高性能ノイズ抑制 (2系統独立エンジン)",
                                nc_enabled,
                                false,
                                |c, v| c.noise_cancel.enabled = v,
                                self.store.clone(),
                            ))
                            .child(pill(live_text, live_kind)),
                    )
                    .child(
                        form_grid()
                            .mt(px(8.))
                            .child(form_label("VAD判定側ノイズ抑制 (低遅延)").child(input_select(&self.nc_vad_select)))
                            .child(
                                form_label("STT推論側ノイズ抑制 (高音質・語頭保護)")
                                    .child(input_select(&self.nc_stt_select)),
                            ),
                    )
                    .child(
                        widgets::row()
                            .justify_between()
                            .mt(px(6.))
                            .child(label_value("AI発話確率: ", format!("{}%", level.prob_pct), ""))
                            .child(label_value("抑制強度: ", format!("{}%", (strength * 100.).round()), "")),
                    )
                    .child(widgets::meter(level.prob_pct as f32, true, true, None))
                    .child(range(&self.sliders[&SliderId::NcStrength]))
                    .child(
                        form_grid()
                            .mt(px(6.))
                            .child(
                                form_label_value("DPDFNet残響ガード (dB): ", format!("{}", dpdf.round()), " dB")
                                    .child(range(&self.sliders[&SliderId::NcDpdfLimit])),
                            )
                            .child(
                                form_label_value("子音Presence EQ (3.6kHz): ", format!("{}%", (eq * 100.).round()), "")
                                    .child(range(&self.sliders[&SliderId::NcPresenceEq])),
                            )
                            .child(
                                form_label_value("箱鳴り低減 (340Hz Debox): ", format!("{}%", (debox * 100.).round()), "")
                                    .child(range(&self.sliders[&SliderId::NcRoomDebox])),
                            )
                            .child(
                                form_label_value("AEC エコー消去強度: ", format!("{}%", (aec * 100.).round()), "")
                                    .child(range(&self.sliders[&SliderId::AecStrength])),
                            ),
                    )
                    .child(
                        widgets::row()
                            .flex_wrap()
                            .mt(px(6.))
                            .child(check(
                                "chkNcRadioClarity",
                                "小音量・無線補正（スマートAGC音声強調）",
                                n.radio_clarity_mode,
                                true,
                                |c, v| c.noise_cancel.radio_clarity_mode = v,
                                self.store.clone(),
                            ))
                            .child(check(
                                "chkNcHighpass",
                                "85Hzハイパス",
                                n.highpass_enabled,
                                true,
                                |c, v| c.noise_cancel.highpass_enabled = v,
                                self.store.clone(),
                            ))
                            .child(check(
                                "chkNcGate",
                                "AIノイズゲート（通常OFF推奨）",
                                n.noise_gate_enabled,
                                true,
                                |c, v| c.noise_cancel.noise_gate_enabled = v,
                                self.store.clone(),
                            ))
                            .child(check(
                                "chkNcDereverb",
                                "部屋残響抑制 (Dereverb)",
                                n.dereverb_enabled,
                                true,
                                |c, v| c.noise_cancel.dereverb_enabled = v,
                                self.store.clone(),
                            ))
                            .child(check(
                                "chkAecEnabled",
                                "通話エコーキャンセル (WASAPI Loopback AEC)",
                                n.aec_enabled,
                                true,
                                |c, v| c.noise_cancel.aec_enabled = v,
                                self.store.clone(),
                            )),
                    ),
            )
    }

    /// app.js の会話プリセット（しきい値・無音・最短発話・プリロールを書き換えて保存）
    fn apply_preset(&mut self, key: ConversationPreset, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = VAD_PRESETS.iter().find(|p| p.key == key) else { return };
        if self.store.read(cx).config.is_none() {
            return;
        }
        self.set_slider(SliderId::VadThreshold, p.threshold, window, cx);
        let label = p.label;
        let (th, silence, min_speech, pre_roll) = (p.threshold, p.silence_ms, p.min_speech_ms, p.pre_roll_ms);
        self.store.update(cx, |s, cx| {
            s.edit_config_and_save(
                |c| {
                    c.vad.pre_roll_ms = pre_roll;
                    c.stt.preset = key;
                    c.vad.threshold = th;
                    c.vad.silence_ms = silence;
                    c.vad.min_speech_ms = min_speech;
                    c.vad.auto_adjust = true;
                },
                cx,
            );
            s.show_toast(format!("会話プリセット「{label}」を適用しました"), ToastLevel::Ok, cx);
        });
    }

    // ---------------------------------------------------------------- card 3

    fn render_draft_card(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let auto_newline = store
            .config
            .as_ref()
            .map(|c| c.filter.auto_newline)
            .unwrap_or(true);
        let llm_enabled = store
            .config
            .as_ref()
            .map(|c| c.stt.accuracy.llm.enabled)
            .unwrap_or(false);
        let preview = store.streaming_preview.clone();
        let s_llm = self.store.clone();
        let s_nl = self.store.clone();
        let s_clear = self.store.clone();
        let s_send = self.store.clone();
        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title("ドラフト（下書き）バッファ"))
                    .child(
                        widgets::row()
                            .child(widgets::titled(
                                widgets::checkbox_row(
                                    "chkQuickLlmEnabled",
                                    "ローカルLLM補正",
                                    llm_enabled,
                                    true,
                                    move |v: &bool, _, cx| {
                                        let v = *v;
                                        s_llm.update(cx, |s, cx| {
                                            s.edit_config_and_save(|c| c.stt.accuracy.llm.enabled = v, cx);
                                        });
                                    },
                                ),
                                "認識後にローカルLLMで誤字・空耳を文脈補正します（OFFにすると文字出力が最速になります）",
                            ))
                            .child(widgets::titled(
                                widgets::checkbox_row(
                                    "chkQuickAutoNewline",
                                    "自動改行",
                                    auto_newline,
                                    true,
                                    move |v: &bool, _, cx| {
                                        let v = *v;
                                        s_nl.update(cx, |s, cx| s.edit_config_and_save(|c| c.filter.auto_newline = v, cx));
                                    },
                                ),
                                "文の区切りや話題の切り替わりで自動的に改行します",
                            ))
                            .child(widgets::button(
                                "btnClearDraft",
                                "クリア",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| s_clear.read(cx).send(ClientCommand::ClearDraft),
                            ))
                            .child(widgets::button(
                                "btnForceSend",
                                "今すぐ送信",
                                BtnKind::Success,
                                true,
                                move |_, _, cx| s_send.read(cx).send(ClientCommand::ForceSendDraft),
                            )),
                    ),
            )
            .when_some(preview, |c, p| {
                // .streaming-preview-line.show
                c.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t::preview_text())
                        .bg(t::preview_bg())
                        .border_l(px(3.))
                        .border_color(t::accent())
                        .py(px(4.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .mb(px(6.))
                        .child(format!("⏳ 認識中プレビュー: {p}")),
                )
            })
            .child(
                widgets::resizable_textarea("draftBox", &self.draft),
            )
            .child(
                widgets::row()
                    .mt(px(10.))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.sim).text_size(px(13.))))
                    .child(widgets::button(
                        "btnSimulate",
                        "認識シミュレート",
                        BtnKind::Secondary,
                        true,
                        cx.listener(|this, _, window, cx| this.simulate(window, cx)),
                    )),
            )
    }

    // ---------------------------------------------------------------- card 4

    fn render_history_card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let history = store.history.clone();
        let masked = store.status.panic_mode;
        let s_clear = self.store.clone();

        let mut list = div()
            .id("historyList")
            .flex()
            .flex_col()
            .gap(px(6.))
            .max_h(px(220.))
            .overflow_y_scroll()
            .mt(px(8.));
        if history.is_empty() {
            list = list.child(widgets::empty_state("まだ認識履歴はありません"));
        }
        self.learn.retain(|id, _| history.iter().any(|h| h.id == *id));
        for item in history {
            let id = item.id;
            // 配信セーフ中は中身を伏せる（WebView 版は blur(5px)。GPUI には要素のぼかしが無いので伏せ字）
            let shown: SharedString = if masked {
                "●".repeat(item.text.chars().count().min(40)).into()
            } else {
                item.text.clone().into()
            };
            let copy_text = item.text.clone();
            let form = self.learn.get(&id).filter(|f| f.open).map(|f| (f.from.clone(), f.to.clone()));
            list = list.child(
                div()
                    .id(("history-item", id))
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(6.))
                    .py(px(7.))
                    .px(px(10.))
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .hover(|s| s.border_color(t::accent()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.store.update(cx, |s, cx| {
                            s.show_toast("クリップボードにコピーしました", ToastLevel::Ok, cx)
                        });
                    }))
                    .child(
                        widgets::row()
                            .justify_between()
                            .gap(px(10.))
                            .child(div().flex_1().min_w_0().child(shown))
                            .child(
                                widgets::row()
                                    .flex_none()
                                    .child(widgets::button(
                                        ("btnLearn", id),
                                        "修正＆辞書登録",
                                        BtnKind::Secondary,
                                        true,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.toggle_learn(id, window, cx);
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t::text_muted())
                                            .flex_none()
                                            .child(item.time.clone()),
                                    ),
                            ),
                    )
                    .when_some(form, |d, (from, to)| {
                        d.child(
                            // .quick-learn-row
                            div()
                                .id(("learn-row", id))
                                .mt(px(6.))
                                .pt(px(6.))
                                .border_t_1()
                                .border_dashed()
                                .border_color(t::border())
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(6.))
                                .items_center()
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(div().w(px(160.)).child(Input::new(&from).text_size(px(13.))))
                                .child(widgets::small_label().child("→"))
                                .child(div().w(px(160.)).child(Input::new(&to).text_size(px(13.))))
                                .child(widgets::button(
                                    ("btnLearnSave", id),
                                    "辞書に登録",
                                    BtnKind::Success,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.submit_learn(id, cx);
                                    }),
                                )),
                        )
                    }),
            );
        }
        let _ = window;

        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(
                        widgets::card_title("")
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(4.))
                            .child("認識履歴ログ")
                            .child(widgets::hint_inline("（クリックでコピー）")),
                    )
                    .child(widgets::button(
                        "btnClearHistory",
                        "履歴クリア",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            s_clear.update(cx, |s, cx| {
                                s.history.clear();
                                s.notify_main(cx);
                            })
                        },
                    )),
            )
            .child(list)
    }

    fn toggle_learn(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .store
            .read(cx)
            .history
            .iter()
            .find(|h| h.id == id)
            .map(|h| h.text.clone())
            .unwrap_or_default();
        let form = self.learn.entry(id).or_insert_with(|| LearnForm {
            from: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("誤認識ワード")
                    .default_value(text)
            }),
            to: cx.new(|cx| InputState::new(window, cx).placeholder("正しい表記")),
            open: false,
        });
        form.open = !form.open;
        if form.open {
            let to = form.to.clone();
            to.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn submit_learn(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(form) = self.learn.get_mut(&id) else { return };
        let from = form.from.read(cx).value().trim().to_string();
        let to = form.to.read(cx).value().trim().to_string();
        if from.is_empty() || to.is_empty() {
            self.store.update(cx, |s, cx| {
                s.show_toast("誤認識ワードと正しい表記の両方を入力してください", ToastLevel::Error, cx)
            });
            return;
        }
        form.open = false;
        self.store
            .update(cx, |s, _| s.send(ClientCommand::QuickLearnCorrection { from, to }));
        cx.notify();
    }
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // .grid-2: 2 列（ウィンドウ幅 760px 以下は 1 列。CSS の @media と同じ）
        let wide = window.viewport_size().width > px(760.);
        let banners = self.render_banners(cx);
        let mode_card = self.render_mode_card(cx);
        let mic_card = self.render_mic_card(cx);
        let draft_card = self.render_draft_card(cx);
        let history_card = self.render_history_card(window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(banners)
            .child(
                div()
                    .grid()
                    .grid_cols(if wide { 2 } else { 1 })
                    .gap(px(14.))
                    .items_start()
                    .child(mode_card)
                    .child(mic_card),
            )
            .child(draft_card)
            .child(history_card)
    }
}

// -------------------------------------------------------------------- helpers

enum BannerKind {
    /// .url-banner（緑）
    Url,
    /// .confirm-banner（青）
    Confirm,
    /// .countdown-banner（黄）
    Countdown,
}

fn banner(kind: BannerKind) -> Div {
    let (bg, border) = match kind {
        BannerKind::Url => (t::url_bg(), t::green()),
        BannerKind::Confirm => (t::confirm_bg(), t::accent()),
        BannerKind::Countdown => (t::countdown_bg(), t::amber()),
    };
    div()
        .bg(bg)
        .border_1()
        .border_color(border)
        .rounded(px(8.))
        .py(px(10.))
        .px(px(14.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
}

/// .confirm-text（strong + 11.5px の muted 行）
fn confirm_text(title: impl Into<SharedString>, sub: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .min_w_0()
        .child(widgets::strong(title))
        .child(div().text_size(px(11.5)).text_color(t::text_muted()).child(sub.into()))
}

/// .form-grid（2 列 / gap 10px 14px）
fn form_grid() -> Div {
    div().grid().grid_cols(2).gap_y(px(10.)).gap_x(px(14.))
}

/// .form-grid label（縦並び / gap 5px / 12px / muted）
pub(super) fn form_label(text: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .text_size(px(12.))
        .text_color(t::text_muted())
        .child(text)
}

/// `<label class="small-label">文言: <strong>値</strong> 単位` を縦並びのラベルとして
fn form_label_value(text: &'static str, value: String, unit: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .text_size(px(12.))
        .text_color(t::text_muted())
        .child(label_value(text, value, unit))
}

/// 文言 + `<strong>値</strong>` + 単位（1 行）
pub(super) fn label_value(text: &'static str, value: String, unit: &'static str) -> Div {
    widgets::small_label()
        .flex()
        .flex_row()
        .items_baseline()
        .child(text)
        .child(widgets::strong(value))
        .when(!unit.is_empty(), |d| d.child(unit))
}

/// `<select class="input">`
pub(super) fn input_select(state: &Entity<OptSelect>) -> Select<SearchableVec<Opt>> {
    Select::new(state).text_size(px(13.))
}

/// `<input type="range">`（width 100%）
pub(super) fn range(state: &Entity<SliderState>) -> Slider {
    Slider::new(state).w_full()
}
