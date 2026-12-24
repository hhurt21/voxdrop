//! style.css のクラスを 1 対 1 で写した部品。
//! 押しボタンは押しボタンのまま（Switch/Toggle にしない）、チェックボックスは四角のチェックボックスのまま。

use super::theme as t;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, App, ClickEvent, Div, ElementId, FontWeight, Hsla, SharedString,
    Stateful, Window,
};

/// Chromium の :focus-visible の輪（Tab で移ったときだけ出る。濃い 2px の輪の外に白い 1px）
pub fn focus_ring() -> Vec<gpui_kit::BoxShadow> {
    let ring = |c: Hsla, spread: f32| gpui_kit::BoxShadow {
        color: c,
        offset: gpui_kit::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(spread),
        inset: false,
    };
    vec![ring(gpui_kit::rgb(0x101010).into(), 2.), ring(gpui_kit::rgb(0xffffff).into(), 3.)]
}

/// `<button>` と同じく Tab で移れて、Enter / Space で押せるようにする
pub fn tabbable(el: Stateful<Div>) -> Stateful<Div> {
    el.tab_index(0).focus_visible(|s| s.shadow(focus_ring()))
}

/// `title="…"`（マウスを乗せると出る説明）
pub fn titled(el: Stateful<Div>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    if text.is_empty() {
        return el;
    }
    el.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx))
}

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
    tabbable(div().id(id))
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
    tabbable(div().id(id))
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
        let btn = tabbable(div().id(ElementId::Name(format!("{id}-{i}").into())))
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

/// Chromium の既定のチェックボックス（13×13・角丸 2px・margin 3px 3px 3px 4px）。
/// 未チェック: 白地に #767676 の枠、チェック: #0075ff に白いチェック。
/// `group` を付けた親（ラベル）にマウスが乗ると枠が濃くなる（label の :hover と同じ）。
fn native_check_box(checked: bool, group: &'static str) -> Div {
    let base = div()
        .flex_none()
        .size(px(13.))
        .mt(px(3.))
        .mb(px(3.))
        .ml(px(4.))
        .mr(px(3.))
        .rounded(px(2.))
        .border_1()
        .flex()
        .items_center()
        .justify_center();
    if checked {
        base.bg(gpui_kit::rgb(0x0075ff))
            .border_color(gpui_kit::rgb(0x0075ff))
            .group_hover(group, |s| s.bg(gpui_kit::rgb(0x005cc8)).border_color(gpui_kit::rgb(0x005cc8)))
            .child(
                gpui_kit::component::Icon::new(gpui_kit::component::IconName::Check)
                    .size(px(11.))
                    .text_color(gpui_kit::rgb(0xffffff)),
            )
    } else {
        base.bg(gpui_kit::rgb(0xffffff))
            .border_color(gpui_kit::rgb(0x767676))
            .group_hover(group, |s| s.border_color(gpui_kit::rgb(0x4f4f4f)))
    }
}

const CHECK_GROUP: &str = "native-checkbox";

/// `<label class="checkbox-row [small-check]"><input type="checkbox"><span>…</span></label>`
pub fn checkbox_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    small: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let size = if small { 11.5 } else { 13. };
    let color = if small { t::text_muted() } else { t::text() };
    let on_change = std::rc::Rc::new(on_change);
    let on_row = on_change.clone();
    div()
        .id(id)
        .group(CHECK_GROUP)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .text_size(px(size))
        .text_color(color)
        .child(focusable_check_box(checked, on_change))
        .child(div().min_w_0().child(label.into()))
        .on_click(move |_, window, cx| on_row(&!checked, window, cx))
}

/// 文言の無い `<input type="checkbox">`
pub fn check_only(
    id: impl Into<ElementId>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_change = std::rc::Rc::new(on_change);
    let on_row = on_change.clone();
    div()
        .id(id)
        .group(CHECK_GROUP)
        .flex_none()
        .cursor_pointer()
        .child(focusable_check_box(checked, on_change))
        .on_click(move |_, window, cx| on_row(&!checked, window, cx))
}

/// チェックボックスの四角。Tab で移れて Space で切り替わる（Enter では切り替わらない）
fn focusable_check_box(
    checked: bool,
    on_change: std::rc::Rc<dyn Fn(&bool, &mut Window, &mut App)>,
) -> Stateful<Div> {
    div()
        .id("checkbox")
        .tab_index(0)
        .rounded(px(2.))
        .focus_visible(|s| s.shadow(focus_ring()))
        .child(native_check_box(checked, CHECK_GROUP))
        .on_click(move |ev, window, cx| {
            // 四角を押したときは行（label）へ伝えない（二重に切り替わらないように）
            cx.stop_propagation();
            if let ClickEvent::Keyboard(k) = ev {
                if matches!(k.button, gpui_kit::KeyboardButton::Enter) {
                    return;
                }
            }
            on_change(&!checked, window, cx)
        })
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
        tabbable(base)
            .bg(gpui_kit::rgb(0xefefef))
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

/// `.ab-result.show`（`.err` は赤）。中身の改行は HTML と同じく空白になる
pub fn result_box(text: impl Into<SharedString>, err: bool) -> Div {
    let (bg, border): (Hsla, Hsla) = if err {
        (gpui_kit::rgba(0xda373c24).into(), gpui_kit::rgba(0xda373c73).into())
    } else {
        (gpui_kit::rgba(0x5865f21f).into(), gpui_kit::rgba(0x5865f266).into())
    };
    div()
        .mt(px(8.))
        .py(px(7.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.5))
        .child(text.into())
}

/// CSS の `repeat(auto-fill|auto-fit, minmax(min, 1fr))` の列数（`width` は並べる箱の幅）
pub fn auto_cols(width: f32, min: f32, gap: f32) -> usize {
    (((width + gap) / (min + gap)).floor() as usize).max(1)
}

/// タブの中のカードの中身の幅（窓の幅 − サイドバー 210 − .tab-panel の左右 36 − .card の左右 32 と枠 2）
pub fn card_inner_width(window: &Window) -> f32 {
    let w: f32 = window.viewport_size().width.into();
    (w - 210. - 36. - 34.).max(200.)
}

/// `<select style="width: auto">` の幅（いちばん長い項目の文字幅 + 左右の余白 + ▼）。
/// Chromium は文字を測るが、ここでは全角 1 字 = 13px・半角 1 字 ≒ 7px で見積もる
pub fn auto_select_width<'a>(labels: impl IntoIterator<Item = &'a str>) -> f32 {
    let text = labels
        .into_iter()
        .map(|l| {
            l.chars()
                .map(|c| if (c as u32) < 0x2000 { 7.2 } else { 13. })
                .sum::<f32>()
        })
        .fold(0f32, f32::max);
    text + 20. + 2. + 22.
}

/// `<input type="number" min max step>` の上下ボタン（stepUp / stepDown）の計算。
/// 空や読めない値は 0 として扱い、min を基準に step の倍数へそろえてから min / max に収める。
#[derive(Debug, Clone, Copy)]
pub struct NumSpec {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: f64,
}

impl NumSpec {
    pub const fn new(min: Option<f64>, max: Option<f64>, step: f64) -> Self {
        Self { min, max, step }
    }

    pub fn stepped(&self, current: &str, up: bool) -> String {
        let v: f64 = current.trim().parse().unwrap_or(0.0);
        let base = self.min.unwrap_or(0.0);
        let n = (v - base) / self.step;
        let near = n.round();
        let n = if (n - near).abs() < 1e-9 { near } else { n };
        let k = if up {
            if n.fract() == 0.0 { n + 1.0 } else { n.ceil() }
        } else if n.fract() == 0.0 {
            n - 1.0
        } else {
            n.floor()
        };
        let mut out = base + k * self.step;
        if let Some(min) = self.min {
            out = out.max(min);
        }
        if let Some(max) = self.max {
            out = out.min(max);
        }
        let out = (out * 1e6).round() / 1e6;
        if out.fract() == 0.0 {
            format!("{}", out as i64)
        } else {
            format!("{out}")
        }
    }
}

const NUM_GROUP: &str = "native-number";
/// 押し続けたときに続けて変わり始めるまで / その後の間隔（Chromium の数値欄と同じくらい）
const SPIN_INITIAL_MS: u64 = 250;
const SPIN_REPEAT_MS: u64 = 50;

thread_local! {
    /// 押し続けている上下ボタンの繰り返し（同時に押せるのは 1 つ）
    static SPIN_TASK: std::cell::RefCell<Option<gpui_kit::Task<()>>> = const { std::cell::RefCell::new(None) };
}

fn stop_spin() {
    SPIN_TASK.with(|t| t.borrow_mut().take());
}

/// Chromium の数値入力欄の上下ボタン（マウスが乗っているか入力中だけ出る・右端 15px）
fn spin_button(
    id: &'static str,
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    spec: NumSpec,
    focused: bool,
    on_commit: Option<std::rc::Rc<dyn Fn(&mut Window, &mut App)>>,
) -> Div {
    let half = |up: bool| {
        let state = state.clone();
        let on_commit = on_commit.clone();
        div()
            .id((id, up as usize))
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::rgb(0xffffff))
            .hover(|s| s.bg(gpui_kit::rgb(0xe5e5e5)))
            .active(|s| s.bg(gpui_kit::rgb(0xc4c4c4)))
            .text_size(px(6.))
            .line_height(relative(1.))
            .text_color(gpui_kit::rgb(0x505050))
            .child(if up { "▲" } else { "▼" })
            // Chromium と同じく押した瞬間に 1 段、押し続けると少し待ってから続けて変わる
            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                let step = {
                    let state = state.clone();
                    let on_commit = on_commit.clone();
                    std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                        let now = state.read(cx).value().to_string();
                        let next = spec.stepped(&now, up);
                        state.update(cx, |s, cx| {
                            s.set_value(next, window, cx);
                            cx.emit(gpui_kit::component::input::InputEvent::Change);
                            s.focus(window, cx);
                        });
                        if let Some(f) = on_commit.as_ref() {
                            f(window, cx);
                        }
                    })
                };
                step(window, cx);
                let task = window.spawn(cx, async move |cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(SPIN_INITIAL_MS))
                        .await;
                    loop {
                        let step = step.clone();
                        if cx.update(move |window, cx| step(window, cx)).is_err() {
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(SPIN_REPEAT_MS))
                            .await;
                    }
                });
                SPIN_TASK.with(|t| *t.borrow_mut() = Some(task));
                cx.stop_propagation();
            })
            .on_mouse_up(gpui_kit::MouseButton::Left, |_, _, _| stop_spin())
            .on_mouse_up_out(gpui_kit::MouseButton::Left, |_, _, _| stop_spin())
            .on_hover(|hovered, _, _| {
                if !*hovered {
                    stop_spin();
                }
            })
    };
    let spin = div()
        .flex_none()
        .w(px(15.))
        .h(px(18.))
        .flex()
        .flex_col()
        .child(half(true))
        .child(half(false));
    if focused {
        spin
    } else {
        spin.invisible().group_hover(NUM_GROUP, |s| s.visible())
    }
}

/// `<input type="number" class="input">`。上下キーでも 1 段ずつ変わる。
/// `on_commit` は app.js でこの欄の change に saveNow が付いているときだけ渡す。
pub fn number_input(
    id: &'static str,
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    spec: NumSpec,
    on_commit: Option<std::rc::Rc<dyn Fn(&mut Window, &mut App)>>,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    use gpui_kit::Focusable;
    let focused = state.focus_handle(cx).is_focused(window);
    let st = state.clone();
    let commit = on_commit.clone();
    div()
        .id(id)
        .group(NUM_GROUP)
        .child(input(state).suffix(spin_button(id, state, spec, focused, on_commit)))
        .capture_key_down(move |ev, window, cx| {
            let up = match ev.keystroke.key.as_str() {
                "up" => true,
                "down" => false,
                _ => return,
            };
            let now = st.read(cx).value().to_string();
            let next = spec.stepped(&now, up);
            st.update(cx, |s, cx| {
                s.set_value(next, window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::Change);
            });
            if let Some(f) = commit.as_ref() {
                f(window, cx);
            }
            cx.stop_propagation();
        })
}


/// `.draft-area`（resize: vertical / min-height 70px）の右下のつまみで高さを変えられる `<textarea>`。
/// 高さは窓を閉じるまで覚えておく（Chromium も再読み込みまでは同じ）。
pub fn resizable_textarea(
    key: &'static str,
    state: &gpui_kit::Entity<gpui_kit::component::input::TextareaState>,
) -> Stateful<Div> {
    let h = TEXTAREA_HEIGHTS.with(|m| m.borrow().get(key).copied());
    let area = gpui_kit::component::input::Textarea::new(state)
        .text_size(px(13.))
        .line_height(relative(1.5));
    let area = match h {
        Some(h) => area.h(px(h)),
        None => area.min_h(px(70.)),
    };
    div()
        .id(key)
        .relative()
        .child(area)
        .child(
            // Chromium の右下のつまみ（斜めの線）
            div()
                .id("resizer")
                .absolute()
                .right(px(1.))
                .bottom(px(1.))
                .size(px(12.))
                .flex()
                .items_end()
                .justify_end()
                .cursor(gpui_kit::CursorStyle::ResizeUpDown)
                .text_size(px(9.))
                .line_height(relative(1.))
                .text_color(t::text_muted())
                .child("◢")
                .on_drag(TextareaResize(key), |_, _, _, cx| cx.new(|_| gpui_kit::EmptyView)),
        )
        .on_drag_move::<TextareaResize>(move |ev, window, _cx| {
            let TextareaResize(k) = *ev.drag(_cx);
            if k != key {
                return;
            }
            let top: f32 = ev.bounds.origin.y.into();
            let y: f32 = ev.event.position.y.into();
            let new_h = (y - top + 6.).max(70.);
            TEXTAREA_HEIGHTS.with(|m| m.borrow_mut().insert(key, new_h));
            window.refresh();
        })
}

#[derive(Clone, Copy)]
struct TextareaResize(&'static str);

thread_local! {
    static TEXTAREA_HEIGHTS: std::cell::RefCell<std::collections::HashMap<&'static str, f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(test)]
mod num_tests {
    use super::NumSpec;

    #[test]
    fn step_up_down() {
        let n = NumSpec::new(Some(300.), Some(5000.), 100.);
        assert_eq!(n.stepped("1500", true), "1600");
        assert_eq!(n.stepped("1500", false), "1400");
        assert_eq!(n.stepped("5000", true), "5000");
        assert_eq!(n.stepped("", true), "300");
        assert_eq!(n.stepped("1550", true), "1600");
        assert_eq!(n.stepped("1550", false), "1500");
        let o = NumSpec::new(Some(0.2), Some(1.), 0.05);
        assert_eq!(o.stepped("0.5", true), "0.55");
        assert_eq!(o.stepped("", false), "0.2");
        let x = NumSpec::new(None, None, 1.);
        // auto-fill / auto-fit の列数
        assert_eq!(super::auto_cols(1000., 310., 10.), 3);
        assert_eq!(super::auto_cols(300., 310., 10.), 1);
        assert_eq!(super::auto_cols(630., 310., 10.), 2);
        assert_eq!(x.stepped("-3", false), "-4");
        assert_eq!(x.stepped("", true), "1");
    }
}
