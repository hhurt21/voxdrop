//! UI への送信口（GPUI 移行 Phase 0）。
//!
//! 業務ロジック（main.rs の各処理）は画面の作り方を知らずに `UiSink` へ `BackendEvent` を渡すだけにする。
//! いまは wry（WebView2）版の受け口 `ui_wry::WryUi` がつながっていて、GPUI 版ではここに
//! GPUI 側の受け口（`BackendEvent` を型のまま AppStore へ渡すもの）を差し替える。
//! このファイルは std と `ipc::BackendEvent` だけに依存し、wry / tao には依存しない。

use crate::ipc::BackendEvent;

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
