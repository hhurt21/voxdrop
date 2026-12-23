//! 「安全ガード・自動化」タブ（ui/index.html の #tab-guard）。
//! ①送信方式 ②対象プロセス限定ガード ③Windows 自動化の動作確認 ④送信前カウントダウン
//! ⑤ゲーム別自動プロファイル。保存のタイミングは app.js と同じ（change に saveNow が付いている部品だけすぐ保存）。

use super::commands::{field, form_grid};
use super::dashboard::{input_select, new_opt_select, Opt, OptSelect};
use super::dm_tts::parse_int_js;
use super::fields::{gen_id, join_csv, plain_input, set_text, split_csv, text_of, ConfigField};
use super::store::{target_display_name, AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, input, rich_text, BtnKind, Seg};
use crate::config::{AppConfig, DictionaryEntry, GameProfile, SendMethod, SpeechStyle};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::select::{SearchableVec, SelectEvent};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, Context, Entity, Subscription, Window};

const SEND_METHODS: &[(&str, &str)] = &[
    ("auto_paste", "標準: 自動貼り付け＋送信（SendInput で完全ハンズフリー）"),
    ("window_message", "SendInput不使用（PostMessage送信）: SendInputを使わず Win32 PostMessage＋UIAフォーカスで直接送信（アンチチート推奨）"),
    ("safe_when_game_active", "ゲーム中セーフ: ゲーム最前面時は SendInput を止め Webhook/Bot またはクリップボードコピーに切替"),
    ("no_send_input", "完全セーフ: SendInput・マウス移動を一切使わない（Webhook/Bot裏送信 ＋ DM等はクリップボードコピーのみ）"),
];

const GP_SEND_METHODS: &[(&str, &str)] = &[
    ("", "デフォルト設定を使用"),
    ("auto_paste", "標準 (SendInput 貼り付け)"),
    (
        "window_message",
        "ウィンドウメッセージ送信 (DirectInput干渉回避)",
    ),
    ("safe_when_game_active", "Discord最前面時のみ自動送信"),
    ("no_send_input", "自動キー送信なし (クリップボードのみ)"),
];

const GP_STYLES: &[(&str, &str)] = &[
    ("", "全体設定を使用"),
    ("normal", "標準（誤字のみ最小修正）"),
    ("casual", "フレンド向けタメ口チャット"),
    ("polite", "丁寧語（です・ます）"),
    ("game_short", "ゲーム通話向け簡潔報告"),
];

/// serde の名前（"auto_paste" など）
fn enum_str<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn enum_from<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    if s.is_empty() {
        return None;
    }
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

/// parseFloat（前後の空白を飛ばし、先頭の数として読める所まで）
pub fn parse_float_js(s: &str) -> Option<f32> {
    let s = s.trim_start();
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    let mut end = i;
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > start {
            end = j;
        }
    }
    s[..end].parse().ok()
}

/// app.js formatProfileDictText / parseProfileDictText
fn format_profile_dict(dict: &[DictionaryEntry]) -> String {
    dict.iter()
        .map(|d| format!("{}={}", d.from, d.to))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse_profile_dict(txt: &str) -> Vec<DictionaryEntry> {
    txt.split('\n')
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty())
        .filter_map(|l| {
            let idx = l.find('=')?;
            if idx == 0 {
                return None;
            }
            let from = l[..idx].trim().to_string();
            let to = l[idx + 1..].trim().to_string();
            (!from.is_empty()).then_some(DictionaryEntry { from, to })
        })
        .collect()
}

fn opt_select(
    options: &[(&str, &str)],
    window: &mut Window,
    cx: &mut Context<GuardTab>,
) -> Entity<OptSelect> {
    let items: Vec<Opt> = options.iter().map(|(v, l)| Opt::new(*v, *l)).collect();
    let first = options[0].0.to_string();
    let state = new_opt_select(items, window, cx);
    state.update(cx, |s, cx| s.set_selected_value(&first, window, cx));
    state
}

fn selected(state: &Entity<OptSelect>, cx: &gpui_kit::App) -> String {
    state.read(cx).selected_value().cloned().unwrap_or_default()
}

pub struct GuardTab {
    store: Entity<AppStore>,
    send_method: Entity<OptSelect>,
    allowed: ConfigField,
    clipboard_delay: ConfigField,
    countdown_ms: ConfigField,
    countdown_saved: String,
    test_text: Entity<InputState>,
    test_delay: Entity<InputState>,
    // ゲーム別プロファイルのフォーム
    gp_edit_id: Option<String>,
    gp_name: Entity<InputState>,
    gp_processes: Entity<InputState>,
    gp_send: Entity<OptSelect>,
    gp_style: Entity<OptSelect>,
    gp_x: Entity<InputState>,
    gp_y: Entity<InputState>,
    gp_opacity: Entity<InputState>,
    gp_dict: Entity<TextareaState>,
    seen_main_rev: u64,
    seen_config_rev: u64,
    _subs: Vec<Subscription>,
}

impl GuardTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let send_method = opt_select(SEND_METHODS, window, cx);
        subs.push(cx.subscribe_in(
            &send_method,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<Opt>>, _, cx| {
                let SelectEvent::Confirm(v) = ev;
                let m = v
                    .as_deref()
                    .and_then(enum_from::<SendMethod>)
                    .unwrap_or(SendMethod::AutoPaste);
                this.store.update(cx, |s, cx| {
                    s.edit_config_and_save(|c| c.guard.send_method = m, cx)
                });
            },
        ));
        // 許可プロセス・クリップボード復元待機は次の保存で（change は付いていない）
        let allowed = ConfigField::new(
            &store,
            "",
            false,
            |c| join_csv(&c.guard.allowed_processes),
            |c, v| c.guard.allowed_processes = split_csv(v),
            &mut subs,
            window,
            cx,
        );
        let clipboard_delay = ConfigField::new(
            &store,
            "",
            false,
            |c| c.guard.clipboard_restore_delay_ms.to_string(),
            |c, v| {
                c.guard.clipboard_restore_delay_ms = match parse_int_js(v) {
                    Some(n) if n != 0 => n.max(0) as u64,
                    _ => 80,
                }
            },
            &mut subs,
            window,
            cx,
        );
        // 待機時間は入力欄を離れたとき / Enter で保存（change）
        let countdown_ms = ConfigField::new(
            &store,
            "",
            false,
            |c| c.send_countdown.duration_ms.to_string(),
            |c, v| {
                let n = match parse_int_js(v) {
                    Some(n) if n != 0 => n,
                    _ => 1500,
                };
                c.send_countdown.duration_ms = n.clamp(300, 5000) as u64;
            },
            &mut subs,
            window,
            cx,
        );
        subs.push(cx.subscribe_in(
            &countdown_ms.state,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let now = state.read(cx).value().to_string();
                    if now != this.countdown_saved {
                        this.countdown_saved = now;
                        this.store.update(cx, |s, _| s.save_now());
                    }
                }
            },
        ));
        let test_text =
            cx.new(|cx| InputState::new(window, cx).default_value("VoxDrop テスト入力"));
        let test_delay = cx.new(|cx| InputState::new(window, cx).default_value("3"));

        let gp_send = opt_select(GP_SEND_METHODS, window, cx);
        let gp_style = opt_select(GP_STYLES, window, cx);
        let gp_dict = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("ばんだる=ヴァンダル\nえこら=エコラウンド")
        });

        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::Guard)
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
            send_method,
            allowed,
            clipboard_delay,
            countdown_ms,
            countdown_saved: String::new(),
            test_text,
            test_delay,
            gp_edit_id: None,
            gp_name: plain_input("例: VALORANT / VRChat", window, cx),
            gp_processes: plain_input("例: VALORANT-Win64-Shipping.exe, vrchat.exe", window, cx),
            gp_send,
            gp_style,
            gp_x: plain_input("任意", window, cx),
            gp_y: plain_input("任意", window, cx),
            gp_opacity: plain_input("任意", window, cx),
            gp_dict,
            seen_main_rev,
            seen_config_rev: 0,
            _subs: subs,
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rev = self.store.read(cx).config_rev;
        if rev == self.seen_config_rev {
            return;
        }
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return;
        };
        self.seen_config_rev = rev;
        self.allowed.sync(&cfg, window, cx);
        self.clipboard_delay.sync(&cfg, window, cx);
        self.countdown_ms.sync(&cfg, window, cx);
        self.countdown_saved = text_of(&self.countdown_ms.state, cx);
        let m = enum_str(&cfg.guard.send_method);
        self.send_method
            .update(cx, |s, cx| s.set_selected_value(&m, window, cx));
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

    fn delay_ms(&self, cx: &gpui_kit::App) -> u64 {
        (parse_int_js(&text_of(&self.test_delay, cx)).unwrap_or(0) * 1000).max(0) as u64
    }

    fn test(&mut self, which: &'static str, cx: &mut Context<Self>) {
        let delay_ms = Some(self.delay_ms(cx));
        let text = text_of(&self.test_text, cx);
        let cmd = match which {
            "paste" => ClientCommand::TestPaste {
                text,
                press_enter: false,
                delay_ms,
            },
            "paste_send" => ClientCommand::TestPaste {
                text,
                press_enter: true,
                delay_ms,
            },
            action => ClientCommand::TestKeyAction {
                action: action.to_string(),
                delay_ms,
            },
        };
        self.store.update(cx, |s, _| s.send(cmd));
    }

    /// app.js resetGameProfileForm
    fn gp_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.gp_edit_id = None;
        for s in [
            &self.gp_name,
            &self.gp_processes,
            &self.gp_x,
            &self.gp_y,
            &self.gp_opacity,
        ] {
            set_text(s, "", window, cx);
        }
        let empty = String::new();
        self.gp_send
            .update(cx, |s, cx| s.set_selected_value(&empty, window, cx));
        self.gp_style
            .update(cx, |s, cx| s.set_selected_value(&empty, window, cx));
        self.gp_dict.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn gp_edit(&mut self, gp: &GameProfile, window: &mut Window, cx: &mut Context<Self>) {
        self.gp_edit_id = Some(gp.id.clone());
        set_text(&self.gp_name, gp.name.clone(), window, cx);
        set_text(&self.gp_processes, gp.process_names.join(", "), window, cx);
        let send = gp.send_method.as_ref().map(enum_str).unwrap_or_default();
        let style = gp.speech_style.as_ref().map(enum_str).unwrap_or_default();
        self.gp_send
            .update(cx, |s, cx| s.set_selected_value(&send, window, cx));
        self.gp_style
            .update(cx, |s, cx| s.set_selected_value(&style, window, cx));
        set_text(
            &self.gp_x,
            gp.overlay_x.map(|v| v.to_string()).unwrap_or_default(),
            window,
            cx,
        );
        set_text(
            &self.gp_y,
            gp.overlay_y.map(|v| v.to_string()).unwrap_or_default(),
            window,
            cx,
        );
        set_text(
            &self.gp_opacity,
            gp.overlay_opacity
                .map(|v| v.to_string())
                .unwrap_or_default(),
            window,
            cx,
        );
        let dict = format_profile_dict(&gp.dictionary);
        self.gp_dict
            .update(cx, |s, cx| s.set_value(dict, window, cx));
        cx.notify();
    }

    fn gp_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = text_of(&self.gp_name, cx).trim().to_string();
        let processes = split_csv(&text_of(&self.gp_processes, cx));
        if name.is_empty() || processes.is_empty() {
            self.store.update(cx, |s, cx| {
                s.show_toast(
                    "プロファイル名と対象プロセス名を入力してください",
                    ToastLevel::Error,
                    cx,
                )
            });
            return;
        }
        let x_raw = text_of(&self.gp_x, cx).trim().to_string();
        let y_raw = text_of(&self.gp_y, cx).trim().to_string();
        let op_raw = text_of(&self.gp_opacity, cx).trim().to_string();
        let dict_text = self.gp_dict.read(cx).value().to_string();
        let mut gp = GameProfile {
            id: self.gp_edit_id.clone().unwrap_or_else(|| gen_id("gp")),
            name,
            enabled: true,
            process_names: processes,
            dictionary: parse_profile_dict(&dict_text),
            send_method: enum_from::<SendMethod>(&selected(&self.gp_send, cx)),
            speech_style: enum_from::<SpeechStyle>(&selected(&self.gp_style, cx)),
            overlay_x: parse_int_js(&x_raw).map(|v| v as i32),
            overlay_y: parse_int_js(&y_raw).map(|v| v as i32),
            overlay_opacity: parse_float_js(&op_raw).map(|v| v.clamp(0.2, 1.0)),
        };
        self.store.update(cx, |s, cx| {
            s.edit_config_and_save(
                |c| {
                    if let Some(i) = c.game_profiles.iter().position(|x| x.id == gp.id) {
                        gp.enabled = c.game_profiles[i].enabled;
                        c.game_profiles[i] = gp;
                    } else {
                        c.game_profiles.push(gp);
                    }
                },
                cx,
            )
        });
        self.gp_reset(window, cx);
    }
}

impl Render for GuardTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 待機時間の上下ボタンは change と同じくすぐ保存（app.js countdownMs の change → saveNow）
        let this = cx.entity();
        let countdown_commit: std::rc::Rc<dyn Fn(&mut Window, &mut gpui_kit::App)> =
            std::rc::Rc::new(move |_, cx| {
                this.update(cx, |tab, cx| {
                    tab.countdown_saved = text_of(&tab.countdown_ms.state, cx);
                    tab.store.update(cx, |s, _| s.save_now());
                })
            });
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let g = &cfg.guard;
        let targets = self.store.read(cx).targets();

        // ① 送信方式
        let method_card = widgets::card()
            .child(widgets::card_title("アンチチート配慮・送信方式（SendInput の制御）"))
            .child(
                // <label style="display: block">送信方式 <select style="margin-top: 6px">
                div()
                    .text_size(px(13.))
                    .child("送信方式")
                    .child(div().mt(px(6.)).child(input_select(&self.send_method))),
            )
            .child(widgets::hint(
                "アンチチート搭載ゲームと同時に使いながらハンズフリー送信したい場合は「SendInput不使用（PostMessage送信）」、ゲーム中だけ止めたい場合は「ゲーム中セーフ」を選択してください。グローバルホットキーも無効にする場合は「詳細設定」タブのホットキー欄を空欄にしてください。",
            ));

        // ② 対象プロセス限定ガード
        let careful: Vec<gpui_kit::AnyElement> = if targets.is_empty() {
            vec![widgets::small_label()
                .child("登録済みフレンド/チャンネルがありません")
                .into_any_element()]
        } else {
            targets
                .iter()
                .enumerate()
                .map(|(i, tg)| {
                    let id = tg.id.clone();
                    let store = self.store.clone();
                    widgets::checkbox_row(
                        ("careful", i),
                        target_display_name(tg),
                        g.careful_target_ids.contains(&tg.id),
                        true,
                        move |v, _, cx| {
                            let v = *v;
                            let id = id.clone();
                            store.update(cx, |s, cx| {
                                let order: Vec<String> =
                                    s.targets().into_iter().map(|t| t.id).collect();
                                s.edit_config(
                                    |c| {
                                        let mut set: Vec<String> =
                                            c.guard.careful_target_ids.clone();
                                        set.retain(|x| *x != id);
                                        if v {
                                            set.push(id.clone());
                                        }
                                        // 画面の並び（宛先の順）で拾い直す（querySelectorAll(":checked")）
                                        c.guard.careful_target_ids =
                                            order.into_iter().filter(|x| set.contains(x)).collect();
                                    },
                                    cx,
                                )
                            })
                        },
                    )
                    .into_any_element()
                })
                .collect()
        };
        let guard_card = widgets::card()
            .child(widgets::card_title("対象プロセス限定ガード & 非アクティブ時自動フォーカス"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check(
                        "chkGuardAutoFocus",
                        "Discord が非アクティブ（裏にある・ゲーム中・VoxDrop画面表示中）でも、自動で Discord を前面にして送信する（推奨・ON）",
                        g.auto_focus_discord,
                        true,
                        |c, v| c.guard.auto_focus_discord = v,
                    ))
                    .child(self.check(
                        "chkGuardRestoreWindow",
                        "自動フォーカスで送信したあと、元のウィンドウ（ゲーム等）へ自動で戻す",
                        g.restore_previous_window,
                        true,
                        |c, v| c.guard.restore_previous_window = v,
                    ))
                    .child(self.check(
                        "chkGuardEnabled",
                        "ホワイトリスト以外のアプリへの誤送信をブロックする（安全ガード）",
                        g.enabled,
                        false,
                        |c, v| c.guard.enabled = v,
                    ))
                    .child(self.check(
                        "chkTargetLocked",
                        "宛先ロックを有効化（音声「合言葉〇〇」等による勝手な宛先切替を禁止）",
                        g.target_locked,
                        true,
                        |c, v| c.guard.target_locked = v,
                    )),
            )
            .child(
                div()
                    .mt(px(10.))
                    .child(widgets::small_label().child("送信前に二重確認を必須にする相手（慎重対象 #13）:"))
                    .child(
                        widgets::row()
                            .flex_wrap()
                            .mt(px(6.))
                            .children(careful),
                    ),
            )
            .child(
                form_grid()
                    .mt(px(12.))
                    .child(field("許可プロセス名（カンマ区切り）", input(&self.allowed.state)))
                    .child(field("クリップボード復元待機 (ms)", widgets::number_input("clipboardDelay", &self.clipboard_delay.state, widgets::NumSpec::new(Some(20.), Some(500.), 1.), None, window, cx))),
            );

        // ③ 動作確認ツール
        let test_btn = |id: &'static str,
                        label: &'static str,
                        kind: BtnKind,
                        which: &'static str,
                        cx: &mut Context<Self>| {
            widgets::button(
                id,
                label,
                kind,
                true,
                cx.listener(move |this, _, _, cx| this.test(which, cx)),
            )
        };
        let s_active = self.store.clone();
        let test_card = widgets::card()
            .child(widgets::card_title("Windows自動化 動作確認ツール"))
            .child(widgets::hint(
                "ボタンを押してから指定秒数後に最前面ウィンドウ（または選択中の宛先）へ入力テストを行います。",
            ))
            .child(
                widgets::row()
                    .child(div().flex_1().min_w_0().child(input(&self.test_text)))
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child("遅延(秒):")
                            .child(div().w(px(72.)).text_color(t::text()).child(widgets::number_input("testDelaySec", &self.test_delay, widgets::NumSpec::new(Some(0.), Some(10.), 1.), None, window, cx))),
                    ),
            )
            .child(
                widgets::row()
                    .flex_wrap()
                    .mt(px(10.))
                    .child(widgets::button(
                        "btnCheckActive",
                        "現在の最前面プロセス取得",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| s_active.update(cx, |s, _| s.send(ClientCommand::GetActiveWindow)),
                    ))
                    .child(test_btn("btnTestPaste", "ペーストのみテスト", BtnKind::Primary, "paste", cx))
                    .child(test_btn("btnTestPasteSend", "ペースト + Enter テスト", BtnKind::Success, "paste_send", cx))
                    .child(test_btn("btnTestNewline", "Shift+Enter テスト", BtnKind::Secondary, "newline", cx))
                    .child(test_btn("btnTestUndo", "Ctrl+Z テスト", BtnKind::Secondary, "undo", cx)),
            );

        // ④ 送信前カウントダウン
        let countdown_card = widgets::card()
            .child(widgets::card_title("送信前カウントダウン（誤爆防止）"))
            .child(widgets::rich_hint(&[
                Seg::Text("「送信して」確定後、指定時間だけ待ってから送信します。待機中に「待って」「取り消し」「キャンセル」または "),
                Seg::Code("Esc"),
                Seg::Text(" キーで送信を中止できます。"),
            ]))
            .child(
                widgets::row()
                    .flex_wrap()
                    .mt(px(8.))
                    .child(self.check(
                        "chkCountdownEnabled",
                        "送信前カウントダウンを有効にする",
                        cfg.send_countdown.enabled,
                        true,
                        |c, v| c.send_countdown.enabled = v,
                    ))
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child("待機時間 (ms):")
                            .child(div().w(px(110.)).text_color(t::text()).child(widgets::number_input("countdownMs", &self.countdown_ms.state, widgets::NumSpec::new(Some(300.), Some(5000.), 100.), Some(countdown_commit.clone()), window, cx))),
                    ),
            );

        // ⑤ ゲーム別自動プロファイル
        let profiles: Vec<gpui_kit::AnyElement> = if cfg.game_profiles.is_empty() {
            vec![
                widgets::empty_state("ゲームプロファイルはまだ登録されていません")
                    .into_any_element(),
            ]
        } else {
            cfg.game_profiles
                .iter()
                .enumerate()
                .map(|(i, gp)| {
                    let this_del = cx.entity();
                    let sub = format!(
                        "プロセス: {} | 辞書: {}件{}",
                        if gp.process_names.is_empty() {
                            "-".to_string()
                        } else {
                            gp.process_names.join(", ")
                        },
                        gp.dictionary.len(),
                        gp.send_method
                            .as_ref()
                            .map(|m| format!(" | 送信: {}", enum_str(m)))
                            .unwrap_or_default()
                    );
                    let (s_en, s_del) = (self.store.clone(), self.store.clone());
                    let (id_en, id_del) = (gp.id.clone(), gp.id.clone());
                    let edit_gp = gp.clone();
                    // .profile-item.row.space-between
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .bg(t::bg_darkest())
                        .border_1()
                        .border_color(t::border())
                        .rounded(px(7.))
                        .py(px(10.))
                        .px(px(12.))
                        .child(
                            div()
                                .min_w_0()
                                .child(widgets::strong(if gp.name.is_empty() {
                                    "(無名)".to_string()
                                } else {
                                    gp.name.clone()
                                }))
                                .child(widgets::small_label().child(sub)),
                        )
                        .child(
                            widgets::row()
                                .flex_none()
                                // 文言の無い有効 / 無効のチェック
                                .child(widgets::titled(widgets::check_only(
                                    ("gp-enabled", i),
                                    gp.enabled,
                                    move |v: &bool, _, cx| {
                                        let v = *v;
                                        let id = id_en.clone();
                                        s_en.update(cx, |s, cx| {
                                            s.edit_config_and_save(
                                                |c| {
                                                    if let Some(p) = c
                                                        .game_profiles
                                                        .iter_mut()
                                                        .find(|p| p.id == id)
                                                    {
                                                        p.enabled = v;
                                                    }
                                                },
                                                cx,
                                            )
                                        })
                                    },
                                ), "有効/無効"))
                                .child(widgets::button(
                                    ("gp-edit", i),
                                    "編集",
                                    BtnKind::Secondary,
                                    true,
                                    cx.listener(move |this, _, window, cx| {
                                        this.gp_edit(&edit_gp, window, cx)
                                    }),
                                ))
                                .child(widgets::button(
                                    ("gp-del", i),
                                    "削除",
                                    BtnKind::Danger,
                                    true,
                                    move |_, window, cx| {
                                        let id = id_del.clone();
                                        // 編集中のものを消したら入力欄も空にする（「更新保存」で復活してしまう）
                                        this_del.update(cx, |t, cx| {
                                            if t.gp_edit_id.as_deref() == Some(id.as_str()) {
                                                t.gp_reset(window, cx);
                                            }
                                        });
                                        s_del.update(cx, |s, cx| {
                                            s.edit_config_and_save(
                                                |c| c.game_profiles.retain(|p| p.id != id),
                                                cx,
                                            )
                                        })
                                    },
                                )),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let profile_card = widgets::card()
            .child(widgets::card_title("ゲーム別自動プロファイル切替"))
            .child(widgets::hint(
                "最前面ゲームのプロセス名に応じて、専用辞書・送信方式・ミニHUD位置/透明度を自動で切り替えます（OS公式プロセス取得のみ使用）。",
            ))
            .child(
                form_grid()
                    .mt(px(8.))
                    .child(field("プロファイル名", input(&self.gp_name)))
                    .child(field("対象プロセス名（カンマ区切り）", input(&self.gp_processes)))
                    .child(field("送信方式上書き", input_select(&self.gp_send)))
                    .child(field("文体プリセット（LLM補正時）", input_select(&self.gp_style)))
                    .child(
                        widgets::row()
                            .child(field("HUD X:", widgets::number_input("gpOverlayX", &self.gp_x, widgets::NumSpec::new(None, None, 1.), None, window, cx)).flex_1())
                            .child(field("HUD Y:", widgets::number_input("gpOverlayY", &self.gp_y, widgets::NumSpec::new(None, None, 1.), None, window, cx)).flex_1())
                            .child(field("透明度 (0.2〜1.0):", widgets::number_input("gpOverlayOpacity", &self.gp_opacity, widgets::NumSpec::new(Some(0.2), Some(1.), 0.05), None, window, cx)).flex_1()),
                    ),
            )
            .child(
                // <label style="display: block; margin-top: 8px">…<code>…</code> + textarea.draft-area
                div()
                    .mt(px(8.))
                    .text_size(px(13.))
                    .child(rich_text(
                        &[
                            Seg::Text("ゲーム固有辞書（1行につき "),
                            Seg::Code("誤認識=正しい表記"),
                            Seg::Text("）"),
                        ],
                        t::text(),
                    ))
                    .child(
                        widgets::resizable_textarea("gpDictText", &self.gp_dict),
                    ),
            )
            .child(
                widgets::row()
                    .mt(px(8.))
                    .child(widgets::button(
                        "btnGpSave",
                        if self.gp_edit_id.is_some() { "更新保存" } else { "プロファイル保存" },
                        BtnKind::Primary,
                        true,
                        cx.listener(|this, _, window, cx| this.gp_save(window, cx)),
                    ))
                    .child(widgets::button(
                        "btnGpCancelEdit",
                        "入力リセット",
                        BtnKind::Secondary,
                        true,
                        cx.listener(|this, _, window, cx| this.gp_reset(window, cx)),
                    )),
            )
            .child(div().flex().flex_col().gap(px(10.)).mt(px(10.)).children(profiles));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(method_card)
            .child(guard_card)
            .child(test_card)
            .child(countdown_card)
            .child(profile_card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_parse_float_and_profile_dict() {
        assert_eq!(parse_float_js(" 0.5x"), Some(0.5));
        assert_eq!(parse_float_js("-1e1"), Some(-10.0));
        assert_eq!(parse_float_js("."), None);
        assert_eq!(parse_float_js("abc"), None);
        let d = parse_profile_dict("ばんだる=ヴァンダル\r\n =x\nえこら = エコラウンド\nnoeq\n");
        assert_eq!(d.len(), 2);
        assert_eq!(d[1].from, "えこら");
        assert_eq!(d[1].to, "エコラウンド");
        assert_eq!(
            format_profile_dict(&d),
            "ばんだる=ヴァンダル\nえこら=エコラウンド"
        );
    }
}
