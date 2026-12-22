//! 「Discord 宛先」の 2 タブ（ui/index.html の #tab-channels / #tab-friends）。
//! 上: 追加 / 編集フォーム（URL 貼り付け欄 + 3 列のフォーム + 登録ボタン）
//! 下: 登録済み一覧（チャンネルはサーバーごとのグループ、フレンドはカード）。
//! 入力の検査・保存の仕方は ui/app.js（btnChSave / btnFrSave / saveTargetsList）と同じ。

use super::dashboard::{input_select, new_opt_select, Opt, OptSelect};
use super::fields::{gen_id, join_csv, plain_input, set_text, split_csv, text_of};
use super::store::{is_friend, target_display_name, AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, field3, form_grid_3, input, tag_badge, BtnKind, TagKind};
use crate::config::{DiscordTarget, DiscordTargetKind};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{div, px, rgb, rgba, Context, Div, Entity, FontWeight, Hsla, Window};

// ------------------------------------------------------------------ 共通の見た目

/// .dest-row（.friend-card / .selected）
fn dest_row(card: bool, selected: bool, last: bool) -> Div {
    let mut d = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .py(px(10.))
        .px(px(12.));
    if card {
        d = d
            .bg(t::bg_darkest())
            .border_1()
            .border_color(t::border())
            .rounded(px(8.));
    } else if !last {
        d = d.border_b_1().border_color(rgba(0xffffff0d));
    }
    if selected {
        d = d.bg(rgba(0x23a55a1f)).border_color(t::green());
    }
    d
}

/// .dest-left > アイコン + .dest-meta（名前の行 + 補足の行）
fn dest_left(icon: Div, name_line: Vec<Div>, sub: String) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .min_w_0()
        .child(icon)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .children(name_line),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(t::text_muted())
                        .child(sub),
                ),
        )
}

/// .dest-name
fn dest_name(text: String) -> Div {
    div()
        .text_size(px(13.5))
        .font_weight(FontWeight::BOLD)
        .child(text)
}

/// .channel-hash
fn channel_hash() -> Div {
    div()
        .flex_none()
        .size(px(28.))
        .rounded(px(6.))
        .bg(rgba(0x5865f22e))
        .text_color(rgb(0xb4beff))
        .font_weight(FontWeight::BOLD)
        .text_size(px(15.))
        .flex()
        .items_center()
        .justify_center()
        .child("#")
}

/// .avatar-circle（.dm / .mention）
fn avatar(name: &str, mention: bool) -> Div {
    let bg: Hsla = if mention {
        rgb(0x9b59b6).into()
    } else {
        t::green()
    };
    let initial: String = name
        .chars()
        .take(1)
        .flat_map(|c| c.to_uppercase())
        .collect();
    div()
        .flex_none()
        .size(px(34.))
        .rounded_full()
        .bg(bg)
        .text_color(t::white())
        .font_weight(FontWeight::BOLD)
        .text_size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .child(initial)
}

/// `.row.space-between` の見出し（h3 + 右側）
fn card_header(title: String, right: Option<gpui_kit::AnyElement>) -> Div {
    widgets::row()
        .justify_between()
        .child(widgets::card_title(title))
        .children(right)
}

/// 一覧の右端（選択 / 開く / 編集 / 削除）。押したときの動きは app.js と同じ
#[allow(clippy::too_many_arguments)]
fn row_actions(
    store: &Entity<AppStore>,
    idx: usize,
    target_id: &str,
    selected: bool,
    select_label: &'static str,
    open_label: &'static str,
    on_edit: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
    on_delete: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> Div {
    let (s1, s2) = (store.clone(), store.clone());
    let (id1, id2) = (target_id.to_string(), target_id.to_string());
    widgets::row()
        .gap(px(5.))
        .flex_none()
        .child(widgets::button(
            ("dest-sel", idx),
            if selected { "選択中" } else { select_label },
            BtnKind::Success,
            true,
            move |_, _, cx| {
                s1.update(cx, |s, _| {
                    s.send(ClientCommand::SelectDiscordTarget {
                        target_id: Some(id1.clone()),
                        navigate: true,
                    })
                })
            },
        ))
        .child(widgets::button(
            ("dest-open", idx),
            open_label,
            BtnKind::Secondary,
            true,
            move |_, _, cx| {
                s2.update(cx, |s, _| {
                    s.send(ClientCommand::NavigateDiscordTarget {
                        target_id: id2.clone(),
                    })
                })
            },
        ))
        .child(widgets::button(
            ("dest-edit", idx),
            "編集",
            BtnKind::Secondary,
            true,
            move |_, window, cx| on_edit(window, cx),
        ))
        .child(widgets::button(
            ("dest-del", idx),
            "削除",
            BtnKind::Danger,
            true,
            move |_, window, cx| on_delete(window, cx),
        ))
}

/// app.js deleteTargetById の一覧部分
fn without(targets: Vec<DiscordTarget>, id: &str) -> Vec<DiscordTarget> {
    targets.into_iter().filter(|t| t.id != id).collect()
}

/// 同じ id があれば置き換え、無ければ末尾へ
fn upsert(mut list: Vec<DiscordTarget>, entry: DiscordTarget) -> Vec<DiscordTarget> {
    if let Some(i) = list.iter().position(|t| t.id == entry.id) {
        list[i] = entry;
    } else {
        list.push(entry);
    }
    list
}

/// `channels\/(@me|\d+)\/(\d+)`（大文字小文字は区別しない）→ (サーバーID or "@me", チャンネルID)
pub fn parse_channel_url(raw: &str) -> Option<(String, String)> {
    let lower = raw.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("channels/") {
        let rest = &lower[from + pos + "channels/".len()..];
        let (first, after) = if let Some(r) = rest.strip_prefix("@me") {
            ("@me".to_string(), r)
        } else {
            let n = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            (rest[..n].to_string(), &rest[n..])
        };
        if !first.is_empty() {
            if let Some(r) = after.strip_prefix('/') {
                let n = r.chars().take_while(|c| c.is_ascii_digit()).count();
                if n > 0 {
                    return Some((first, r[..n].to_string()));
                }
            }
        }
        from += pos + 1;
    }
    None
}

/// フレンド用: `channels\/@me\/(\d+)` を先に探し、無ければ `channels\/\d+\/(\d+)`
pub fn parse_dm_url(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let mut from = 0;
    let mut fallback = None;
    while let Some(pos) = lower[from..].find("channels/") {
        if let Some((first, id)) = parse_channel_url(&lower[from + pos..]) {
            if first == "@me" {
                return Some(id);
            }
            fallback.get_or_insert(id);
        }
        from += pos + 1;
    }
    fallback
}

// ------------------------------------------------------------- サーバー・チャンネル

pub struct ChannelsTab {
    store: Entity<AppStore>,
    url: Entity<InputState>,
    server: Entity<InputState>,
    name: Entity<InputState>,
    pass: Entity<InputState>,
    guild: Entity<InputState>,
    channel: Entity<InputState>,
    webhook: Entity<InputState>,
    editing: Option<String>,
    seen_main_rev: u64,
    seen_fill_rev: u64,
    _subs: Vec<gpui_kit::Subscription>,
}

impl ChannelsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.url_fill_rev, s.active_tab == Tab::Channels)
                };
                if main_rev == this.seen_main_rev {
                    return;
                }
                this.seen_main_rev = main_rev;
                if rev != this.seen_fill_rev {
                    this.seen_fill_rev = rev;
                    if let Some(d) = store.read(cx).url_fill.clone().filter(|d| !d.is_dm) {
                        // app.js btnUrlApply（チャンネル側）
                        this.reset(window, cx);
                        set_text(&this.guild, d.guild_id, window, cx);
                        set_text(&this.channel, d.channel_id, window, cx);
                        this.name.update(cx, |s, cx| s.focus(window, cx));
                    }
                }
                if active {
                    cx.notify();
                }
            }),
        );
        let (seen_main_rev, seen_fill_rev) = {
            let s = store.read(cx);
            (s.main_rev, s.url_fill_rev)
        };
        Self {
            url: plain_input(
                "Discord のチャンネルURLを貼り付けるとサーバーID・チャンネルIDを自動入力します",
                window,
                cx,
            ),
            server: plain_input("例: メイン鯖 / ゲーム鯖", window, cx),
            name: plain_input("例: 雑談 / レイド連絡", window, cx),
            pass: plain_input("例: ざつだん, 雑談", window, cx),
            guild: plain_input("例: 123456789012345678", window, cx),
            channel: plain_input("例: 987654321098765432", window, cx),
            webhook: plain_input("https://discord.com/api/webhooks/...", window, cx),
            store,
            editing: None,
            seen_main_rev,
            seen_fill_rev,
            _subs: subs,
        }
    }

    /// app.js resetChannelForm
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        for s in [
            &self.url,
            &self.server,
            &self.name,
            &self.pass,
            &self.guild,
            &self.channel,
            &self.webhook,
        ] {
            set_text(s, "", window, cx);
        }
        cx.notify();
    }

    /// app.js startEditChannel
    fn start_edit(&mut self, c: &DiscordTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(c.id.clone());
        set_text(&self.server, c.server_name.clone(), window, cx);
        set_text(&self.name, c.name.clone(), window, cx);
        set_text(&self.pass, join_csv(&c.passphrases), window, cx);
        set_text(&self.guild, c.guild_id.clone(), window, cx);
        set_text(&self.channel, c.channel_id.clone(), window, cx);
        set_text(&self.webhook, c.webhook_url.clone(), window, cx);
        self.name.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn parse_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = text_of(&self.url, cx).trim().to_string();
        match parse_channel_url(&raw) {
            Some((guild, channel)) => {
                set_text(
                    &self.guild,
                    if guild == "@me" { String::new() } else { guild },
                    window,
                    cx,
                );
                set_text(&self.channel, channel, window, cx);
                self.toast(
                    "URLからサーバーID・チャンネルIDを入力しました",
                    ToastLevel::Ok,
                    cx,
                );
            }
            None => self.toast(
                "Discord のチャンネルURL（.../channels/サーバーID/チャンネルID）を貼ってください",
                ToastLevel::Error,
                cx,
            ),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = text_of(&self.name, cx).trim().to_string();
        let channel_id = text_of(&self.channel, cx).trim().to_string();
        let webhook = text_of(&self.webhook, cx).trim().to_string();
        if name.is_empty() {
            self.toast("チャンネル名を入力してください", ToastLevel::Error, cx);
            self.name.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        if channel_id.is_empty() && webhook.is_empty() {
            self.toast(
                "チャンネルID または Webhook URL を入力してください",
                ToastLevel::Error,
                cx,
            );
            self.channel.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let pass = split_csv(&text_of(&self.pass, cx));
        let entry = DiscordTarget {
            id: self.editing.clone().unwrap_or_else(|| gen_id("ch")),
            passphrases: if pass.is_empty() {
                vec![name.clone()]
            } else {
                pass
            },
            name,
            server_name: text_of(&self.server, cx).trim().to_string(),
            kind: DiscordTargetKind::Channel,
            guild_id: text_of(&self.guild, cx).trim().to_string(),
            channel_id,
            user_id: String::new(),
            prepend_mention: false,
            webhook_url: webhook,
        };
        let list = upsert(self.store.read(cx).targets(), entry);
        self.reset(window, cx);
        self.store.update(cx, |s, cx| s.save_targets(list, cx));
    }

    fn toast(&self, msg: &str, level: ToastLevel, cx: &mut Context<Self>) {
        let msg = msg.to_string();
        self.store.update(cx, |s, cx| s.show_toast(msg, level, cx));
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let active = store.active_target_id().unwrap_or_default();
        let channels: Vec<DiscordTarget> = store
            .targets()
            .into_iter()
            .filter(|t| t.kind == DiscordTargetKind::Channel)
            .collect();
        let count = channels.len();
        let header = card_header(
            "登録済みサーバー＆チャンネル一覧".into(),
            Some(widgets::hint_inline(format!("{count}件")).into_any_element()),
        );
        if channels.is_empty() {
            return widgets::card().child(header).child(widgets::empty_state(
                "まだサーバー・チャンネルが登録されていません。上のフォームまたはDiscord URL貼り付けから登録してください。",
            ));
        }

        // サーバー名（無ければサーバーID）でグループ分け。最初に出てきた順
        let mut groups: Vec<(String, Vec<DiscordTarget>)> = Vec::new();
        for c in channels {
            let key = if !c.server_name.trim().is_empty() {
                c.server_name.trim().to_string()
            } else if !c.guild_id.trim().is_empty() {
                format!("サーバー ({})", c.guild_id.trim())
            } else {
                "サーバー名未設定".to_string()
            };
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push(c),
                None => groups.push((key, vec![c])),
            }
        }

        let mut idx = 0usize;
        let mut boxes = Vec::new();
        for (label, list) in groups {
            let guild = list
                .iter()
                .map(|c| c.guild_id.clone())
                .find(|g| !g.is_empty());
            let n = list.len();
            let mut rows = Vec::new();
            for (i, c) in list.into_iter().enumerate() {
                let selected = c.id == active;
                let mut line = vec![dest_name(target_display_name(&c))];
                if selected {
                    line.push(tag_badge("選択中", TagKind::Green));
                }
                for p in &c.passphrases {
                    line.push(tag_badge(format!("合言葉: {p}"), TagKind::Plain));
                }
                if !c.webhook_url.trim().is_empty() {
                    line.push(tag_badge("Webhook", TagKind::Amber));
                }
                let sub = format!(
                    "チャンネルID: {}",
                    if c.channel_id.is_empty() {
                        "未設定"
                    } else {
                        &c.channel_id
                    }
                );
                let this = cx.entity();
                let this2 = cx.entity();
                let edit_target = c.clone();
                let del_id = c.id.clone();
                rows.push(
                    dest_row(false, selected, i + 1 == n)
                        .child(dest_left(channel_hash(), line, sub))
                        .child(row_actions(
                            &self.store,
                            idx,
                            &c.id,
                            selected,
                            "選択",
                            "開く",
                            move |window, cx| {
                                this.update(cx, |tab, cx| tab.start_edit(&edit_target, window, cx))
                            },
                            move |window, cx| {
                                this2.update(cx, |tab, cx| tab.delete(&del_id, window, cx))
                            },
                        )),
                );
                idx += 1;
            }
            boxes.push(
                div()
                    .flex()
                    .flex_col()
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(8.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .bg(rgba(0xffffff08))
                            .border_b_1()
                            .border_color(t::border())
                            .py(px(8.))
                            .px(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(12.5))
                            .child(format!("{label} ({n}ch)"))
                            .child(
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(px(11.))
                                    .text_color(t::text_muted())
                                    .child(
                                        guild
                                            .map(|g| format!("Server ID: {g}"))
                                            .unwrap_or_default(),
                                    ),
                            ),
                    )
                    .child(div().flex().flex_col().children(rows)),
            );
        }
        widgets::card().child(header).child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .mt(px(10.))
                .children(boxes),
        )
    }

    /// app.js deleteTargetById
    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.as_deref() == Some(id) {
            self.reset(window, cx);
        }
        let next = without(self.store.read(cx).targets(), id);
        self.store.update(cx, |s, cx| s.save_targets(next, cx));
    }
}

impl Render for ChannelsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.editing.as_ref().and_then(|id| {
            self.store
                .read(cx)
                .targets()
                .into_iter()
                .find(|t| &t.id == id)
        }) {
            Some(c) => format!("チャンネル「{}」を編集", target_display_name(&c)),
            None => "サーバー・チャンネルを追加".into(),
        };
        let cancel = self.editing.is_some().then(|| {
            widgets::button(
                "btnChCancelEdit",
                "編集キャンセル",
                BtnKind::Secondary,
                true,
                cx.listener(|this, _, window, cx| this.reset(window, cx)),
            )
            .into_any_element()
        });
        let form = widgets::card()
            .child(card_header(title, cancel))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .mb(px(10.))
                    .child(div().flex_1().min_w_0().child(input(&self.url)))
                    .child(widgets::button(
                        "btnChParseUrl",
                        "URLから入力",
                        BtnKind::Secondary,
                        true,
                        cx.listener(|this, _, window, cx| this.parse_url(window, cx)),
                    )),
            )
            .child(
                form_grid_3(window)
                    .child(field3("サーバー名（グループ分け用）", input(&self.server)))
                    .child(field3("チャンネル名 *", input(&self.name)))
                    .child(field3("合言葉（声で切替・カンマ区切り）", input(&self.pass)))
                    .child(field3("サーバーID", input(&self.guild)))
                    .child(field3("チャンネルID *", input(&self.channel)))
                    .child(field3("Webhook URL（任意・裏から直接送信）", input(&self.webhook))),
            )
            .child(
                widgets::row()
                    .justify_between()
                    .mt(px(12.))
                    .child(
                        widgets::hint(
                            "登録すると自動で保存され、ダッシュボードの送信先リストにもすぐ反映されます。",
                        )
                        .mt(px(0.)),
                    )
                    .child(widgets::button(
                        "btnChSave",
                        if self.editing.is_some() { "変更を保存" } else { "+ チャンネルを登録" },
                        BtnKind::Primary,
                        false,
                        cx.listener(|this, _, window, cx| this.save(window, cx)),
                    )),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(form)
            .child(self.render_list(cx))
    }
}

// ------------------------------------------------------------------ フレンド・DM

pub struct FriendsTab {
    store: Entity<AppStore>,
    url: Entity<InputState>,
    name: Entity<InputState>,
    pass: Entity<InputState>,
    kind: Entity<OptSelect>,
    channel: Entity<InputState>,
    user: Entity<InputState>,
    prepend: bool,
    editing: Option<String>,
    seen_main_rev: u64,
    seen_fill_rev: u64,
    _subs: Vec<gpui_kit::Subscription>,
}

impl FriendsTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.url_fill_rev, s.active_tab == Tab::Friends)
                };
                if main_rev == this.seen_main_rev {
                    return;
                }
                this.seen_main_rev = main_rev;
                if rev != this.seen_fill_rev {
                    this.seen_fill_rev = rev;
                    if let Some(d) = store.read(cx).url_fill.clone().filter(|d| d.is_dm) {
                        // app.js btnUrlApply（DM 側）
                        this.reset(window, cx);
                        set_text(&this.channel, d.channel_id, window, cx);
                        this.name.update(cx, |s, cx| s.focus(window, cx));
                    }
                }
                if active {
                    cx.notify();
                }
            }),
        );
        let kind = new_opt_select(
            vec![
                Opt::new("dm", "DM（ダイレクトメッセージ）"),
                Opt::new("mention", "メンション（<@ユーザーID> 付与）"),
            ],
            window,
            cx,
        );
        kind.update(cx, |s, cx| {
            s.set_selected_value(&"dm".to_string(), window, cx)
        });
        let (seen_main_rev, seen_fill_rev) = {
            let s = store.read(cx);
            (s.main_rev, s.url_fill_rev)
        };
        Self {
            url: plain_input(
                "DM画面のURL（https://discord.com/channels/@me/...）を貼るとDMチャンネルIDを自動入力します",
                window,
                cx,
            ),
            name: plain_input("例: たろう / フレンドA", window, cx),
            pass: plain_input("例: たろう, たなか", window, cx),
            kind,
            channel: plain_input("例: 987654321098765432", window, cx),
            user: plain_input("例: 112233445566778899", window, cx),
            prepend: false,
            store,
            editing: None,
            seen_main_rev,
            seen_fill_rev,
            _subs: subs,
        }
    }

    fn set_kind(&self, mention: bool, window: &mut Window, cx: &mut Context<Self>) {
        let v = if mention { "mention" } else { "dm" }.to_string();
        self.kind
            .update(cx, |s, cx| s.set_selected_value(&v, window, cx));
    }

    /// app.js resetFriendForm
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        for s in [&self.url, &self.name, &self.pass, &self.channel, &self.user] {
            set_text(s, "", window, cx);
        }
        self.set_kind(false, window, cx);
        self.prepend = false;
        cx.notify();
    }

    /// app.js startEditFriend
    fn start_edit(&mut self, f: &DiscordTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(f.id.clone());
        set_text(&self.name, f.name.clone(), window, cx);
        set_text(&self.pass, join_csv(&f.passphrases), window, cx);
        self.set_kind(f.kind == DiscordTargetKind::Mention, window, cx);
        set_text(&self.channel, f.channel_id.clone(), window, cx);
        set_text(&self.user, f.user_id.clone(), window, cx);
        self.prepend = f.prepend_mention;
        self.name.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn parse_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = text_of(&self.url, cx).trim().to_string();
        match parse_dm_url(&raw) {
            Some(id) => {
                set_text(&self.channel, id, window, cx);
                self.toast("URLからDMチャンネルIDを入力しました", ToastLevel::Ok, cx);
            }
            None => self.toast(
                "Discord DM のURL（.../channels/@me/DMチャンネルID）を貼ってください",
                ToastLevel::Error,
                cx,
            ),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = text_of(&self.name, cx).trim().to_string();
        if name.is_empty() {
            self.toast("フレンド名を入力してください", ToastLevel::Error, cx);
            self.name.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let pass = split_csv(&text_of(&self.pass, cx));
        let mention = self.kind.read(cx).selected_value().map(String::as_str) == Some("mention");
        let entry = DiscordTarget {
            id: self.editing.clone().unwrap_or_else(|| gen_id("fr")),
            passphrases: if pass.is_empty() {
                vec![name.clone()]
            } else {
                pass
            },
            name,
            server_name: String::new(),
            kind: if mention {
                DiscordTargetKind::Mention
            } else {
                DiscordTargetKind::Dm
            },
            guild_id: String::new(),
            channel_id: text_of(&self.channel, cx).trim().to_string(),
            user_id: text_of(&self.user, cx).trim().to_string(),
            prepend_mention: self.prepend || mention,
            webhook_url: String::new(),
        };
        let list = upsert(self.store.read(cx).targets(), entry);
        self.reset(window, cx);
        self.store.update(cx, |s, cx| s.save_targets(list, cx));
    }

    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.as_deref() == Some(id) {
            self.reset(window, cx);
        }
        let next = without(self.store.read(cx).targets(), id);
        self.store.update(cx, |s, cx| s.save_targets(next, cx));
    }

    fn toast(&self, msg: &str, level: ToastLevel, cx: &mut Context<Self>) {
        let msg = msg.to_string();
        self.store.update(cx, |s, cx| s.show_toast(msg, level, cx));
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let active = store.active_target_id().unwrap_or_default();
        let friends: Vec<DiscordTarget> = store.targets().into_iter().filter(is_friend).collect();
        let header = card_header(
            "フレンドリスト".into(),
            Some(widgets::hint_inline(format!("{}人", friends.len())).into_any_element()),
        );
        if friends.is_empty() {
            return widgets::card().child(header).child(widgets::empty_state(
                "まだフレンドが登録されていません。上のフォームから名前・合言葉・DMチャンネルID（またはユーザーID）を登録できます。",
            ));
        }
        let mut rows = Vec::new();
        for (idx, f) in friends.into_iter().enumerate() {
            let selected = f.id == active;
            let mention = f.kind == DiscordTargetKind::Mention;
            let display = target_display_name(&f);
            let mut line = vec![dest_name(display.clone())];
            line.push(if mention {
                tag_badge("メンション", TagKind::Plain)
            } else {
                tag_badge("DM", TagKind::Green)
            });
            if selected {
                line.push(tag_badge("選択中", TagKind::Green));
            }
            for p in &f.passphrases {
                line.push(tag_badge(format!("合言葉: {p}"), TagKind::Plain));
            }
            if f.prepend_mention && !f.user_id.is_empty() {
                line.push(tag_badge("@自動メンション", TagKind::Amber));
            }
            let mut parts = Vec::new();
            if !f.channel_id.is_empty() {
                parts.push(format!("DM ID: {}", f.channel_id));
            }
            if !f.user_id.is_empty() {
                parts.push(format!("ユーザーID: {}", f.user_id));
            }
            let sub = if parts.is_empty() {
                "ID未設定（名前検索で確認）".to_string()
            } else {
                parts.join(" / ")
            };
            let this = cx.entity();
            let this2 = cx.entity();
            let edit_target = f.clone();
            let del_id = f.id.clone();
            rows.push(
                dest_row(true, selected, false)
                    .child(dest_left(avatar(&display, mention), line, sub))
                    .child(row_actions(
                        &self.store,
                        idx,
                        &f.id,
                        selected,
                        "この人を選ぶ",
                        "DMを開く",
                        move |window, cx| {
                            this.update(cx, |tab, cx| tab.start_edit(&edit_target, window, cx))
                        },
                        move |window, cx| {
                            this2.update(cx, |tab, cx| tab.delete(&del_id, window, cx))
                        },
                    )),
            );
        }
        widgets::card().child(header).child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .mt(px(10.))
                .children(rows),
        )
    }
}

impl Render for FriendsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.editing.as_ref().and_then(|id| {
            self.store
                .read(cx)
                .targets()
                .into_iter()
                .find(|t| &t.id == id)
        }) {
            Some(f) => format!("フレンド「{}」を編集", target_display_name(&f)),
            None => "フレンド（DM / メンション）を追加".into(),
        };
        let cancel = self.editing.is_some().then(|| {
            widgets::button(
                "btnFrCancelEdit",
                "編集キャンセル",
                BtnKind::Secondary,
                true,
                cx.listener(|this, _, window, cx| this.reset(window, cx)),
            )
            .into_any_element()
        });
        let prepend = self.prepend;
        let this = cx.entity();
        let form = widgets::card()
            .child(card_header(title, cancel))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .mb(px(10.))
                    .child(div().flex_1().min_w_0().child(input(&self.url)))
                    .child(widgets::button(
                        "btnFrParseUrl",
                        "URLから入力",
                        BtnKind::Secondary,
                        true,
                        cx.listener(|this, _, window, cx| this.parse_url(window, cx)),
                    )),
            )
            .child(
                form_grid_3(window)
                    .child(field3("フレンド名 *", input(&self.name)))
                    .child(field3("呼び名・合言葉（カンマ区切り）", input(&self.pass)))
                    .child(field3("種類", input_select(&self.kind)))
                    .child(field3("DMチャンネルID（DM直行用）", input(&self.channel)))
                    .child(field3("ユーザーID（メンション / 識別用）", input(&self.user)))
                    // label style="justify-content: flex-end" の中の .checkbox-row.small-check（padding-bottom 6px）
                    .child(
                        div().flex().flex_col().justify_end().pb(px(6.)).child(widgets::checkbox_row(
                            "frPrependMention",
                            "送信時に <@ユーザーID> を自動付与",
                            prepend,
                            true,
                            move |v, _, cx| {
                                let v = *v;
                                this.update(cx, |tab, cx| {
                                    tab.prepend = v;
                                    cx.notify();
                                })
                            },
                        )),
                    ),
            )
            .child(
                widgets::row()
                    .justify_between()
                    .mt(px(12.))
                    .child(
                        widgets::hint(
                            "ヒント: リスト未登録のフレンドでも「〇〇にDM」「〇〇を開いて」と呼べば Discord 検索から確認して開けます。",
                        )
                        .mt(px(0.)),
                    )
                    .child(widgets::button(
                        "btnFrSave",
                        if self.editing.is_some() { "変更を保存" } else { "+ フレンドを登録" },
                        BtnKind::Primary,
                        false,
                        cx.listener(|this, _, window, cx| this.save(window, cx)),
                    )),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(form)
            .child(self.render_list(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_url() {
        assert_eq!(
            parse_channel_url("https://discord.com/channels/123/456"),
            Some(("123".into(), "456".into()))
        );
        assert_eq!(
            parse_channel_url("https://discord.com/Channels/@ME/789"),
            Some(("@me".into(), "789".into()))
        );
        assert_eq!(
            parse_channel_url("https://discord.com/channels/abc/456"),
            None
        );
        assert_eq!(
            parse_dm_url("https://discord.com/channels/@me/42"),
            Some("42".into())
        );
        assert_eq!(
            parse_dm_url("https://discord.com/channels/1/2"),
            Some("2".into())
        );
        assert_eq!(parse_dm_url("nothing"), None);
    }
}
