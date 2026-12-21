//! ui/style.css の色・寸法をそのまま写したトークンと、gpui-component のテーマ上書き。
//! 値を変えるときは style.css の該当行と並べて確認すること（リデザイン禁止）。

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{px, rgb, rgba, App, Hsla, Pixels, SharedString};

/// style.css `:root`（L1-L16）
pub fn bg_darkest() -> Hsla {
    rgb(0x1e1f22).into()
}
pub fn bg_sidebar() -> Hsla {
    rgb(0x2b2d31).into()
}
pub fn bg_main() -> Hsla {
    rgb(0x313338).into()
}
pub fn bg_card() -> Hsla {
    rgb(0x2b2d31).into()
}
pub fn bg_input() -> Hsla {
    rgb(0x1e1f22).into()
}
pub fn border() -> Hsla {
    rgb(0x3f4147).into()
}
pub fn text() -> Hsla {
    rgb(0xf2f3f5).into()
}
pub fn text_muted() -> Hsla {
    rgb(0x949ba4).into()
}
pub fn accent() -> Hsla {
    rgb(0x5865f2).into()
}
pub fn accent_hover() -> Hsla {
    rgb(0x4752c4).into()
}
pub fn green() -> Hsla {
    rgb(0x23a55a).into()
}
pub fn green_hover() -> Hsla {
    rgb(0x1e8e4c).into()
}
pub fn red() -> Hsla {
    rgb(0xda373c).into()
}
pub fn amber() -> Hsla {
    rgb(0xf0b232).into()
}
pub fn white() -> Hsla {
    rgb(0xffffff).into()
}

/// .btn-secondary / .btn-listen.off
pub fn secondary() -> Hsla {
    rgb(0x4e5058).into()
}
/// .btn-secondary:hover
pub fn secondary_hover() -> Hsla {
    rgb(0x5c5f68).into()
}
/// .nav-section
pub fn nav_section() -> Hsla {
    rgb(0x72767d).into()
}
/// .nav-btn.active
pub fn nav_active() -> Hsla {
    rgb(0x404249).into()
}
/// .nav-btn:hover rgba(255,255,255,0.06)
pub fn nav_hover() -> Hsla {
    rgba(0xffffff0f).into()
}
/// .pill.ok の文字
pub fn pill_ok_text() -> Hsla {
    rgb(0x6ce59f).into()
}
/// .pill.active の文字
pub fn pill_active_text() -> Hsla {
    rgb(0xb4beff).into()
}
/// .link-btn / :hover
pub fn link() -> Hsla {
    rgb(0x9aa5ff).into()
}
pub fn link_hover() -> Hsla {
    rgb(0xc2c9ff).into()
}
/// .sep
pub fn sep() -> Hsla {
    rgb(0x4f545c).into()
}
/// .toast 背景
pub fn toast_bg() -> Hsla {
    rgb(0x111214).into()
}
/// .btn-warning:hover
pub fn warning_hover() -> Hsla {
    rgb(0xffd166).into()
}
/// .streaming-preview-line
pub fn preview_text() -> Hsla {
    rgb(0xa5b4fc).into()
}
pub fn preview_bg() -> Hsla {
    rgba(0x5865f224).into()
}
/// .confirm-banner rgba(88,101,242,0.18)
pub fn confirm_bg() -> Hsla {
    rgba(0x5865f22e).into()
}
/// .url-banner rgba(35,165,90,0.16)
pub fn url_bg() -> Hsla {
    rgba(0x23a55a29).into()
}
/// .countdown-banner rgba(240,178,50,0.16)
pub fn countdown_bg() -> Hsla {
    rgba(0xf0b23229).into()
}
/// .quick-chip.active rgba(88,101,242,0.25) / .quick-chip.dm.active rgba(35,165,90,0.24)
pub fn chip_active_bg() -> Hsla {
    rgba(0x5865f240).into()
}
pub fn chip_dm_active_bg() -> Hsla {
    rgba(0x23a55a3d).into()
}

/// フォント（body: "Segoe UI", "Yu Gothic UI", "Meiryo" / 13px）
pub const FONT_FAMILY: &str = "Segoe UI";
pub fn font_size() -> Pixels {
    px(13.)
}

/// gpui-component の部品（Checkbox / Slider / Select / Input）の色・角丸を style.css の値で上書きする。
pub fn apply(cx: &mut App) {
    // 先に暗色モードへ（モード切替は登録済みテーマを読み直すので、色の上書きは次の update で）
    Theme::update(cx, |theme| {
        theme.mode = ThemeMode::Dark;
    });
    Theme::update(cx, |theme| {
        theme.font_family = SharedString::from(FONT_FAMILY);
        theme.font_size = font_size();
        // .input / .draft-area の角丸 6px、select も同じ .input クラス
        theme.radius = px(6.);
        theme.radius_lg = px(8.);
        theme.shadow = false;

        let c = &mut theme.colors;
        c.background = bg_main();
        c.foreground = text();
        c.border = border();
        // .input / select: background var(--bg-input), border var(--border), focus で var(--accent)
        c.input = bg_input();
        c.ring = accent();
        c.caret = text();
        c.selection = rgba(0x5865f259).into();
        c.muted = bg_darkest();
        c.muted_foreground = text_muted();
        // チェック・スライダーの色（input[type=range] は accent-color: var(--accent)）
        c.primary = accent();
        c.primary_hover = accent_hover();
        c.primary_active = accent_hover();
        c.primary_foreground = white();
        c.slider_bar = accent();
        c.slider_thumb = accent();
        // select を開いたときの一覧。style.css は option を塗っていないので、Chromium の標準
        // （白地・黒字、選択中とマウスの乗った行は Windows の強調色 #0078d7 に白字）に合わせる。
        // 行の字の色は dashboard::Opt::render が持つ。
        c.popover = rgb(0xffffff).into();
        c.popover_foreground = rgb(0x000000).into();
        c.list = rgb(0xffffff).into();
        c.list_hover = rgb(0x0078d7).into();
        c.list_active = rgb(0x0078d7).into();
        c.list_active_border = rgb(0x0078d7).into();
        c.accent = rgb(0x0078d7).into();
        c.accent_foreground = rgb(0xffffff).into();
        c.scrollbar = Hsla::transparent_black();
        c.scrollbar_thumb = border();
        c.scrollbar_thumb_hover = secondary_hover();
        // 選択中の行は accent（青地に白字）で塗る
        theme.list.active_highlight = false;
    });
}
