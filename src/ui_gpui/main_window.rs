//! メイン画面のシェル（ui/index.html の .app-shell）。
//! 左: 210px サイドバー（ブランド・11 タブ・録音ボタン・宛先 / 最前面）
//! 右: 52px トップバー（ステータスピル・右端の 4 ボタン）＋タブの中身＋右下のトースト。

use super::commands::CommandsTab;
use super::dashboard::Dashboard;
use super::diagnostics::DiagnosticsTab;
use super::dictionary::DictionaryTab;
use super::guard::GuardTab;
use super::local_llm::LocalLlmTab;
use super::settings::SettingsTab;
use super::discord_link::DiscordLinkTab;
use super::dm_tts::DmTtsTab;
use super::targets::{ChannelsTab, FriendsTab};
use super::store::{AppStore, Tab, ToastLevel};
use super::theme as t;
use super::widgets::{self, pill, BtnKind, PillKind};
use crate::ipc::ClientCommand;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Window,
};

pub struct MainWindow {
    store: Entity<AppStore>,
    dashboard: Entity<Dashboard>,
    channels: Entity<ChannelsTab>,
    friends: Entity<FriendsTab>,
    discord_link: Entity<DiscordLinkTab>,
    dm_tts: Entity<DmTtsTab>,
    commands: Entity<CommandsTab>,
    dictionary: Entity<DictionaryTab>,
    guard: Entity<GuardTab>,
    diagnostics: Entity<DiagnosticsTab>,
    local_llm: Entity<LocalLlmTab>,
    settings: Entity<SettingsTab>,
    /// window.prompt の入力欄
    dialog_input: Entity<InputState>,
    /// window.confirm は開くと OK ボタンにフォーカスが来る（Enter で OK・Esc でキャンセル）
    dialog_ok: gpui_kit::FocusHandle,
    seen_dialog_rev: u64,
    seen_main_rev: u64,
    seen_level_rev: u64,
    _subs: Vec<Subscription>,
}

/// サイドバーの並び（セクション見出し込み、index.html と同じ順番・同じ表示名）
enum NavEntry {
    Tab(Tab, &'static str),
    Section(&'static str),
}

const NAV: &[NavEntry] = &[
    NavEntry::Tab(Tab::Dashboard, "ダッシュボード"),
    NavEntry::Section("Discord 宛先"),
    NavEntry::Tab(Tab::Channels, "サーバー・チャンネル"),
    NavEntry::Tab(Tab::Friends, "フレンド・DM"),
    NavEntry::Tab(Tab::DiscordLink, "Discord 連携・リモコン"),
    NavEntry::Tab(Tab::DmTts, "DM読み上げ (VOICEVOX)"),
    NavEntry::Section("カスタマイズ"),
    NavEntry::Tab(Tab::Diagnostics, "音声診断・モデル比較"),
    NavEntry::Tab(Tab::LocalLlm, "ローカルLLM補正"),
    NavEntry::Tab(Tab::Commands, "合言葉・音声コマンド"),
    NavEntry::Tab(Tab::Dictionary, "辞書・整形"),
    NavEntry::Tab(Tab::Guard, "安全ガード・自動化"),
    NavEntry::Tab(Tab::Settings, "詳細設定"),
];

impl MainWindow {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // メイン画面に関係する変更のときだけ描き直す（AudioLevel はダッシュボード表示中のみ）
        cx.observe(&store, |this: &mut Self, store, cx| {
            let s = store.read(cx);
            let main_dirty = s.main_rev != this.seen_main_rev;
            let level_dirty = s.active_tab == Tab::Dashboard && s.level_rev != this.seen_level_rev;
            if main_dirty || level_dirty {
                this.seen_main_rev = s.main_rev;
                this.seen_level_rev = s.level_rev;
                cx.notify();
            }
        })
        .detach();
        let dashboard = cx.new(|cx| Dashboard::new(store.clone(), window, cx));
        let channels = cx.new(|cx| ChannelsTab::new(store.clone(), window, cx));
        let friends = cx.new(|cx| FriendsTab::new(store.clone(), window, cx));
        let discord_link = cx.new(|cx| DiscordLinkTab::new(store.clone(), window, cx));
        let dm_tts = cx.new(|cx| DmTtsTab::new(store.clone(), window, cx));
        let commands = cx.new(|cx| CommandsTab::new(store.clone(), window, cx));
        let dictionary = cx.new(|cx| DictionaryTab::new(store.clone(), window, cx));
        let guard = cx.new(|cx| GuardTab::new(store.clone(), window, cx));
        let diagnostics = cx.new(|cx| DiagnosticsTab::new(store.clone(), window, cx));
        let local_llm = cx.new(|cx| LocalLlmTab::new(store.clone(), window, cx));
        let settings = cx.new(|cx| SettingsTab::new(store.clone(), window, cx));
        let dialog_input = cx.new(|cx| InputState::new(window, cx));
        let mut subs = Vec::new();
        // 確認・入力の枠が開いたら、入力欄に初期値を入れてカーソルを置く
        subs.push(cx.observe_in(&store, window, |this: &mut Self, store, window, cx| {
            let (rev, prompt) = {
                let s = store.read(cx);
                (s.dialog_rev, s.dialog.as_ref().and_then(|d| d.prompt.clone()))
            };
            if rev != this.seen_dialog_rev {
                this.seen_dialog_rev = rev;
                if let Some(p) = prompt {
                    this.dialog_input.update(cx, |s, cx| {
                        s.set_value(p, window, cx);
                        s.focus(window, cx);
                    });
                } else if store.read(cx).dialog.is_some() {
                    window.focus(&this.dialog_ok, cx);
                }
            }
        }));
        subs.push(cx.subscribe_in(&dialog_input, window, |this, state, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let text = state.read(cx).value().to_string();
                this.store.update(cx, |s, cx| s.confirm_dialog(text, cx));
            }
        }));
        Self {
            store,
            dashboard,
            channels,
            friends,
            discord_link,
            dm_tts,
            commands,
            dictionary,
            guard,
            diagnostics,
            local_llm,
            settings,
            dialog_input,
            dialog_ok: cx.focus_handle().tab_index(0).tab_stop(true),
            seen_dialog_rev: 0,
            seen_main_rev: 0,
            seen_level_rev: 0,
            _subs: subs,
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let active = store.active_tab;
        let st = &store.status;

        let mut nav = div()
            .id("nav")
            .flex()
            .flex_col()
            .gap(px(3.))
            .flex_1()
            .overflow_y_scroll();
        for (i, entry) in NAV.iter().enumerate() {
            match entry {
                NavEntry::Section(label) => {
                    // .nav-section（10.5px / 700 / 0.04em / uppercase / #72767d / padding 10px 10px 3px）
                    nav = nav.child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(t::nav_section())
                            .pt(px(10.))
                            .px(px(10.))
                            .pb(px(3.))
                            .child(label.to_uppercase()),
                    );
                }
                NavEntry::Tab(tab, label) => {
                    let tab = *tab;
                    let is_active = tab == active;
                    let store_h = self.store.clone();
                    nav = nav.child(
                        div()
                            .id(("nav-btn", i))
                            .rounded(px(6.))
                            .py(px(9.))
                            .px(px(12.))
                            .text_size(px(13.))
                            .cursor_pointer()
                            .map(|b| {
                                if is_active {
                                    b.bg(t::nav_active())
                                        .text_color(t::white())
                                        .font_weight(FontWeight::SEMIBOLD)
                                } else {
                                    b.text_color(t::text_muted())
                                        .hover(|s| s.bg(t::nav_hover()).text_color(t::text()))
                                }
                            })
                            .child(*label)
                            .tab_index(0)
                            .focus_visible(|s| s.shadow(widgets::focus_ring()))
                            .on_click(move |_, _, cx| {
                                store_h.update(cx, |s, cx| s.switch_tab(tab, cx));
                            }),
                    );
                }
            }
        }

        // .btn-listen（.off / .on / .sleeping）
        let (listen_bg, listen_fg, listen_label) = if !st.listening {
            (t::secondary(), t::white(), "録音 OFF")
        } else if st.sleeping {
            (t::amber(), t::bg_darkest(), "スリープ中")
        } else if st.recognizing {
            (t::green(), t::white(), "認識中...")
        } else {
            (t::green(), t::white(), "録音 ON")
        };
        let store_h = self.store.clone();
        let listen_btn = div()
            .id("btnToggleListen")
            .w_full()
            .rounded(px(8.))
            .py(px(10.))
            .px(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_size(px(13.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(listen_bg)
            .text_color(listen_fg)
            .cursor_pointer()
            .child(div().size(px(9.)).rounded_full().bg(listen_fg))
            .child(listen_label)
            .tab_index(0)
            .focus_visible(|s| s.shadow(widgets::focus_ring()))
            .on_click(move |_, _, cx| {
                store_h.read(cx).send(ClientCommand::ToggleListening);
            });

        let target_label: SharedString = if st.panic_mode {
            "*** (非表示)".into()
        } else if st.active_discord_target_label.is_empty() {
            if store.has_status {
                "現在の画面（未指定）".into()
            } else {
                "現在の画面".into()
            }
        } else {
            st.active_discord_target_label.clone().into()
        };
        let proc_label: SharedString = if st.active_process.is_empty() {
            "未検出".into()
        } else {
            st.active_process.clone().into()
        };

        div()
            .w(px(210.))
            .flex_none()
            .h_full()
            .bg(t::bg_sidebar())
            .border_r_1()
            .border_color(t::bg_darkest())
            .flex()
            .flex_col()
            .py(px(14.))
            .px(px(10.))
            .child(
                // .brand
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(4.))
                    .px(px(8.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .mb(px(12.))
                    .child(
                        div()
                            .size(px(34.))
                            .rounded(px(10.))
                            .bg(t::accent())
                            .text_color(t::white())
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(17.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child("V"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("VoxDrop"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t::text_muted())
                                    .child("Voice to Chat"),
                            ),
                    ),
            )
            .child(nav)
            .child(
                // .sidebar-footer
                div()
                    .border_t_1()
                    .border_color(t::border())
                    .pt(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(listen_btn)
                    .child(mini_status("宛先:", target_label))
                    .child(mini_status("最前面:", proc_label)),
            )
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let st = &store.status;
        let has = store.has_status;
        let panic = st.panic_mode;

        // app.js の StatusChanged と同じ文言・色
        let (listen_text, listen_kind) = if !has {
            ("停止中", PillKind::Plain)
        } else if !st.listening {
            ("停止中", PillKind::Plain)
        } else if st.sleeping {
            ("音声スリープ", PillKind::Warn)
        } else if st.recognizing {
            ("認識中", PillKind::Active)
        } else {
            ("録音待機中", PillKind::Ok)
        };
        let ph = if st.phase.is_empty() { "idle" } else { st.phase.as_str() };
        let phase_text = if panic {
            "セーフ停止"
        } else {
            match ph {
                "rescuing" => "2パス救済",
                "countdown" => "送信カウント",
                "recognizing" => "推論中",
                "listening" => "収音待機",
                _ => "待機",
            }
        };
        let phase_kind = if panic {
            PillKind::Warn
        } else {
            match ph {
                "recognizing" | "rescuing" => PillKind::Active,
                "listening" => PillKind::Ok,
                _ => PillKind::Plain,
            }
        };
        let (rn_text, rn_kind) = if !has {
            ("ノイズ抑制: ON".to_string(), PillKind::Plain)
        } else if st.rnnoise_enabled {
            (
                format!(
                    "ノイズ抑制: {}",
                    if st.noise_stt_engine.is_empty() { "ON" } else { &st.noise_stt_engine }
                ),
                PillKind::Ok,
            )
        } else {
            ("ノイズ抑制: OFF".to_string(), PillKind::Plain)
        };
        let tgt_label = if panic {
            "*** (非表示)".to_string()
        } else if st.active_discord_target_label.is_empty() {
            if has { "現在の画面（未指定）" } else { "現在の画面" }.to_string()
        } else {
            st.active_discord_target_label.clone()
        };
        let dt_text = format!(
            "{}{}",
            if st.target_locked { "🔒 宛先: " } else { "宛先: " },
            tgt_label
        );
        let dt_kind = if st.active_discord_target_id.is_some() {
            PillKind::Active
        } else {
            PillKind::Plain
        };
        let proc = if st.active_process.is_empty() { "未検出" } else { &st.active_process };
        let (guard_text, guard_kind) = if !has {
            ("ガード: 待機".to_string(), PillKind::Plain)
        } else if st.target_active {
            (format!("許可対象: {proc}"), PillKind::Ok)
        } else {
            (format!("非対象: {proc}"), PillKind::Warn)
        };
        let (stt_text, stt_kind) = if !has {
            ("STT: 読み込み中...".to_string(), PillKind::Plain)
        } else {
            (
                format!(
                    "STT: {}{}",
                    st.stt_engine,
                    if st.stt_ready { " (準備完了)" } else { " (待機)" }
                ),
                if st.stt_ready { PillKind::Ok } else { PillKind::Plain },
            )
        };
        let dev = if st.stt_device.is_empty() { "-" } else { &st.stt_device };
        let lat = if st.last_infer_ms > 0 {
            format!(" ({}ms / RTF {:.2})", st.last_infer_ms, st.last_rtf)
        } else {
            String::new()
        };
        let dev_kind = if dev.contains("Vulkan") || dev.contains("DirectML") {
            PillKind::Ok
        } else {
            PillKind::Plain
        };
        let mut env = Vec::new();
        if st.night_mode_active {
            env.push("🌙夜間");
        }
        if st.eco_mode_active {
            env.push("🔋Eco");
        }
        if st.portable_mode {
            env.push("💾Portable");
        }

        let pills = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .child(pill(listen_text, listen_kind))
            .child(pill(phase_text, phase_kind))
            .child(pill(rn_text, rn_kind))
            .child(pill(dt_text, dt_kind))
            .child(pill(guard_text, guard_kind))
            .child(pill(stt_text, stt_kind))
            .child(pill(format!("推論: {dev}{lat}"), dev_kind))
            .when(!env.is_empty(), |d| d.child(pill(env.join(" "), PillKind::Plain)))
            .when_some(st.active_profile.clone(), |d, p| {
                d.child(pill(format!("プロファイル: {p}"), PillKind::Ok))
            });

        let s1 = self.store.clone();
        let s2 = self.store.clone();
        let s3 = self.store.clone();
        let s4 = self.store.clone();
        let actions = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .flex_none()
            .child(widgets::titled(
                widgets::button(
                    "btnTargetLock",
                    if st.target_locked { "🔒 宛先ロック中" } else { "🔓 宛先ロック" },
                    if st.target_locked { BtnKind::Warning } else { BtnKind::Secondary },
                    true,
                    move |_, _, cx| s1.read(cx).send(ClientCommand::ToggleTargetLock),
                ),
                "音声コマンドや自動検出による宛先変更を禁止します",
            ))
            .child(widgets::titled(
                widgets::button(
                    "btnPanicMute",
                    if panic { "🛡 セーフ中 (解除)" } else { "🛡 配信セーフ" },
                    if panic { BtnKind::PanicOn } else { BtnKind::Secondary },
                    true,
                    move |_, _, cx| s2.read(cx).send(ClientCommand::TogglePanicSafeMode),
                ),
                "配信中の誤認識事故を防ぐため、録音停止＆機密情報をマスクします",
            ))
            .child(widgets::button(
                "btnToggleOverlay",
                "ミニHUD切替",
                BtnKind::Secondary,
                true,
                move |_, _, cx| s3.read(cx).send(ClientCommand::ToggleOverlay),
            ))
            .child(widgets::button(
                "btnSaveAll",
                "設定を保存",
                BtnKind::Primary,
                true,
                move |_, _, cx| s4.update(cx, |s, _| s.save_now()),
            ));

        // .topbar（min-height 52px / padding 8px 18px / border-bottom var(--bg-darkest)）
        div()
            .min_h(px(52.))
            .flex_none()
            .bg(t::bg_main())
            .border_b_1()
            .border_color(t::bg_darkest())
            .py(px(8.))
            .px(px(18.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(div().flex_1().min_w_0().child(pills))
            .child(actions)
    }

    fn render_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.store.read(cx).active_tab;
        // .tab-panel（padding 16px 18px 24px / gap 14px / 縦スクロール）
        let panel = div()
            .id("tab-panel")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.))
            .pt(px(16.))
            .px(px(18.))
            .pb(px(24.));
        match tab {
            Tab::Dashboard => panel.child(self.dashboard.clone()).into_any_element(),
            Tab::Channels => panel.child(self.channels.clone()).into_any_element(),
            Tab::Friends => panel.child(self.friends.clone()).into_any_element(),
            Tab::DiscordLink => panel.child(self.discord_link.clone()).into_any_element(),
            Tab::DmTts => panel.child(self.dm_tts.clone()).into_any_element(),
            Tab::Commands => panel.child(self.commands.clone()).into_any_element(),
            Tab::Dictionary => panel.child(self.dictionary.clone()).into_any_element(),
            Tab::Guard => panel.child(self.guard.clone()).into_any_element(),
            Tab::Diagnostics => panel.child(self.diagnostics.clone()).into_any_element(),
            Tab::LocalLlm => panel.child(self.local_llm.clone()).into_any_element(),
            Tab::Settings => panel.child(self.settings.clone()).into_any_element(),
        }
    }

    /// window.confirm / window.prompt の代わりの枠（画面の上の中央。開いている間は画面を触れない）
    fn render_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.store.read(cx).dialog.clone()?;
        let (st_ok, st_cancel, st_esc) = (self.store.clone(), self.store.clone(), self.store.clone());
        let input = self.dialog_input.clone();
        let ink: gpui_kit::Hsla = gpui_kit::rgb(0x1f1f1f).into();
        let blue: gpui_kit::Hsla = gpui_kit::rgb(0x0b57d0).into();
        Some(
            div()
                .id("js-dialog-layer")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .on_key_down(move |ev, _, cx| {
                    if ev.keystroke.key == "escape" {
                        st_esc.update(cx, |s, cx| s.cancel_dialog(cx));
                    }
                })
                .child(
                    div()
                        .mt(px(8.))
                        .w(px(448.))
                        .bg(gpui_kit::rgb(0xffffff))
                        .text_color(ink)
                        .rounded(px(8.))
                        .shadow_lg()
                        .pt(px(20.))
                        .px(px(24.))
                        .pb(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(div().text_size(px(13.)).child(d.message.clone()))
                        .when(d.prompt.is_some(), |el| {
                            el.child(
                                Input::new(&self.dialog_input)
                                    .text_size(px(13.))
                                    .bg(gpui_kit::rgb(0xffffff))
                                    .text_color(ink)
                                    .border_color(gpui_kit::rgb(0x767676)),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .id("js-dialog-ok")
                                        .track_focus(&self.dialog_ok)
                                        .px(px(16.))
                                        .py(px(6.))
                                        .rounded_full()
                                        .bg(blue)
                                        .text_color(gpui_kit::rgb(0xffffff))
                                        .text_size(px(13.))
                                        .cursor_pointer()
                                        .child("OK")
                                        .tab_index(0)
                                        .focus_visible(|s| s.shadow(widgets::focus_ring()))
                                        .on_click(move |_, _, cx| {
                                            let text = input.read(cx).value().to_string();
                                            st_ok.update(cx, |s, cx| s.confirm_dialog(text, cx));
                                        }),
                                )
                                .child(
                                    div()
                                        .id("js-dialog-cancel")
                                        .px(px(16.))
                                        .py(px(6.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(gpui_kit::rgb(0x747775))
                                        .text_color(blue)
                                        .text_size(px(13.))
                                        .cursor_pointer()
                                        .child("キャンセル")
                                        .tab_index(0)
                                        .focus_visible(|s| s.shadow(widgets::focus_ring()))
                                        .on_click(move |_, _, cx| st_cancel.update(cx, |s, cx| s.cancel_dialog(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = self.store.read(cx).toasts.clone();
        // .toast-container（右下 16px、縦に 8px 間隔）
        let mut wrap = div()
            .absolute()
            .right(px(16.))
            .bottom(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.));
        for toast in toasts {
            let left = match toast.level {
                ToastLevel::Error => t::red(),
                ToastLevel::Ok => t::green(),
                ToastLevel::Info => t::accent(),
            };
            wrap = wrap.child(
                // .toast（#111214 / border 1px + 左 4px / radius 6px / 9px 14px / 12px）
                div()
                    .bg(t::toast_bg())
                    .text_color(t::text())
                    .border_1()
                    .border_color(t::border())
                    .border_l_4()
                    .border_color(left)
                    .rounded(px(6.))
                    .py(px(9.))
                    .px(px(14.))
                    .text_size(px(12.))
                    .max_w(px(420.))
                    .shadow_lg()
                    .child(toast.message),
            );
        }
        wrap
    }
}

/// .mini-status（11px / muted / 左右に振り分け / padding 0 4px）
fn mini_status(label: &'static str, value: SharedString) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .justify_between()
        .gap(px(6.))
        .text_size(px(11.))
        .text_color(t::text_muted())
        .px(px(4.))
        .child(div().flex_none().child(label))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_weight(FontWeight::BOLD)
                .child(value),
        )
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .overflow_hidden()
            .bg(t::bg_main())
            .text_color(t::text())
            .font_family(t::FONT_FAMILY)
            .text_size(t::font_size())
            .line_height(relative(1.3))
            .child(self.render_sidebar(cx))
            .child(
                // .content
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_topbar(cx))
                    .child(self.render_tab(cx)),
            )
            .child(self.render_toasts(cx))
            .children(self.render_dialog(cx))
    }
}
