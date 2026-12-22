//! 「DM読み上げ (VOICEVOX)」タブ（ui/index.html の #tab-dm-tts）。
//! ①VOICEVOX 連携（接続・話者・4 スライダー・テスト読み上げ・Mecari）②通知フィルタ・整形
//! ③読み上げる時間帯 ④通知検知デバッグログ（デバッグ表示が ON のときだけ）。
//! 保存のタイミングは ui/app.js と同じ: チェックと select は即保存、スライダーは離したとき、
//! 文字の入力欄は次の保存でまとめて（時間帯だけは入力欄を離れたとき / Enter で保存）。

use super::dashboard::{
    input_select, label_value, new_opt_select, opts_for, range, Opt, OptSelect,
};
use super::fields::{join_csv, split_csv, text_of, ConfigField};
use super::store::{AppStore, Tab};
use super::theme as t;
use super::widgets::{self, input, pill, BtnKind, PillKind};
use crate::config::AppConfig;
use crate::ipc::ClientCommand;
use crate::read_schedule::ReadTimeRange;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, SelectEvent};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, Context, Div, Entity, FontWeight, SharedString, Subscription, Window,
};

const DEFAULT_TEMPLATE: &str = "{sender}さんから。{message}";
const DEFAULT_BASE_URL: &str = "http://127.0.0.1:50021";
const SCHEDULE_HINT: &str =
    "開始の時刻は含み、終了の時刻は含みません。開始と終了が同じなら一日中です。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Scale {
    Speed,
    Volume,
    Pitch,
    Intonation,
}

const SCALES: [(Scale, f32, f32, f32, f32); 4] = [
    // index.html の min / max / step / value
    (Scale::Speed, 0.5, 2.0, 0.05, 1.15),
    (Scale::Volume, 0.0, 2.0, 0.05, 1.0),
    (Scale::Pitch, -0.15, 0.15, 0.01, 0.0),
    (Scale::Intonation, 0.0, 2.0, 0.05, 1.0),
];

pub struct DmTtsTab {
    store: Entity<AppStore>,
    fields: Vec<ConfigField>,
    base_url: Entity<InputState>,
    exe_path: Entity<InputState>,
    schedule: Entity<InputState>,
    test_text: Entity<InputState>,
    speaker: Entity<OptSelect>,
    sliders: Vec<(Scale, Entity<SliderState>)>,
    /// 時間帯の入力欄を最後に保存したときの中身（change イベントは中身が変わったときだけ）
    schedule_saved: String,
    seen_main_rev: u64,
    seen_config_rev: u64,
    seen_fields_rev: u64,
    seen_speakers_rev: u64,
    _subs: Vec<Subscription>,
}

/// parseInt(value, 10)（前後の空白を飛ばし、先頭の符号と数字だけ読む）
pub fn parse_int_js(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let mut chars = s.char_indices().peekable();
    let mut end = 0;
    if let Some((_, c)) = chars.peek() {
        if *c == '-' || *c == '+' {
            end = 1;
            chars.next();
        }
    }
    let digits_start = end;
    for (i, c) in chars {
        if c.is_ascii_digit() {
            end = i + 1;
        } else {
            break;
        }
    }
    if end == digits_start {
        return None;
    }
    s[..end].parse().ok()
}

/// app.js normHhmm
pub fn norm_hhmm(t: &str) -> Option<String> {
    let t = t.trim();
    let (h, m) = t.split_once([':', '：'])?;
    let (h, m) = (h.trim(), m.trim());
    if h.is_empty() || h.len() > 2 || !h.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if m.len() != 2 || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hv: u32 = h.parse().ok()?;
    let mv: u32 = m.parse().ok()?;
    if mv >= 60 || hv * 60 + mv > 1440 {
        return None;
    }
    Some(format!("{hv:02}:{m}"))
}

/// app.js parseScheduleRanges → (読めた時間帯, 読めなかった部分)
pub fn parse_schedule(text: &str) -> (Vec<ReadTimeRange>, Vec<String>) {
    let mut ranges = Vec::new();
    let mut bad = Vec::new();
    for part in split_csv(text) {
        let pieces: Vec<&str> = part.split(['-', '~', '〜', '～']).collect();
        let parsed = if pieces.len() == 2 {
            norm_hhmm(pieces[0]).zip(norm_hhmm(pieces[1]))
        } else {
            None
        };
        match parsed {
            Some((start, end)) => ranges.push(ReadTimeRange { start, end }),
            None => bad.push(part),
        }
    }
    (ranges, bad)
}

fn format_schedule(ranges: &[ReadTimeRange]) -> String {
    ranges
        .iter()
        .map(|r| format!("{}-{}", r.start, r.end))
        .collect::<Vec<_>>()
        .join(", ")
}

/// app.js updateScheduleHint
fn schedule_hint(text: &str, enabled: bool) -> String {
    let (ranges, bad) = parse_schedule(text);
    if !bad.is_empty() {
        format!(
            "読めない時間帯があります（無視されます）: {}。例: 09:00-12:00",
            bad.join(", ")
        )
    } else if enabled && ranges.is_empty() {
        "時間帯が空のため、時間の制限なしで読み上げます。".into()
    } else {
        SCHEDULE_HINT.into()
    }
}

/// `.form-grid`（2 列 / gap 10px 14px）
fn form_grid2() -> Div {
    div().grid().grid_cols(2).gap_y(px(10.)).gap_x(px(14.))
}

/// `.form-grid label`（縦並び / gap 5px / 12px / muted）
fn field2(label: impl IntoElement, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .min_w_0()
        .text_size(px(12.))
        .text_color(t::text_muted())
        .child(label)
        .child(
            div()
                .text_color(t::text())
                .text_size(px(13.))
                .child(control),
        )
}

/// `.toggle-grid`
fn toggle_grid() -> Div {
    div().flex().flex_col().gap(px(8.))
}

fn number_field(
    store: &Entity<AppStore>,
    placeholder: &'static str,
    get: fn(&AppConfig) -> String,
    set: fn(&mut AppConfig, &str),
    subs: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<DmTtsTab>,
) -> ConfigField {
    ConfigField::new(store, placeholder, false, get, set, subs, window, cx)
}

impl DmTtsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let s = &store;
        // 設定に直結する入力欄（app.js collectConfigFromUi の discord_tts と同じ既定値の扱い）
        let fields = vec![
            ConfigField::new(
                s,
                "{sender}さんから。{message}",
                false,
                |c| c.discord_tts.template.clone(),
                |c, v| {
                    c.discord_tts.template = if v.is_empty() {
                        DEFAULT_TEMPLATE.into()
                    } else {
                        v.to_string()
                    }
                },
                &mut subs,
                window,
                cx,
            ),
            number_field(
                s,
                "",
                |c| c.discord_tts.max_chars.to_string(),
                |c, v| {
                    c.discord_tts.max_chars = match parse_int_js(v) {
                        Some(n) if n != 0 => n.max(0) as usize,
                        _ => 80,
                    }
                },
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "URL省略",
                false,
                |c| c.discord_tts.url_replacement.clone(),
                |c, v| {
                    c.discord_tts.url_replacement = if v.is_empty() {
                        "URL省略".into()
                    } else {
                        v.to_string()
                    }
                },
                &mut subs,
                window,
                cx,
            ),
            number_field(
                s,
                "",
                |c| c.discord_tts.dedup_window_ms.to_string(),
                |c, v| c.discord_tts.dedup_window_ms = parse_int_js(v).unwrap_or(0).max(0) as u64,
                &mut subs,
                window,
                cx,
            ),
            number_field(
                s,
                "",
                |c| c.discord_tts.max_queue_size.to_string(),
                |c, v| {
                    c.discord_tts.max_queue_size = match parse_int_js(v) {
                        Some(n) if n != 0 => n.max(1) as usize,
                        _ => 5,
                    }
                },
                &mut subs,
                window,
                cx,
            ),
            number_field(
                s,
                "",
                |c| c.discord_tts.echo_guard_tail_ms.to_string(),
                |c, v| {
                    c.discord_tts.echo_guard_tail_ms = parse_int_js(v).unwrap_or(0).max(0) as u64
                },
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "例: Taro, Hanako",
                false,
                |c| join_csv(&c.discord_tts.allow_senders),
                |c, v| c.discord_tts.allow_senders = split_csv(v),
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "例: BotName, SpamUser",
                false,
                |c| join_csv(&c.discord_tts.block_senders),
                |c, v| c.discord_tts.block_senders = split_csv(v),
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "http://127.0.0.1:50021",
                false,
                |c| c.discord_tts.voicevox.base_url.clone(),
                |c, v| {
                    let v = v.trim();
                    c.discord_tts.voicevox.base_url = if v.is_empty() {
                        DEFAULT_BASE_URL.into()
                    } else {
                        v.to_string()
                    }
                },
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "自動検出（%APPDATA%\\voicevox\\...\\run.exe）",
                false,
                |c| c.discord_tts.voicevox.exe_path.clone(),
                |c, v| c.discord_tts.voicevox.exe_path = v.trim().to_string(),
                &mut subs,
                window,
                cx,
            ),
            ConfigField::new(
                s,
                "例: 09:00-12:00, 20:00-02:00",
                false,
                |c| format_schedule(&c.discord_tts.read_schedule.ranges),
                |c, v| c.discord_tts.read_schedule.ranges = parse_schedule(v).0,
                &mut subs,
                window,
                cx,
            ),
        ];
        let base_url = fields[8].state.clone();
        let exe_path = fields[9].state.clone();
        let schedule = fields[10].state.clone();

        // 時間帯: 入力中はヒントだけ更新、入力欄を離れたとき / Enter で保存（change イベント）
        subs.push(cx.subscribe_in(
            &schedule,
            window,
            |this, state, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => cx.notify(),
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    let now = state.read(cx).value().to_string();
                    if now != this.schedule_saved {
                        this.schedule_saved = now;
                        this.store.update(cx, |s, _| s.save_now());
                    }
                }
                _ => {}
            },
        ));

        let test_text = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("テスト読み上げテキスト...")
                .default_value("テスト読み上げです")
        });

        let speaker = new_opt_select(
            vec![Opt::new("3", "ずんだもん（ノーマル） [ID: 3]")],
            window,
            cx,
        );
        subs.push(cx.subscribe_in(
            &speaker,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(Some(v)) = ev else {
                    return;
                };
                let id = parse_int_js(v).unwrap_or(0).max(0) as u32;
                this.store.update(cx, |s, cx| {
                    s.edit_config_and_save(|c| c.discord_tts.voicevox.speaker_id = id, cx)
                });
            },
        ));

        let mut sliders = Vec::new();
        for (id, min, max, step, value) in SCALES {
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
                            this.store.update(cx, |s, cx| {
                                s.edit_config_and_save(
                                    |c| {
                                        let vv = &mut c.discord_tts.voicevox;
                                        match id {
                                            Scale::Speed => vv.speed_scale = v,
                                            Scale::Volume => vv.volume_scale = v,
                                            Scale::Pitch => vv.pitch_scale = v,
                                            Scale::Intonation => vv.intonation_scale = v,
                                        }
                                    },
                                    cx,
                                )
                            });
                        }
                    },
                ),
            );
            sliders.push((id, state));
        }

        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::DmTts)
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
            fields,
            base_url,
            exe_path,
            schedule,
            test_text,
            speaker,
            sliders,
            schedule_saved: String::new(),
            seen_main_rev,
            seen_config_rev: 0,
            seen_fields_rev: 0,
            seen_speakers_rev: 0,
            _subs: subs,
        };
        this.sync(window, cx);
        this
    }

    fn slider(&self, id: Scale) -> &Entity<SliderState> {
        &self
            .sliders
            .iter()
            .find(|(s, _)| *s == id)
            .expect("slider")
            .1
    }

    fn slider_value(&self, id: Scale, cx: &gpui_kit::App) -> f32 {
        self.slider(id).read(cx).value().end()
    }

    /// app.js applyConfigToUi（discord_tts 部分）と VoicevoxSpeakersResult
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rev, frev, srev) = {
            let s = self.store.read(cx);
            (s.config_rev, s.fields_rev, s.speakers_rev)
        };
        let config_changed = rev != self.seen_config_rev;
        let fields_changed = frev != self.seen_fields_rev;
        let speakers_changed = srev != self.seen_speakers_rev;
        if !config_changed && !fields_changed && !speakers_changed {
            return;
        }
        let (cfg, speakers) = {
            let s = self.store.read(cx);
            (
                s.config.clone(),
                if config_changed || speakers_changed {
                    s.voicevox_speakers.clone()
                } else {
                    Vec::new()
                },
            )
        };
        let Some(cfg) = cfg else { return };
        if config_changed || fields_changed {
            self.seen_config_rev = rev;
            self.seen_fields_rev = frev;
            for f in &self.fields {
                f.sync(&cfg, window, cx);
            }
            self.schedule_saved = text_of(&self.schedule, cx);
        }
        if config_changed {
            let vv = &cfg.discord_tts.voicevox;
            for (id, v) in [
                (Scale::Speed, vv.speed_scale),
                (Scale::Volume, vv.volume_scale),
                (Scale::Pitch, vv.pitch_scale),
                (Scale::Intonation, vv.intonation_scale),
            ] {
                self.slider(id)
                    .clone()
                    .update(cx, |s, cx| s.set_value(v, window, cx));
            }
        }
        if config_changed || srev != self.seen_speakers_rev {
            self.seen_speakers_rev = srev;
            // app.js renderVoicevoxSpeakerSelect
            let target = cfg.discord_tts.voicevox.speaker_id.to_string();
            let mut items = Vec::new();
            if !speakers.is_empty() {
                let mut matched = false;
                for sp in &speakers {
                    let v = sp.id.to_string();
                    matched |= v == target;
                    items.push(Opt::new(
                        v,
                        format!("{}（{}） [ID: {}]", sp.name, sp.style_name, sp.id),
                    ));
                }
                if !matched {
                    items.push(Opt::new(
                        target.clone(),
                        format!("カスタム話者 [ID: {target}]"),
                    ));
                }
            } else {
                items.push(Opt::new(
                    target.clone(),
                    format!("話者 ID: {target}（「接続確認 / 話者更新」で一覧取得）"),
                ));
            }
            let list = opts_for(&self.speaker, items);
            self.speaker.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&target, window, cx);
            });
        }
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        bold: bool,
        set: fn(&mut AppConfig, bool),
        after: Option<ClientCommand>,
    ) -> impl IntoElement {
        let store = self.store.clone();
        let row = widgets::checkbox_row(id, label, checked, false, move |v, _, cx| {
            let v = *v;
            let after = after.clone();
            store.update(cx, |s, cx| {
                s.edit_config_and_save(|c| set(c, v), cx);
                if let Some(cmd) = after {
                    s.send(cmd);
                }
            })
        });
        if bold {
            row.font_weight(FontWeight::BOLD)
        } else {
            row
        }
    }

    fn render_voicevox_card(&self, cfg: &AppConfig, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let tts = &cfg.discord_tts;
        let vv = &tts.voicevox;
        let (conn, conn_kind) = store.tts_conn.clone();
        let (speaking, speaking_kind) = store.tts_speaking.clone();
        let mecari = store.mecari;
        let progress = store.mecari_progress.clone();
        let preview = store.mecari_preview.clone();
        let speaker_id = vv.speaker_id;

        let s_refresh = self.store.clone();
        let s_detect = self.store.clone();
        let s_stop = self.store.clone();
        let s_install = self.store.clone();
        let base_url = self.base_url.clone();
        let test_text = self.test_text.clone();
        let test_text2 = self.test_text.clone();
        let s_test = self.store.clone();
        let s_preview = self.store.clone();

        // Mecari の状態（app.js renderMecariStatus。状態が届くまでは「確認中」）
        let (badge, badge_kind, install_disabled, install_hidden, preview_disabled) = match mecari {
            None => (
                "Mecari: 確認中".to_string(),
                PillKind::Plain,
                false,
                false,
                false,
            ),
            Some(m) if m.installing => (
                "Mecari: ダウンロード中".into(),
                PillKind::Active,
                true,
                false,
                !m.installed,
            ),
            Some(m) if !m.installed => {
                ("Mecari: 未導入".into(), PillKind::Warn, false, false, true)
            }
            Some(m) if m.loaded => (
                format!("Mecari: 使用中 ({:.0}MB)", m.memory_mb),
                PillKind::Ok,
                false,
                true,
                false,
            ),
            Some(_) => ("Mecari: 導入済み".into(), PillKind::Ok, false, true, false),
        };

        let sv = |id| format!("{:.2}", self.slider_value(id, cx));
        let card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title("Discord DM 自動読み上げ（VOICEVOX 連携）"))
                    .child(
                        widgets::row()
                            .gap(px(5.))
                            .child(pill(conn, conn_kind))
                            .child(pill(speaking, speaking_kind)),
                    ),
            )
            .child(div().mt(px(6.)).child(self.check(
                "chkTtsEnabled",
                "Discord のデスクトップ通知を検知して VOICEVOX で自動読み上げする（デフォルト: OFF）",
                tts.enabled,
                true,
                |c, v| c.discord_tts.enabled = v,
                None,
            )))
            .child(widgets::hint(
                "Windows 通知（おやすみモード中・最小化中含む）および Discord UI Automation で新着を検知します（Discord 規約準拠・プロセス注入なし）。",
            ))
            .child(
                toggle_grid()
                    .mt(px(8.))
                    .child(self.check(
                        "chkTtsAutoLaunch",
                        "VOICEVOX を自動でバックグラウンド起動する（ウィンドウを出さずに裏で実行）",
                        vv.auto_launch,
                        false,
                        |c, v| c.discord_tts.voicevox.auto_launch = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsStopOnExit",
                        "VoxDrop 終了時に、自動起動した VOICEVOX も自動で終了する",
                        vv.stop_on_exit,
                        false,
                        |c, v| c.discord_tts.voicevox.stop_on_exit = v,
                        None,
                    )),
            )
            .child(
                form_grid2()
                    .mt(px(12.))
                    .child(field2(
                        "VOICEVOX ENGINE URL",
                        widgets::row()
                            .gap(px(5.))
                            .child(div().flex_1().min_w_0().child(input(&self.base_url)))
                            .child(widgets::button(
                                "btnVoicevoxRefresh",
                                "接続確認 / 話者更新",
                                BtnKind::Primary,
                                true,
                                move |_, _, cx| {
                                    let raw = text_of(&base_url, cx).trim().to_string();
                                    let url = if raw.is_empty() { DEFAULT_BASE_URL.to_string() } else { raw };
                                    s_refresh.update(cx, |s, _| {
                                        s.save_now();
                                        s.send(ClientCommand::VoicevoxCheckHealth {
                                            base_url: Some(url.clone()),
                                        });
                                        s.send(ClientCommand::VoicevoxGetSpeakers { base_url: Some(url) });
                                    })
                                },
                            )),
                    ))
                    .child(field2(
                        "VOICEVOX 実行ファイル（空欄で run.exe 自動検出）",
                        widgets::row()
                            .gap(px(5.))
                            .child(div().flex_1().min_w_0().child(input(&self.exe_path)))
                            .child(widgets::button(
                                "btnVoicevoxDetect",
                                "自動検出",
                                BtnKind::Secondary,
                                true,
                                move |_, _, cx| {
                                    s_detect.update(cx, |s, _| s.send(ClientCommand::VoicevoxDetectPath))
                                },
                            )),
                    ))
                    .child(field2(
                        widgets::row()
                            .gap(px(4.))
                            .child("話者（キャラクター・スタイル）")
                            .child(widgets::hint_inline(format!("ID: {speaker_id}"))),
                        input_select(&self.speaker),
                    )),
            )
            .child(
                form_grid2()
                    .mt(px(10.))
                    .child(field2(label_value("話速 (speedScale): ", sv(Scale::Speed), ""), range(self.slider(Scale::Speed))))
                    .child(field2(label_value("音量 (volumeScale): ", sv(Scale::Volume), ""), range(self.slider(Scale::Volume))))
                    .child(field2(label_value("音高 (pitchScale): ", sv(Scale::Pitch), ""), range(self.slider(Scale::Pitch))))
                    .child(field2(
                        label_value("抑揚 (intonationScale): ", sv(Scale::Intonation), ""),
                        range(self.slider(Scale::Intonation)),
                    )),
            )
            .child(
                widgets::row()
                    .mt(px(12.))
                    .child(div().flex_1().min_w_0().child(input(&self.test_text)))
                    .child(widgets::button(
                        "btnTtsTestSpeak",
                        "テスト読み上げ",
                        BtnKind::Success,
                        true,
                        move |_, _, cx| {
                            let text = text_of(&test_text, cx);
                            s_test.update(cx, |s, _| {
                                s.save_now();
                                s.send(ClientCommand::VoicevoxTestSpeak { text: Some(text) });
                            })
                        },
                    ))
                    .child(widgets::button(
                        "btnTtsStop",
                        "読み上げ停止",
                        BtnKind::Danger,
                        true,
                        move |_, _, cx| s_stop.update(cx, |s, _| s.send(ClientCommand::TtsStop)),
                    )),
            )
            .child(
                toggle_grid()
                    .mt(px(12.))
                    .child(self.check(
                        "chkTtsSlangNormalize",
                        "Discord の略語を読みやすく直す（www→わら、gg→じーじー、afk→離席、vc→ぶいしー など）",
                        tts.slang_normalize,
                        false,
                        |c, v| c.discord_tts.slang_normalize = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsUseMecari",
                        "Mecari で読みとアクセントを予測してから読み上げる（試験的・うまくいかない文は通常の読み上げに戻ります）",
                        tts.use_mecari,
                        false,
                        |c, v| c.discord_tts.use_mecari = v,
                        Some(ClientCommand::MecariGetStatus),
                    ))
                    .child(self.check(
                        "chkTtsBackupVoice",
                        "VOICEVOX が使えないときは、内蔵の予備の声で読み上げる（初回だけ声のデータ 約 10MB を取得します）",
                        tts.backup_voice,
                        false,
                        |c, v| c.discord_tts.backup_voice = v,
                        None,
                    )),
            )
            .child(
                widgets::row()
                    .mt(px(8.))
                    .child(pill(badge, badge_kind))
                    .when(!install_hidden, |r| {
                        r.child(widgets::native_button(
                            "btnMecariInstall",
                            "Mecari を導入（約 25MB）",
                            install_disabled,
                            move |_, _, cx| {
                                s_install.update(cx, |s, cx| {
                                    s.mecari_progress = Some(("ダウンロードを始めています...".into(), 0));
                                    s.send(ClientCommand::MecariInstall);
                                    s.notify_main(cx);
                                })
                            },
                        ))
                    })
                    .child(widgets::native_button(
                        "btnMecariPreview",
                        "読みを確認",
                        preview_disabled,
                        move |_, _, cx| {
                            let text = text_of(&test_text2, cx);
                            s_preview.update(cx, |s, cx| {
                                s.save_now();
                                s.mecari_preview = "読みを予測しています...".into();
                                s.send(ClientCommand::MecariPreview { text });
                                s.notify_main(cx);
                            })
                        },
                    )),
            );
        let card = match progress {
            Some((text, pct)) => card.child(
                div()
                    .mt(px(8.))
                    .child(widgets::small_label().child(text))
                    // .countdown-track / .countdown-fill
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .mt(px(6.))
                            .bg(t::bg_darkest())
                            .rounded_full()
                            .overflow_hidden()
                            .child(div().h_full().w(relative(pct as f32 / 100.)).bg(t::amber())),
                    ),
            ),
            None => card,
        };
        card.child(
            widgets::small_label()
                .mt(px(6.))
                .child(SharedString::from(preview)),
        )
    }

    fn render_filter_card(&self, cfg: &AppConfig, window: &Window, cx: &gpui_kit::App) -> Div {
        let tts = &cfg.discord_tts;
        let f = &self.fields;
        widgets::card()
            .child(widgets::card_title("通知フィルタ・テキスト整形・エコー防止"))
            .child(
                toggle_grid()
                    .child(self.check(
                        "chkTtsDmOnly",
                        "DM のみ読み上げる（サーバーチャンネル通知を除外）",
                        tts.dm_only,
                        false,
                        |c, v| c.discord_tts.dm_only = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsReadWithoutWinNotif",
                        "おやすみモード中・Discordが画面に映っていない／最小化中でも、通知DB＋画面監視で DM を自動読み上げする",
                        tts.read_without_windows_notifications,
                        false,
                        |c, v| c.discord_tts.read_without_windows_notifications = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsReadSender",
                        "送信者名を読み上げる（例: 「たろうさんから。こんにちは」）",
                        tts.read_sender_name,
                        false,
                        |c, v| c.discord_tts.read_sender_name = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsPauseStt",
                        "読み上げ中は VoxDrop の音声入力を一時停止する（スピーカー音のエコー誤送信防止・推奨）",
                        tts.pause_stt_while_speaking,
                        false,
                        |c, v| c.discord_tts.pause_stt_while_speaking = v,
                        None,
                    ))
                    .child(self.check(
                        "chkTtsDebugLog",
                        "Windows トースト通知の検知ログを下に表示する（デバッグ用）",
                        tts.debug_log_toasts,
                        false,
                        |c, v| c.discord_tts.debug_log_toasts = v,
                        None,
                    )),
            )
            .child(
                form_grid2()
                    .mt(px(12.))
                    .child(field2("読み上げテンプレート（{sender} / {message}）", input(&f[0].state)))
                    .child(field2("最大読み上げ文字数（超過時は「以下略」）", widgets::number_input("ttsMaxChars", &f[1].state, widgets::NumSpec::new(Some(10.), Some(300.), 1.), None, window, cx)))
                    .child(field2("URL の置換テキスト", input(&f[2].state)))
                    .child(field2("重複通知スキップ時間 (ms)", widgets::number_input("ttsDedupMs", &f[3].state, widgets::NumSpec::new(Some(0.), Some(30000.), 1.), None, window, cx)))
                    .child(field2("最大キュー件数（超過時は古い通知を破棄）", widgets::number_input("ttsMaxQueue", &f[4].state, widgets::NumSpec::new(Some(1.), Some(30.), 1.), None, window, cx)))
                    .child(field2("再生終了後のエコー防止余白 (ms)", widgets::number_input("ttsEchoTailMs", &f[5].state, widgets::NumSpec::new(Some(0.), Some(2000.), 1.), None, window, cx)))
                    .child(field2("許可する送信者（カンマ区切り・空欄で全員）", input(&f[6].state)))
                    .child(field2("除外する送信者（カンマ区切り）", input(&f[7].state))),
            )
    }

    fn render_schedule_card(&self, cfg: &AppConfig, cx: &mut Context<Self>) -> Div {
        let enabled = cfg.discord_tts.read_schedule.enabled;
        let hint = schedule_hint(&text_of(&self.schedule, cx), enabled);
        widgets::card()
            .child(widgets::card_title("読み上げる時間帯"))
            .child(self.check(
                "chkTtsSchedule",
                "決めた時間帯だけ読み上げる（時間外に届いた DM は読み上げずにスキップ・デフォルト: OFF）",
                enabled,
                false,
                |c, v| c.discord_tts.read_schedule.enabled = v,
                None,
            ))
            .child(form_grid2().mt(px(10.)).child(field2(
                "時間帯（PC の時刻・カンマ区切りで複数可・日付またぎ可）",
                input(&self.schedule),
            )))
            .child(widgets::hint(hint))
    }

    fn render_debug_card(&self, cx: &mut Context<Self>) -> Div {
        let logs = self.store.read(cx).toast_debug.clone();
        let s_clear = self.store.clone();
        let list = if logs.is_empty() {
            vec![widgets::empty_state("通知を待機しています...").into_any_element()]
        } else {
            logs.into_iter()
                .enumerate()
                .map(|(i, (text, time))| {
                    // .history-item
                    div()
                        .id(("tts-debug-item", i))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .bg(t::bg_darkest())
                        .border_1()
                        .border_color(t::border())
                        .rounded(px(6.))
                        .py(px(7.))
                        .px(px(10.))
                        .hover(|s| s.border_color(t::accent()))
                        .child(div().min_w_0().child(text))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(t::text_muted())
                                .child(time),
                        )
                        .into_any_element()
                })
                .collect()
        };
        widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title("通知検知デバッグログ"))
                    .child(widgets::button(
                        "btnClearToastDebug",
                        "ログクリア",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            s_clear.update(cx, |s, cx| {
                                s.toast_debug.clear();
                                s.notify_main(cx);
                            })
                        },
                    )),
            )
            .child(
                // .history-list（最大 220px で縦スクロール）
                div()
                    .id("ttsDebugList")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .mt(px(8.))
                    .children(list),
            )
    }
}

impl Render for DmTtsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let debug = cfg.discord_tts.debug_log_toasts;
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(self.render_voicevox_card(&cfg, cx))
            .child(self.render_filter_card(&cfg, window, cx))
            .child(self.render_schedule_card(&cfg, cx))
            .when(debug, |d| d.child(self.render_debug_card(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_parse_int() {
        assert_eq!(parse_int_js(" 42abc"), Some(42));
        assert_eq!(parse_int_js("-3"), Some(-3));
        assert_eq!(parse_int_js("abc"), None);
        assert_eq!(parse_int_js(""), None);
        assert_eq!(parse_int_js("1.9"), Some(1));
    }

    #[test]
    fn schedule() {
        assert_eq!(norm_hhmm("9:00").as_deref(), Some("09:00"));
        assert_eq!(norm_hhmm(" 24 ： 00 ").as_deref(), Some("24:00"));
        assert_eq!(norm_hhmm("24:01"), None);
        assert_eq!(norm_hhmm("12:60"), None);
        assert_eq!(norm_hhmm("123:00"), None);
        let (r, bad) = parse_schedule("09:00-12:00, 20:00〜02:00、x");
        assert_eq!(format_schedule(&r), "09:00-12:00, 20:00-02:00");
        assert_eq!(bad, vec!["x".to_string()]);
        assert_eq!(
            schedule_hint("", true),
            "時間帯が空のため、時間の制限なしで読み上げます。"
        );
        assert_eq!(schedule_hint("", false), SCHEDULE_HINT);
    }
}
