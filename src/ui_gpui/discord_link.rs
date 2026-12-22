//! 「Discord 連携・リモコン」タブ（ui/index.html の #tab-discord-link）。
//! ①画面スキャン（UI Automation）②声で操作するリモコン（24 ボタン）③公式 Bot 連携。

use super::fields::{gen_id, text_of, ConfigField};
use super::store::{AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, input, BtnKind};
use crate::config::{DiscordTarget, DiscordTargetKind};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{div, px, rgba, Context, Entity, FontWeight, Subscription, Window};

/// data-remote / 見出し / 音声コマンド（index.html の .remote-grid と同じ順）
const REMOTE: &[(&str, &str, &str)] = &[
    (
        "mute_mic",
        "🎤 マイクミュート (ON)",
        "「通話ミュート」「マイクオフ」",
    ),
    (
        "unmute_mic",
        "🎙️ マイク解除 (戻す)",
        "「ミュート解除」「マイク戻して」",
    ),
    (
        "deafen",
        "🔇 スピーカーミュート (ON)",
        "「スピーカーミュート」「デフン」",
    ),
    (
        "undeafen",
        "🔊 スピーカー解除 (戻す)",
        "「スピーカー解除」「デフン解除」",
    ),
    (
        "nav_back",
        "◀ 前の画面へ戻る",
        "「前の画面」「画面戻して」 (Alt+←)",
    ),
    (
        "nav_forward",
        "▶ 次の画面へ進む",
        "「次の画面」「画面進めて」 (Alt+→)",
    ),
    (
        "prev_channel",
        "▲ 前のチャンネル",
        "「前のチャンネル」 (Alt+↑)",
    ),
    (
        "next_channel",
        "▼ 次のチャンネル",
        "「次のチャンネル」 (Alt+↓)",
    ),
    (
        "prev_unread",
        "🔔 前の未読チャンネル",
        "「前の未読」 (Alt+Shift+↑)",
    ),
    (
        "next_unread",
        "🔔 次の未読チャンネル",
        "「未読へ」「次の未読」 (Alt+Shift+↓)",
    ),
    (
        "prev_server",
        "🌐 前のサーバー",
        "「前のサーバー」 (Ctrl+Alt+↑)",
    ),
    (
        "next_server",
        "🌐 次のサーバー",
        "「次のサーバー」 (Ctrl+Alt+↓)",
    ),
    (
        "scroll_up",
        "⬆ 上にスクロール",
        "「上にスクロール」 (PageUp)",
    ),
    (
        "scroll_down",
        "⬇ 下にスクロール",
        "「下にスクロール」 (PageDown)",
    ),
    (
        "jump_present",
        "⏬ 最新メッセージへ戻る",
        "「最新へ」「一番下へ」 (Shift+PgDn)",
    ),
    (
        "mark_read",
        "✔ サーバーを既読にする",
        "「既読にして」 (Shift+Esc)",
    ),
    ("edit_last", "✏ 直前の発言を編集", "「直前を編集」 (↑)"),
    (
        "cancel_escape",
        "✖ 編集キャンセル・閉じる / 既読",
        "「編集キャンセル」「検索を閉じる」 (Esc)",
    ),
    (
        "enter",
        "↵ 編集確定 / 決定",
        "「送信して」「エンター」 (Enter)",
    ),
    (
        "search",
        "🔍 チャンネル内検索",
        "「チャンネル検索」 (Ctrl+F)",
    ),
    (
        "quick_switcher",
        "🔎 クイックスイッチャー",
        "「クイック切替」 (Ctrl+K)",
    ),
    (
        "toggle_members",
        "👥 メンバー表示 / 非表示",
        "「メンバー表示 / 非表示」 (Ctrl+U)",
    ),
    (
        "toggle_pins",
        "📌 ピン留め表示 / 非表示",
        "「ピン留め表示」 (Ctrl+P)",
    ),
    (
        "toggle_inbox",
        "📥 受信トレイ表示 / 非表示",
        "「受信トレイ」 (Ctrl+I)",
    ),
];

pub struct DiscordLinkTab {
    store: Entity<AppStore>,
    delay: Entity<InputState>,
    bot_token: ConfigField,
    seen_main_rev: u64,
    seen_config_rev: u64,
    seen_fields_rev: u64,
    _subs: Vec<Subscription>,
}

impl DiscordLinkTab {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let bot_token = ConfigField::new(
            &store,
            "公式 Discord Bot Token を入力...",
            true,
            |c| c.discord_integration.bot_token.clone(),
            |c, v| c.discord_integration.bot_token = v.trim().to_string(),
            &mut subs,
            window,
            cx,
        );
        let delay = cx.new(|cx| InputState::new(window, cx).default_value("2"));
        subs.push(
            cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
                let (main_rev, active) = {
                    let s = store.read(cx);
                    (s.main_rev, s.active_tab == Tab::DiscordLink)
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
            delay,
            bot_token,
            seen_main_rev,
            seen_config_rev: 0,
            seen_fields_rev: 0,
            _subs: subs,
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rev, frev) = {
            let s = self.store.read(cx);
            (s.config_rev, s.fields_rev)
        };
        if rev != self.seen_config_rev || frev != self.seen_fields_rev {
            self.seen_config_rev = rev;
            self.seen_fields_rev = frev;
            if let Some(cfg) = self.store.read(cx).config.clone() {
                self.bot_token.sync(&cfg, window, cx);
            }
        }
    }

    fn toast(&self, msg: impl Into<String>, level: ToastLevel, cx: &mut Context<Self>) {
        let msg = msg.into();
        self.store.update(cx, |s, cx| s.show_toast(msg, level, cx));
    }

    /// app.js btnImportScan
    fn import_scan(&mut self, cx: &mut Context<Self>) {
        let Some(scan) = self.store.read(cx).scan.clone() else {
            return;
        };
        let mut list = self.store.read(cx).targets();
        let mut added = 0;
        for ch in &scan.channels {
            let exists = list.iter().any(|t| {
                t.kind == DiscordTargetKind::Channel
                    && t.name == ch.name
                    && t.server_name == ch.server_name
            });
            if !exists && !ch.name.is_empty() {
                list.push(DiscordTarget {
                    id: gen_id("scan_ch"),
                    name: ch.name.clone(),
                    server_name: if ch.server_name.is_empty() {
                        scan.active_server.clone()
                    } else {
                        ch.server_name.clone()
                    },
                    passphrases: vec![ch.name.clone()],
                    kind: DiscordTargetKind::Channel,
                    guild_id: String::new(),
                    channel_id: String::new(),
                    user_id: String::new(),
                    prepend_mention: false,
                    webhook_url: String::new(),
                });
                added += 1;
            }
        }
        for fr in &scan.friends {
            let exists = list.iter().any(|t| {
                matches!(t.kind, DiscordTargetKind::Dm | DiscordTargetKind::Mention)
                    && &t.name == fr
            });
            if !exists && !fr.is_empty() {
                list.push(DiscordTarget {
                    id: gen_id("scan_fr"),
                    name: fr.clone(),
                    server_name: String::new(),
                    passphrases: vec![fr.clone()],
                    kind: DiscordTargetKind::Dm,
                    guild_id: String::new(),
                    channel_id: String::new(),
                    user_id: String::new(),
                    prepend_mention: false,
                    webhook_url: String::new(),
                });
                added += 1;
            }
        }
        if added > 0 {
            self.store.update(cx, |s, cx| s.save_targets(list, cx));
            self.toast(
                format!("{added}件のチャンネル／フレンドを取り込みました！"),
                ToastLevel::Ok,
                cx,
            );
        } else {
            self.toast(
                "新しく追加できる項目はありませんでした（既に登録済み）",
                ToastLevel::Info,
                cx,
            );
        }
    }

    fn sync_bot(&mut self, cx: &mut Context<Self>) {
        let token = self.bot_token.value(cx).trim().to_string();
        if token.is_empty() {
            self.toast(
                "公式 Discord Bot Token を入力してください",
                ToastLevel::Error,
                cx,
            );
            return;
        }
        self.toast(
            "公式 Discord Bot から同期しています...",
            ToastLevel::Info,
            cx,
        );
        self.store.update(cx, |s, _| {
            s.send(ClientCommand::SyncDiscordBot { bot_token: token })
        });
    }

    fn remote(&mut self, action: &'static str, cx: &mut Context<Self>) {
        // parseInt(value, 10) || 0（先頭の数字だけ読む）
        let raw = text_of(&self.delay, cx);
        let raw = raw.trim();
        let digits: String = raw
            .char_indices()
            .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && (*c == '-' || *c == '+')))
            .map(|(_, c)| c)
            .collect();
        let sec = digits.parse::<i64>().unwrap_or(0);
        let delay_ms = (sec * 1000).max(0) as u64;
        self.store.update(cx, |s, _| {
            s.send(ClientCommand::DiscordRemoteAction {
                action: action.to_string(),
                delay_ms: Some(delay_ms),
            })
        });
    }
}

impl Render for DiscordLinkTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let di = store
            .config
            .as_ref()
            .map(|c| c.discord_integration.clone())
            .unwrap_or_default();
        let scan = store.scan.clone();

        // ① 画面スキャン
        let s_scan = self.store.clone();
        let s_clip = self.store.clone();
        let mut scan_card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title("Discord 画面スキャン（UI Automation・Bot不要・安全）"))
                    .child(widgets::button(
                        "btnScanDiscord",
                        "Discord 画面をスキャン",
                        BtnKind::Primary,
                        true,
                        move |_, _, cx| {
                            s_scan.update(cx, |s, cx| {
                                s.show_toast("Discord 画面をスキャンしています...", ToastLevel::Info, cx);
                                s.send(ClientCommand::ScanDiscordUi);
                            })
                        },
                    )),
            )
            .child(widgets::hint(
                "Windows標準のアクセシビリティAPIで、現在 Discord に表示されているサーバー・テキストチャンネル・DMフレンド名を読み取ります（改造・インジェクション一切なし）。",
            ))
            .child(div().mt(px(10.)).child(widgets::checkbox_row(
                "chkClipboardWatch",
                "リンクコピー自動キャッチ（Discordで「リンクをコピー」すると自動で登録バナーを表示）",
                di.clipboard_url_watch,
                false,
                move |v, _, cx| {
                    let v = *v;
                    s_clip.update(cx, |s, cx| {
                        s.edit_config_and_save(|c| c.discord_integration.clipboard_url_watch = v, cx)
                    })
                },
            )));
        if let Some(scan) = scan {
            let servers = if scan.servers.is_empty() {
                "未検出".to_string()
            } else {
                scan.servers.join(", ")
            };
            let channels = if scan.channels.is_empty() {
                "未検出".to_string()
            } else {
                scan.channels
                    .iter()
                    .map(|c| format!("#{}", c.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let friends = if scan.friends.is_empty() {
                "未検出".to_string()
            } else {
                scan.friends.join(", ")
            };
            scan_card = scan_card.child(
                // .scan-box
                div()
                    .mt(px(12.))
                    .p(px(12.))
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(8.))
                    .child(
                        widgets::row()
                            .justify_between()
                            .child(widgets::strong(scan.message.clone()))
                            .child(widgets::button(
                                "btnImportScan",
                                "検出した相手を一括追加",
                                BtnKind::Success,
                                true,
                                cx.listener(|this, _, _, cx| this.import_scan(cx)),
                            )),
                    )
                    .child(
                        // .scan-details
                        div()
                            .mt(px(8.))
                            .text_size(px(12.))
                            .text_color(t::text_muted())
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(format!("サーバー: {servers}"))
                            .child(format!("チャンネル: {channels}"))
                            .child(format!("DMフレンド: {friends}")),
                    ),
            );
        }

        // ② リモコン
        let cols = if window.viewport_size().width <= px(780.) {
            2
        } else {
            3
        };
        let buttons = REMOTE
            .iter()
            .enumerate()
            .map(|(i, (action, title, voice))| {
                let action: &'static str = action;
                div()
                    .id(("remote-btn", i))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .bg(t::bg_darkest())
                    .border_1()
                    .border_color(t::border())
                    .rounded(px(8.))
                    .py(px(9.))
                    .px(px(11.))
                    .text_color(t::text())
                    .cursor_pointer()
                    .hover(|s| s.border_color(t::accent()).bg(rgba(0x5865f21f)))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .child(*title),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(t::text_muted())
                            .child(*voice),
                    )
                    .tab_index(0)
                    .focus_visible(|s| s.shadow(widgets::focus_ring()))
                    .on_click(cx.listener(move |this, _, _, cx| this.remote(action, cx)))
            });
        let remote_card = widgets::card()
            .child(
                widgets::row()
                    .justify_between()
                    .child(widgets::card_title(
                        "声で操作する Discord リモコン（すべてON/解除・戻る/進む両対応）",
                    ))
                    .child(
                        widgets::small_label()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child("テスト遅延(秒):")
                            .child(div().w(px(64.)).text_color(t::text()).child(widgets::number_input("remoteDelaySec", &self.delay, widgets::NumSpec::new(Some(0.), Some(5.), 1.), None, window, cx))),
                    ),
            )
            .child(widgets::hint(
                "通話ミュート・スピーカーミュートは Discord 画面の状態を確認して重複反転を防ぎます。各ボタン右側の音声コマンドを喋るだけで操作できます。",
            ))
            .child(
                div()
                    .grid()
                    .grid_cols(cols)
                    .gap(px(8.))
                    .mt(px(12.))
                    .children(buttons),
            );

        // ③ 公式 Bot
        let s_bot = self.store.clone();
        let bot_card = widgets::card()
            .child(widgets::card_title("公式 Discord Bot 連携（任意・自分の管理サーバー一括同期）"))
            .child(widgets::hint(
                "Discord Developer Portal で作成した自分用の公式 Bot をサーバーに招待し、Bot Token を入力すると全サーバーのテキストチャンネル＆メンバーを一括取得できます（個人トークンは不要・使用しません）。",
            ))
            .child(
                widgets::row()
                    .mt(px(10.))
                    .child(div().flex_1().min_w_0().child(input(&self.bot_token.state)))
                    .child(widgets::button(
                        "btnSyncBot",
                        "サーバー・チャンネルを一括同期",
                        BtnKind::Primary,
                        true,
                        cx.listener(|this, _, _, cx| this.sync_bot(cx)),
                    )),
            )
            .child(div().mt(px(10.)).child(widgets::checkbox_row(
                "chkBotSend",
                "チャンネル送信時に Bot API で裏から直接送信する（OFF＝自分のアカウントで安全に自動入力）",
                di.use_bot_for_send,
                false,
                move |v, _, cx| {
                    let v = *v;
                    s_bot.update(cx, |s, cx| {
                        s.edit_config_and_save(|c| c.discord_integration.use_bot_for_send = v, cx)
                    })
                },
            )));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(scan_card)
            .child(remote_card)
            .child(bot_card)
    }
}
