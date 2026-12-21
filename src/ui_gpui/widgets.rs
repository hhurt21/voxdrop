//! style.css のクラスを 1 対 1 で写した部品。
//! 押しボタンは押しボタンのまま（Switch/Toggle にしない）、チェックボックスは四角のチェックボックスのまま。

use super::theme as t;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, App, ClickEvent, Div, ElementId, FontWeight, Hsla, SharedString,
    Stateful, Window,
};

/// .btn-primary / .btn-secondary / .btn-success / .btn-danger / .btn-warning
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Success,
    Danger,
    /// .btn-secondary.btn-warning（宛先ロック中）
    Warning,
    /// .btn-secondary.btn-panic-on（配信セーフ中）
    PanicOn,
}

/// `<button class="btn-* [btn-sm]">`
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: BtnKind,
    small: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, hover, fg): (Hsla, Hsla, Hsla) = match kind {
        BtnKind::Primary => (t::accent(), t::accent_hover(), t::white()),
        BtnKind::Secondary => (t::secondary(), t::secondary_hover(), t::white()),
        BtnKind::Success => (t::green(), t::green_hover(), t::white()),
        // .btn-danger に :hover の指定は無い
        BtnKind::Danger => (t::red(), t::red(), t::white()),
        BtnKind::Warning => (t::amber(), t::warning_hover(), t::bg_darkest()),
        BtnKind::PanicOn => (t::red(), t::red(), t::white()),
    };
    // .btn-* padding 7px 13px / .btn-sm 5px 11px / .btn-warning 8px 12px（後に書かれた規則が勝つ）
    let (py, px_) = match (kind, small) {
        (BtnKind::Warning, _) => (8., 12.),
        (_, true) => (5., 11.),
        (_, false) => (7., 13.),
    };
    let weight = if kind == BtnKind::Warning {
        FontWeight::BOLD
    } else {
        FontWeight::SEMIBOLD
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .py(px(py))
        .px(px(px_))
        .text_size(px(12.))
        .font_weight(weight)
        .line_height(relative(1.15))
        .text_color(fg)
        .bg(bg)
        .hover(move |s| s.bg(hover))
        .cursor_pointer()
        .child(label.into())
        .on_click(on_click)
}

/// .link-btn
pub fn link_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .text_size(px(11.5))
        .text_color(t::link())
        .hover(|s| s.text_color(t::link_hover()).underline())
        .cursor_pointer()
        .child(label.into())
        .on_click(on_click)
}

/// .pill（.ok / .warn / .active）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillKind {
    Plain,
    Ok,
    Warn,
    Active,
}

pub fn pill(text: impl Into<SharedString>, kind: PillKind) -> Div {
    let (border, fg) = match kind {
        PillKind::Plain => (t::border(), t::text_muted()),
        PillKind::Ok => (t::green(), t::pill_ok_text()),
        PillKind::Warn => (t::amber(), t::amber()),
        PillKind::Active => (t::accent(), t::pill_active_text()),
    };
    div()
        .flex_none()
        .text_size(px(11.))
        .py(px(3.))
        .px(px(9.))
        .rounded_full()
        .bg(t::bg_darkest())
        .text_color(fg)
        .border_1()
        .border_color(border)
        .line_height(relative(1.25))
        .child(text.into())
}

/// .card（h3 は card_title）
pub fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .bg(t::bg_card())
        .border_1()
        .border_color(t::border())
        .rounded(px(8.))
        .py(px(14.))
        .px(px(16.))
}

/// .card h3（margin 0 0 10px / 14px / 600）
pub fn card_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .mb(px(10.))
        .child(text.into())
}

/// .hint（margin-top 8px / 12px / muted / line-height 1.45）
pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .mt(px(8.))
        .text_size(px(12.))
        .text_color(t::text_muted())
        .line_height(relative(1.45))
        .child(text.into())
}

/// .hint-inline
pub fn hint_inline(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::NORMAL)
        .text_size(px(11.))
        .text_color(t::text_muted())
        .child(text.into())
}

/// .small-label
pub fn small_label() -> Div {
    div().text_size(px(12.)).text_color(t::text_muted())
}

/// `<strong>`（small-label の中の数値など）
pub fn strong(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::BOLD).child(text.into())
}

/// .row（flex / align-items center / gap 8px）
pub fn row() -> Div {
    div().flex().flex_row().items_center().gap(px(8.))
}

/// .segmented + .seg-btn（2 つ並びの切替ボタン）
pub fn segmented(
    id: impl Into<SharedString>,
    items: [(&'static str, bool); 2],
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let id: SharedString = id.into();
    let on_pick = std::rc::Rc::new(on_pick);
    let mut wrap = div()
        .grid()
        .grid_cols(2)
        .bg(t::bg_darkest())
        .rounded(px(6.))
        .p(px(3.))
        .gap(px(3.));
    for (i, (label, active)) in items.into_iter().enumerate() {
        let on_pick = on_pick.clone();
        let btn = div()
            .id(ElementId::Name(format!("{id}-{i}").into()))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .py(px(7.))
            .px(px(8.))
            .text_size(px(12.))
            .line_height(relative(1.15))
            .cursor_pointer()
            .map(|b| {
                if active {
                    b.bg(t::accent())
                        .text_color(t::white())
                        .font_weight(FontWeight::SEMIBOLD)
                } else {
                    b.text_color(t::text_muted())
                }
            })
            .child(label)
            .on_click(move |_, window, cx| on_pick(i, window, cx));
        wrap = wrap.child(btn);
    }
    wrap
}

/// .meter-wrap（.slim）+ .meter-bar（グラデーションの代わりに区間の色を重ねる）
pub fn meter(pct: f32, slim: bool, ai: bool, threshold_pct: Option<f32>) -> Div {
    let h = if slim { 7. } else { 14. };
    let pct = pct.clamp(0., 100.);
    let bar = gradient_bar(pct, ai);
    let mut wrap = div()
        .relative()
        .h(px(h))
        .w_full()
        .bg(t::bg_darkest())
        .rounded(px(7.))
        .overflow_hidden()
        .border_1()
        .border_color(t::border())
        .child(bar);
    if let Some(th) = threshold_pct {
        // .meter-threshold（白い 2px の縦線）
        wrap = wrap.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(th.clamp(0., 100.) / 100.))
                .w(px(2.))
                .bg(t::white()),
        );
    }
    wrap.map(|w| if slim { w.mt(px(4.)).mb(px(6.)) } else { w.mt(px(10.)).mb(px(6.)) })
}

/// linear-gradient(90deg, #23a55a, #5865f2, #f0b232)（AI バーは #5865f2 → #23a55a）
/// gpui の線形グラデーションは 2 色までなので、3 色は左右半分ずつの 2 本で描く。
/// CSS と同じく模様はバーの幅いっぱいに伸びる（幅 pct のバーの中に 100% 幅の模様を置いて切る）。
pub fn gradient_bar(pct: f32, ai: bool) -> Div {
    use gpui_kit::{linear_color_stop, linear_gradient, rgb};
    let grad = |a: u32, b: u32| {
        linear_gradient(90., linear_color_stop(rgb(a), 0.), linear_color_stop(rgb(b), 1.))
    };
    let inner = if ai {
        div().size_full().bg(grad(0x5865f2, 0x23a55a))
    } else {
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(div().w(relative(0.5)).h_full().bg(grad(0x23a55a, 0x5865f2)))
            .child(div().w(relative(0.5)).h_full().bg(grad(0x5865f2, 0xf0b232)))
    };
    div().h_full().w(relative(pct / 100.)).overflow_hidden().child(
        div()
            .h_full()
            .w(relative(if pct > 0. { 100. / pct } else { 1. }))
            .child(inner),
    )
}

/// `<label class="checkbox-row [small-check]"><input type="checkbox"><span>…</span></label>`
pub fn checkbox_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    small: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Checkbox {
    let size = if small { 11.5 } else { 13. };
    let color = if small { t::text_muted() } else { t::text() };
    Checkbox::new(id)
        .checked(checked)
        .label(label.into())
        .text_size(px(size))
        .text_color(color)
        .items_center()
        .on_click(on_change)
}

/// .empty-state
pub fn empty_state(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .justify_center()
        .text_color(t::text_muted())
        .py(px(18.))
        .px(px(8.))
        .text_size(px(12.))
        .child(text.into())
}

/// .tag-badge（.green / .amber）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagKind {
    Plain,
    Green,
    Amber,
}

pub fn tag_badge(text: impl Into<SharedString>, kind: TagKind) -> Div {
    let (bg, fg): (Hsla, Hsla) = match kind {
        TagKind::Plain => (gpui_kit::rgba(0x5865f233).into(), gpui_kit::rgb(0xc2c9ff).into()),
        TagKind::Green => (gpui_kit::rgba(0x23a55a38).into(), gpui_kit::rgb(0x6ce59f).into()),
        TagKind::Amber => (gpui_kit::rgba(0xf0b23233).into(), t::amber()),
    };
    div()
        .flex_none()
        .text_size(px(10.5))
        .font_weight(FontWeight::NORMAL)
        .py(px(1.))
        .px(px(7.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .child(text.into())
}

/// .form-grid-3（3 列 / 画面幅 820px 以下は 2 列 / gap 10px 12px）
pub fn form_grid_3(window: &Window) -> Div {
    let cols = if window.viewport_size().width <= px(820.) { 2 } else { 3 };
    div().grid().grid_cols(cols).gap_y(px(10.)).gap_x(px(12.))
}

/// `.form-grid-3 label`（縦並び / gap 4px / 11.5px / muted）。中の入力欄は通常の文字色に戻す
pub fn field3(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .min_w_0()
        .text_size(px(11.5))
        .text_color(t::text_muted())
        .child(label.into())
        .child(div().text_color(t::text()).text_size(px(13.)).child(control))
}

/// `<input class="input">`
pub fn input(state: &gpui_kit::Entity<gpui_kit::component::input::InputState>) -> gpui_kit::component::input::Input {
    gpui_kit::component::input::Input::new(state).text_size(px(13.))
}

/// 色クラスの無い `<button class="btn-sm">`（Chromium の標準ボタン: 薄い灰色・1px の枠・黒字）。
/// disabled のときは Chromium と同じく 3 割の濃さにして押せなくする。
pub fn native_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(2.))
        .border_1()
        .py(px(5.))
        .px(px(11.))
        .text_size(px(13.333))
        .line_height(relative(1.15))
        .child(label.into());
    if disabled {
        base.bg(gpui_kit::rgba(0xefefef4d))
            .border_color(gpui_kit::rgba(0x7676764d))
            .text_color(gpui_kit::rgba(0x1010104d))
    } else {
        base.bg(gpui_kit::rgb(0xefefef))
            .border_color(gpui_kit::rgb(0x767676))
            .text_color(gpui_kit::rgb(0x000000))
            .hover(|s| s.bg(gpui_kit::rgb(0xe5e5e5)).border_color(gpui_kit::rgb(0x4f4f4f)))
            .on_click(on_click)
    }
}

/// 文の一部だけ `<b>` や `<code>` になっている行（.hint など）の部品
#[derive(Debug, Clone, Copy)]
pub enum Seg {
    Text(&'static str),
    Bold(&'static str),
    /// `<code>`（lang="ja" の Chromium が使う既定の等幅フォント MS Gothic・同じ大きさ）
    Code(&'static str),
}

pub fn rich_text(parts: &[Seg], color: Hsla) -> gpui_kit::StyledText {
    let base = gpui_kit::font(t::FONT_FAMILY);
    let mut text = String::new();
    let mut runs = Vec::new();
    for p in parts {
        let (s, font) = match *p {
            Seg::Text(s) => (s, base.clone()),
            Seg::Bold(s) => (
                s,
                gpui_kit::Font {
                    weight: FontWeight::BOLD,
                    ..base.clone()
                },
            ),
            Seg::Code(s) => (s, gpui_kit::font("MS Gothic")),
        };
        text.push_str(s);
        runs.push(gpui_kit::TextRun {
            len: s.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    gpui_kit::StyledText::new(text).with_runs(runs)
}

/// `<p class="hint">` で中に `<b>` / `<code>` があるもの
pub fn rich_hint(parts: &[Seg]) -> Div {
    div()
        .mt(px(8.))
        .text_size(px(12.))
        .text_color(t::text_muted())
        .line_height(relative(1.45))
        .child(rich_text(parts, t::text_muted()))
}
