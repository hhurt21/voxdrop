//! ミニ HUD（ui/overlay.html）。400×168 の透過窓の中に、外周 6px・角丸 12px の箱を描く。
//! 状態ごとの枠色・ドット・タグ・宛先行・3px メーター・確認・カウントダウン・下書き・フッター。

use super::store::AppStore;
use super::theme as t;
use crate::config::{ActivationMode, InputMode};
use crate::ipc::ClientCommand;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, rgb, rgba, BoxShadow, Context, Div, Entity, FontWeight, Hsla,
    MouseButton, SharedString, Window,
};

pub struct OverlayView {
    store: Entity<AppStore>,
    seen_overlay_rev: u64,
    seen_level_rev: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HudState {
    Idle,
    Listening,
    Recognizing,
    Rescuing,
    Sleeping,
    Countdown,
    Panic,
}

impl OverlayView {
    pub fn new(store: Entity<AppStore>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        // HUD に関係する変更のときだけ描き直す（メイン画面向けのトーストなどでは描かない）
        cx.observe(&store, |this: &mut Self, store, cx| {
            let s = store.read(cx);
            if s.overlay_rev != this.seen_overlay_rev || s.level_rev != this.seen_level_rev {
                this.seen_overlay_rev = s.overlay_rev;
                this.seen_level_rev = s.level_rev;
                cx.notify();
            }
        })
        .detach();
        Self {
            store,
            seen_overlay_rev: 0,
            seen_level_rev: 0,
        }
    }
}

/// overlay.html の .tag（.ok / .accent / .warn / .danger）
fn tag(text: impl Into<SharedString>, kind: &'static str) -> Div {
    let (fg, bg): (Hsla, Hsla) = match kind {
        "ok" => (rgb(0x6ce59f).into(), rgba(0x23a55a2e).into()),
        "accent" => (rgb(0xc2c9ff).into(), rgba(0x5865f240).into()),
        "warn" => (rgb(0xffd166).into(), rgba(0xf0b23233).into()),
        "danger" => (rgb(0xff9999).into(), rgba(0xef444438).into()),
        _ => (rgb(0xb5bac1).into(), rgba(0xffffff14).into()),
    };
    div()
        .flex_none()
        .text_size(px(10.))
        .py(px(2.))
        .px(px(7.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .max_w(px(130.))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

impl Render for OverlayView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let st = &store.status;
        let phase = st.phase.as_str();
        let ptt = st.activation_mode == ActivationMode::PushToTalk;

        // overlay.html の StatusChanged と同じ判定順
        let (state, label) = if st.panic_mode {
            (HudState::Panic, "配信セーフ (ミュート)")
        } else if !st.listening {
            (HudState::Idle, if ptt { "PTT 待機中" } else { "停止中 (OFF)" })
        } else if st.sleeping {
            (HudState::Sleeping, "スリープ中")
        } else if phase == "rescuing" {
            (HudState::Rescuing, "高精度レスキュー中...")
        } else if phase == "countdown" {
            (HudState::Countdown, "送信カウントダウン")
        } else if phase == "recognizing" || st.recognizing {
            (HudState::Recognizing, "認識中...")
        } else {
            (HudState::Listening, if ptt { "PTT 録音中" } else { "録音待機中" })
        };
        // AudioLevel の is_speaking で .speaking が付く（StatusChanged が付けた状態の上に重なる）
        let speaking_class = store.level.speaking || state == HudState::Recognizing;

        // 枠の色（.hud.<state>。CSS の後勝ちに合わせて speaking/recognizing より後の規則を優先）
        let border: Hsla = match state {
            HudState::Panic => rgba(0xef4444e6).into(),
            HudState::Sleeping | HudState::Countdown => rgba(0xf0b232d9).into(),
            HudState::Listening if !speaking_class => rgba(0x23a55ab8).into(),
            HudState::Rescuing => rgba(0xa855f7eb).into(),
            HudState::Idle if !speaking_class => rgba(0xffffff24).into(),
            _ if speaking_class => rgba(0x3b82f6e6).into(),
            HudState::Listening => rgba(0x23a55ab8).into(),
            _ => rgba(0xffffff24).into(),
        };
        let (dot, glow): (Hsla, Option<Hsla>) = match state {
            HudState::Panic => (rgb(0xef4444).into(), Some(rgb(0xef4444).into())),
            HudState::Sleeping | HudState::Countdown => (rgb(0xf0b232).into(), None),
            HudState::Rescuing => (rgb(0xa855f7).into(), Some(rgb(0xa855f7).into())),
            _ if speaking_class => (rgb(0x3b82f6).into(), Some(rgb(0x3b82f6).into())),
            HudState::Listening => (rgb(0x23a55a).into(), None),
            _ => (rgb(0x72767d).into(), None),
        };

        let nc_name = st.noise_stt_engine.as_str();
        let nc_short = match nc_name {
            "dpdfnet-16k" => "DPDF16",
            "dpdfnet-48k" => "DPDF48",
            "gtcrn-16k" => "GTCRN",
            "deepfilternet3" => "DF3",
            _ if st.rnnoise_enabled => "RNNoise",
            _ if !store.has_status => "NC",
            _ => "NC OFF",
        };
        let nc_ok = !store.has_status
            || st.rnnoise_enabled
            || (!nc_name.is_empty() && nc_name != "off-hpf");
        let target_text = if !store.has_status {
            "待機中".to_string()
        } else if st.active_process.is_empty() {
            "未検出".to_string()
        } else {
            st.active_process.clone()
        };
        let dest = format!(
            "{}{}",
            if st.target_locked { "🔒 宛先: " } else { "宛先: " },
            if st.panic_mode {
                "*** (セーフモード)".to_string()
            } else if st.active_discord_target_label.is_empty() {
                if store.has_status { "現在の画面" } else { "現在の画面（未指定）" }.to_string()
            } else {
                st.active_discord_target_label.clone()
            }
        );
        let mode = if st.input_mode == InputMode::Direct { "ダイレクト" } else { "ドラフト" };

        let draft_trim = store.draft.trim().to_string();
        let (draft_text, draft_kind) = if let Some(p) = store
            .streaming_preview
            .as_ref()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
        {
            (format!("… {p}"), "preview")
        } else if draft_trim.is_empty() {
            ("下書きは空です".to_string(), "empty")
        } else {
            (draft_trim, "text")
        };

        let store_h = self.store.clone();
        let header = div()
            .id("hudDrag")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .cursor_move()
            // overlay.html: mousedown で DragOverlay を送る
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                store_h.read(cx).send(ClientCommand::DragOverlay);
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .child(
                        div()
                            .size(px(9.))
                            .flex_none()
                            .rounded_full()
                            .bg(dot)
                            .when_some(glow, |d, g| {
                                d.shadow(vec![BoxShadow {
                                    color: g,
                                    offset: gpui_kit::point(px(0.), px(0.)),
                                    blur_radius: px(8.),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                            }),
                    )
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .when(st.target_locked, |d| d.child(tag("🔒 ロック", "warn")))
                    .when_some(st.active_profile.clone(), |d, p| d.child(tag(p, "ok")))
                    .child(tag(nc_short, if nc_ok { "ok" } else { "" }))
                    .child(tag(target_text, if st.target_active { "ok" } else { "" })),
            );

        let pct = store.level.pct as f32;
        let meter = div()
            .h(px(3.))
            .w_full()
            .bg(rgba(0xffffff14))
            .rounded(px(2.))
            .overflow_hidden()
            .child({
                // overlay.html の .meter-fill は #23a55a → #5865f2（模様はメーター幅いっぱいに伸びる）
                use gpui_kit::{linear_color_stop, linear_gradient};
                div().h_full().w(relative(pct / 100.)).overflow_hidden().child(
                    div()
                        .h_full()
                        .w(relative(if pct > 0. { 100. / pct } else { 1. }))
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(rgb(0x23a55a), 0.),
                            linear_color_stop(rgb(0x5865f2), 1.),
                        )),
                )
            });

        let hint_err = store.hud_hint_err;
        let opacity = store.hud_opacity;

        // .hud（margin 6px / rgba(30,31,34,0.9) / 枠 1px / 角丸 12px / padding 9px 13px / 影）
        div()
            .size_full()
            .p(px(6.))
            .font_family(t::FONT_FAMILY)
            .text_color(t::text())
            .child(
                div()
                    .opacity(opacity)
                    .bg(rgba(0x1e1f22e6))
                    .border_1()
                    .border_color(border)
                    .rounded(px(12.))
                    .py(px(9.))
                    .px(px(13.))
                    .shadow(vec![BoxShadow {
                        color: rgba(0x00000073).into(),
                        offset: gpui_kit::point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .child(
                        // .dest-row
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.))
                            .text_color(rgb(0xc2c9ff))
                            .bg(rgba(0x5865f224))
                            .rounded(px(6.))
                            .py(px(3.))
                            .px(px(8.))
                            .child(dest)
                            .child(mode),
                    )
                    .child(meter)
                    .when_some(store.confirm.clone(), |d, c| {
                        // .confirm-box.show
                        d.child(
                            div()
                                .bg(rgba(0x5865f247))
                                .border_1()
                                .border_color(rgb(0x5865f2))
                                .rounded(px(7.))
                                .py(px(5.))
                                .px(px(8.))
                                .text_size(px(11.5))
                                .line_height(relative(1.35))
                                .child(div().font_weight(FontWeight::BOLD).text_color(t::white()).child(c.title))
                                .child(div().text_size(px(10.)).text_color(rgb(0xd6dbff)).child(c.subtitle)),
                        )
                    })
                    .when_some(store.countdown.clone(), |d, cd| {
                        let sec = cd.remaining_ms as f64 / 1000.0;
                        let p = (cd.remaining_ms as f32 / cd.total_ms.max(1) as f32 * 100.).clamp(0., 100.);
                        // .countdown-box.show
                        d.child(
                            div()
                                .bg(rgba(0xf0b23233))
                                .border_1()
                                .border_color(rgb(0xf0b232))
                                .rounded(px(7.))
                                .py(px(5.))
                                .px(px(8.))
                                .text_size(px(11.))
                                .line_height(relative(1.3))
                                .child(format!("送信まで {sec:.1}秒（「待って」/「取り消し」/ Esc で中止）"))
                                .child(
                                    div()
                                        .h(px(4.))
                                        .bg(rgba(0xffffff24))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .mt(px(4.))
                                        .child(div().h_full().w(relative(p / 100.)).bg(rgb(0xf0b232))),
                                ),
                        )
                    })
                    .child(
                        // .draft（.empty / .preview）
                        div()
                            .line_height(relative(1.38))
                            .min_h(px(19.))
                            .max_h(px(38.))
                            .overflow_hidden()
                            .map(|d| match draft_kind {
                                "empty" => d.text_size(px(11.5)).text_color(t::text_muted()),
                                "preview" => d.text_size(px(13.)).text_color(rgb(0xa5b4fc)).italic(),
                                _ => d.text_size(px(13.)).text_color(t::white()),
                            })
                            .child(draft_text),
                    )
                    .child(
                        // .footer-hint
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_size(px(10.))
                            .text_color(if hint_err { rgb(0xff9999).into() } else { t::text_muted() })
                            .child(store.hud_hint.clone()),
                    ),
            )
    }
}
