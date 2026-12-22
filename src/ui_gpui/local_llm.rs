//! 「ローカルLLM補正」タブ（ui/index.html の #tab-local-llm）。
//! ①かんたんセットアップ（①推論サーバー + ②GGUFモデル）②モデル選択 & 接続・自動起動設定
//! ③ライブ誤字・空耳補正テスト。保存のタイミングは app.js と同じ（モデル選択・プリセット・
//! サーバー起動・補正テストのときだけ保存し、チェックや入力欄は次の保存でまとめて送る）。

use super::commands::{field, form_grid};
use super::dashboard::{input_select, new_opt_select, opts_for, Opt, OptSelect};
use super::dm_tts::parse_int_js;
use super::fields::{plain_input, set_text, text_of, ConfigField};
use super::store::{AppStore, ResultBox, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, input, pill, BtnKind, PillKind};
use crate::config::{AppConfig, SpeechStyle};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::InputState;
use gpui_kit::component::select::{SearchableVec, SelectEvent};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, relative, Context, Div, Entity, FontWeight, Subscription, Window};

const STYLES: &[(&str, &str)] = &[
    ("normal", "標準（誤字のみ最小修正）"),
    ("casual", "フレンド向けタメ口"),
    ("polite", "丁寧語（です・ます）"),
    ("game_short", "ゲーム通話向け簡潔"),
];

const AUTO_GGUF: &str = "自動（最初に検出した .gguf）";

fn style_str(s: SpeechStyle) -> &'static str {
    match s {
        SpeechStyle::Normal => "normal",
        SpeechStyle::Casual => "casual",
        SpeechStyle::Polite => "polite",
        SpeechStyle::GameShort => "game_short",
    }
}

fn style_from(s: &str) -> SpeechStyle {
    match s {
        "casual" => SpeechStyle::Casual,
        "polite" => SpeechStyle::Polite,
        "game_short" => SpeechStyle::GameShort,
        _ => SpeechStyle::Normal,
    }
}

fn selected(state: &Entity<OptSelect>, cx: &gpui_kit::App) -> String {
    state.read(cx).selected_value().cloned().unwrap_or_default()
}

/// 空欄なら既定値（app.js collect の `value.trim() || "既定"`）
fn or_default(v: &str, d: &str) -> String {
    let v = v.trim();
    if v.is_empty() {
        d.to_string()
    } else {
        v.to_string()
    }
}

pub struct LocalLlmTab {
    store: Entity<AppStore>,
    model_file: Entity<OptSelect>,
    style: Entity<OptSelect>,
    base_url: ConfigField,
    endpoint: ConfigField,
    model: ConfigField,
    timeout: ConfigField,
    exe: ConfigField,
    args: ConfigField,
    api_key: ConfigField,
    test_input: Entity<InputState>,
    seen_main_rev: u64,
    seen_config_rev: u64,
    seen_fields_rev: u64,
    seen_models_rev: u64,
    _subs: Vec<Subscription>,
}

impl LocalLlmTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let model_file = new_opt_select(vec![Opt::new("", AUTO_GGUF)], window, cx);
        model_file.update(cx, |s, cx| s.set_selected_value(&String::new(), window, cx));
        // app.js llmModelFileSelect の change: ファイル名からモデル識別子を入れて保存
        subs.push(cx.subscribe_in(
            &model_file,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, window, cx| {
                let SelectEvent::Confirm(v) = ev;
                let v = v.clone().unwrap_or_default();
                let lower = v.to_lowercase();
                let ident = if v.is_empty() {
                    None
                } else if lower.contains("4b") {
                    Some("qwen3-4b")
                } else if lower.contains("1.7b") {
                    Some("qwen3-1.7b")
                } else {
                    None
                };
                if let Some(id) = ident {
                    set_text(&this.model.state, id, window, cx);
                }
                this.store.update(cx, |s, cx| {
                    s.edit_config_and_save(
                        |c| {
                            c.stt.accuracy.llm.model_file = v;
                            if let Some(id) = ident {
                                c.stt.accuracy.llm.model = id.to_string();
                            }
                        },
                        cx,
                    )
                });
            },
        ));
        let style = new_opt_select(
            STYLES.iter().map(|(v, l)| Opt::new(*v, *l)).collect(),
            window,
            cx,
        );
        style.update(cx, |s, cx| {
            s.set_selected_value(&"normal".to_string(), window, cx)
        });
        subs.push(cx.subscribe_in(
            &style,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let st = style_from(v.as_deref().unwrap_or(""));
                // change に saveNow は付いていない（次の保存で送る）
                this.store.update(cx, |s, cx| {
                    s.edit_config(|c| c.stt.accuracy.llm.style = st, cx)
                });
            },
        ));

        macro_rules! cf {
            ($ph:expr, $masked:expr, $get:expr, $set:expr) => {
                ConfigField::new(&store, $ph, $masked, $get, $set, &mut subs, window, cx)
            };
        }
        let base_url = cf!(
            "http://127.0.0.1:8081",
            false,
            |c: &AppConfig| or_default(&c.stt.accuracy.llm.base_url, "http://127.0.0.1:8081"),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.base_url =
                or_default(v, "http://127.0.0.1:8081")
        );
        let endpoint = cf!(
            "/v1/chat/completions",
            false,
            |c: &AppConfig| or_default(&c.stt.accuracy.llm.endpoint_path, "/v1/chat/completions"),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.endpoint_path =
                or_default(v, "/v1/chat/completions")
        );
        let model = cf!(
            "qwen3-1.7b",
            false,
            |c: &AppConfig| or_default(&c.stt.accuracy.llm.model, "qwen3-1.7b"),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.model = or_default(v, "qwen3-1.7b")
        );
        let timeout = cf!(
            "",
            false,
            |c: &AppConfig| c.stt.accuracy.llm.timeout_ms.to_string(),
            |c: &mut AppConfig, v: &str| {
                c.stt.accuracy.llm.timeout_ms = match parse_int_js(v) {
                    Some(n) if n != 0 => n.max(0) as u64,
                    _ => 1800,
                }
            }
        );
        let exe = cf!(
            "自動検出（models\\llama-server\\llama-server.exe）",
            false,
            |c: &AppConfig| c.stt.accuracy.llm.server_exe_path.clone(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.server_exe_path = v.trim().to_string()
        );
        let args = cf!(
            "自動生成 (-m ... --port 8081 -ngl 99)",
            false,
            |c: &AppConfig| c.stt.accuracy.llm.server_args.clone(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.server_args = v.trim().to_string()
        );
        let api_key = cf!(
            "",
            true,
            |c: &AppConfig| c.stt.accuracy.llm.api_key.clone(),
            |c: &mut AppConfig, v: &str| c.stt.accuracy.llm.api_key = v.trim().to_string()
        );
        let test_input = plain_input("例: ばんだるかってミッド見よう", window, cx);

        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::LocalLlm)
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
            model_file,
            style,
            base_url,
            endpoint,
            model,
            timeout,
            exe,
            args,
            api_key,
            test_input,
            seen_main_rev: 0,
            seen_config_rev: 0,
            seen_fields_rev: 0,
            seen_models_rev: 0,
            _subs: subs,
        };
        this.seen_main_rev = this.store.read(cx).main_rev;
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rev, frev, mrev) = {
            let s = self.store.read(cx);
            (s.config_rev, s.fields_rev, s.stt_models_rev)
        };
        if mrev != self.seen_models_rev {
            self.seen_models_rev = mrev;
            let (models, cfg_llm_model) = {
                let s = self.store.read(cx);
                (
                    s.stt_models.clone(),
                    s.config
                        .as_ref()
                        .map(|c| c.stt.accuracy.llm.model_file.clone())
                        .filter(|v| !v.is_empty()),
                )
            };
            // app.js SttModels: 導入済み GGUF の一覧を作り直し、選択中のモデルを選ぶ
            // ConfigLoaded が先に届いて select に項目が無かった場合も model_file を復元する
            let prev = models
                .selected_llm_model
                .clone()
                .filter(|v| !v.is_empty())
                .or(cfg_llm_model)
                .unwrap_or_else(|| selected(&self.model_file, cx));
            let mut items = vec![Opt::new("", AUTO_GGUF)];
            items.extend(
                models
                    .llm_models
                    .iter()
                    .map(|m| Opt::new(m.clone(), m.clone())),
            );
            let keep = if models.llm_models.contains(&prev) {
                prev
            } else {
                String::new()
            };
            let list = opts_for(&self.model_file, items);
            self.model_file.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&keep, window, cx);
            });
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
        for f in [
            &self.base_url,
            &self.endpoint,
            &self.model,
            &self.timeout,
            &self.exe,
            &self.args,
            &self.api_key,
        ] {
            f.sync(&cfg, window, cx);
        }
        if config_changed {
            let llm = &cfg.stt.accuracy.llm;
            let st = style_str(llm.style).to_string();
            self.style
                .update(cx, |s, cx| s.set_selected_value(&st, window, cx));
            // app.js: model_file があるときだけ選び直す
            if !llm.model_file.is_empty() {
                let mf = llm.model_file.clone();
                self.model_file
                    .update(cx, |s, cx| s.set_selected_value(&mf, window, cx));
            }
        }
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        set: fn(&mut AppConfig, bool),
    ) -> impl IntoElement {
        let store = self.store.clone();
        widgets::checkbox_row(id, label, checked, false, move |v, _, cx| {
            let v = *v;
            store.update(cx, |s, cx| s.edit_config(|c| set(c, v), cx))
        })
    }

    fn check_save(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        set: fn(&mut AppConfig, bool),
    ) -> impl IntoElement {
        let store = self.store.clone();
        widgets::checkbox_row(id, label, checked, false, move |v, _, cx| {
            let v = *v;
            store.update(cx, |s, cx| s.edit_config_and_save(|c| set(c, v), cx))
        })
    }

    /// サーバー・モデルの取得ボタン（DownloadModel）
    fn download(
        &self,
        id: &'static str,
        label: String,
        kind: BtnKind,
        model_id: &'static str,
    ) -> impl IntoElement {
        let store = self.store.clone();
        widgets::button(id, label, kind, true, move |_, _, cx| {
            store.update(cx, |s, _| {
                s.send(ClientCommand::DownloadModel {
                    model_id: model_id.to_string(),
                    custom_url: None,
                    custom_filename: None,
                })
            })
        })
    }

    /// 接続先のプリセット（app.js btnLlmPreset*）
    fn preset(&mut self, which: u8, window: &mut Window, cx: &mut Context<Self>) {
        let (url, model, auto, toast) = match which {
            0 => (
                "http://127.0.0.1:8081",
                None,
                true,
                "llama-server プリセット (:8081) を適用しました",
            ),
            1 => (
                "http://127.0.0.1:11434",
                Some("qwen3:1.7b"),
                false,
                "Ollama プリセット (:11434) を適用しました",
            ),
            _ => (
                "http://127.0.0.1:1234",
                None,
                false,
                "LM Studio プリセット (:1234) を適用しました",
            ),
        };
        set_text(&self.base_url.state, url, window, cx);
        set_text(&self.endpoint.state, "/v1/chat/completions", window, cx);
        if let Some(m) = model {
            set_text(&self.model.state, m, window, cx);
        }
        self.store.update(cx, |s, cx| {
            s.edit_config_and_save(
                |c| {
                    let l = &mut c.stt.accuracy.llm;
                    l.base_url = url.to_string();
                    l.endpoint_path = "/v1/chat/completions".to_string();
                    if let Some(m) = model {
                        l.model = m.to_string();
                    }
                    l.auto_launch = auto;
                },
                cx,
            );
            s.show_toast(toast, ToastLevel::Ok, cx);
        });
    }

    fn test_sample(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = text_of(&self.test_input, cx).trim().to_string();
        let text = if typed.is_empty() {
            "ばんだるかってミッド見よう".to_string()
        } else {
            typed.clone()
        };
        if typed.is_empty() {
            set_text(&self.test_input, text.clone(), window, cx);
        }
        self.store.update(cx, |s, cx| {
            s.save_now();
            s.llm_sample = Some(ResultBox::info("ローカルLLMで補正中..."));
            s.send(ClientCommand::TestLlmSample { text });
            s.notify_main(cx);
        });
    }

    fn render_setup_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (badge, models, models_known, progress) = {
            let s = self.store.read(cx);
            (
                s.llm_badge.clone(),
                s.stt_models.clone(),
                s.stt_models_rev > 0,
                s.llm_progress.clone(),
            )
        };
        let has_server = models.has_server;
        let n = models.llm_models.len();
        let has_models = n > 0;
        // SttModels が届く前は index.html の初期表示
        let (rt, cnt, step1, step2, summary, summary_ok) = if models_known {
            let summary = if has_server && has_models {
                format!(
                    "✅ サーバー (llama-server) と モデル ({}) の両方が揃っています！下の「文脈補正する」にチェックを入れるか「LLMサーバーを起動」で即使えます。",
                    models.llm_models.join(", ")
                )
            } else if has_server {
                "⚠ ① llama-server は導入済みです。次は下のボタンから ② GGUFモデル (Qwen3-1.7B 等) を1つ取得してください（モデルなしでは動作しません）。".to_string()
            } else if has_models {
                format!(
                    "⚠ ② GGUFモデル ({n}件) は導入済みです。動かすには ① llama-server (推論サーバー) も導入してください（または Ollama / LM Studio を使用）。"
                )
            } else {
                "※ ① llama-server と ② GGUFモデルの両方を順に導入してください（外部の Ollama / LM Studio を使う場合は右のプリセットから切替可）。".to_string()
            };
            (
                if has_server {
                    ("① llama-server: 導入済み ✓".to_string(), PillKind::Ok)
                } else {
                    ("① llama-server: 未導入".to_string(), PillKind::Warn)
                },
                if has_models {
                    (format!("② GGUFモデル: 導入済み ({n}件)"), PillKind::Ok)
                } else {
                    ("② GGUFモデル: 0件 (未導入)".to_string(), PillKind::Warn)
                },
                if has_server {
                    ("① 導入済み ✓".to_string(), PillKind::Ok)
                } else {
                    ("① 未導入".to_string(), PillKind::Warn)
                },
                if has_models {
                    (format!("② 導入済み ✓ ({n}件)"), PillKind::Ok)
                } else {
                    ("② 未導入".to_string(), PillKind::Warn)
                },
                summary,
                has_server && has_models,
            )
        } else {
            (
                ("llama-server: 未確認".to_string(), PillKind::Plain),
                ("GGUFモデル: 0件".to_string(), PillKind::Plain),
                ("① 未導入".to_string(), PillKind::Warn),
                ("② 未導入".to_string(), PillKind::Warn),
                "※ 外部の Ollama / LM Studio を使う場合は ①② の自動導入は不要です（右のプリセットから切替可）。".to_string(),
                false,
            )
        };
        let ready = models_known && has_server && has_models;
        let step1_done = models_known && has_server;
        let step2_done = models_known && has_models;
        let has17 = models
            .llm_models
            .iter()
            .any(|m| m.to_lowercase().contains("1.7b"));
        let has4 = models
            .llm_models
            .iter()
            .any(|m| m.to_lowercase().contains("4b"));
        let (srv_label, srv_kind) = if models_known && has_server {
            ("✓ ① llama-server 導入済み (再取得)", BtnKind::Success)
        } else {
            (
                "① llama-server (Vulkan/CPU) を導入 (~38MB)",
                BtnKind::Primary,
            )
        };
        let (m17_label, m17_kind) = if models_known && has17 {
            ("✓ ② Qwen3-1.7B 導入済み (再取得)", BtnKind::Success)
        } else {
            ("② Qwen3-1.7B 軽量モデルを取得 (~1.1GB)", BtnKind::Secondary)
        };
        let (m4_label, m4_kind) = if models_known && has4 {
            ("✓ ② Qwen3-4B 導入済み (再取得)", BtnKind::Success)
        } else {
            ("② Qwen3-4B 高精度モデルを取得 (~2.4GB)", BtnKind::Secondary)
        };

        // .llm-prereq-steps（auto-fit, minmax(260px, 1fr)。prereq-box の左右 12px と枠を引く）
        let steps_w = widgets::card_inner_width(window) - 26.;
        let step_cols = widgets::auto_cols(steps_w, 260., 8.).min(2);
        let step =
            |done: bool, badge: (String, PillKind), title: &'static str, sub: &'static str| {
                div()
                    .bg(gpui_kit::rgba(0x0000003d))
                    .border_1()
                    .border_color(if done {
                        gpui_kit::rgba(0x23a55a8c).into()
                    } else {
                        t::border()
                    })
                    .rounded(px(6.))
                    .py(px(7.))
                    .px(px(9.))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.))
                    .child(pill(badge.0, badge.1))
                    .child(
                        div()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::BOLD).child(title))
                            .child(widgets::small_label().child(sub)),
                    )
            };
        let discover_store = self.store.clone();
        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .flex_wrap()
                    .child(widgets::card_title(
                        "ローカルLLM かんたんセットアップ（誤字・空耳・口調補正 / Vulkan・CPU対応）",
                    ))
                    .child(
                        widgets::row()
                            .gap(px(5.))
                            .flex_wrap()
                            .child(pill(badge.0, badge.1))
                            .child(pill(rt.0, rt.1))
                            .child(pill(cnt.0, cnt.1)),
                    ),
            )
            .child(widgets::hint(
                "認識結果をそのまま出力する前に、直前会話・辞書・ゲーム名・読み（モーラ）を踏まえてローカル LLM が自然な日本語へ補正します（クラウド送信ゼロ・CUDA不要・Radeon/GeForce/Intel/CPU対応）。",
            ))
            .child(
                // .llm-prereq-box（.ready は緑）
                div()
                    .mt(px(8.))
                    .py(px(10.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .when(ready, |d| {
                        d.bg(gpui_kit::rgba(0x23a55a1a)).border_color(gpui_kit::rgba(0x23a55a8c))
                    })
                    .when(!ready, |d| {
                        d.bg(gpui_kit::rgba(0x5865f217)).border_color(gpui_kit::rgba(0x5865f273))
                    })
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui_kit::rgb(0xe3e7ff))
                            .mb(px(6.))
                            .child("⚠ ローカルLLM補正を使うには「① 推論サーバー」と「② GGUFモデル」の両方が必要です"),
                    )
                    .child(
                        div()
                            .grid()
                            .grid_cols(step_cols as u16)
                            .gap(px(8.))
                            .child(step(
                                step1_done,
                                step1,
                                "① 推論サーバー (`llama-server`)",
                                "モデルを動かすエンジン本体です（サーバー単体では文字補正できません）",
                            ))
                            .child(step(
                                step2_done,
                                step2,
                                "② AI言語モデル (`.gguf` ファイル)",
                                "Qwen3-1.7B / 4B などの知識モデル（モデル単体では動かず ① が必須です）",
                            )),
                    )
                    .child(
                        widgets::small_label()
                            .mt(px(6.))
                            .text_color(if summary_ok {
                                gpui_kit::rgb(0xa7f3c8)
                            } else {
                                gpui_kit::rgb(0xf6c453)
                            })
                            .child(summary),
                    ),
            )
            .child(
                widgets::row()
                    .mt(px(10.))
                    .flex_wrap()
                    .child(self.download("btnDownloadLlamaServer", srv_label.into(), srv_kind, "llama-server-vulkan"))
                    .child(self.download("btnDownloadLlm17b", m17_label.into(), m17_kind, "qwen3-1.7b-llm"))
                    .child(self.download("btnDownloadLlm4b", m4_label.into(), m4_kind, "qwen3-4b-llm"))
                    .child(widgets::button(
                        "btnDiscoverLlmModels",
                        "最新LLM・llama-serverを自動探索",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            discover_store.update(cx, |s, cx| {
                                s.show_toast(
                                    "最新の llama-server と Qwen3 LLM モデルを自動探索中...",
                                    ToastLevel::Info,
                                    cx,
                                );
                                s.send(ClientCommand::DiscoverLatestModels { broken_model_id: None });
                            })
                        },
                    )),
            )
            .when_some(progress, |d, (text, pct)| {
                d.child(
                    div()
                        .mt(px(10.))
                        .child(widgets::small_label().child(text))
                        .child(
                            div()
                                .h(px(8.))
                                .mt(px(4.))
                                .rounded(px(6.))
                                .overflow_hidden()
                                .bg(gpui_kit::rgba(0xffffff14))
                                .child(div().h_full().w(relative(pct as f32 / 100.)).bg(t::accent())),
                        ),
                )
            })
    }
}

impl Render for LocalLlmTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let llm = &cfg.stt.accuracy.llm;
        let sample = self.store.read(cx).llm_sample.clone();
        let (st_test, st_launch) = (self.store.clone(), self.store.clone());
        let base_url = self.base_url.state.clone();

        let preset_btn =
            |id: &'static str, label: &'static str, which: u8, cx: &mut Context<Self>| {
                widgets::button(
                    id,
                    label,
                    BtnKind::Secondary,
                    true,
                    cx.listener(move |this, _, window, cx| this.preset(which, window, cx)),
                )
            };

        let connect_card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .flex_wrap()
                    .child(widgets::card_title("モデル選択 & 接続・自動起動設定"))
                    .child(
                        widgets::row()
                            .gap(px(5.))
                            .flex_wrap()
                            .child(preset_btn(
                                "btnLlmPresetLlamaServer",
                                "llama-server (:8081)",
                                0,
                                cx,
                            ))
                            .child(preset_btn("btnLlmPresetOllama", "Ollama (:11434)", 1, cx))
                            .child(preset_btn(
                                "btnLlmPresetLmStudio",
                                "LM Studio (:1234)",
                                2,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check_save(
                        "chkLlmEnabled",
                        "認識後の誤字・空耳をローカルLLMで文脈補正する",
                        llm.enabled,
                        |c, v| c.stt.accuracy.llm.enabled = v,
                    ))
                    .child(self.check(
                        "chkLlmAutoLaunch",
                        "有効時・起動時に llama-server を自動ヘッドレス起動する",
                        llm.auto_launch,
                        |c, v| c.stt.accuracy.llm.auto_launch = v,
                    ))
                    .child(self.check(
                        "chkLlmStopExit",
                        "VoxDrop 終了時に自動停止する",
                        llm.stop_on_exit,
                        |c, v| c.stt.accuracy.llm.stop_on_exit = v,
                    )),
            )
            .child(
                form_grid()
                    .child(field(
                        "導入済み GGUF モデル選択",
                        input_select(&self.model_file),
                    ))
                    .child(field("文体スタイル", input_select(&self.style)))
                    .child(field("LLM Base URL", input(&self.base_url.state)))
                    .child(field("Endpoint Path", input(&self.endpoint.state)))
                    .child(field(
                        "モデル識別子 (OpenAI / Ollama名)",
                        input(&self.model.state),
                    ))
                    .child(field(
                        "タイムアウト (ms)",
                        widgets::number_input(
                            "llmTimeoutMs",
                            &self.timeout.state,
                            widgets::NumSpec::new(Some(250.), Some(10000.), 1.),
                            None,
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "LLM実行ファイル (空欄で自動検出)",
                        input(&self.exe.state),
                    ))
                    .child(field(
                        "起動引数 (空欄で選択モデルから自動生成)",
                        input(&self.args.state),
                    ))
                    .child(field("API Key（任意）", input(&self.api_key.state))),
            )
            .child(
                widgets::row()
                    .mt(px(10.))
                    .flex_wrap()
                    .child(widgets::button(
                        "btnTestLlm",
                        "LLM接続テスト",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            let url = base_url.read(cx).value().trim().to_string();
                            st_test.update(cx, |s, _| {
                                s.send(ClientCommand::TestLlmCorrector {
                                    base_url: (!url.is_empty()).then_some(url),
                                })
                            })
                        },
                    ))
                    .child(widgets::button(
                        "btnLaunchLlm",
                        "LLMサーバーを起動",
                        BtnKind::Primary,
                        true,
                        move |_, _, cx| {
                            st_launch.update(cx, |s, _| {
                                s.save_now();
                                s.send(ClientCommand::LaunchLlmServer);
                            })
                        },
                    )),
            );

        let test_card = widgets::card()
            .child(widgets::card_title("ライブ誤字・空耳補正テスト"))
            .child(widgets::hint(
                "入力した文字列を現在の辞書・宛先・文体設定でローカル LLM に補正させ、動作と応答速度を確認します。",
            ))
            .child(
                widgets::row()
                    .mt(px(8.))
                    .child(div().flex_1().min_w_0().child(input(&self.test_input)))
                    .child(widgets::button(
                        "btnTestLlmSample",
                        "補正テスト実行",
                        BtnKind::Primary,
                        true,
                        cx.listener(|this, _, window, cx| this.test_sample(window, cx)),
                    )),
            )
            .when_some(sample, |d, r| d.child(widgets::result_box(r.text, r.err)));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(self.render_setup_card(window, cx))
            .child(connect_card)
            .child(test_card)
    }
}
