//! 「合言葉・音声コマンド」タブ（ui/index.html の #tab-commands）と、
//! 1 語ずつ追加・削除する入力欄（app.js の phrase-editor）。

use super::dm_tts::parse_int_js;
use super::fields::{set_text, text_of, ConfigField};
use super::store::{AppStore, PhraseKey, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, rich_hint, BtnKind, Seg};
use crate::config::AppConfig;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, relative, rgba, Context, Div, Entity, Subscription, Window};

// ------------------------------------------------------------------ phrase-editor

pub struct PhraseEditor {
    store: Entity<AppStore>,
    key: PhraseKey,
    input: Entity<InputState>,
    /// 入力欄を空にしている最中（打ちかけの語を消し直さない）
    clearing: bool,
    seen_main_rev: u64,
    _subs: Vec<Subscription>,
}

impl PhraseEditor {
    pub fn new(
        store: Entity<AppStore>,
        key: PhraseKey,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &input,
            window,
            move |this, state, ev: &InputEvent, window, cx| {
                match ev {
                    InputEvent::Change => {
                        if this.clearing {
                            return;
                        }
                        let text = state.read(cx).value().to_string();
                        this.store
                            .update(cx, |s, _| s.set_phrase_pending(key, &text));
                    }
                    // Enter で追加（keydown の preventDefault と同じ）
                    InputEvent::PressEnter { .. } => this.commit(window, cx),
                    _ => {}
                }
            },
        ));
        // 何かの保存で打ちかけの語が一覧へ入ったら、入力欄を空にする（app.js getPhraseList）
        subs.push(
            cx.observe_in(&store, window, move |this: &mut Self, store, window, cx| {
                let (main_rev, active, pending) = {
                    let s = store.read(cx);
                    (
                        s.main_rev,
                        s.active_tab == Tab::Commands,
                        s.phrase_pending.iter().any(|(k, _)| *k == key),
                    )
                };
                if main_rev == this.seen_main_rev {
                    return;
                }
                this.seen_main_rev = main_rev;
                if !pending && !text_of(&this.input, cx).trim().is_empty() {
                    this.clearing = true;
                    set_text(&this.input, "", window, cx);
                    this.clearing = false;
                }
                if active {
                    cx.notify();
                }
            }),
        );
        let seen_main_rev = store.read(cx).main_rev;
        Self {
            store,
            key,
            input,
            clearing: false,
            seen_main_rev,
            _subs: subs,
        }
    }

    fn items(&self, cx: &gpui_kit::App) -> Vec<String> {
        let key = self.key;
        self.store
            .read(cx)
            .config
            .clone()
            .map(|mut c| key.list(&mut c).clone())
            .unwrap_or_default()
    }

    /// app.js の commit（＋ 追加 / Enter）
    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let val = text_of(&self.input, cx).trim().to_string();
        if val.is_empty() {
            return;
        }
        let key = self.key;
        if !self.items(cx).contains(&val) {
            self.store.update(cx, |s, cx| {
                s.set_phrase_pending(key, "");
                s.edit_config_and_save(|c| key.list(c).push(val.clone()), cx);
            });
        } else {
            self.store.update(cx, |s, cx| {
                s.show_toast(
                    format!("「{val}」はすでに登録されています"),
                    ToastLevel::Info,
                    cx,
                )
            });
        }
        self.clearing = true;
        set_text(&self.input, "", window, cx);
        self.clearing = false;
        self.store.update(cx, |s, _| s.set_phrase_pending(key, ""));
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn remove(&mut self, idx: usize, cx: &mut Context<Self>) {
        let key = self.key;
        self.store.update(cx, |s, cx| {
            s.edit_config_and_save(
                |c| {
                    let list = key.list(c);
                    if idx < list.len() {
                        list.remove(idx);
                    }
                },
                cx,
            )
        });
    }
}

impl Render for PhraseEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.items(cx);
        let chips: Vec<gpui_kit::AnyElement> = if items.is_empty() {
            // .phrase-empty
            vec![div()
                .text_size(px(11.5))
                .text_color(t::text_muted())
                .child("未登録（下の欄から1つずつ追加できます）")
                .into_any_element()]
        } else {
            items
                .into_iter()
                .enumerate()
                .map(|(idx, word)| {
                    // .phrase-chip + .phrase-chip-del
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .bg(rgba(0x5865f238))
                        .border_1()
                        .border_color(rgba(0x5865f28c))
                        .text_color(t::text())
                        .rounded_full()
                        .pt(px(2.))
                        .pb(px(2.))
                        .pl(px(10.))
                        .pr(px(8.))
                        .text_size(px(12.))
                        .line_height(relative(1.4))
                        .child(word)
                        .child(
                            widgets::titled(widgets::tabbable(div().id(("phrase-del", idx))), "削除")
                                .text_size(px(13.))
                                .line_height(relative(1.))
                                .px(px(2.))
                                .rounded_full()
                                .text_color(t::text_muted())
                                .cursor_pointer()
                                .hover(|s| s.text_color(t::white()).bg(rgba(0xda373cb3)))
                                .child("×")
                                .on_click(cx.listener(move |this, _, _, cx| this.remove(idx, cx))),
                        )
                        .into_any_element()
                })
                .collect()
        };
        // .phrase-editor
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .bg(t::bg_darkest())
            .border_1()
            .border_color(t::border())
            .rounded(px(6.))
            .p(px(8.))
            .mt(px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.))
                    .min_h(px(24.))
                    .items_center()
                    .children(chips),
            )
            .child(
                // .phrase-add-row（入力欄は padding 5px 8px / 12.5px）
                widgets::row()
                    .gap(px(6.))
                    .child(
                        div().flex_1().min_w_0().text_color(t::text()).child(
                            Input::new(&self.input)
                                .text_size(px(12.5))
                                .py(px(5.))
                                .px(px(8.)),
                        ),
                    )
                    .child(widgets::button(
                        "phrase-add",
                        "＋ 追加",
                        BtnKind::Secondary,
                        true,
                        cx.listener(|this, _, window, cx| this.commit(window, cx)),
                    )),
            )
    }
}

// ------------------------------------------------------------------ タブ本体

/// `.form-grid`（2 列 / gap 10px 14px / margin-top 10px）
pub fn form_grid() -> Div {
    div()
        .grid()
        .grid_cols(2)
        .gap_y(px(10.))
        .gap_x(px(14.))
        .mt(px(10.))
}

/// `.form-grid label`（縦並び / gap 5px / 12px / muted）
pub fn field(label: impl IntoElement, control: impl IntoElement) -> Div {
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

pub struct CommandsTab {
    store: Entity<AppStore>,
    editors: Vec<(PhraseKey, Entity<PhraseEditor>)>,
    nav_delay: ConfigField,
    seen_main_rev: u64,
    seen_config_rev: u64,
    _subs: Vec<Subscription>,
}

const EDITORS: &[(PhraseKey, &str)] = &[
    (PhraseKey::TargetPrefixes, "例: 合言葉 / チャンネル"),
    (PhraseKey::TargetSuffixes, "例: にDM / を開いて"),
    (PhraseKey::TargetResets, "例: 宛先リセット"),
    (PhraseKey::CmdSend, "例: 送信して / お願い"),
    (PhraseKey::CmdClearAll, "例: 全文削除 / やり直し"),
    (PhraseKey::CmdUndo, "例: ひとつ戻して"),
    (PhraseKey::CmdNewline, "例: 改行 / 次の行"),
    (PhraseKey::CmdMute, "例: ミュートして"),
    (PhraseKey::CmdResume, "例: 認識再開"),
];

impl CommandsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let editors = EDITORS
            .iter()
            .map(|(key, ph)| {
                let s = store.clone();
                (
                    *key,
                    cx.new(|cx| PhraseEditor::new(s, *key, ph, window, cx)),
                )
            })
            .collect();
        // 保存は次の保存でまとめて（app.js でこの欄に change は付いていない）
        let nav_delay = ConfigField::new(
            &store,
            "",
            false,
            |c| c.discord_targets.navigate_delay_ms.to_string(),
            |c, v| {
                c.discord_targets.navigate_delay_ms = match parse_int_js(v) {
                    Some(n) if n != 0 => n.max(0) as u64,
                    _ => 420,
                }
            },
            &mut subs,
            window,
            cx,
        );
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.config_rev, s.active_tab == Tab::Commands)
                };
                if main_rev == this.seen_main_rev {
                    return;
                }
                this.seen_main_rev = main_rev;
                if rev != this.seen_config_rev {
                    this.seen_config_rev = rev;
                    if let Some(cfg) = store.read(cx).config.clone() {
                        this.nav_delay.sync(&cfg, window, cx);
                    }
                }
                if active {
                    cx.notify();
                }
            }),
        );
        let seen_main_rev = store.read(cx).main_rev;
        let mut this = Self {
            store,
            editors,
            nav_delay,
            seen_main_rev,
            seen_config_rev: 0,
            _subs: subs,
        };
        if let Some(cfg) = this.store.read(cx).config.clone() {
            this.seen_config_rev = this.store.read(cx).config_rev;
            this.nav_delay.sync(&cfg, window, cx);
        }
        this
    }

    fn editor(&self, key: PhraseKey) -> Entity<PhraseEditor> {
        self.editors
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, e)| e.clone())
            .expect("editor")
    }

    /// change に saveNow が付いていないチェック（次の保存でまとめて送る）
    fn staged_check(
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
}

impl Render for CommandsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let dt = &cfg.discord_targets;
        let target_card = widgets::card()
            .child(widgets::card_title("合言葉・フレンド呼び出しルール"))
            .child(rich_hint(&[
                Seg::Text("例: "),
                Seg::Bold("「合言葉 雑談」"),
                Seg::Text(" / "),
                Seg::Bold("「たろうにDM」"),
                Seg::Text(" / "),
                Seg::Bold("「たろうに電話をかけて」「たろうに通話して」"),
                Seg::Text(" / "),
                Seg::Bold("「雑談のボイスチャンネルに入る」「通話を切る」"),
                Seg::Text("。似た名前の候補が複数ある場合は自動で「この人で合っていますか？」と確認します（"),
                Seg::Bold("「はい」"),
                Seg::Text("で確定・発信/参加、"),
                Seg::Bold("「違う・次」"),
                Seg::Text("で別の候補へ）。"),
            ]))
            .child(
                form_grid()
                    .child(field("合言葉プレフィックス", self.editor(PhraseKey::TargetPrefixes)))
                    .child(field("合言葉サフィックス", self.editor(PhraseKey::TargetSuffixes)))
                    .child(field("宛先解除コマンド", self.editor(PhraseKey::TargetResets)))
                    .child(field(
                        "チャンネル移動後の待機時間 (ms)",
                        widgets::number_input("targetNavDelay", &self.nav_delay.state, widgets::NumSpec::new(Some(120.), Some(3000.), 1.), None, window, cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .mt(px(10.))
                    .child(self.staged_check(
                        "chkTargetAutoNavSwitch",
                        "声で宛先を切り替えた瞬間に Discord で該当チャンネル/DM を開く（discord://）",
                        dt.auto_navigate_on_switch,
                        |c, v| c.discord_targets.auto_navigate_on_switch = v,
                    ))
                    .child(self.staged_check(
                        "chkTargetAutoNavSend",
                        "送信時に該当チャンネル/DM へ自動フォーカスしてから貼り付け送信する",
                        dt.auto_navigate_on_send,
                        |c, v| c.discord_targets.auto_navigate_on_send = v,
                    ))
                    .child(self.staged_check(
                        "chkTargetQuickSwitcher",
                        "未登録のフレンド名を呼んだとき Discord クイックスイッチャー(Ctrl+K)で候補を開いて確認する",
                        dt.use_quick_switcher_for_unknown,
                        |c, v| c.discord_targets.use_quick_switcher_for_unknown = v,
                    ))
                    .child(self.staged_check(
                        "chkTargetStandalone",
                        "プレフィックスなしでも合言葉単独発話だけで切り替えを許可（上級者向け）",
                        dt.allow_standalone_passphrase,
                        |c, v| c.discord_targets.allow_standalone_passphrase = v,
                    )),
            );

        let cmd_card = widgets::card()
            .child(widgets::card_title("基本音声コマンド設定（1語ずつ簡単追加・削除）"))
            .child(rich_hint(&[
                Seg::Text("下の入力欄に話しかけたい言葉を入れて "),
                Seg::Bold("「＋ 追加」"),
                Seg::Text("（または Enter）を押すだけで追加できます。認識テキストの末尾や単独発話でコマンドを判定し、コマンド語句自体は自動除去します。"),
            ]))
            .child(
                form_grid()
                    .child(field("送信 (ペースト + Enter)", self.editor(PhraseKey::CmdSend)))
                    .child(field("全文削除 (ドラフト消去 / Ctrl+A→BS)", self.editor(PhraseKey::CmdClearAll)))
                    .child(field("直前取り消し (Undo)", self.editor(PhraseKey::CmdUndo)))
                    .child(field("改行 (Shift+Enter)", self.editor(PhraseKey::CmdNewline)))
                    .child(field("認識一時停止 (スリープ)", self.editor(PhraseKey::CmdMute)))
                    .child(field("認識再開", self.editor(PhraseKey::CmdResume))),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(target_card)
            .child(cmd_card)
    }
}
