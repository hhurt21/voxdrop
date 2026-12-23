//! UI への送信口（GPUI 移行 Phase 0）。
//!
//! 業務ロジック（main.rs の各処理）は画面の作り方を知らずに `UiSink` へ `BackendEvent` を渡すだけにする。
//! いまは wry（WebView2）版の受け口 `ui_wry::WryUi` がつながっていて、GPUI 版ではここに
//! GPUI 側の受け口（`BackendEvent` を型のまま AppStore へ渡すもの）を差し替える。
//! このファイルは std と `ipc::BackendEvent` だけに依存し、wry / tao / GPUI には依存しない。
//!
//! Phase 1 で窓まわりも分けた: 業務ロジックは `WindowHost` 越しにメイン画面・ミニ HUD を出し入れし、
//! ワーカーは `EventProxy` でイベントループへ起床を送る。tao 版（`shell_wry`）と GPUI 版（`ui_gpui`）が
//! それぞれを実装する。

use crate::ipc::BackendEvent;
use std::sync::Arc;

/// ワーカー・トレイ・ホットキーのスレッドからイベントループへイベントを送る口。
/// 中身は tao の `EventLoopProxy` か GPUI 側のチャネル。送れなかったら（終了中など）`Err(())`。
pub struct EventProxy<E> {
    send: Arc<dyn Fn(E) -> Result<(), ()> + Send + Sync>,
}

impl<E> Clone for EventProxy<E> {
    fn clone(&self) -> Self {
        Self {
            send: self.send.clone(),
        }
    }
}

impl<E> EventProxy<E> {
    pub fn new(send: impl Fn(E) -> Result<(), ()> + Send + Sync + 'static) -> Self {
        Self {
            send: Arc::new(send),
        }
    }

    pub fn send_event(&self, event: E) -> Result<(), ()> {
        (self.send)(event)
    }
}

/// 起動時に窓を作るのに要る設定（AppState 全体は渡さない）。
#[derive(Debug, Clone)]
pub struct ShellConfig {
    pub start_minimized: bool,
    pub overlay_visible: bool,
    /// ミニ HUD の位置（物理座標。config.overlay.x/y）
    pub overlay_x: i32,
    pub overlay_y: i32,
    pub overlay_click_through: bool,
}

/// 業務ロジックから見た窓の操作。
pub trait WindowHost {
    fn main_visible(&self) -> bool;
    fn set_main_visible(&self, visible: bool);
    fn focus_main(&self);
    fn set_overlay_visible(&self, visible: bool);
    /// ミニ HUD の位置（論理座標。ゲーム別プロファイルの位置指定に使う。以前の tao 版と同じ扱い）
    fn set_overlay_position(&self, x: f64, y: f64);
    /// 設定に覚えた位置へ戻す（物理座標。拡大率は掛けない）
    fn restore_overlay_position(&self, x: i32, y: i32);
    fn set_overlay_click_through(&self, click_through: bool);
    /// ミニ HUD のドラッグ移動を始める（マウスボタン押下中に呼ばれる）
    fn drag_overlay(&self);
}

/// どの窓に届けるか。メイン画面とミニ HUD の 2 つ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiTargets {
    pub main: bool,
    pub overlay: bool,
}

impl UiTargets {
    pub const MAIN: UiTargets = UiTargets {
        main: true,
        overlay: false,
    };
    pub const OVERLAY: UiTargets = UiTargets {
        main: false,
        overlay: true,
    };
    pub const ALL: UiTargets = UiTargets {
        main: true,
        overlay: true,
    };

    pub fn is_empty(self) -> bool {
        !self.main && !self.overlay
    }
}

/// 画面側の受け口。wry 版・GPUI 版・テスト用がこれを実装する。
pub trait UiBackend {
    /// `targets` の窓へ `event` を届ける。届かなくても業務ロジックは止めない（いまの wry 版と同じ）。
    /// 届かなかったときはログに残す（旧 `emit()`）。
    fn deliver(&self, targets: UiTargets, event: &BackendEvent);

    /// 届かなくてもログに残さない版（旧 `emit_all()` と音声レベル）。
    fn deliver_quiet(&self, targets: UiTargets, event: &BackendEvent) {
        self.deliver(targets, event);
    }
}

/// 業務ロジックが持つ UI への送信口。
pub struct UiSink {
    backend: Box<dyn UiBackend>,
}

impl UiSink {
    pub fn new(backend: impl UiBackend + 'static) -> Self {
        Self {
            backend: Box::new(backend),
        }
    }

    /// メイン画面だけに送る（旧 `emit(&webview, ..)`）。
    pub fn emit(&self, event: &BackendEvent) {
        self.backend.deliver(UiTargets::MAIN, event);
    }

    /// ミニ HUD だけに送る（旧 `emit(&overlay_webview, ..)`）。
    pub fn emit_overlay(&self, event: &BackendEvent) {
        self.backend.deliver(UiTargets::OVERLAY, event);
    }

    /// メイン画面とミニ HUD の両方に送る（旧 `emit_all(&webview, &overlay_webview, ..)`）。
    pub fn emit_all(&self, event: &BackendEvent) {
        self.backend.deliver_quiet(UiTargets::ALL, event);
    }

    /// 送り先を呼び出し側で決める（音声レベルのように、見えている窓にだけ送るもの）。
    pub fn emit_to(&self, targets: UiTargets, event: &BackendEvent) {
        if !targets.is_empty() {
            self.backend.deliver_quiet(targets, event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<(UiTargets, String)>>>);

    impl UiBackend for Recorder {
        fn deliver(&self, targets: UiTargets, event: &BackendEvent) {
            let json = serde_json::to_string(event).unwrap();
            self.0.borrow_mut().push((targets, json));
        }
    }

    fn toast(msg: &str) -> BackendEvent {
        BackendEvent::Toast {
            level: "ok".into(),
            message: msg.into(),
        }
    }

    #[test]
    fn event_proxy_forwards_and_reports_closed() {
        let (tx, rx) = std::sync::mpsc::channel::<u32>();
        let proxy = EventProxy::new(move |v| tx.send(v).map_err(|_| ()));
        let p2 = proxy.clone();
        assert!(proxy.send_event(1).is_ok());
        assert!(p2.send_event(2).is_ok());
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(rx.recv().unwrap(), 2);
        drop(rx);
        assert!(proxy.send_event(3).is_err());
    }

    #[test]
    fn routes_to_the_right_windows() {
        let rec = Recorder::default();
        let ui = UiSink::new(rec.clone());
        ui.emit(&toast("a"));
        ui.emit_overlay(&toast("b"));
        ui.emit_all(&toast("c"));
        let got = rec.0.borrow();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, UiTargets::MAIN);
        assert_eq!(got[1].0, UiTargets::OVERLAY);
        assert_eq!(got[2].0, UiTargets::ALL);
        assert!(got[2].1.contains("\"message\":\"c\""));
    }

    #[test]
    fn emit_to_skips_when_no_window_is_visible() {
        let rec = Recorder::default();
        let ui = UiSink::new(rec.clone());
        ui.emit_to(UiTargets::default(), &toast("hidden"));
        ui.emit_to(
            UiTargets {
                main: false,
                overlay: true,
            },
            &toast("hud"),
        );
        let got = rec.0.borrow();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, UiTargets::OVERLAY);
    }
}
