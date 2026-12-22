//! 「音声診断・モデル比較」タブ（ui/index.html の #tab-diagnostics）。
//! ①音声診断・推論デバイス & A/Bモデル比較 ②直近の発話診断 (最大5件)
//! ③録音WAVベンチマーク & 自動パラメータ探索 ④ローカル認識統計ダッシュボード。
//! 押したときに送るコマンドと箱の文言は ui/app.js の renderDiagnostics / renderBenchmarkCases /
//! renderStatsSummary と各イベントの処理と同じ。

use super::dashboard::{input_select, new_opt_select, opts_for, Opt, OptSelect};
use super::store::{AppStore, Bench3View, DialogAction, ResultBox, Tab, ToastLevel, TunerView};
use super::theme as t;
use super::widgets::{self, pill, BtnKind, PillKind};
use crate::ipc::ClientCommand;
use crate::stats::ThreeStageBenchmarkReport;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, relative, Context, Div, Entity, FontWeight, Hsla, Subscription, Window};
use std::collections::HashMap;

pub(super) const AB_ENGINES: &[(&str, &str)] = &[
    ("whisper-cpp", "whisper.cpp (Vulkan/CPU)"),
    ("haas-gguf", "Haas-ja-v1.5 (GGUF/CPU)"),
    ("sherpa-qwen3", "sherpa-onnx Qwen3-ASR (DirectML/CPU)"),
    ("sherpa-onnx", "sherpa-onnx (SenseVoice/Zipformer)"),
    ("local-http", "Local HTTP ASR"),
];

struct LearnForm {
    from: Entity<InputState>,
    to: Entity<InputState>,
    open: bool,
}

pub struct DiagnosticsTab {
    store: Entity<AppStore>,
    ab_engine: Entity<OptSelect>,
    ab_model: Entity<OptSelect>,
    ab_model_labels: Vec<String>,
    /// 発話診断カードごとの「誤認識を学習」の入力欄（一覧を描き直すと作り直す）
    learn: HashMap<u64, LearnForm>,
    seen_main_rev: u64,
    seen_models_rev: u64,
    seen_diag_rev: u64,
    _subs: Vec<Subscription>,
}

fn selected(state: &Entity<OptSelect>, cx: &gpui_kit::App) -> String {
    state.read(cx).selected_value().cloned().unwrap_or_default()
}

impl DiagnosticsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let ab_engine = new_opt_select(
            AB_ENGINES.iter().map(|(v, l)| Opt::new(*v, *l)).collect(),
            window,
            cx,
        );
        ab_engine.update(cx, |s, cx| {
            s.set_selected_value(&"whisper-cpp".to_string(), window, cx)
        });
        let ab_model = new_opt_select(vec![Opt::new("", "自動")], window, cx);
        ab_model.update(cx, |s, cx| s.set_selected_value(&String::new(), window, cx));
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::Diagnostics)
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
        let seen_main_rev = store.read(cx).main_rev;
        let mut this = Self {
            store,
            ab_engine,
            ab_model,
            ab_model_labels: vec!["自動".into()],
            learn: HashMap::new(),
            seen_main_rev,
            seen_models_rev: 0,
            seen_diag_rev: 0,
            _subs: subs,
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (models_rev, diag_rev) = {
            let s = self.store.read(cx);
            (s.stt_models_rev, s.diagnostics_rev)
        };
        if models_rev != self.seen_models_rev {
            self.seen_models_rev = models_rev;
            // app.js SttModels: 比較Whisperモデルの一覧を作り直し、選んでいた値を戻す
            let models = self.store.read(cx).stt_models.models.clone();
            let prev = selected(&self.ab_model, cx);
            let mut items = vec![Opt::new("", "自動")];
            items.extend(models.iter().map(|m| Opt::new(m.clone(), m.clone())));
            let keep = if models.contains(&prev) {
                prev
            } else {
                String::new()
            };
            let list = opts_for(&self.ab_model, items);
            self.ab_model.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&keep, window, cx);
            });
            self.ab_model_labels = std::iter::once("自動".to_string()).chain(models).collect();
        }
        if diag_rev != self.seen_diag_rev {
            self.seen_diag_rev = diag_rev;
            self.learn.clear();
        }
    }

    fn toggle_learn(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let initial = self
            .store
            .read(cx)
            .diagnostics
            .iter()
            .find(|d| d.id == id)
            .map(|d| {
                if !d.raw_text.is_empty() {
                    d.raw_text.clone()
                } else {
                    d.final_text.clone()
                }
            })
            .unwrap_or_default();
        let form = self.learn.entry(id).or_insert_with(|| LearnForm {
            from: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("誤認識ワード")
                    .default_value(initial)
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
        let Some(form) = self.learn.get_mut(&id) else {
            return;
        };
        let from = form.from.read(cx).value().trim().to_string();
        let to = form.to.read(cx).value().trim().to_string();
        if from.is_empty() || to.is_empty() {
            self.store.update(cx, |s, cx| {
                s.show_toast(
                    "誤認識ワードと正しい表記の両方を入力してください",
                    ToastLevel::Error,
                    cx,
                )
            });
            return;
        }
        form.open = false;
        self.store.update(cx, |s, _| {
            s.send(ClientCommand::QuickLearnCorrection { from, to })
        });
        cx.notify();
    }

    fn ab_compare(&mut self, id: u64, cx: &mut Context<Self>) {
        let engine = selected(&self.ab_engine, cx);
        let model_file = selected(&self.ab_model, cx);
        self.store.update(cx, |s, cx| {
            s.ab_results
                .insert(id, ResultBox::info("A/B 再推論を実行中..."));
            s.send(ClientCommand::AbCompareUtterance {
                id,
                engine,
                model_file,
            });
            s.notify_main(cx);
        });
    }

    fn render_header_card(&self, cx: &mut Context<Self>) -> Div {
        let (has_status, st) = {
            let s = self.store.read(cx);
            (s.has_status, s.status.clone())
        };
        // app.js StatusChanged の diagEngine / diagDevice / diagLastMs / diagLastRtf
        let (engine, device, last_ms, rtf) = if has_status {
            (
                format!(
                    "エンジン: {}",
                    if st.stt_engine.is_empty() {
                        "-"
                    } else {
                        &st.stt_engine
                    }
                ),
                format!(
                    "デバイス: {}",
                    if st.stt_device.is_empty() {
                        "-"
                    } else {
                        &st.stt_device
                    }
                ),
                format!(
                    "遅延: {}",
                    if st.last_infer_ms > 0 {
                        format!("{}ms", st.last_infer_ms)
                    } else {
                        "-".into()
                    }
                ),
                format!(
                    "RTF: {}",
                    if st.last_infer_ms > 0 {
                        format!("{:.2}", st.last_rtf)
                    } else {
                        "-".into()
                    }
                ),
            )
        } else {
            (
                "エンジン: -".into(),
                "デバイス: -".into(),
                "遅延: -".into(),
                "RTF: -".into(),
            )
        };
        let store = self.store.clone();
        let engine_w = widgets::auto_select_width(AB_ENGINES.iter().map(|(_, l)| *l));
        let model_w = widgets::auto_select_width(self.ab_model_labels.iter().map(|s| s.as_str()));
        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .flex_wrap()
                    .child(widgets::card_title("音声診断・推論デバイス & A/Bモデル比較"))
                    .child(
                        widgets::row()
                            .flex_wrap()
                            .child(pill(engine, PillKind::Plain))
                            .child(pill(device, PillKind::Plain))
                            .child(pill(last_ms, PillKind::Plain))
                            .child(pill(rtf, PillKind::Plain)),
                    ),
            )
            .child(widgets::hint(
                "直近5件の発話音声をメモリに保持し、マイク入力品質の確認・音声再生・他エンジンでのA/B再推論・ワンクリック辞書学習を行えます。",
            ))
            .child(
                widgets::row()
                    .mt(px(10.))
                    .flex_wrap()
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child("A/B比較エンジン:")
                            .child(
                                div()
                                    .w(px(engine_w))
                                    .text_color(t::text())
                                    .child(input_select(&self.ab_engine)),
                            ),
                    )
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child("比較Whisperモデル:")
                            .child(
                                div()
                                    .w(px(model_w))
                                    .text_color(t::text())
                                    .child(input_select(&self.ab_model)),
                            ),
                    )
                    .child(widgets::button(
                        "btnClearDiagnostics",
                        "診断履歴クリア",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| store.update(cx, |s, _| s.send(ClientCommand::ClearDiagnostics)),
                    )),
            )
    }

    fn render_diag_list(&self, cx: &mut Context<Self>) -> Div {
        let (items, ab) = {
            let s = self.store.read(cx);
            (s.diagnostics.clone(), s.ab_results.clone())
        };
        let mut list = div().flex().flex_col().gap(px(10.));
        if items.is_empty() {
            list = list.child(widgets::empty_state(
                "まだ診断データがありません。発話するとここに録音時間・ピークdBFS・推論時間・RTFが表示されます。",
            ));
        }
        for item in items {
            let id = item.id;
            let mut stats = vec![
                item.timestamp.clone(),
                format!("長さ: {:.2}s", item.duration_sec),
                format!("ピーク: {:.1} dBFS", item.peak_dbfs),
                format!("推論: {}ms", item.infer_ms),
                format!("RTF: {:.2}", item.rtf),
                format!(
                    "デバイス: {}",
                    if item.device_name.is_empty() {
                        "-"
                    } else {
                        &item.device_name
                    }
                ),
                format!(
                    "エンジン: {}",
                    if item.engine_label.is_empty() {
                        "-"
                    } else {
                        &item.engine_label
                    }
                ),
            ];
            if let Some(sim) = item.speaker_similarity {
                stats.push(format!("話者類似度: {:.2}", sim));
            }
            let store_play = self.store.clone();
            let store_bench = self.store.clone();
            let bench_default = if !item.final_text.is_empty() {
                item.final_text.clone()
            } else {
                item.raw_text.clone()
            };
            let form = self
                .learn
                .get(&id)
                .filter(|f| f.open)
                .map(|f| (f.from.clone(), f.to.clone()));
            list = list.child(
                // .diag-item
                div()
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(7.))
                    .py(px(10.))
                    .px(px(12.))
                    .child(
                        // .diag-stats
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(6.))
                            .mb(px(6.))
                            .children(stats.into_iter().map(|s| pill(s, PillKind::Plain))),
                    )
                    .child(diag_text_row(format!(
                        "生認識: {}",
                        if item.raw_text.is_empty() { "(空)" } else { &item.raw_text }
                    )))
                    .child(diag_text_row(format!(
                        "整形後: {}",
                        if item.final_text.is_empty() { "(なし)" } else { &item.final_text }
                    )))
                    .child(
                        widgets::row()
                            .mt(px(6.))
                            .flex_wrap()
                            .child(widgets::button(
                                ("diagPlay", id as usize),
                                "▶ 再生",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    store_play.update(cx, |s, _| s.send(ClientCommand::ReplayUtterance { id }))
                                },
                            ))
                            .child(widgets::button(
                                ("diagAb", id as usize),
                                "⚖ A/B再推論",
                                BtnKind::Primary,
                                true,
                                cx.listener(move |this, _, _, cx| this.ab_compare(id, cx)),
                            ))
                            .child(widgets::button(
                                ("diagLearn", id as usize),
                                "誤認識を学習",
                                BtnKind::Secondary,
                                true,
                                cx.listener(move |this, _, window, cx| this.toggle_learn(id, window, cx)),
                            ))
                            .child(widgets::button(
                                ("diagBench", id as usize),
                                "ベンチ保存",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    let d = bench_default.clone();
                                    store_bench.update(cx, |s, cx| {
                                        s.open_dialog(
                                            "正解テキスト（期待する文字起こし結果）を入力してください:",
                                            Some(d),
                                            DialogAction::SaveBench(id),
                                            cx,
                                        )
                                    })
                                },
                            )),
                    )
                    .when_some(form, |d, (from, to)| {
                        d.child(
                            // .quick-learn-row
                            div()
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
                                .child(div().w(px(160.)).child(Input::new(&from).text_size(px(13.))))
                                .child(widgets::small_label().child("→"))
                                .child(div().w(px(160.)).child(Input::new(&to).text_size(px(13.))))
                                .child(widgets::button(
                                    ("diagLearnSave", id as usize),
                                    "辞書に登録",
                                    BtnKind::Success,
                                    true,
                                    cx.listener(move |this, _, _, cx| this.submit_learn(id, cx)),
                                )),
                        )
                    })
                    .when_some(ab.get(&id).cloned(), |d, r| d.child(widgets::result_box(r.text, r.err))),
            );
        }
        widgets::card()
            .child(widgets::card_title("直近の発話診断 (最大5件)"))
            .child(list)
    }

    fn render_bench_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (tuner, bench_result, bench3, cases) = {
            let s = self.store.read(cx);
            (
                s.tuner.clone(),
                s.bench_result.clone(),
                s.bench3.clone(),
                s.bench_cases.clone(),
            )
        };
        let (s1, s2, s3) = (self.store.clone(), self.store.clone(), self.store.clone());
        let mut card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title("録音WAVベンチマーク & 自動パラメータ探索"))
                    .child(
                        widgets::row()
                            .flex_wrap()
                            .child(widgets::button(
                                "btnRunBenchmark",
                                "一括テスト実行",
                                BtnKind::Primary,
                                true,
                                move |_, _, cx| {
                                    s1.update(cx, |s, cx| {
                                        s.bench_result = Some(ResultBox::info("ベンチマーク一括テストを実行中..."));
                                        s.send(ClientCommand::RunBenchmarkSuite);
                                        s.notify_main(cx);
                                    })
                                },
                            ))
                            .child(widgets::button(
                                "btnRunThreeStageBench",
                                "3段階 補正効果比較 (生/非LLM/LLM)",
                                BtnKind::Success,
                                true,
                                move |_, _, cx| {
                                    s2.update(cx, |s, cx| {
                                        s.bench3 = Some(Bench3View::Running(
                                            "Stage 1 (生STT) → Stage 2 (非LLM) → Stage 3 (ローカルLLM) を計測中...".into(),
                                        ));
                                        s.send(ClientCommand::RunThreeStageBenchmark);
                                        s.notify_main(cx);
                                    })
                                },
                            ))
                            .child(widgets::button(
                                "btnRunAutoTuner",
                                "最適パラメータ探索",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    s3.update(cx, |s, cx| {
                                        s.tuner = Some(TunerView::Running("最適パラメータを探索中...".into()));
                                        s.send(ClientCommand::RunAutoTuner);
                                        s.notify_main(cx);
                                    })
                                },
                            )),
                    ),
            )
            .child(widgets::hint(
                "発話診断カードの「ベンチ保存」で正解テキスト付きのテスト音声を保存し、EQ/Debox/WSOLA/Beamや「生STT vs 非LLM vs ローカルLLM」のCER%比較を自動評価できます。",
            ));

        // #autoTunerProposalBox
        match tuner {
            Some(TunerView::Running(text)) => card = card.child(widgets::result_box(text, false)),
            Some(TunerView::Proposal(p)) => {
                let dpdf_db = p.best_dpdfnet_db;
                let debox = p.best_room_debox_strength;
                let wsola = if p.best_wsola_rate != 0.0 {
                    p.best_wsola_rate
                } else {
                    1.0
                };
                let beam = if p.best_beam_size != 0 {
                    p.best_beam_size
                } else {
                    3
                };
                let text = format!(
                    "提案 ({}件評価 / 一致 {:.1}%): EQ={:.2}, Debox={:.2}, WSOLA={:.2}x, Beam={}, DPDFNet={}dB",
                    p.tested_cases,
                    p.avg_similarity * 100.0,
                    p.best_eq_strength,
                    debox,
                    wsola,
                    beam,
                    dpdf_db
                );
                let store = self.store.clone();
                card = card.child(
                    widgets::result_box("", false)
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .child(text)
                        .child(widgets::button(
                            "btnApplyTuner",
                            "この設定を適用",
                            BtnKind::Primary,
                            true,
                            move |_, _, cx| {
                                store.update(cx, |s, _| {
                                    s.send(ClientCommand::ApplyAutoTuner {
                                        eq_strength: p.best_eq_strength,
                                        wsola_rate: p.best_wsola_rate,
                                        beam_size: p.best_beam_size,
                                        dpdfnet_db: Some(dpdf_db),
                                        room_debox_strength: Some(debox),
                                    })
                                })
                            },
                        )),
                );
            }
            None => {}
        }
        if let Some(r) = bench_result {
            card = card.child(widgets::result_box(r.text, r.err));
        }
        match bench3 {
            Some(Bench3View::Running(text)) => card = card.child(bench3_box().child(text)),
            Some(Bench3View::Report(r)) => card = card.child(render_bench3(&r, window)),
            None => {}
        }
        // #benchCasesList（届くまでは空）
        if let Some(cases) = cases {
            let mut list = div().mt(px(8.));
            if cases.is_empty() {
                list = list.child(widgets::empty_state(
                    "保存されたベンチマーク音声はありません",
                ));
            }
            for c in cases {
                let store = self.store.clone();
                let id = c.id.clone();
                list = list.child(
                    // .bench-item.row.space-between
                    widgets::row()
                        .justify_between()
                        .bg(t::bg_darkest())
                        .border_1()
                        .border_color(t::border())
                        .rounded(px(6.))
                        .py(px(8.))
                        .px(px(10.))
                        .mb(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .items_baseline()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::BOLD)
                                                .child(c.label.clone()),
                                        )
                                        .child(
                                            widgets::small_label()
                                                .child(format!("({:.2}s)", c.duration_sec)),
                                        ),
                                )
                                .child(
                                    widgets::small_label()
                                        .child(format!("期待: {}", c.expected_text)),
                                ),
                        )
                        .child(widgets::button(
                            gpui_kit::ElementId::Name(format!("benchDel-{}", c.id).into()),
                            "削除",
                            BtnKind::Danger,
                            true,
                            move |_, _, cx| {
                                let id = id.clone();
                                store.update(cx, |s, _| {
                                    s.send(ClientCommand::DeleteBenchmarkCase { id })
                                })
                            },
                        )),
                );
            }
            card = card.child(list);
        }
        card
    }

    fn render_stats_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let stats = self.store.read(cx).stats.clone();
        let (s1, s2) = (self.store.clone(), self.store.clone());
        let mut card = widgets::card().child(
            widgets::row()
                .justify_between()
                .child(widgets::card_title("ローカル認識統計ダッシュボード"))
                .child(
                    widgets::row()
                        .child(widgets::button(
                            "btnRefreshStats",
                            "更新",
                            BtnKind::Secondary,
                            true,
                            move |_, _, cx| s1.update(cx, |s, _| s.send(ClientCommand::GetStats)),
                        ))
                        .child(widgets::button(
                            "btnResetStats",
                            "リセット",
                            BtnKind::Danger,
                            true,
                            move |_, _, cx| {
                                s2.update(cx, |s, cx| {
                                    s.open_dialog(
                                        "認識統計データをリセットしますか？",
                                        None,
                                        DialogAction::ResetStats,
                                        cx,
                                    )
                                })
                            },
                        )),
                ),
        );
        if let Some(s) = stats {
            // .stats-grid は .grid-2 の片側のカードの中（auto-fit, minmax(150px, 1fr)）
            let inner = if window.viewport_size().width > px(760.) {
                (widgets::card_inner_width(window) + 34. - 14.) / 2. - 34.
            } else {
                widgets::card_inner_width(window)
            };
            let cols = widgets::auto_cols(inner, 150., 8.).min(3);
            let kpi = |label: &'static str, val: String| {
                div()
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(6.))
                    .py(px(8.))
                    .px(px(10.))
                    .child(widgets::small_label().child(label))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui_kit::rgb(0xffffff))
                            .child(val),
                    )
            };
            let engines: Vec<String> = s
                .engines
                .iter()
                .map(|(k, v)| {
                    let avg = if v.utterances > 0 {
                        (v.total_infer_ms as f64 / v.utterances as f64).round() as u64
                    } else {
                        0
                    };
                    format!("{} ({}): {}回 / 平均{}ms", k, v.device, v.utterances, avg)
                })
                .collect();
            let tops = s
                .top_misrecognitions
                .iter()
                .map(|(l, c)| format!("{l} ({c}回)"))
                .collect::<Vec<_>>()
                .join(" / ");
            card = card
                .child(
                    div()
                        .grid()
                        .grid_cols(cols as u16)
                        .gap(px(8.))
                        .mt(px(8.))
                        .child(kpi("総発話回数", s.total_utterances.to_string()))
                        .child(kpi("取り消し率", format!("{:.1}%", s.cancel_rate_pct)))
                        .child(kpi("平均推論時間", format!("{} ms", s.avg_infer_ms))),
                )
                .child(
                    widgets::small_label()
                        .mt(px(8.))
                        .child(div().font_weight(FontWeight::BOLD).child("エンジン別統計:"))
                        .when(engines.is_empty(), |d| d.child("-"))
                        .children(engines.into_iter().map(|e| div().child(e))),
                )
                .child(
                    widgets::small_label()
                        .mt(px(6.))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(4.))
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child("よくある修正ワード:"),
                        )
                        .child(if tops.is_empty() {
                            "なし".to_string()
                        } else {
                            tops
                        }),
                );
        }
        card
    }
}

/// .diag-text-row（13px / margin 3px 0）
fn diag_text_row(text: String) -> Div {
    div().text_size(px(13.)).my(px(3.)).child(text)
}

/// .bench3-box
fn bench3_box() -> Div {
    div()
        .bg(t::bg_darkest())
        .border_1()
        .border_color(t::border())
        .rounded(px(8.))
        .py(px(10.))
        .px(px(12.))
        .mt(px(8.))
        .mb(px(10.))
        .text_size(px(12.))
}

/// .bench3-table のマス 1 つ分
struct Cell {
    text: String,
    head: bool,
    tone: Option<String>,
}

fn cell(text: String, head: bool, tone: Option<&str>) -> Cell {
    Cell {
        text,
        head,
        tone: tone.map(str::to_string),
    }
}

/// 文字の幅のおおよそ（全角 1・半角 0.55）
fn text_units(s: &str) -> f32 {
    s.chars()
        .map(|c| if (c as u32) < 0x2000 { 0.55 } else { 1.0 })
        .sum()
}

/// 表の列の幅（table-layout: auto のように、列のいちばん長い中身の割合で分ける。1 列は 8% 以上）
fn column_fractions(cols: usize, cells: &[Cell]) -> Vec<f32> {
    let mut widths = vec![1f32; cols];
    for (i, c) in cells.iter().enumerate() {
        let w = &mut widths[i % cols];
        *w = w.max(text_units(&c.text) + 1.0);
    }
    let total: f32 = widths.iter().sum();
    let mut fr: Vec<f32> = widths.iter().map(|w| (w / total).max(0.08)).collect();
    let sum: f32 = fr.iter().sum();
    for f in fr.iter_mut() {
        *f /= sum;
    }
    fr
}

/// .bench3-table（border-collapse / マスは border 1px・padding 5px 6px・上揃え / th は太字で薄い背景）
fn table(cols: u16, cells: Vec<Cell>) -> Div {
    let cols = cols as usize;
    let fr = column_fractions(cols, &cells);
    let mut rows: Vec<Div> = Vec::new();
    for (i, c) in cells.into_iter().enumerate() {
        if i % cols == 0 {
            rows.push(div().flex().flex_row().w_full());
        }
        let (bg, fg): (Option<Hsla>, Option<Hsla>) = match (c.head, c.tone.as_deref()) {
            (true, _) => (
                Some(gpui_kit::rgba(0xffffff0a).into()),
                Some(t::text_muted()),
            ),
            (false, Some("improved")) => (
                Some(gpui_kit::rgba(0x23a55a29).into()),
                Some(gpui_kit::rgb(0xb7f5cf).into()),
            ),
            (false, Some("regressed")) => (
                Some(gpui_kit::rgba(0xed42452e).into()),
                Some(gpui_kit::rgb(0xffb8b8).into()),
            ),
            _ => (None, None),
        };
        let el = div()
            .w(relative(fr[i % cols]))
            .border_r_1()
            .border_b_1()
            .border_color(t::border())
            .py(px(5.))
            .px(px(6.))
            .min_w_0()
            .when_some(bg, |d, c| d.bg(c))
            .when_some(fg, |d, c| d.text_color(c))
            .when(c.head, |d| d.font_weight(FontWeight::BOLD))
            .child(c.text);
        let last = rows.pop().unwrap();
        rows.push(last.child(el));
    }
    div()
        .flex()
        .flex_col()
        .w_full()
        .mt(px(8.))
        .text_size(px(11.5))
        .border_l_1()
        .border_t_1()
        .border_color(t::border())
        .children(rows)
}

/// app.js ThreeStageBenchmarkResult の箱（見出し + バッジ / 助言 / 集計表 / ケース別の表）
fn render_bench3(r: &ThreeStageBenchmarkReport, _window: &Window) -> Div {
    let mut summary = vec![
        cell("段階".into(), true, None),
        cell("平均CER (低いほど正確)".into(), true, None),
        cell("完全一致率".into(), true, None),
        cell("平均処理時間".into(), true, None),
        cell("改善 / 維持 / 改悪".into(), true, None),
    ];
    let rows = [
        (
            "1. 生STT出力",
            r.avg_raw_cer,
            r.raw_exact_pct,
            r.avg_raw_ms,
            "ベースライン".to_string(),
        ),
        (
            "2. 非LLM補正後",
            r.avg_non_llm_cer,
            r.non_llm_exact_pct,
            r.avg_non_llm_ms,
            format!(
                "+{} / ={} / -{}",
                r.non_llm_improved, r.non_llm_unchanged, r.non_llm_regressed
            ),
        ),
        (
            "3. ローカルLLM補正後",
            r.avg_llm_cer,
            r.llm_exact_pct,
            r.avg_llm_ms,
            format!(
                "+{} / ={} / -{}",
                r.llm_improved, r.llm_unchanged, r.llm_regressed
            ),
        ),
    ];
    for (name, cer, exact, ms, delta) in rows {
        summary.push(cell(name.into(), false, None));
        summary.push(cell(format!("{:.1}%", cer), false, None));
        summary.push(cell(format!("{:.0}%", exact), false, None));
        summary.push(cell(format!("{ms} ms"), false, None));
        summary.push(cell(delta, false, None));
    }
    let mut boxed = bench3_box()
        .child(
            widgets::row()
                .gap(px(4.))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .child("3段階効果測定レポート"),
                )
                .child(if r.llm_available {
                    pill("ローカルLLM計測済", PillKind::Ok)
                } else {
                    pill("LLM未起動(バイパス)", PillKind::Warn)
                }),
        )
        // <p class="hint" style="margin: 6px 0">
        .child(widgets::hint(r.advice.clone()).mt(px(6.)).mb(px(6.)))
        .child(table(5, summary));
    if !r.cases.is_empty() {
        let mut cells = vec![
            cell("ケース / 正解".into(), true, None),
            cell("1. 生STT".into(), true, None),
            cell("2. 非LLM".into(), true, None),
            cell("3. LLM".into(), true, None),
        ];
        for c in &r.cases {
            cells.push(cell(
                format!("{}: {}", c.label, c.expected_text),
                false,
                None,
            ));
            cells.push(cell(
                format!("{} (CER {:.1}%)", c.raw_text, c.raw_cer),
                false,
                None,
            ));
            cells.push(cell(
                format!("{} (CER {:.1}%)", c.non_llm_text, c.non_llm_cer),
                false,
                Some(c.non_llm_delta.as_str()),
            ));
            cells.push(cell(
                format!("{} (CER {:.1}%)", c.llm_text, c.llm_cer),
                false,
                Some(c.llm_delta.as_str()),
            ));
        }
        boxed = boxed.child(table(4, cells));
    }
    boxed
}

impl Render for DiagnosticsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = window.viewport_size().width > px(760.);
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(self.render_header_card(cx))
            .child(self.render_diag_list(cx))
            .child(
                // .grid-2
                div()
                    .grid()
                    .grid_cols(if wide { 2 } else { 1 })
                    .gap(px(14.))
                    .child(self.render_bench_card(window, cx))
                    .child(self.render_stats_card(window, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{cell, column_fractions};

    #[test]
    fn table_columns_follow_content() {
        let cells = vec![
            cell("段階".into(), true, None),
            cell("平均CER (低いほど正確)".into(), true, None),
            cell("1. 生STT出力".into(), false, None),
            cell("2.0%".into(), false, None),
        ];
        let fr = column_fractions(2, &cells);
        assert!((fr.iter().sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(fr[1] > fr[0]);
        assert!(fr.iter().all(|f| *f >= 0.07));
    }
}
