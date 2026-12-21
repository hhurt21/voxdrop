//! wry（WebView2）版の画面の受け口（GPUI 移行 Phase 0）。
//!
//! メイン画面（ui/index.html + style.css + app.js）とミニ HUD（ui/overlay.html）の WebView を作り、
//! `app_core::UiSink` へ送られた `BackendEvent` を `window.onBackendEvent(...)` として JS へ流す。
//! wry への依存はこのファイルだけに置く。GPUI 版ができたらこのファイルごと外せる。

use crate::app_core::{UiBackend, UiSink, UiTargets};
use crate::ipc::BackendEvent;
use tao::window::Window;
use wry::{WebView, WebViewBuilder};

const INDEX_HTML_TEMPLATE: &str = include_str!("../ui/index.html");
const STYLE_CSS: &str = include_str!("../ui/style.css");
const APP_JS: &str = include_str!("../ui/app.js");
const OVERLAY_HTML: &str = include_str!("../ui/overlay.html");

fn build_index_html() -> String {
    INDEX_HTML_TEMPLATE
        .replace("/*__STYLE_CSS__*/", STYLE_CSS)
        .replace("/*__APP_JS__*/", APP_JS)
}

pub struct WryUi {
    main: WebView,
    overlay: WebView,
}

impl WryUi {
    fn send(&self, targets: UiTargets, event: &BackendEvent, report_errors: bool) {
        if targets.is_empty() {
            return;
        }
        // 両方へ送るときも JSON 化は 1 回だけ（旧 emit_all と同じ）
        let script = event.to_eval_script();
        for (on, webview) in [(targets.main, &self.main), (targets.overlay, &self.overlay)] {
            if !on {
                continue;
            }
            if let Err(err) = webview.evaluate_script(&script) {
                if report_errors {
                    eprintln!("[ipc->js error] {}", err);
                }
            }
        }
    }
}

impl UiBackend for WryUi {
    fn deliver(&self, targets: UiTargets, event: &BackendEvent) {
        self.send(targets, event, true);
    }

    fn deliver_quiet(&self, targets: UiTargets, event: &BackendEvent) {
        self.send(targets, event, false);
    }
}

/// メイン画面の WebView（作っただけで、まだ送信口にはつないでいない）。
pub struct MainView(WebView);
/// ミニ HUD の WebView。
pub struct OverlayView(WebView);

/// メイン画面の WebView を作る。`on_ipc` は JS からの `window.ipc.postMessage(...)` 本文を受け取る。
/// 窓・WebView を作る順番は以前の main.rs と同じにするため、メインと HUD は別々に作る。
pub fn build_main(window: &Window, on_ipc: impl Fn(String) + 'static) -> wry::Result<MainView> {
    let webview = WebViewBuilder::new()
        .with_html(build_index_html())
        .with_ipc_handler(move |request| {
            on_ipc(request.body().to_string());
        })
        .build(window)?;
    Ok(MainView(webview))
}

/// ミニ HUD（透過）の WebView を作る。
pub fn build_overlay(
    window: &Window,
    on_ipc: impl Fn(String) + 'static,
) -> wry::Result<OverlayView> {
    let webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_html(OVERLAY_HTML)
        .with_ipc_handler(move |request| {
            on_ipc(request.body().to_string());
        })
        .build(window)?;
    Ok(OverlayView(webview))
}

/// 2 つの WebView を業務ロジック用の送信口にまとめる。
pub fn into_sink(main: MainView, overlay: OverlayView) -> UiSink {
    UiSink::new(WryUi {
        main: main.0,
        overlay: overlay.0,
    })
}
