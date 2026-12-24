//! 「詳細設定」タブ（ui/index.html の #tab-settings）。
//! グローバルホットキー / 起動・ミニHUD & 効果音 / ローカルSTT & VAD / Local HTTP ASR /
//! 6層 極限認識パイプライン / ローカルLLM（専用タブへの案内）/ おまかせ推奨セットアップ & 統合モデル管理 /
//! マイク冗長フォールバック & 夜間 / VRAM・省電力 & バックアップ。
//! 保存のタイミングは app.js と同じ（change に saveNow が付いている部品だけすぐ保存し、
//! ほかは次の保存でまとめて送る）。モデル一覧の描き方は app.js の renderCatalogInventory と同じ。

use super::commands::{field, form_grid};
use super::dashboard::{input_select, new_opt_select, opts_for, Opt, OptSelect};
use super::dm_tts::parse_int_js;
use super::fields::{join_csv, plain_input, split_csv, text_of, ConfigField};
use super::guard::parse_float_js;
use super::store::{AppStore, CalibrationView, DialogAction, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, input, pill, BtnKind, NumSpec, PillKind};
use super::win32;
use crate::config::AppConfig;
use crate::ipc::ClientCommand;
use crate::stt::catalog::{ModelCatalogItemDto, ModelCategory, RecommendedBundleDto};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, SelectEvent};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, AnyElement, Context, Div, ElementId, Entity, FontWeight, Subscription,
    Window,
};
use std::collections::{HashMap, HashSet};

const STT_ENGINES: &[(&str, &str)] = &[
    ("auto", "自動検出 (Haas-ja-v1.5 優先 / Whisper / sherpa)"),
    ("whisper-cpp", "whisper.cpp (Vulkan GPU / CPU 常駐)"),
    ("haas-gguf", "Haas-ja-v1.5 (GGUF・日本語特化 CPU常駐)"),
    ("sherpa-qwen3", "sherpa-onnx Qwen3-ASR (DirectML GPU / CPU)"),
    ("sherpa-onnx", "sherpa-onnx (SenseVoice / Zipformer)"),
    ("local-http", "Local HTTP ASR (llama-server / OpenAI 互換)"),
    ("whisper-cli", "whisper-cli (ローカルバイナリ)"),
    ("mock", "モック（テスト用）"),
];

const SECONDARY_ENGINES: &[(&str, &str)] = &[
    ("sherpa-qwen3", "sherpa-onnx Qwen3-ASR (DirectML/CPU)"),
    ("whisper-cpp", "whisper.cpp (Vulkan/CPU)"),
    ("haas-gguf", "Haas-ja-v1.5 (GGUF/CPU)"),
    ("sherpa-onnx", "sherpa-onnx (SenseVoice/Zipformer)"),
    ("local-http", "Local HTTP ASR"),
];

const HAAS_MODES: &[(&str, &str)] = &[
    ("intended", "意図ベース（フィラー除去・句読点付き）"),
    ("verbatim", "逐語ベース（言ったまま）"),
];

const AUTO_WHISPER: &str = "自動（最高精度モデルを優先）";
const DEFAULT_MANIFEST: &str =
    "https://raw.githubusercontent.com/hhurt21/voxdrop/main/models_catalog.json";

/// カテゴリの絞り込みボタン（#catalogCategoryTabs）
const CAT_TABS: &[(&str, &str)] = &[
    ("all", "すべて"),
    ("stt", "音声認識 (STT)"),
    ("noise_suppression", "ノイズ抑制"),
    ("llm_correction", "滑舌補正 (LLM)"),
    ("speaker_recognition", "話者照合 (声紋)"),
];

/// 一覧の見出し（renderCatalogInventory の categories）
const CATEGORIES: &[(ModelCategory, &str, &str)] = &[
    (ModelCategory::Stt, "stt", "音声認識 (STT) モデル"),
    (
        ModelCategory::NoiseSuppression,
        "noise_suppression",
        "AIノイズ抑制モデル",
    ),
    (
        ModelCategory::LlmCorrection,
        "llm_correction",
        "文脈誤字補正 (ローカルLLM)",
    ),
    (
        ModelCategory::SpeakerRecognition,
        "speaker_recognition",
        "話者照合 (声紋認証 ONNX)",
    ),
    (ModelCategory::Vad, "vad", "発話区間検出 (VAD)"),
];

/// safeInt（parseInt が読めなければ既定値）
fn safe_int(v: &str, d: i64) -> i64 {
    parse_int_js(v).unwrap_or(d)
}

/// safeFloat（parseFloat が読めなければ既定値）
fn safe_float(v: &str, d: f32) -> f32 {
    parse_float_js(v).unwrap_or(d)
}

/// `parseInt(v, 10) || d`（0 も既定値になる）
fn int_or(v: &str, d: i64) -> i64 {
    match parse_int_js(v) {
        Some(n) if n != 0 => n,
        _ => d,
    }
}

/// `parseFloat(v) || d`
fn float_or(v: &str, d: f32) -> f32 {
    match parse_float_js(v) {
        Some(n) if n != 0.0 => n,
        _ => d,
    }
}

fn or_default(v: &str, d: &str) -> String {
    let v = v.trim();
    if v.is_empty() {
        d.to_string()
    } else {
        v.to_string()
    }
}

fn selected(state: &Entity<OptSelect>, cx: &gpui_kit::App) -> String {
    state.read(cx).selected_value().cloned().unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SliderId {
    SoundVolume,
    SpeakerThreshold,
    WsolaRate,
}

/// 「URLを確認・修正」の入力（カタログを描き直すとモデルの値に戻る）
struct RepairForm {
    url: Entity<InputState>,
    skip: bool,
    base_url: String,
    base_skip: bool,
}

pub struct SettingsTab {
    store: Entity<AppStore>,
    hk: Vec<ConfigField>,
    stt_engine: Entity<OptSelect>,
    stt_model: Entity<OptSelect>,
    haas_mode: Entity<OptSelect>,
    secondary: Entity<OptSelect>,
    model_dir: ConfigField,
    cli_path: ConfigField,
    language: ConfigField,
    vad_silence: ConfigField,
    vad_min: ConfigField,
    nc_prob: ConfigField,
    http_asr: Vec<ConfigField>,
    beam: ConfigField,
    head_pad: ConfigField,
    tail_pad: ConfigField,
    overlap_th: ConfigField,
    overlap_sec: ConfigField,
    stream_ms: ConfigField,
    fallbacks: ConfigField,
    night_start: ConfigField,
    night_end: ConfigField,
    night_scale: ConfigField,
    vram_pct: ConfigField,
    eco_threads: ConfigField,
    manifest: ConfigField,
    manifest_saved: String,
    custom_url: Entity<InputState>,
    custom_name: Entity<InputState>,
    sliders: HashMap<SliderId, Entity<SliderState>>,
    active_cat: &'static str,
    repair: HashMap<String, RepairForm>,
    expanded: HashSet<String>,
    seen_main_rev: u64,
    seen_config_rev: u64,
    seen_fields_rev: u64,
    seen_models_rev: u64,
    seen_catalog_rev: u64,
    _subs: Vec<Subscription>,
}

impl SettingsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        macro_rules! cf {
            ($ph:expr, $get:expr, $set:expr) => {
                ConfigField::new(&store, $ph, false, $get, $set, &mut subs, window, cx)
            };
            ($ph:expr, masked, $get:expr, $set:expr) => {
                ConfigField::new(&store, $ph, true, $get, $set, &mut subs, window, cx)
            };
        }

        // グローバルホットキー（change は付いていない）
        let hk = vec![
            cf!(
                "F8 / Ctrl+Shift+M",
                |c: &AppConfig| c.hotkeys.toggle_listening.clone(),
                |c: &mut AppConfig, v: &str| c.hotkeys.toggle_listening = v.trim().to_string()
            ),
            cf!(
                "例: F9 / Mouse4 / Mouse5（空欄で無効）",
                |c: &AppConfig| c.hotkeys.push_to_talk.clone(),
                |c: &mut AppConfig, v: &str| c.hotkeys.push_to_talk = v.trim().to_string()
            ),
            cf!(
                "Ctrl+Shift+X",
                |c: &AppConfig| c.hotkeys.clear_draft.clone(),
                |c: &mut AppConfig, v: &str| c.hotkeys.clear_draft = v.trim().to_string()
            ),
            cf!(
                "Ctrl+Shift+O",
                |c: &AppConfig| c.hotkeys.toggle_overlay.clone(),
                |c: &mut AppConfig, v: &str| c.hotkeys.toggle_overlay = v.trim().to_string()
            ),
            cf!(
                "例: Ctrl+Shift+P（空欄で無効）",
                |c: &AppConfig| c.hotkeys.panic_mute.clone(),
                |c: &mut AppConfig, v: &str| c.hotkeys.panic_mute = v.trim().to_string()
            ),
        ];

        // STT エンジン / Whisper モデル（change → saveNow）、サブSTT（保存なし）
        let stt_engine = opt_select(STT_ENGINES, "auto", window, cx);
        subs.push(cx.subscribe_in(
            &stt_engine,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = v.clone().unwrap_or_default();
                this.store
                    .update(cx, |s, cx| s.edit_config_and_save(|c| c.stt.engine = v, cx));
            },
        ));
        let stt_model = opt_select(&[("", AUTO_WHISPER)], "", window, cx);
        subs.push(cx.subscribe_in(
            &stt_model,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = v.clone().unwrap_or_default();
                this.store.update(cx, |s, cx| {
                    s.edit_config_and_save(|c| c.stt.model_file = v, cx)
                });
            },
        ));
        let haas_mode = opt_select(HAAS_MODES, "intended", window, cx);
        subs.push(cx.subscribe_in(
            &haas_mode,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = or_default(v.as_deref().unwrap_or(""), "intended");
                this.store
                    .update(cx, |s, cx| s.edit_config_and_save(|c| c.stt.haas_mode = v, cx));
            },
        ));
        let secondary = opt_select(SECONDARY_ENGINES, "sherpa-qwen3", window, cx);
        subs.push(cx.subscribe_in(
            &secondary,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = or_default(v.as_deref().unwrap_or(""), "sherpa-qwen3");
                this.store.update(cx, |s, cx| {
                    s.edit_config(|c| c.stt.accuracy.secondary_engine = v, cx)
                });
            },
        ));

        let model_dir = cf!(
            "",
            |c: &AppConfig| or_default(&c.stt.model_dir, "models"),
            |c: &mut AppConfig, v: &str| c.stt.model_dir = v.trim().to_string()
        );
        let cli_path = cf!(
            "例: C:\\tools\\sherpa-onnx-offline.exe",
            |c: &AppConfig| c.stt.cli_path.clone(),
            |c: &mut AppConfig, v: &str| c.stt.cli_path = v.trim().to_string()
        );
        let language = cf!(
            "",
            |c: &AppConfig| or_default(&c.stt.language, "ja"),
            |c: &mut AppConfig, v: &str| c.stt.language = or_default(v, "ja")
        );
        let vad_silence = cf!(
            "",
            |c: &AppConfig| c.vad.silence_ms.to_string(),
            |c: &mut AppConfig, v: &str| c.vad.silence_ms = int_or(v, 620).max(0) as u64
        );
        let vad_min = cf!(
            "",
            |c: &AppConfig| c.vad.min_speech_ms.to_string(),
            |c: &mut AppConfig, v: &str| c.vad.min_speech_ms = int_or(v, 100).max(0) as u64
        );
        let nc_prob = cf!(
            "",
            |c: &AppConfig| c.noise_cancel.vad_prob_threshold.to_string(),
            |c: &mut AppConfig, v: &str| c.noise_cancel.vad_prob_threshold = safe_float(v, 0.3)
        );

        let http_asr = vec![
            cf!(
                "http://127.0.0.1:8080",
                |c: &AppConfig| or_default(&c.stt.http_asr.base_url, "http://127.0.0.1:8080"),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.base_url =
                    or_default(v, "http://127.0.0.1:8080")
            ),
            cf!(
                "/v1/audio/transcriptions",
                |c: &AppConfig| or_default(
                    &c.stt.http_asr.endpoint_path,
                    "/v1/audio/transcriptions"
                ),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.endpoint_path =
                    or_default(v, "/v1/audio/transcriptions")
            ),
            cf!(
                "qwen3-asr-1.7b",
                |c: &AppConfig| or_default(&c.stt.http_asr.model, "qwen3-asr-1.7b"),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.model = or_default(v, "qwen3-asr-1.7b")
            ),
            cf!(
                "空欄可",
                masked,
                |c: &AppConfig| c.stt.http_asr.api_key.clone(),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.api_key = v.trim().to_string()
            ),
            cf!(
                "例: C:\\tools\\llama-server.exe",
                |c: &AppConfig| c.stt.http_asr.server_exe_path.clone(),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.server_exe_path = v.trim().to_string()
            ),
            cf!(
                "例: -m models\\qwen3-asr.gguf --port 8080",
                |c: &AppConfig| c.stt.http_asr.server_args.clone(),
                |c: &mut AppConfig, v: &str| c.stt.http_asr.server_args = v.trim().to_string()
            ),
        ];

        let beam = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.beam_size.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.beam_size = int_or(v, 3).clamp(1, 5) as i32
        );
        let head_pad = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.head_silence_pad_ms.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.head_silence_pad_ms =
                safe_int(v, 220).max(0) as u64
        );
        let tail_pad = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.tail_silence_pad_ms.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.tail_silence_pad_ms =
                safe_int(v, 300).max(0) as u64
        );
        let overlap_th = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.overlap_threshold_sec.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.overlap_threshold_sec = float_or(v, 12.0)
        );
        let overlap_sec = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.overlap_sec.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.overlap_sec = float_or(v, 1.5)
        );
        let stream_ms = cf!(
            "",
            |c: &AppConfig| c.stt.accuracy.streaming_interval_ms.to_string(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.streaming_interval_ms =
                int_or(v, 1700).max(0) as u64
        );

        let fallbacks = cf!(
            "ヘッドセットマイク, 卓上マイク",
            |c: &AppConfig| join_csv(&c.audio_device_fallbacks),
            |c: &mut AppConfig, v: &str| c.audio_device_fallbacks = split_csv(v)
        );
        let night_start = cf!(
            "",
            |c: &AppConfig| c.night_mode.start_hour.to_string(),
            |c: &mut AppConfig, v: &str| c.night_mode.start_hour =
                safe_int(v, 23).clamp(0, 23) as u8
        );
        let night_end = cf!(
            "",
            |c: &AppConfig| c.night_mode.end_hour.to_string(),
            |c: &mut AppConfig, v: &str| c.night_mode.end_hour = safe_int(v, 6).clamp(0, 23) as u8
        );
        let night_scale = cf!(
            "",
            |c: &AppConfig| c.night_mode.tts_volume_scale.to_string(),
            |c: &mut AppConfig, v: &str| c.night_mode.tts_volume_scale =
                safe_float(v, 0.45).clamp(0.1, 1.0)
        );
        let vram_pct = cf!(
            "",
            |c: &AppConfig| c.power_eco.vram_threshold_pct.to_string(),
            |c: &mut AppConfig, v: &str| c.power_eco.vram_threshold_pct =
                safe_int(v, 88).clamp(50, 99) as u8
        );
        let eco_threads = cf!(
            "",
            |c: &AppConfig| c.power_eco.eco_threads.to_string(),
            |c: &mut AppConfig, v: &str| c.power_eco.eco_threads =
                safe_int(v, 2).clamp(1, 16) as u32
        );

        // オンラインカタログURL（change → saveNow: 欄を離れたとき / Enter）
        let manifest = cf!(
            DEFAULT_MANIFEST,
            |c: &AppConfig| or_default(&c.catalog_manifest_url, DEFAULT_MANIFEST),
            |c: &mut AppConfig, v: &str| c.catalog_manifest_url = or_default(v, DEFAULT_MANIFEST)
        );
        subs.push(cx.subscribe_in(
            &manifest.state,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let now = state.read(cx).value().to_string();
                    if now != this.manifest_saved {
                        this.manifest_saved = now;
                        this.store.update(cx, |s, _| s.save_now());
                    }
                }
            },
        ));

        let custom_url = plain_input("https://...", window, cx);
        let custom_name = plain_input("custom-model.bin", window, cx);

        let mut sliders = HashMap::new();
        for (id, min, max, step, value) in [
            (SliderId::SoundVolume, 0.0, 1.0, 0.05, 0.45),
            (SliderId::SpeakerThreshold, 0.30, 0.85, 0.02, 0.55),
            (SliderId::WsolaRate, 0.65, 1.0, 0.01, 0.84),
        ] {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(value)
            });
            subs.push(
                cx.subscribe_in(
                    &state,
                    window,
                    move |this, _, ev: &SliderEvent, _, cx| match ev {
                        SliderEvent::Change(_) => cx.notify(),
                        SliderEvent::Release(v) => {
                            let v = v.end();
                            this.store.update(cx, |s, cx| match id {
                                // 効果音ボリュームは input で表示だけ変わり、次の保存で送る
                                SliderId::SoundVolume => s.edit_config(|c| c.sound.volume = v, cx),
                                SliderId::SpeakerThreshold => s.edit_config_and_save(
                                    |c| c.stt.accuracy.speaker_verify_threshold = v,
                                    cx,
                                ),
                                SliderId::WsolaRate => {
                                    s.edit_config_and_save(|c| c.stt.accuracy.wsola_rate = v, cx)
                                }
                            });
                        }
                    },
                ),
            );
            sliders.insert(id, state);
        }

        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::Settings)
                };
                if main_rev == this.seen_main_rev {
                    return;
                }
                this.seen_main_rev = main_rev;
                this.sync(window, cx);
                if active {
                    cx.notify();
                }
            }),
        );

        let mut this = Self {
            store,
            hk,
            stt_engine,
            stt_model,
            haas_mode,
            secondary,
            model_dir,
            cli_path,
            language,
            vad_silence,
            vad_min,
            nc_prob,
            http_asr,
            beam,
            head_pad,
            tail_pad,
            overlap_th,
            overlap_sec,
            stream_ms,
            fallbacks,
            night_start,
            night_end,
            night_scale,
            vram_pct,
            eco_threads,
            manifest,
            manifest_saved: String::new(),
            custom_url,
            custom_name,
            sliders,
            active_cat: "all",
            repair: HashMap::new(),
            expanded: HashSet::new(),
            seen_main_rev: 0,
            seen_config_rev: 0,
            seen_fields_rev: 0,
            seen_models_rev: 0,
            seen_catalog_rev: 0,
            _subs: subs,
        };
        this.seen_main_rev = this.store.read(cx).main_rev;
        this.sync(window, cx);
        this
    }

    fn all_fields(&self) -> Vec<&ConfigField> {
        let mut v: Vec<&ConfigField> = self.hk.iter().collect();
        v.extend(self.http_asr.iter());
        v.extend([
            &self.model_dir,
            &self.cli_path,
            &self.language,
            &self.vad_silence,
            &self.vad_min,
            &self.nc_prob,
            &self.beam,
            &self.head_pad,
            &self.tail_pad,
            &self.overlap_th,
            &self.overlap_sec,
            &self.stream_ms,
            &self.fallbacks,
            &self.night_start,
            &self.night_end,
            &self.night_scale,
            &self.vram_pct,
            &self.eco_threads,
            &self.manifest,
        ]);
        v
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rev, frev, mrev, crev) = {
            let s = self.store.read(cx);
            (s.config_rev, s.fields_rev, s.stt_models_rev, s.catalog_rev)
        };
        if mrev != self.seen_models_rev {
            self.seen_models_rev = mrev;
            let (models, cfg_model_file) = {
                let s = self.store.read(cx);
                (
                    s.stt_models.clone(),
                    s.config
                        .as_ref()
                        .map(|c| c.stt.model_file.clone())
                        .filter(|v| !v.is_empty()),
                )
            };
            // app.js SttModels: Whisper モデルの一覧を作り直し、選択中のモデルを選ぶ
            // ConfigLoaded が先に届いて select に項目が無かった場合も cfg.stt.model_file を復元する
            let prev = models
                .selected
                .clone()
                .filter(|v| !v.is_empty())
                .or(cfg_model_file)
                .unwrap_or_else(|| selected(&self.stt_model, cx));
            let mut items = vec![Opt::new("", AUTO_WHISPER)];
            items.extend(models.models.iter().map(|m| Opt::new(m.clone(), m.clone())));
            let keep = if models.models.contains(&prev) {
                prev
            } else {
                String::new()
            };
            let list = opts_for(&self.stt_model, items);
            self.stt_model.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&keep, window, cx);
            });
        }
        if crev != self.seen_catalog_rev {
            self.seen_catalog_rev = crev;
            self.reset_repair_forms(window, cx);
        }
        if rev == self.seen_config_rev && frev == self.seen_fields_rev {
            return;
        }
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return;
        };
        let config_changed = rev != self.seen_config_rev;
        self.seen_config_rev = rev;
        self.seen_fields_rev = frev;
        for f in self.all_fields() {
            f.sync(&cfg, window, cx);
        }
        self.manifest_saved = self.manifest.value(cx);
        if config_changed {
            let engine = or_default(&cfg.stt.engine, "auto");
            self.stt_engine
                .update(cx, |s, cx| s.set_selected_value(&engine, window, cx));
            let mf = cfg.stt.model_file.clone();
            self.stt_model
                .update(cx, |s, cx| s.set_selected_value(&mf, window, cx));
            let hm = or_default(&cfg.stt.haas_mode, "intended");
            self.haas_mode
                .update(cx, |s, cx| s.set_selected_value(&hm, window, cx));
            let sec = or_default(&cfg.stt.accuracy.secondary_engine, "sherpa-qwen3");
            self.secondary
                .update(cx, |s, cx| s.set_selected_value(&sec, window, cx));
            for (id, v) in [
                (SliderId::SoundVolume, cfg.sound.volume),
                (
                    SliderId::SpeakerThreshold,
                    cfg.stt.accuracy.speaker_verify_threshold,
                ),
                (SliderId::WsolaRate, cfg.stt.accuracy.wsola_rate),
            ] {
                self.sliders[&id].update(cx, |s, cx| s.set_value(v, window, cx));
            }
        }
    }

    /// カタログを描き直したとき、モデル側の primary_url / skip_sha256 が変わっていなければ
    /// ユーザーが入力中のテスト用 URL・チェック状態を保持する（URL疎通テストで消さない）
    fn reset_repair_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev = std::mem::take(&mut self.repair);
        let items = self
            .store
            .read(cx)
            .catalog
            .as_ref()
            .map(|c| c.items.clone())
            .unwrap_or_default();
        for m in items {
            if m.bundled_default || !(m.downloadable || !m.default_url.is_empty()) {
                continue;
            }
            if let Some(existing) = prev.get(&m.id) {
                if existing.base_url == m.primary_url && existing.base_skip == m.skip_sha256 {
                    self.repair.insert(
                        m.id.clone(),
                        RepairForm {
                            url: existing.url.clone(),
                            skip: existing.skip,
                            base_url: existing.base_url.clone(),
                            base_skip: existing.base_skip,
                        },
                    );
                    continue;
                }
            }
            let url = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("https://...")
                    .default_value(m.primary_url.clone())
            });
            self.repair.insert(
                m.id.clone(),
                RepairForm {
                    url,
                    skip: m.skip_sha256,
                    base_url: m.primary_url.clone(),
                    base_skip: m.skip_sha256,
                },
            );
        }
    }

    fn slider_value(&self, id: SliderId, cx: &gpui_kit::App) -> f32 {
        self.sliders[&id].read(cx).value().end()
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        save: bool,
        set: fn(&mut AppConfig, bool),
    ) -> impl IntoElement {
        let store = self.store.clone();
        widgets::checkbox_row(id, label, checked, false, move |v, _, cx| {
            let v = *v;
            store.update(cx, |s, cx| {
                if save {
                    s.edit_config_and_save(|c| set(c, v), cx)
                } else {
                    s.edit_config(|c| set(c, v), cx)
                }
            })
        })
    }

    fn send_btn(
        &self,
        id: &'static str,
        label: &'static str,
        kind: BtnKind,
        make: fn() -> ClientCommand,
    ) -> impl IntoElement {
        let store = self.store.clone();
        widgets::button(id, label, kind, true, move |_, _, cx| {
            store.update(cx, |s, _| s.send(make()))
        })
    }

    fn num(
        &self,
        id: &'static str,
        f: &ConfigField,
        spec: NumSpec,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> impl IntoElement {
        widgets::number_input(id, &f.state, spec, None, window, cx)
    }

    fn import_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = win32::hwnd_of(window);
        let store = self.store.clone();
        let task = cx
            .background_executor()
            .spawn(async move { win32::pick_json_file(hwnd) });
        cx.spawn(async move |_, cx| {
            let Some(path) = task.await else { return };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(err) => {
                    let _ = store.update(cx, |s, cx| {
                        s.show_toast(format!("ファイルを読み込めませんでした: {err}"), ToastLevel::Error, cx)
                    });
                    return;
                }
            };
            // FileReader.readAsText(file, "utf-8") と同じく、BOM を外し、読めないバイトは置き換える
            let text = String::from_utf8_lossy(&bytes);
            let json = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
            let _ = store.update(cx, |s, _| s.send(ClientCommand::ImportBackup { json }));
        })
        .detach();
    }

    fn download_custom(&mut self, cx: &mut Context<Self>) {
        let url = text_of(&self.custom_url, cx).trim().to_string();
        let name = text_of(&self.custom_name, cx).trim().to_string();
        self.store.update(cx, |s, cx| {
            if url.is_empty() {
                s.show_toast("カスタムURLを入力してください", ToastLevel::Error, cx);
                return;
            }
            s.send(ClientCommand::DownloadModel {
                model_id: "custom".into(),
                custom_url: Some(url),
                custom_filename: (!name.is_empty()).then_some(name),
            });
        });
    }

    // ---------------------------------------------------------------- カード

    fn hotkey_card(&self, cx: &mut Context<Self>) -> Div {
        let warning = self.store.read(cx).hotkey_warning.clone();
        let labels = [
            "録音 ON/OFF トグル",
            "Push-to-Talk（任意）",
            "緊急ドラフトクリア",
            "ミニHUD表示切替",
            "配信セーフモード（パニックミュート）",
        ];
        widgets::card()
            .child(widgets::card_title("グローバルホットキー"))
            .child(
                form_grid().children(
                    labels
                        .iter()
                        .zip(self.hk.iter())
                        .map(|(l, f)| field(*l, input(&f.state))),
                ),
            )
            .child(
                widgets::small_label()
                    .mt(px(8.))
                    .text_color(gpui_kit::rgb(0xf6c453))
                    .child(warning),
            )
    }

    fn startup_card(&self, cfg: &AppConfig, cx: &mut Context<Self>) -> Div {
        let vol = self.slider_value(SliderId::SoundVolume, cx);
        let (st_overlay, st_click) = (self.store.clone(), self.store.clone());
        let sound_btn =
            |id: &'static str, label: &'static str, kind: &'static str, store: Entity<AppStore>| {
                widgets::button(id, label, BtnKind::Secondary, true, move |_, _, cx| {
                    store.update(cx, |s, _| {
                        s.send(ClientCommand::PlayTestSound { kind: kind.into() })
                    })
                })
            };
        widgets::card()
            .child(widgets::card_title("起動・ミニHUDオーバーレイ & 効果音"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check(
                        "chkAutoStart",
                        "Windows 起動時に VoxDrop を自動で起動する（デフォルト: OFF）",
                        cfg.auto_start,
                        true,
                        |c, v| c.auto_start = v,
                    ))
                    .child(self.check(
                        "chkStartMinimized",
                        "起動時はウィンドウを隠してトレイ常駐で開始する",
                        cfg.start_minimized,
                        true,
                        |c, v| c.start_minimized = v,
                    ))
                    .child(widgets::checkbox_row(
                        "chkOverlayEnabled",
                        "ミニHUDオーバーレイを表示",
                        cfg.overlay.enabled,
                        false,
                        move |v, _, cx| {
                            let v = *v;
                            st_overlay.update(cx, |s, cx| {
                                s.edit_config(|c| c.overlay.enabled = v, cx);
                                s.send(ClientCommand::ToggleOverlay);
                            })
                        },
                    ))
                    .child(widgets::checkbox_row(
                        "chkOverlayClickThrough",
                        "クリックスルー（背面クリック透過）",
                        cfg.overlay.click_through,
                        false,
                        move |v, _, cx| {
                            let v = *v;
                            st_click.update(cx, |s, cx| {
                                s.edit_config(|c| c.overlay.click_through = v, cx);
                                s.send(ClientCommand::SetOverlayClickThrough { click_through: v });
                            })
                        },
                    ))
                    .child(self.check(
                        "chkSoundEnabled",
                        "操作フィードバック効果音を再生",
                        cfg.sound.enabled,
                        false,
                        |c, v| c.sound.enabled = v,
                    )),
            )
            .child(
                // <label style="margin-top: 10px; display: block">文言: <strong>45%</strong> <input type="range">
                div()
                    .mt(px(10.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(4.))
                            .child("効果音ボリューム:")
                            .child(widgets::strong(format!("{}%", (vol * 100.).round() as i32))),
                    )
                    .child(super::dashboard::range(
                        &self.sliders[&SliderId::SoundVolume],
                    )),
            )
            .child(
                widgets::row()
                    .mt(px(8.))
                    .child(sound_btn(
                        "sndSend",
                        "送信音テスト",
                        "send",
                        self.store.clone(),
                    ))
                    .child(sound_btn(
                        "sndCancel",
                        "キャンセル音テスト",
                        "cancel",
                        self.store.clone(),
                    ))
                    .child(sound_btn(
                        "sndToggle",
                        "トグル音テスト",
                        "toggle",
                        self.store.clone(),
                    )),
            )
    }

    fn stt_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let path = self.store.read(cx).config_path.clone();
        let hint = if path.is_empty() {
            "設定ファイル: 読み込み中...".to_string()
        } else {
            format!("設定ファイル: {path}")
        };
        widgets::card()
            .child(widgets::card_title(
                "ローカルSTTエンジン & VAD / RNNoise 詳細",
            ))
            .child(
                form_grid()
                    .child(field("STT エンジン", input_select(&self.stt_engine)))
                    .child(field("モデル選択 (Whisper / Haas)", input_select(&self.stt_model)))
                    .child(field("Haas 出力モード", input_select(&self.haas_mode)))
                    .child(field("モデルディレクトリ", input(&self.model_dir.state)))
                    .child(field(
                        "外部CLI実行ファイルパス（任意）",
                        input(&self.cli_path.state),
                    ))
                    .child(field("認識言語", input(&self.language.state)))
                    .child(field(
                        "VAD 無音確定時間 (ms)",
                        self.num(
                            "vadSilenceMs",
                            &self.vad_silence,
                            NumSpec::new(Some(150.), Some(3000.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "VAD 最小発話時間 (ms)",
                        self.num(
                            "vadMinSpeechMs",
                            &self.vad_min,
                            NumSpec::new(Some(50.), Some(2000.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "RNNoise ゲート発話確率しきい値 (0.05〜0.95)",
                        self.num(
                            "ncVadProbThreshold",
                            &self.nc_prob,
                            NumSpec::new(Some(0.05), Some(0.95), 0.05),
                            window,
                            cx,
                        ),
                    )),
            )
            .child(widgets::hint(hint).mt(px(10.)))
    }

    fn http_asr_card(&self, cfg: &AppConfig, cx: &mut Context<Self>) -> Div {
        let badge = self.store.read(cx).http_asr_badge.clone();
        let labels = [
            "Base URL",
            "Endpoint Path",
            "モデル名",
            "API Key（任意）",
            "ローカルサーバー実行ファイル（任意・Vulkan llama-server 等）",
            "起動引数",
        ];
        let (st_test, st_launch) = (self.store.clone(), self.store.clone());
        let base = self.http_asr[0].state.clone();
        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title(
                        "Local HTTP ASR 設定（Qwen3-ASR-1.7B / llama-server 等）",
                    ))
                    .child(pill(badge.0, badge.1)),
            )
            .child(
                form_grid().mt(px(8.)).children(
                    labels
                        .iter()
                        .zip(self.http_asr.iter())
                        .map(|(l, f)| field(*l, input(&f.state))),
                ),
            )
            .child(
                widgets::row()
                    .mt(px(8.))
                    .flex_wrap()
                    .child(self.check(
                        "chkHttpAsrAutoLaunch",
                        "local-http 選択時にヘッドレス自動起動",
                        cfg.stt.http_asr.auto_launch,
                        true,
                        |c, v| c.stt.http_asr.auto_launch = v,
                    ))
                    .child(self.check(
                        "chkHttpAsrStopExit",
                        "終了時に自動停止",
                        cfg.stt.http_asr.stop_on_exit,
                        true,
                        |c, v| c.stt.http_asr.stop_on_exit = v,
                    ))
                    .child(widgets::button(
                        "btnTestHttpAsr",
                        "接続テスト",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            let url = base.read(cx).value().trim().to_string();
                            st_test.update(cx, |s, _| {
                                s.send(ClientCommand::TestHttpAsr {
                                    base_url: (!url.is_empty()).then_some(url),
                                })
                            })
                        },
                    ))
                    .child(widgets::button(
                        "btnLaunchHttpAsr",
                        "サーバー起動",
                        BtnKind::Primary,
                        true,
                        move |_, _, cx| {
                            st_launch.update(cx, |s, _| {
                                s.save_now();
                                s.send(ClientCommand::LaunchHttpAsr);
                            })
                        },
                    )),
            )
    }

    fn pipeline_card(&self, cfg: &AppConfig, window: &Window, cx: &mut Context<Self>) -> Div {
        let acc = &cfg.stt.accuracy;
        let (badge, ngram, spk_title) = {
            let s = self.store.read(cx);
            (
                s.speaker_badge.clone(),
                s.ngram_label.clone(),
                s.speaker_title.clone(),
            )
        };
        let spk = self.slider_value(SliderId::SpeakerThreshold, cx);
        let wsola = self.slider_value(SliderId::WsolaRate, cx);
        let st_clear = self.store.clone();
        let checks: [(
            &'static str,
            &'static str,
            bool,
            bool,
            fn(&mut AppConfig, bool),
        ); 11] = [
            (
                "chkWsolaEnabled",
                "早口自動検出 & 音程維持スローダウン再生 (WSOLA)",
                acc.wsola_enabled,
                false,
                |c, v| c.stt.accuracy.wsola_enabled = v,
            ),
            (
                "chkWsolaAutoFast",
                "速いと判定された発話だけ自動減速する",
                acc.wsola_auto_fast,
                false,
                |c, v| c.stt.accuracy.wsola_auto_fast = v,
            ),
            (
                "chkOverlapEnabled",
                "長文オーバーラップチャンク分割 & あいまい結合",
                acc.overlap_chunking_enabled,
                false,
                |c, v| c.stt.accuracy.overlap_chunking_enabled = v,
            ),
            (
                "chkTempFallback",
                "温度フォールバック再推論 (0.0→0.2→0.4)",
                acc.temperature_fallback,
                false,
                |c, v| c.stt.accuracy.temperature_fallback = v,
            ),
            (
                "chkTwoPassRescue",
                "不安定認識の自動2パスレスキュー",
                acc.two_pass_rescue,
                false,
                |c, v| c.stt.accuracy.two_pass_rescue = v,
            ),
            (
                "chkUltimateEnsemble",
                "究極2エンジン合議モード (STT1 + STT2)",
                acc.ultimate_ensemble,
                false,
                |c, v| c.stt.accuracy.ultimate_ensemble = v,
            ),
            (
                "chkContextPrompt",
                "リアルタイム文脈・直前メッセージ Prompt 注入",
                acc.context_prompt_injection,
                false,
                |c, v| c.stt.accuracy.context_prompt_injection = v,
            ),
            (
                "chkStreamingPreview",
                "発話中ストリーミング暫定プレビュー表示",
                acc.streaming_preview_enabled,
                false,
                |c, v| c.stt.accuracy.streaming_preview_enabled = v,
            ),
            (
                "chkPhoneticDict",
                "非LLM音韻辞書自動置換 (同音異字/カタカナ語・3モーラ以上)",
                acc.phonetic_dict_enabled,
                true,
                |c, v| c.stt.accuracy.phonetic_dict_enabled = v,
            ),
            (
                "chkPersonalNgram",
                "個人会話 N-gram LM リランキング (直近語彙学習)",
                acc.personal_ngram_enabled,
                true,
                |c, v| c.stt.accuracy.personal_ngram_enabled = v,
            ),
            (
                "chkSpeakerVerify",
                "本人声紋フィルタ (ゲームキャラ/他人の声を除外)",
                acc.speaker_verify_enabled,
                true,
                |c, v| c.stt.accuracy.speaker_verify_enabled = v,
            ),
        ];
        widgets::card()
            .child(widgets::card_title(
                "6層 極限認識パイプライン設定（早口・不明瞭・長文対策）",
            ))
            .child(
                div().flex().flex_col().gap(px(8.)).children(
                    checks
                        .into_iter()
                        .map(|(id, l, v, save, set)| self.check(id, l, v, save, set)),
                ),
            )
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
                            .flex_wrap()
                            .child(
                                widgets::row()
                                    .child(widgets::titled(
                                        pill(badge.0, badge.1).id("speakerStatusBadge"),
                                        spk_title,
                                    ))
                                    .child(
                                        widgets::small_label()
                                            .flex()
                                            .flex_row()
                                            .items_baseline()
                                            .gap(px(4.))
                                            .child("照合しきい値:")
                                            .child(widgets::strong(format!("{:.2}", spk))),
                                    ),
                            )
                            .child(
                                widgets::row()
                                    .flex_wrap()
                                    .child(self.send_btn(
                                        "btnEnrollSpeaker",
                                        "約5秒の声紋を登録",
                                        BtnKind::Primary,
                                        || ClientCommand::StartSpeakerEnroll,
                                    ))
                                    .child(widgets::button(
                                        "btnClearSpeaker",
                                        "声紋削除",
                                        BtnKind::Danger,
                                        true,
                                        move |_, _, cx| {
                                            st_clear.update(cx, |s, cx| {
                                                s.open_dialog(
                                                    "登録済みの本人声紋を削除しますか？",
                                                    None,
                                                    DialogAction::ClearSpeaker,
                                                    cx,
                                                )
                                            })
                                        },
                                    ))
                                    .child(widgets::small_label().child(ngram))
                                    .child(self.send_btn(
                                        "btnClearNgram",
                                        "学習語彙消去",
                                        BtnKind::Secondary,
                                        || ClientCommand::ClearPersonalNgram,
                                    )),
                            ),
                    )
                    .child(div().mt(px(6.)).child(super::dashboard::range(
                        &self.sliders[&SliderId::SpeakerThreshold],
                    ))),
            )
            .child(
                form_grid()
                    .child(
                        // label が flex の縦並びなので、文言・<strong>・スライダーが縦に並ぶ
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t::text_muted())
                            .child("WSOLA 減速倍率 (0.65〜1.00):")
                            .child(widgets::strong(format!("{:.2}x", wsola)))
                            .child(super::dashboard::range(&self.sliders[&SliderId::WsolaRate])),
                    )
                    .child(field(
                        "ビーム探索幅 (1〜5)",
                        self.num(
                            "beamSize",
                            &self.beam,
                            NumSpec::new(Some(1.), Some(5.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "語頭無音パディング (ms)",
                        self.num(
                            "headPadMs",
                            &self.head_pad,
                            NumSpec::new(Some(100.), Some(600.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "語尾無音パディング (ms)",
                        self.num(
                            "tailPadMs",
                            &self.tail_pad,
                            NumSpec::new(Some(150.), Some(700.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "長文分割しきい値 (秒)",
                        self.num(
                            "overlapThresholdSec",
                            &self.overlap_th,
                            NumSpec::new(Some(6.), Some(30.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "オーバーラップ秒数",
                        self.num(
                            "overlapSec",
                            &self.overlap_sec,
                            NumSpec::new(Some(0.5), Some(4.), 0.25),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "合議用サブSTTエンジン (STT2)",
                        input_select(&self.secondary),
                    ))
                    .child(field(
                        "暫定プレビュー間隔 (ms)",
                        self.num(
                            "streamingIntervalMs",
                            &self.stream_ms,
                            NumSpec::new(Some(800.), Some(4000.), 100.),
                            window,
                            cx,
                        ),
                    )),
            )
    }

    fn llm_moved_card(&self) -> Div {
        let store = self.store.clone();
        widgets::card().child(
            widgets::row()
                .justify_between()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(widgets::card_title("ローカルLLM 誤認識・空耳ポストコレクタ（専用タブへ移動しました）"))
                        .child(widgets::hint(
                            "使用には「① llama-server（サーバー本体）」＋「② Qwen3等の .gguf モデル」の両方（または Ollama / LM Studio）が必要です。導入・自動起動・ライブ補正テストは左メニュー「ローカルLLM補正」から行えます。",
                        )),
                )
                .child(widgets::button(
                    "btnJumpLocalLlmTab",
                    "ローカルLLM補正タブを開く →",
                    BtnKind::Secondary,
                    true,
                    move |_, _, cx| store.update(cx, |s, cx| s.switch_tab(Tab::LocalLlm, cx)),
                )),
        )
    }

    fn catalog_card(&self, cfg: &AppConfig, window: &Window, cx: &mut Context<Self>) -> Div {
        let (catalog, qwen_known, qwen, calib, banner, can_undo, discovery, dl) = {
            let s = self.store.read(cx);
            (
                s.catalog.clone(),
                s.stt_models_rev > 0,
                s.stt_models.qwen3_installed,
                s.calibration.clone(),
                s.preset_banner.clone(),
                s.can_undo_preset,
                s.discovery.clone(),
                s.dl_progress.clone(),
            )
        };
        let (qtext, qkind) = if qwen_known && qwen {
            ("Qwen3-ASR: 導入済み", PillKind::Ok)
        } else {
            ("Qwen3-ASR: 未導入", PillKind::Plain)
        };
        let (gpu_line, note_line) = match catalog.as_ref() {
            Some(c) => {
                let hw = &c.hardware;
                let or = |s: &str, d: &str| {
                    if s.is_empty() {
                        d.to_string()
                    } else {
                        s.to_string()
                    }
                };
                (
                    format!(
                        "{} ({} | VRAM {:.1} GB{} | CPU {}コア)",
                        or(&hw.gpu_name, "CPU"),
                        or(&hw.gpu_vendor, "CPU"),
                        hw.vram_gb,
                        hw.vram_usage_pct
                            .map(|p| format!(" / 使用率 {p}%"))
                            .unwrap_or_default(),
                        if hw.cpu_cores > 0 {
                            hw.cpu_cores.to_string()
                        } else {
                            "-".into()
                        }
                    ),
                    format!(
                        "{} | 推奨: {} / {} | VAD={} / STT={}",
                        hw.summary_note,
                        hw.recommended_stt_engine,
                        or(&hw.recommended_stt_model, "標準"),
                        hw.recommended_vad_noise,
                        hw.recommended_stt_noise
                    ),
                )
            }
            None => (
                "GPU/CPU 診断中...".to_string(),
                "CUDA不要・Vulkan / DirectML で自動判定します".to_string(),
            ),
        };
        let st_calib = self.store.clone();
        let mut hw_card = div()
            .bg(t::bg_darkest())
            .border_1()
            .border_color(gpui_kit::rgba(0x5865f259))
            .rounded(px(8.))
            .p(px(12.))
            .mb(px(12.))
            .child(
                widgets::row()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        div()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::BOLD).child(gpu_line))
                            .child(widgets::small_label().child(note_line)),
                    )
                    .child(
                        widgets::row()
                            .child(self.send_btn("btnApplyWizard", "最適構成を1クリック適用", BtnKind::Primary, || ClientCommand::ApplyWizardRecommendation))
                            .child(widgets::button("btnStartCalibrationWizard", "15秒滑舌診断", BtnKind::Secondary, true, move |_, _, cx| {
                                st_calib.update(cx, |s, cx| {
                                    s.calibration = Some(CalibrationView::Running(
                                        "15秒滑舌診断を開始します。お好きな文章を普段のスピードで話してください...".into(),
                                    ));
                                    s.send(ClientCommand::StartCalibrationWizard);
                                    s.notify_main(cx);
                                })
                            })),
                    ),
            );
        match calib {
            Some(CalibrationView::Running(text)) => {
                hw_card = hw_card.child(widgets::result_box(text, false))
            }
            Some(CalibrationView::Result {
                note,
                vad,
                eq,
                wsola,
                noise_engine,
            }) => {
                let store = self.store.clone();
                let ne = noise_engine.clone();
                hw_card = hw_card.child(
                    widgets::result_box("", false)
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .child(format!(
                            "{note} | 推奨VAD={:.3}, EQ={:.2}, WSOLA={}, ノイズ抑制={}",
                            vad,
                            eq,
                            if wsola { "ON" } else { "OFF" },
                            noise_engine
                        ))
                        .child(widgets::button(
                            "btnApplyCalibration",
                            "診断結果を1クリック適用",
                            BtnKind::Primary,
                            true,
                            move |_, _, cx| {
                                let ne = ne.clone();
                                store.update(cx, |s, _| {
                                    s.send(ClientCommand::ApplyCalibrationResult {
                                        vad_threshold: vad,
                                        eq_strength: eq,
                                        wsola_enabled: wsola,
                                        noise_engine: ne,
                                    })
                                })
                            },
                        )),
                );
            }
            None => {}
        }

        let inner = widgets::card_inner_width(window);
        let mut card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title(
                        "おまかせ推奨セットアップ & 統合モデル管理（URL診断・自動プリセット・個別削除）",
                    ))
                    .child(
                        widgets::row()
                            .child(pill(qtext, qkind))
                            .child(self.send_btn("btnRefreshCatalog", "カタログ更新", BtnKind::Secondary, || ClientCommand::GetCatalogInventory)),
                    ),
            )
            .child(hw_card);
        if let Some(text) = banner {
            card = card.child(
                // .preset-undo-banner
                div()
                    .bg(gpui_kit::rgba(0x23a55a29))
                    .border_1()
                    .border_color(gpui_kit::rgba(0x23a55a80))
                    .rounded(px(7.))
                    .py(px(8.))
                    .px(px(10.))
                    .mb(px(10.))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        widgets::small_label()
                            .text_color(gpui_kit::rgb(0xd6ffe6))
                            .child(text),
                    )
                    .child(self.send_btn(
                        "btnUndoAutoPresetBanner",
                        "元の設定に戻す",
                        BtnKind::Secondary,
                        || ClientCommand::UndoAutoPreset,
                    )),
            );
        }
        // #recommendedBundlesGrid（auto-fit, minmax(290px, 1fr)。届く前は中身なしで下の余白だけ）
        let bundles = catalog
            .as_ref()
            .map(|c| c.bundles.clone())
            .unwrap_or_default();
        let bcols = widgets::auto_cols(inner, 290., 10.).min(bundles.len().max(1));
        card = card.child(
            div()
                .grid()
                .grid_cols(bcols as u16)
                .gap(px(10.))
                .mb(px(12.))
                .children(bundles.iter().map(|b| self.bundle_card(b))),
        );

        // .catalog-toolbar
        let (st_urls, st_sync, st_disc, st_clean) = (
            self.store.clone(),
            self.store.clone(),
            self.store.clone(),
            self.store.clone(),
        );
        card = card.child(
            div()
                .bg(t::bg_darkest())
                .border_1()
                .border_color(t::border())
                .rounded(px(8.))
                .py(px(10.))
                .px(px(12.))
                .mb(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    widgets::row()
                        .justify_between()
                        .flex_wrap()
                        .child({
                            let store = self.store.clone();
                            widgets::checkbox_row(
                                "chkAutoApplyPreset",
                                "ダウンロード完了時に推奨プリセットを自動適用して切り替える（Undo可）",
                                cfg.auto_apply_preset_on_download,
                                true,
                                move |v, _, cx| {
                                    let v = *v;
                                    store.update(cx, |s, cx| s.edit_config_and_save(|c| c.auto_apply_preset_on_download = v, cx))
                                },
                            )
                        })
                        .child(
                            widgets::row()
                                .flex_wrap()
                                .child(widgets::button("btnCheckAllUrls", "全モデルURL疎通診断", BtnKind::Secondary, true, move |_, _, cx| {
                                    st_urls.update(cx, |s, cx| {
                                        s.show_toast("全モデルのURL疎通を順番に診断しています...", ToastLevel::Info, cx);
                                        s.send(ClientCommand::CheckAllModelUrls);
                                    })
                                }))
                                .child(widgets::button("btnSyncCatalog", "カタログを最新に更新", BtnKind::Secondary, true, move |_, _, cx| {
                                    st_sync.update(cx, |s, cx| {
                                        s.save_now();
                                        s.show_toast("公式カタログ (models_catalog.json) を確認中...", ToastLevel::Info, cx);
                                        s.send(ClientCommand::SyncOnlineCatalog);
                                    })
                                }))
                                .child(widgets::button("btnDiscoverLatestModels", "最新・代替モデルを自動探索して追加", BtnKind::Primary, true, move |_, _, cx| {
                                    st_disc.update(cx, |s, cx| {
                                        s.show_toast(
                                            "GitHub / HuggingFace から最新・代替モデルを探索して概要を生成しています...",
                                            ToastLevel::Info,
                                            cx,
                                        );
                                        s.send(ClientCommand::DiscoverLatestModels { broken_model_id: None });
                                    })
                                }))
                                .child(widgets::button("btnCleanupModels", "未使用モデルを整理", BtnKind::Danger, true, move |_, _, cx| {
                                    st_clean.update(cx, |s, cx| {
                                        s.open_dialog(
                                            "現在使用していない外部モデルをまとめて削除し、ディスク容量を解放しますか？（同梱標準モデルは保護されます）",
                                            None,
                                            DialogAction::CleanupModels,
                                            cx,
                                        )
                                    })
                                }))
                                .when(can_undo, |d| {
                                    d.child(self.send_btn("btnUndoAutoPresetToolbar", "元の設定に戻す", BtnKind::Secondary, || ClientCommand::UndoAutoPreset))
                                }),
                        ),
                )
                .child(
                    widgets::row()
                        .justify_between()
                        .flex_wrap()
                        .child(
                            div().flex().flex_row().flex_wrap().gap(px(6.)).children(CAT_TABS.iter().map(|(key, label)| {
                                let active = self.active_cat == *key;
                                let key: &'static str = key;
                                // .cat-tab-btn（.active は青地に白字）
                                div()
                                    .id(ElementId::Name(format!("cat-{key}").into()))
                                    .border_1()
                                    .rounded(px(6.))
                                    .py(px(4.))
                                    .px(px(10.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .when(active, |d| d.bg(t::accent()).border_color(t::accent()).text_color(t::white()))
                                    .when(!active, |d| d.border_color(t::border()).text_color(t::text_muted()))
                                    .child(*label)
                                    .tab_index(0)
                                    .focus_visible(|s| s.shadow(widgets::focus_ring()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.active_cat = key;
                                        // app.js は一覧を作り直す（URL修正の入力も元に戻る）
                                        this.reset_repair_forms(window, cx);
                                        cx.notify();
                                    }))
                            })),
                        )
                        .child(
                            widgets::small_label()
                                .flex_1()
                                .max_w(px(440.))
                                .child("オンラインカタログURL (HTTPS):")
                                .child(div().text_color(t::text()).child(input(&self.manifest.state))),
                        ),
                ),
        );
        if let Some(d) = discovery {
            card = card.child(widgets::result_box(d.text, d.err).mb(px(10.)));
        }
        if let Some(c) = catalog.as_ref() {
            card = card.child(self.render_catalog(&c.items, inner, cx));
        }
        let st_custom = cx.entity();
        card = card
            .child(
                form_grid()
                    .mt(px(12.))
                    .child(field(
                        "カスタム HTTPS URL（.bin / .onnx / .gguf / .tar.bz2）",
                        input(&self.custom_url),
                    ))
                    .child(field("保存ファイル名（任意）", input(&self.custom_name))),
            )
            .child(widgets::row().mt(px(8.)).child(widgets::button(
                "btnDownloadCustomModel",
                "カスタムURLから取得",
                BtnKind::Secondary,
                true,
                move |_, _, cx| st_custom.update(cx, |this, cx| this.download_custom(cx)),
            )))
            .when_some(dl, |d, (text, pct)| {
                d.child(
                    div()
                        .mt(px(10.))
                        .child(widgets::small_label().child(text))
                        .child(
                            // .countdown-track / .countdown-fill（琥珀色）
                            div()
                                .w_full()
                                .h(px(6.))
                                .mt(px(6.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(t::bg_darkest())
                                .child(
                                    div().h_full().w(relative(pct as f32 / 100.)).bg(t::amber()),
                                ),
                        ),
                )
            });
        card
    }

    fn bundle_card(&self, b: &RecommendedBundleDto) -> AnyElement {
        let store = self.store.clone();
        let id = b.id.clone();
        let rec = b.is_recommended_for_pc;
        let label = if b.all_installed {
            "導入済み・この推奨設定を適用".to_string()
        } else {
            format!(
                "この推奨セットを一括ダウンロード＆自動設定 (~{}MB)",
                b.pending_download_mb
            )
        };
        div()
            .bg(t::bg_darkest())
            .border_1()
            .border_color(if rec { t::green() } else { t::border() })
            .when(rec, |d| {
                d.shadow(vec![ring(gpui_kit::rgba(0x23a55a59).into())])
            })
            .rounded(px(8.))
            .p(px(11.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                widgets::row()
                    .justify_between()
                    .child(div().font_weight(FontWeight::BOLD).child(b.title.clone()))
                    .child(pill(
                        b.pc_badge.clone(),
                        if rec { PillKind::Ok } else { PillKind::Plain },
                    )),
            )
            .child(widgets::small_label().child(format!(
                "{} | 構成: {}",
                b.subtitle,
                b.model_labels.join(" + ")
            )))
            .child(benefits(&b.benefits))
            .child(widgets::small_label().child(format!("自動設定: {}", b.preset_summary)))
            .child(widgets::row().mt(px(4.)).child(widgets::button(
                ElementId::Name(format!("bundle-{}", b.id).into()),
                label,
                if rec {
                    BtnKind::Success
                } else {
                    BtnKind::Primary
                },
                true,
                move |_, _, cx| {
                    let bundle_id = id.clone();
                    store.update(cx, |s, _| {
                        s.send(ClientCommand::DownloadBundle { bundle_id })
                    })
                },
            )))
            .into_any_element()
    }

    fn render_catalog(
        &self,
        items: &[ModelCatalogItemDto],
        inner: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut container = div();
        let cols = widgets::auto_cols(inner, 310., 10.);
        for (cat, key, title) in CATEGORIES {
            if self.active_cat != "all" && self.active_cat != *key {
                continue;
            }
            let group: Vec<&ModelCatalogItemDto> =
                items.iter().filter(|m| m.category == *cat).collect();
            if group.is_empty() {
                continue;
            }
            container = container.child(
                // .catalog-category-title
                div()
                    .mt(px(14.))
                    .mb(px(8.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui_kit::rgb(0xc2c9ff))
                    .border_b_1()
                    .border_color(t::border())
                    .pb(px(4.))
                    .child(*title),
            );
            if *cat == ModelCategory::LlmCorrection {
                container = container.child(
                    // .catalog-category-note
                    div()
                        .bg(gpui_kit::rgba(0xf0b2321f))
                        .border_1()
                        .border_color(gpui_kit::rgba(0xf0b23273))
                        .rounded(px(6.))
                        .py(px(7.))
                        .px(px(10.))
                        .text_size(px(12.))
                        .text_color(gpui_kit::rgb(0xffe3a3))
                        .mb(px(8.))
                        .child("⚠ ローカルLLM補正を動かすには ①「llama-server ランタイム（サーバー本体）」と ②「Qwen3 などの .gguf モデル（1つ以上）」の両方の導入が必要です（片方だけでは動作しません／Ollama・LM Studio を使用する場合は不要）。"),
                );
            }
            container = container.child(
                div()
                    .grid()
                    .grid_cols(cols as u16)
                    .gap(px(10.))
                    .children(group.into_iter().map(|m| self.model_card(m, cx))),
            );
        }
        container
    }

    fn model_card(&self, m: &ModelCatalogItemDto, cx: &mut Context<Self>) -> AnyElement {
        let health_text = self
            .store
            .read(cx)
            .url_health
            .get(&m.id)
            .cloned()
            .unwrap_or_else(|| m.health_message.clone());
        let mut badges: Vec<AnyElement> = Vec::new();
        if m.in_use {
            badges.push(pill("✓ 使用中 (導入済み)", PillKind::Ok).into_any_element());
        } else if m.installed {
            badges.push(pill("✓ 導入済み", PillKind::Ok).into_any_element());
        }
        if m.has_override {
            badges.push(pill("URL修正済", PillKind::Warn).into_any_element());
        }
        if !m.health_status.is_empty() && m.health_status != "unknown" {
            let (text, kind) = match m.health_status.as_str() {
                "reachable" => ("🟢 取得可", PillKind::Ok),
                "mirror_reachable" => ("🟡 ミラー可", PillKind::Warn),
                // .pill.danger の色指定は無い（ふつうの pill）
                _ => ("🔴 不可", PillKind::Plain),
            };
            badges.push(
                widgets::titled(
                    pill(text, kind).id(ElementId::Name(format!("health-{}", m.id).into())),
                    m.health_message.clone(),
                )
                .into_any_element(),
            );
        }
        let fit_ok = m.pc_fit_badge.contains("推奨") || m.pc_fit_badge.contains("最適");
        badges.push(
            pill(
                if m.pc_fit_badge.is_empty() {
                    m.runtime.clone()
                } else {
                    m.pc_fit_badge.clone()
                },
                if fit_ok {
                    PillKind::Ok
                } else {
                    PillKind::Plain
                },
            )
            .into_any_element(),
        );
        let title = if m.version_tag.is_empty() {
            m.display_name.clone()
        } else {
            format!("{} [{}]", m.display_name, m.version_tag)
        };
        let state = if m.installed {
            format!("導入済み ({})", m.disk_size_label)
        } else {
            format!("未取得 (~{} MB)", m.download_size_mb)
        };
        let dash = |s: &str| {
            if s.is_empty() {
                "-".to_string()
            } else {
                s.to_string()
            }
        };
        let sc = &m.scores;

        // 操作ボタン
        let mut actions: Vec<AnyElement> = Vec::new();
        let mid = m.id.clone();
        let eid = |what: &str| ElementId::Name(format!("{what}-{mid}").into());
        if !m.installed && m.downloadable {
            let store = self.store.clone();
            let id = m.id.clone();
            actions.push(
                widgets::button(
                    eid("dl"),
                    format!("ダウンロード (~{}MB)", m.download_size_mb),
                    BtnKind::Primary,
                    true,
                    move |_, _, cx| {
                        let model_id = id.clone();
                        store.update(cx, |s, _| {
                            s.send(ClientCommand::DownloadModel {
                                model_id,
                                custom_url: None,
                                custom_filename: None,
                            })
                        })
                    },
                )
                .into_any_element(),
            );
        }
        if m.installed && (!m.in_use || !m.preset_summary.is_empty()) {
            let store = self.store.clone();
            let id = m.id.clone();
            let label = if !m.in_use {
                "使用する"
            } else {
                "推奨プリセット再適用"
            };
            actions.push(
                widgets::button(
                    eid("use"),
                    label,
                    BtnKind::Secondary,
                    true,
                    move |_, _, cx| {
                        let model_id = id.clone();
                        store.update(cx, |s, _| {
                            s.send(ClientCommand::ApplyModelAutoPreset { model_id })
                        })
                    },
                )
                .into_any_element(),
            );
        }
        if m.can_delete {
            let store = self.store.clone();
            let id = m.id.clone();
            let msg = if m.in_use {
                format!(
                    "「{}」は現在使用中です。安全にアンロードしてディスクから削除しますか？",
                    m.display_name
                )
            } else {
                format!(
                    "「{}」({}) をディスクから削除しますか？",
                    m.display_name, m.disk_size_label
                )
            };
            actions.push(
                widgets::button(
                    eid("del"),
                    "削除",
                    BtnKind::Danger,
                    true,
                    move |_, _, cx| {
                        let (msg, id) = (msg.clone(), id.clone());
                        store.update(cx, |s, cx| {
                            s.open_dialog(msg, None, DialogAction::DeleteModel(id), cx)
                        })
                    },
                )
                .into_any_element(),
            );
        } else if m.bundled_default {
            actions.push(pill("同梱（削除不可）", PillKind::Plain).into_any_element());
        }
        let repair = self.repair.get(&m.id).map(|f| (f.url.clone(), f.skip));
        let expanded = self.expanded.contains(&m.id);
        if repair.is_some() {
            let id = m.id.clone();
            actions.push(
                widgets::button(
                    eid("urlfix"),
                    "URLを確認・修正 ▾",
                    BtnKind::Secondary,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        if !this.expanded.remove(&id) {
                            this.expanded.insert(id.clone());
                        }
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }

        let mut card = div()
            .bg(t::bg_darkest())
            .border_1()
            .rounded(px(8.))
            .p(px(11.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .min_w_0();
        card = if m.in_use {
            card.border_color(t::green())
                .shadow(vec![ring(gpui_kit::rgba(0x23a55a73).into())])
                .bg(gradient(0x23a55a24))
        } else if m.installed {
            card.border_color(gpui_kit::rgba(0x23a55a8c))
                .bg(gradient(0x23a55a14))
        } else {
            card.border_color(t::border())
        };
        card = card
            .child(
                widgets::row()
                    .justify_between()
                    .items_start()
                    .child(div().min_w_0().font_weight(FontWeight::BOLD).child(title))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(5.))
                            .items_center()
                            .children(badges),
                    ),
            )
            .child(widgets::small_label().child(format!("方式: {} | 状態: {}", m.runtime, state)))
            .child(benefits(&m.benefits))
            .child(widgets::small_label().child(format!(
                "得意: {} / 注意: {}",
                dash(&m.best_for),
                dash(&m.caution)
            )))
            .when(!m.preset_summary.is_empty(), |d| {
                d.child(
                    widgets::small_label().child(format!("推奨プリセット: {}", m.preset_summary)),
                )
            })
            .child(
                // .score-bars
                div()
                    .grid()
                    .grid_cols(4)
                    .gap(px(4.))
                    .text_size(px(10.5))
                    .text_color(t::text_muted())
                    .child(format!("精度:{}/5", sc.accuracy))
                    .child(format!("耐騒音:{}/5", sc.noise_resilience))
                    .child(format!("速度:{}/5", sc.speed))
                    .child(format!("軽量:{}/5", sc.lightness)),
            )
            .child(widgets::row().mt(px(4.)).flex_wrap().children(actions));
        if let (Some((url, skip)), true) = (repair, expanded) {
            card = card.child(self.repair_panel(m, url, skip, health_text, cx));
        }
        card.into_any_element()
    }

    fn repair_panel(
        &self,
        m: &ModelCatalogItemDto,
        url: Entity<InputState>,
        skip: bool,
        status: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let mirror = if m.mirror_urls.is_empty() {
            "自動ミラー: なし".to_string()
        } else {
            format!(
                "自動ミラー ({}件): {}",
                m.mirror_urls.len(),
                m.mirror_urls[0]
            )
        };
        let id = m.id.clone();
        let eid = |what: &str| ElementId::Name(format!("{what}-{id}").into());
        let (st_test, st_save, st_reset) =
            (self.store.clone(), self.store.clone(), self.store.clone());
        let (u_test, u_save) = (url.clone(), url.clone());
        let (id_test, id_save, id_reset, id_skip) =
            (id.clone(), id.clone(), id.clone(), id.clone());
        // .url-repair-box
        div()
            .mt(px(6.))
            .p(px(8.))
            .bg(gpui_kit::rgba(0x00000047))
            .border_1()
            .border_dashed()
            .border_color(t::border())
            .rounded(px(6.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(input(&url))
            .child(widgets::small_label().child(mirror))
            .child(widgets::checkbox_row(
                eid("skip"),
                "URL差し替え時はSHA-256検証をスキップ",
                skip,
                true,
                {
                    let this = cx.entity();
                    move |v, _, cx| {
                        let v = *v;
                        let id = id_skip.clone();
                        this.update(cx, |tab, cx| {
                            if let Some(f) = tab.repair.get_mut(&id) {
                                f.skip = v;
                            }
                            cx.notify();
                        })
                    }
                },
            ))
            .child(
                widgets::row()
                    .flex_wrap()
                    .child(widgets::button(
                        eid("urltest"),
                        "URL疎通テスト",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            let test = u_test.read(cx).value().trim().to_string();
                            let model_id = id_test.clone();
                            st_test.update(cx, |s, cx| {
                                s.url_health.insert(model_id.clone(), "診断中...".into());
                                s.send(ClientCommand::CheckModelUrl {
                                    model_id,
                                    test_url: (!test.is_empty()).then_some(test),
                                });
                                s.notify_main(cx);
                            })
                        },
                    ))
                    .child(widgets::button(
                        eid("urlsave"),
                        "修正を保存してダウンロード",
                        BtnKind::Primary,
                        true,
                        {
                            let this = cx.entity();
                            move |_, _, cx| {
                                let u = u_save.read(cx).value().trim().to_string();
                                if u.is_empty() {
                                    st_save.update(cx, |s, cx| {
                                        s.show_toast("URLを入力してください", ToastLevel::Error, cx)
                                    });
                                    return;
                                }
                                let model_id = id_save.clone();
                                let skip = this
                                    .read(cx)
                                    .repair
                                    .get(&model_id)
                                    .map(|f| f.skip)
                                    .unwrap_or(false);
                                st_save.update(cx, |s, _| {
                                    s.send(ClientCommand::SaveModelUrlOverride {
                                        model_id: model_id.clone(),
                                        primary_url: u,
                                        skip_sha256: skip,
                                    });
                                    s.send(ClientCommand::DownloadModel {
                                        model_id,
                                        custom_url: None,
                                        custom_filename: None,
                                    });
                                })
                            }
                        },
                    ))
                    .child(widgets::button(
                        eid("urlreset"),
                        "デフォルトURLに戻す",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            let model_id = id_reset.clone();
                            st_reset.update(cx, |s, _| {
                                s.send(ClientCommand::ResetModelUrlOverride { model_id })
                            })
                        },
                    )),
            )
            .child(widgets::small_label().child(status))
    }

    fn night_card(&self, cfg: &AppConfig, window: &Window, cx: &mut Context<Self>) -> Div {
        widgets::card()
            .child(widgets::card_title(
                "マイク冗長フォールバック & 夜間サイレントモード",
            ))
            .child(
                // <label style="display: block">文言<input>
                div()
                    .text_size(px(13.))
                    .child("フォールバック用予備マイク名（カンマ区切り・優先順）")
                    .child(input(&self.fallbacks.state)),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check(
                        "chkNightEnabled",
                        "夜間自動サイレント（TTS音量抑制・小声閾値）",
                        cfg.night_mode.enabled,
                        false,
                        |c, v| c.night_mode.enabled = v,
                    )),
            )
            .child(
                form_grid()
                    .mt(px(8.))
                    .child(field(
                        "開始時 (0-23時)",
                        self.num(
                            "nightStartHour",
                            &self.night_start,
                            NumSpec::new(Some(0.), Some(23.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "終了時 (0-23時)",
                        self.num(
                            "nightEndHour",
                            &self.night_end,
                            NumSpec::new(Some(0.), Some(23.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "夜間TTS音量倍率 (0.1〜1.0)",
                        self.num(
                            "nightTtsScale",
                            &self.night_scale,
                            NumSpec::new(Some(0.1), Some(1.), 0.05),
                            window,
                            cx,
                        ),
                    )),
            )
    }

    fn eco_card(&self, cfg: &AppConfig, window: &Window, cx: &mut Context<Self>) -> Div {
        let this = cx.entity();
        widgets::card()
            .child(widgets::card_title(
                "VRAM安全ウォッチャー / 省電力 & バックアップ",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check(
                        "chkVramWatchdog",
                        "VRAM高負荷時に自動軽量化（ゲームFPS保護）",
                        cfg.power_eco.vram_watchdog_enabled,
                        false,
                        |c, v| c.power_eco.vram_watchdog_enabled = v,
                    ))
                    .child(self.check(
                        "chkBatteryEco",
                        "バッテリー駆動時に自動Ecoモード（CPUスレッド制限）",
                        cfg.power_eco.auto_battery_eco,
                        false,
                        |c, v| c.power_eco.auto_battery_eco = v,
                    )),
            )
            .child(
                form_grid()
                    .mt(px(8.))
                    .child(field(
                        "VRAMしきい値 (%)",
                        self.num(
                            "vramThresholdPct",
                            &self.vram_pct,
                            NumSpec::new(Some(60.), Some(98.), 1.),
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "Eco時スレッド数",
                        self.num(
                            "ecoThreads",
                            &self.eco_threads,
                            NumSpec::new(Some(1.), Some(8.), 1.),
                            window,
                            cx,
                        ),
                    )),
            )
            .child(
                widgets::row()
                    .mt(px(10.))
                    .flex_wrap()
                    .child(self.send_btn(
                        "btnExportBackup",
                        "設定＆辞書バックアップ(JSON)",
                        BtnKind::Secondary,
                        || ClientCommand::ExportBackup,
                    ))
                    .child(widgets::button(
                        "btnImportBackup",
                        "バックアップから復元",
                        BtnKind::Secondary,
                        true,
                        move |_, window, cx| {
                            this.update(cx, |tab, cx| tab.import_backup(window, cx))
                        },
                    )),
            )
    }
}

fn opt_select(
    options: &[(&str, &str)],
    initial: &str,
    window: &mut Window,
    cx: &mut Context<SettingsTab>,
) -> Entity<OptSelect> {
    let items: Vec<Opt> = options.iter().map(|(v, l)| Opt::new(*v, *l)).collect();
    let state = new_opt_select(items, window, cx);
    let initial = initial.to_string();
    state.update(cx, |s, cx| s.set_selected_value(&initial, window, cx));
    state
}

/// `box-shadow: 0 0 0 1px 色`（枠の外側にもう 1px の輪）
fn ring(color: gpui_kit::Hsla) -> gpui_kit::BoxShadow {
    gpui_kit::BoxShadow {
        color,
        offset: gpui_kit::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: false,
    }
}

/// `linear-gradient(180deg, 緑の薄い色, var(--bg-darkest))`
fn gradient(top: u32) -> gpui_kit::Background {
    gpui_kit::linear_gradient(
        180.,
        gpui_kit::linear_color_stop(gpui_kit::rgba(top), 0.),
        gpui_kit::linear_color_stop(t::bg_darkest(), 1.),
    )
}

/// `<ul class="model-benefits">`（padding-left 16px / 11.5px / line-height 1.4 / 黒丸）
fn benefits(lines: &[String]) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(t::text())
        .line_height(relative(1.4))
        .children(lines.iter().map(|l| {
            div()
                .flex()
                .flex_row()
                .child(div().flex_none().w(px(16.)).pl(px(4.)).child("•"))
                .child(div().min_w_0().child(l.clone()))
        }))
}

impl Render for SettingsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let wide = window.viewport_size().width > px(760.);
        let grid2 = || {
            div()
                .grid()
                .grid_cols(if wide { 2 } else { 1 })
                .gap(px(14.))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                grid2()
                    .child(self.hotkey_card(cx))
                    .child(self.startup_card(&cfg, cx)),
            )
            .child(self.stt_card(window, cx))
            .child(self.http_asr_card(&cfg, cx))
            .child(self.pipeline_card(&cfg, window, cx))
            .child(self.llm_moved_card())
            .child(self.catalog_card(&cfg, window, cx))
            .child(
                grid2()
                    .child(self.night_card(&cfg, window, cx))
                    .child(self.eco_card(&cfg, window, cx)),
            )
    }
}
