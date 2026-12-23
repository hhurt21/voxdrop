//! 「辞書・整形」タブ（ui/index.html の #tab-dictionary）。
//! ①フィラー除去・テキスト整形 ②カスタム置換辞書（IME 辞書の取り込み）③定型文スニペット / 音声絵文字
//! ④自動学習された言い直し癖。行の入力欄は app.js と同じく、次の保存でまとめて送る。

use super::commands::form_grid;
use super::fields::{
    base64_encode, join_csv, plain_input, set_text, split_csv, text_of, ConfigField,
};
use super::store::{AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, input, BtnKind};
use super::win32;
use crate::config::{AppConfig, DictionaryEntry, EmojiAlias, SnippetMacro};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, Context, Div, Entity, Subscription, Window};

// ------------------------------------------------------------------ 置換の行（.dict-rows）

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    /// カスタム置換辞書（filter.dictionary）
    Dict,
    /// 定型文スニペット（snippets）
    Snippet,
    /// 音声絵文字（emoji_aliases）
    Emoji,
    /// 自動学習された言い直し癖（speech_habits）
    Habit,
}

impl PairKind {
    fn placeholders(self) -> (&'static str, &'static str) {
        match self {
            PairKind::Dict => ("置換前（例: くさ）", "置換後（例: 草）"),
            PairKind::Snippet => ("呼び出しトリガー", "展開する定型文"),
            PairKind::Emoji => ("発話ワード (例: くさ)", "絵文字 (例: 😂)"),
            PairKind::Habit => ("", ""),
        }
    }

    fn read(self, c: &AppConfig) -> Vec<(String, String)> {
        match self {
            PairKind::Dict => c
                .filter
                .dictionary
                .iter()
                .map(|d| (d.from.clone(), d.to.clone()))
                .collect(),
            PairKind::Snippet => c
                .snippets
                .iter()
                .map(|s| (s.trigger.clone(), s.expansion.clone()))
                .collect(),
            PairKind::Emoji => c
                .emoji_aliases
                .iter()
                .map(|e| (e.spoken.clone(), e.emoji.clone()))
                .collect(),
            PairKind::Habit => c
                .speech_habits
                .iter()
                .map(|d| (d.from.clone(), d.to.clone()))
                .collect(),
        }
    }

    /// app.js collectConfigFromUi と同じ拾い方（左が空の行は捨てる。言い直し癖は両方とも空白を除いて必須）
    fn collect(self, rows: &[(String, String)]) -> Vec<(String, String)> {
        rows.iter()
            .filter_map(|(a, b)| {
                let a = a.trim().to_string();
                if a.is_empty() {
                    return None;
                }
                if self == PairKind::Habit {
                    let b = b.trim().to_string();
                    return (!b.is_empty()).then_some((a, b));
                }
                Some((a, b.clone()))
            })
            .collect()
    }

    fn write(self, c: &mut AppConfig, list: Vec<(String, String)>) {
        match self {
            PairKind::Dict => {
                c.filter.dictionary = list
                    .into_iter()
                    .map(|(from, to)| DictionaryEntry { from, to })
                    .collect()
            }
            PairKind::Snippet => {
                c.snippets = list
                    .into_iter()
                    .enumerate()
                    .map(|(i, (trigger, expansion))| SnippetMacro {
                        id: format!("snip_{i}"),
                        trigger,
                        expansion,
                    })
                    .collect()
            }
            PairKind::Emoji => {
                c.emoji_aliases = list
                    .into_iter()
                    .map(|(spoken, emoji)| EmojiAlias { spoken, emoji })
                    .collect()
            }
            PairKind::Habit => {
                c.speech_habits = list
                    .into_iter()
                    .map(|(from, to)| DictionaryEntry { from, to })
                    .collect()
            }
        }
    }
}

struct PairRow {
    a: Entity<InputState>,
    b: Entity<InputState>,
}

pub struct PairRows {
    store: Entity<AppStore>,
    kind: PairKind,
    rows: Vec<PairRow>,
    next_key: usize,
    keys: Vec<usize>,
    /// 行を組み直している最中（入力欄の書き換えで設定へ書き戻さない）
    rebuilding: bool,
    seen_config_rev: u64,
    _subs: Vec<Subscription>,
}

impl PairRows {
    pub fn new(
        store: Entity<AppStore>,
        kind: PairKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subs = Vec::new();
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let rev = store.read(cx).config_rev;
                if rev != this.seen_config_rev {
                    this.seen_config_rev = rev;
                    this.sync(window, cx);
                }
            }),
        );
        let mut this = Self {
            store,
            kind,
            rows: Vec::new(),
            next_key: 0,
            keys: Vec::new(),
            rebuilding: false,
            seen_config_rev: 0,
            _subs: subs,
        };
        this.seen_config_rev = this.store.read(cx).config_rev;
        this.sync(window, cx);
        this
    }

    fn values(&self, cx: &gpui_kit::App) -> Vec<(String, String)> {
        self.rows
            .iter()
            .map(|r| (text_of(&r.a, cx), text_of(&r.b, cx)))
            .collect()
    }

    /// 設定を読み直したとき（app.js renderDictionary など）。いまの行と同じ中身なら組み直さない
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return;
        };
        let want = self.kind.read(&cfg);
        if self.kind.collect(&self.values(cx)) == want && self.rows.len() == want.len() {
            return;
        }
        self.rebuilding = true;
        self.rows.clear();
        self.keys.clear();
        for (a, b) in want {
            self.push_row(a, b, window, cx);
        }
        self.rebuilding = false;
        cx.notify();
    }

    fn push_row(&mut self, a: String, b: String, window: &mut Window, cx: &mut Context<Self>) {
        let (pa, pb) = self.kind.placeholders();
        let ia = plain_input(pa, window, cx);
        let ib = plain_input(pb, window, cx);
        set_text(&ia, a, window, cx);
        set_text(&ib, b, window, cx);
        for state in [&ia, &ib] {
            let sub = cx.subscribe_in(
                state,
                window,
                |this: &mut Self, _, ev: &InputEvent, _, cx| {
                    if let InputEvent::Change = ev {
                        if !this.rebuilding {
                            this.write_back(false, cx);
                        }
                    }
                },
            );
            self._subs.push(sub);
        }
        self.rows.push(PairRow { a: ia, b: ib });
        self.keys.push(self.next_key);
        self.next_key += 1;
    }

    /// 行の中身を設定へ（保存は次の保存で。言い直し癖の削除だけはすぐ保存）
    fn write_back(&mut self, save: bool, cx: &mut Context<Self>) {
        let list = self.kind.collect(&self.values(cx));
        let kind = self.kind;
        self.store.update(cx, |s, cx| {
            if save {
                s.edit_config_and_save(|c| kind.write(c, list), cx)
            } else if let Some(c) = s.config.as_mut() {
                kind.write(c, list);
            }
        });
    }

    /// 「+ 追加」: 空の行を足すだけ（保存しない）
    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rebuilding = true;
        self.push_row(String::new(), String::new(), window, cx);
        self.rebuilding = false;
        cx.notify();
    }

    fn remove_row(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.rows.len() {
            self.rows.remove(idx);
            self.keys.remove(idx);
            self.write_back(self.kind == PairKind::Habit, cx);
            cx.notify();
        }
    }
}

impl Render for PairRows {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.kind == PairKind::Habit && self.rows.is_empty() {
            return div()
                .mt(px(10.))
                .child(widgets::empty_state("まだ学習された言い直し癖はありません"));
        }
        let rows = self
            .rows
            .iter()
            .zip(self.keys.iter())
            .enumerate()
            .map(|(idx, (r, key))| {
                // .dict-row（1fr 24px 1fr auto / gap 8px）
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(input(&r.a)))
                    .child(
                        div()
                            .w(px(24.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .text_color(t::text_muted())
                            .child("→"),
                    )
                    .child(div().flex_1().min_w_0().child(input(&r.b)))
                    .child(widgets::button(
                        ("pair-del", *key),
                        "削除",
                        BtnKind::Danger,
                        true,
                        cx.listener(move |this, _, _, cx| this.remove_row(idx, cx)),
                    ))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mt(px(10.))
            .children(rows)
    }
}

// ------------------------------------------------------------------ タブ本体

pub struct DictionaryTab {
    store: Entity<AppStore>,
    fillers: ConfigField,
    dict: Entity<PairRows>,
    snippets: Entity<PairRows>,
    emoji: Entity<PairRows>,
    habits: Entity<PairRows>,
    /// IME 取り込みプレビューのチェック（既存と重複するものは最初から外す）
    ime_checks: Vec<bool>,
    seen_main_rev: u64,
    seen_ime_rev: u64,
    seen_config_rev: u64,
    _subs: Vec<Subscription>,
}

impl DictionaryTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let fillers = ConfigField::new(
            &store,
            "",
            false,
            |c| join_csv(&c.filter.fillers),
            |c, v| c.filter.fillers = split_csv(v),
            &mut subs,
            window,
            cx,
        );
        let mk = |kind, window: &mut Window, cx: &mut Context<Self>| {
            let s = store.clone();
            cx.new(|cx| PairRows::new(s, kind, window, cx))
        };
        let dict = mk(PairKind::Dict, window, cx);
        let snippets = mk(PairKind::Snippet, window, cx);
        let emoji = mk(PairKind::Emoji, window, cx);
        let habits = mk(PairKind::Habit, window, cx);
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::Dictionary)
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
            fillers,
            dict,
            snippets,
            emoji,
            habits,
            ime_checks: Vec::new(),
            seen_main_rev,
            seen_ime_rev: 0,
            seen_config_rev: 0,
            _subs: subs,
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rev, ime_rev) = {
            let s = self.store.read(cx);
            (s.config_rev, s.ime_preview_rev)
        };
        if rev != self.seen_config_rev {
            self.seen_config_rev = rev;
            if let Some(cfg) = self.store.read(cx).config.clone() {
                self.fillers.sync(&cfg, window, cx);
            }
        }
        if ime_rev != self.seen_ime_rev {
            self.seen_ime_rev = ime_rev;
            self.ime_checks = self
                .store
                .read(cx)
                .ime_preview
                .as_ref()
                .map(|p| p.entries.iter().map(|e| !e.is_duplicate).collect())
                .unwrap_or_default();
        }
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

    /// 「IME ユーザー辞書を取り込む (.txt)」: Windows の「開く」ダイアログ → base64 で送る
    fn import_ime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = win32::hwnd_of(window);
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { win32::pick_txt_file(hwnd) })
                .await;
            let Some(path) = picked else { return };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(err) => {
                    let _ = store.update(cx, |s, cx| {
                        s.show_toast(format!("ファイルを読み込めませんでした: {err}"), ToastLevel::Error, cx)
                    });
                    return;
                }
            };
            let raw_text_b64 = base64_encode(&bytes);
            let _ = store.update(cx, |s, _| {
                s.send(ClientCommand::PreviewImeDictionary { raw_text_b64 })
            });
        })
        .detach();
    }

    fn import_picked(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.store.read(cx).ime_preview.clone() else {
            return;
        };
        let picked: Vec<DictionaryEntry> = preview
            .entries
            .iter()
            .zip(self.ime_checks.iter())
            .filter(|(_, c)| **c)
            .map(|(e, _)| DictionaryEntry {
                from: e.reading.clone(),
                to: e.word.clone(),
            })
            .collect();
        if picked.is_empty() {
            self.store.update(cx, |s, cx| {
                s.show_toast("取り込む項目が選択されていません", ToastLevel::Info, cx)
            });
            return;
        }
        self.store.update(cx, |s, cx| {
            s.send(ClientCommand::ImportImeEntries { entries: picked });
            s.ime_preview = None;
            s.notify_main(cx);
        });
    }

    fn render_ime_preview(&self, cx: &mut Context<Self>) -> Option<Div> {
        let preview = self.store.read(cx).ime_preview.clone()?;
        let s_close = self.store.clone();
        // .ime-preview-box
        let mut box_ = div()
            .bg(t::bg_darkest())
            .border_1()
            .border_color(t::border())
            .rounded(px(8.))
            .py(px(10.))
            .px(px(12.))
            .mt(px(8.))
            .mb(px(10.))
            .text_size(px(12.))
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::strong(preview.message.clone()))
                    .child(widgets::button(
                        "imePreviewClose",
                        "閉じる",
                        BtnKind::Secondary,
                        true,
                        move |_, _, cx| {
                            s_close.update(cx, |s, cx| {
                                s.ime_preview = None;
                                s.notify_main(cx);
                            })
                        },
                    )),
            );
        if !preview.ok || preview.entries.is_empty() {
            return Some(box_);
        }
        let items = preview.entries.iter().enumerate().map(|(i, e)| {
            let checked = self.ime_checks.get(i).copied().unwrap_or(false);
            let pos = if e.pos.is_empty() { "名詞" } else { &e.pos };
            let label = format!(
                "{} → {} ({}){}",
                e.reading,
                e.word,
                pos,
                if e.is_duplicate {
                    " [既存重複]"
                } else {
                    ""
                }
            );
            widgets::checkbox_row(
                ("ime-entry", i),
                label,
                checked,
                true,
                cx.listener(move |this, v: &bool, _, cx| {
                    if let Some(c) = this.ime_checks.get_mut(i) {
                        *c = *v;
                    }
                    cx.notify();
                }),
            )
        });
        box_ = box_
            .child(
                // .ime-preview-list
                div()
                    .id("imePreviewList")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .my(px(8.))
                    .children(items),
            )
            .child(widgets::row().child(widgets::button(
                "imeImportPicked",
                "選択した語句を辞書へ一括取り込み",
                BtnKind::Primary,
                true,
                cx.listener(|this, _, _, cx| this.import_picked(cx)),
            )));
        Some(box_)
    }
}

impl Render for DictionaryTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(cfg) = self.store.read(cx).config.clone() else {
            return div();
        };
        let f = &cfg.filter;
        let acc = &cfg.stt.accuracy;
        let note = match self.store.read(cx).mecari {
            Some(m) if m.installing => "Mecari をダウンロード中です。終わると読み補完に使えます。",
            Some(m) if m.installed => "",
            Some(_) => "Mecari が未導入です。「DM読み上げ」タブの「Mecari を導入」から入れると使えます（未導入のあいだは今までどおり形態素解析だけで置換します）。",
            None => "",
        };

        let filter_card = widgets::card()
            .child(widgets::card_title("フィラー除去・テキスト整形"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.check(
                        "chkRemoveFillers",
                        "フィラー（「えーと」「あのー」等）を自動除去",
                        f.remove_fillers,
                        false,
                        |c, v| c.filter.remove_fillers = v,
                    ))
                    .child(self.check(
                        "chkAutoPunct",
                        "句読点（「、」「。」）を自動で補完（連続発話や文節の区切り）",
                        f.auto_punctuation,
                        true,
                        |c, v| c.filter.auto_punctuation = v,
                    ))
                    .child(self.check(
                        "chkAutoNewline",
                        "明らかに改行したほうがよい文の区切りで自動改行（ON / OFF）",
                        f.auto_newline,
                        true,
                        |c, v| c.filter.auto_newline = v,
                    ))
                    .child(self.check(
                        "chkAutoSpace",
                        "連続発話の間に半角スペースを挿入",
                        f.auto_space,
                        false,
                        |c, v| c.filter.auto_space = v,
                    ))
                    .child(self.check(
                        "chkStripPunct",
                        "句読点（「。」「、」）を削除",
                        f.strip_punctuation,
                        true,
                        |c, v| c.filter.strip_punctuation = v,
                    ))
                    .child(self.check(
                        "chkAppendPeriod",
                        "末尾に句点「。」を自動付与",
                        f.append_period,
                        true,
                        |c, v| c.filter.append_period = v,
                    ))
                    .child(self.check(
                        "chkStutterCleanup",
                        "言い直し・吃音（「あ、あ、あれ」）を整理",
                        acc.stutter_cleanup,
                        false,
                        |c, v| c.stt.accuracy.stutter_cleanup = v,
                    ))
                    .child(self.check(
                        "chkPhoneticFuzzy",
                        "音韻（モーラ）類似マッチでコマンド/辞書を補助",
                        acc.phonetic_fuzzy_matching,
                        false,
                        |c, v| c.stt.accuracy.phonetic_fuzzy_matching = v,
                    ))
                    .child(self.check(
                        "chkAutoLearnRespeak",
                        "キャンセル後の言い直しパターンを自動学習",
                        acc.auto_learn_respeak,
                        false,
                        |c, v| c.stt.accuracy.auto_learn_respeak = v,
                    )),
            )
            .child(
                // <label style="margin-top: 12px; display: block">（文字は .card の地の色・13px）
                div()
                    .mt(px(12.))
                    .text_size(px(13.))
                    .child("フィラー語句リスト（カンマ区切り）")
                    .child(input(&self.fillers.state)),
            );

        let dict_entity = self.dict.clone();
        let dict_card = widgets::card()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(widgets::card_title("カスタム置換辞書"))
                    .child(
                        widgets::row()
                            .child(widgets::button(
                                "btnImportIme",
                                "IME ユーザー辞書を取り込む (.txt)",
                                BtnKind::Secondary,
                                true,
                                cx.listener(|this, _, window, cx| this.import_ime(window, cx)),
                            ))
                            .child(widgets::button(
                                "btnAddDict",
                                "+ 追加",
                                BtnKind::Primary,
                                true,
                                move |_, window, cx| dict_entity.update(cx, |r, cx| r.add_row(window, cx)),
                            )),
                    ),
            )
            .child(widgets::hint(
                "MS-IME / Google 日本語入力のエクスポート辞書 (.txt / UTF-16・Shift-JIS・UTF-8 自動判定) を一括取込できます。3モーラ以上の固有名詞は形態素解析で非LLM自動置換も働きます。",
            ))
            .child(div().mt(px(6.)).child(self.check(
                "chkPhoneticMecari",
                "音韻置換の読み補完に Mecari を使う（形態素解析で読めなかった漢字だけ、DM 読み上げと同じ Mecari で読みを補います）",
                acc.phonetic_mecari_reading,
                true,
                |c, v| c.stt.accuracy.phonetic_mecari_reading = v,
            )))
            .child(widgets::small_label().mt(px(4.)).child(note))
            .children(self.render_ime_preview(cx))
            .child(self.dict.clone());

        let sn = self.snippets.clone();
        let em = self.emoji.clone();
        let cols = if window.viewport_size().width <= px(760.) {
            1
        } else {
            2
        };
        let grid2 = div()
            .grid()
            .grid_cols(cols)
            .gap(px(14.))
            .child(
                widgets::card()
                    .child(
                        widgets::row()
                            .justify_between()
                            .child(widgets::card_title("定型文スニペットマクロ"))
                            .child(widgets::button(
                                "btnAddSnippet",
                                "+ 追加",
                                BtnKind::Primary,
                                true,
                                move |_, window, cx| sn.update(cx, |r, cx| r.add_row(window, cx)),
                            )),
                    )
                    .child(widgets::hint(
                        "設定したトリガー名を発話すると定型文へ展開します。",
                    ))
                    .child(self.snippets.clone()),
            )
            .child(
                widgets::card()
                    .child(
                        widgets::row()
                            .justify_between()
                            .child(widgets::card_title("音声絵文字リアクション辞書"))
                            .child(widgets::button(
                                "btnAddEmojiAlias",
                                "+ 追加",
                                BtnKind::Primary,
                                true,
                                move |_, window, cx| em.update(cx, |r, cx| r.add_row(window, cx)),
                            )),
                    )
                    .child(widgets::hint("例: 「くさ」→「😂」「ぐっじょぶ」→「👍」"))
                    .child(self.emoji.clone()),
            );

        let habits_card = widgets::card()
            .child(widgets::card_title("自動学習された言い直し癖辞書"))
            .child(widgets::hint(
                "「取り消し」直後に言い直して送信したペアが記録されます。",
            ))
            .child(self.habits.clone());

        let _ = form_grid;
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(filter_card)
            .child(dict_card)
            .child(grid2)
            .child(habits_card)
    }
}
