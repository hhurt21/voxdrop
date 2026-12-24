//! tao + wry（WebView2）版の画面の土台（既定のビルド）。
//!
//! メイン画面とミニ HUD の窓を作り、tao のイベントループを回す。窓のイベント（×・HUD の移動）は
//! `UserEvent` に直して、ワーカーからのイベントと同じ処理（main.rs）へ渡す。
//! 窓の作り方と順番は Phase 0 以前の main.rs と同じ。

use crate::app_core::{EventProxy, ShellConfig, UiSink, WindowHost};
use crate::{ui_wry, UserEvent};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder},
    platform::windows::WindowBuilderExtWindows,
    window::{Window, WindowBuilder},
};

pub struct Shell {
    event_loop: EventLoop<UserEvent>,
    windows: Option<TaoWindows>,
}

struct TaoWindows {
    main: Window,
    overlay: Window,
}

impl WindowHost for TaoWindows {
    fn main_visible(&self) -> bool {
        self.main.is_visible()
    }
    fn set_main_visible(&self, visible: bool) {
        self.main.set_visible(visible);
    }
    fn focus_main(&self) {
        self.main.set_focus();
    }
    fn set_overlay_visible(&self, visible: bool) {
        self.overlay.set_visible(visible);
    }
    fn set_overlay_position(&self, x: f64, y: f64) {
        self.overlay
            .set_outer_position(tao::dpi::PhysicalPosition::new(x.round() as i32, y.round() as i32));
    }
    fn restore_overlay_position(&self, x: i32, y: i32) {
        self.overlay
            .set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
    }
    fn set_overlay_click_through(&self, click_through: bool) {
        let _ = self.overlay.set_ignore_cursor_events(click_through);
    }
    fn drag_overlay(&self) {
        let _ = self.overlay.drag_window();
    }
}

impl Shell {
    pub fn new() -> Self {
        Self {
            event_loop: EventLoopBuilder::<UserEvent>::with_user_event().build(),
            windows: None,
        }
    }

    pub fn proxy(&self) -> EventProxy<UserEvent> {
        let proxy = self.event_loop.create_proxy();
        EventProxy::new(move |event| proxy.send_event(event).map_err(|_| ()))
    }

    pub fn build_ui(&mut self, cfg: &ShellConfig) -> Result<UiSink, Box<dyn std::error::Error>> {
        // Main Settings Window
        let window = WindowBuilder::new()
            .with_title("VoxDrop — ハンズフリー音声チャット支援")
            .with_inner_size(LogicalSize::new(980.0, 740.0))
            .with_min_inner_size(LogicalSize::new(680.0, 500.0))
            .with_visible(!cfg.start_minimized)
            .build(&self.event_loop)
            .expect("メインウィンドウの作成に失敗しました");

        let ipc_proxy = self.event_loop.create_proxy();
        let main_view = ui_wry::build_main(&window, move |body| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(body));
        })?;

        // Mini HUD Overlay Window (Frameless, Transparent, Always-on-Top, Click-through toggle)
        let overlay_window = WindowBuilder::new()
            .with_title("VoxDrop HUD")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_resizable(false)
            .with_skip_taskbar(true)
            .with_undecorated_shadow(false)
            .with_inner_size(LogicalSize::new(400.0, 168.0))
            .with_position(tao::dpi::PhysicalPosition::new(cfg.overlay_x, cfg.overlay_y))
            .with_visible(cfg.overlay_visible)
            .build(&self.event_loop)
            .expect("ミニHUDウィンドウの作成に失敗しました");
        let _ = overlay_window.set_ignore_cursor_events(cfg.overlay_click_through);

        let overlay_ipc_proxy = self.event_loop.create_proxy();
        let overlay_view = ui_wry::build_overlay(&overlay_window, move |body| {
            let _ = overlay_ipc_proxy.send_event(UserEvent::Ipc(body));
        })?;

        self.windows = Some(TaoWindows {
            main: window,
            overlay: overlay_window,
        });
        // 業務ロジックは画面の作り方を知らずに、この送信口へ BackendEvent を渡す（GPUI 移行 Phase 0）
        Ok(ui_wry::into_sink(main_view, overlay_view))
    }

    /// イベントループを回す（戻らない）。`handler` は main.rs のイベント処理。
    pub fn run(self, mut handler: Box<dyn FnMut(UserEvent, &dyn WindowHost)>) -> ! {
        let windows = self
            .windows
            .expect("build_ui を呼んでから run してください");
        let main_window_id = windows.main.id();
        let overlay_window_id = windows.overlay.id();
        self.event_loop.run(move |event, _target, control_flow| {
            *control_flow = ControlFlow::Wait;
            match event {
                Event::WindowEvent {
                    window_id,
                    event: WindowEvent::CloseRequested,
                    ..
                } if window_id == main_window_id => {
                    handler(UserEvent::MainCloseRequested, &windows);
                }
                Event::WindowEvent {
                    window_id,
                    event: WindowEvent::CloseRequested,
                    ..
                } if window_id == overlay_window_id => {
                    handler(UserEvent::OverlayCloseRequested, &windows);
                }
                Event::WindowEvent {
                    window_id,
                    event: WindowEvent::Moved(pos),
                    ..
                } if window_id == overlay_window_id => {
                    handler(UserEvent::OverlayMoved { x: pos.x, y: pos.y }, &windows);
                }
                Event::UserEvent(ev) => handler(ev, &windows),
                _ => {}
            }
        })
    }
}
