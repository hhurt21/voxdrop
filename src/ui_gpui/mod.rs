//! GPUI 版の画面の土台（feature `ui-gpui`、GPUI 移行 Phase 1）。
//!
//! - GPUI の `Application` が Win32 のメッセージループを持ち、tao は使わない。
//! - ワーカー・トレイ・ホットキーからの `UserEvent` は async-channel で GPUI の前面タスクへ届き、
//!   main.rs の同じイベント処理（`handler`）がそのまま動く。
//! - 業務ロジックが `UiSink` へ送った `BackendEvent` は別のチャネルで `AppStore` へ届き、
//!   メイン画面（`MainWindow`）とミニ HUD（`OverlayView`）が描き直す。
//! - 画面からの操作は `ClientCommand` を型のまま `UserEvent::Command` で送る（JSON を通さない）。

mod commands;
mod dashboard;
mod diagnostics;
mod dictionary;
mod discord_link;
mod dm_tts;
mod fields;
mod guard;
mod local_llm;
mod main_window;
mod overlay;
mod settings;
mod store;
mod targets;
mod theme;
mod widgets;
mod win32;

use crate::app_core::{EventProxy, ShellConfig, UiBackend, UiSink, UiTargets, WindowHost};
use crate::ipc::{BackendEvent, ClientCommand};
use crate::UserEvent;
use gpui_kit::{
    point, px, size, AnyWindowHandle, AppContext as _, Bounds, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// メイン画面の初期サイズ・最小サイズ（tao 版と同じ）
const MAIN_W: f32 = 980.;
const MAIN_H: f32 = 740.;
const MAIN_MIN_W: f32 = 680.;
const MAIN_MIN_H: f32 = 500.;
/// ミニ HUD の大きさ（overlay.html: 400 × 168）
pub const HUD_W: f64 = 400.;
pub const HUD_H: f64 = 168.;

/// 画面 → バックエンドの操作を送る口
#[derive(Clone)]
pub struct CommandSender(async_channel::Sender<UserEvent>);

impl CommandSender {
    pub fn send(&self, cmd: ClientCommand) {
        let _ = self.0.try_send(UserEvent::Command(cmd));
    }
}

/// `UiSink` の GPUI 版の受け口。イベントを複製して AppStore 行きのチャネルへ積む。
struct GpuiUi {
    tx: async_channel::Sender<(UiTargets, BackendEvent)>,
}

impl UiBackend for GpuiUi {
    fn deliver(&self, targets: UiTargets, event: &BackendEvent) {
        let _ = self.tx.try_send((targets, event.clone()));
    }
}

pub struct Shell {
    ev_tx: async_channel::Sender<UserEvent>,
    ev_rx: async_channel::Receiver<UserEvent>,
    ui_rx: Option<async_channel::Receiver<(UiTargets, BackendEvent)>>,
    cfg: Option<ShellConfig>,
}

/// 業務ロジックから見た窓の操作の GPUI 版。窓の表示・位置は HWND に直接かける。
#[derive(Default)]
struct GpuiHost {
    main_hwnd: Cell<isize>,
    overlay_hwnd: Cell<isize>,
    main_handle: RefCell<Option<AnyWindowHandle>>,
    /// メイン画面を一度でも表示したか（未表示なら GPUI 側の初回配置で出す）
    main_shown_once: Cell<bool>,
    /// GPUI の窓操作が要る用事（次の flush で行う）
    want_activate_main: Cell<bool>,
    /// ミニ HUD の位置（物理座標）
    overlay_pos: Cell<(i32, i32)>,
}

impl WindowHost for GpuiHost {
    fn main_visible(&self) -> bool {
        win32::is_visible(self.main_hwnd.get())
    }
    fn set_main_visible(&self, visible: bool) {
        if visible {
            if self.main_shown_once.get() {
                win32::show_and_focus(self.main_hwnd.get());
            } else {
                self.want_activate_main.set(true);
            }
        } else {
            win32::hide(self.main_hwnd.get());
        }
    }
    fn focus_main(&self) {
        if self.main_shown_once.get() {
            win32::show_and_focus(self.main_hwnd.get());
        } else {
            self.want_activate_main.set(true);
        }
    }
    fn set_overlay_visible(&self, visible: bool) {
        let hwnd = self.overlay_hwnd.get();
        if visible {
            self.show_overlay();
        } else {
            win32::hide(hwnd);
        }
    }
    fn set_overlay_position(&self, x: f64, y: f64) {
        // tao 版は論理座標で渡していたので、対象モニターの DPI 倍率を掛けて物理座標にする
        let hwnd = self.overlay_hwnd.get();
        let s0 = win32::scale(hwnd);
        let s = win32::scale_at((x * s0).round() as i32, (y * s0).round() as i32, hwnd);
        self.move_overlay_to((x * s).round() as i32, (y * s).round() as i32);
    }
    fn restore_overlay_position(&self, x: i32, y: i32) {
        self.move_overlay_to(x, y);
    }
    fn set_overlay_click_through(&self, click_through: bool) {
        win32::set_click_through(self.overlay_hwnd.get(), click_through);
    }
    fn drag_overlay(&self) {
        win32::begin_drag(self.overlay_hwnd.get());
    }
}

impl GpuiHost {
    /// 覚えている位置に小窓を出す。画面の外なら、見える場所へ寄せる
    fn show_overlay(&self) {
        let hwnd = self.overlay_hwnd.get();
        let (x, y) = self.overlay_pos.get();
        let (x, y) = self.on_screen(x, y);
        self.overlay_pos.set((x, y));
        win32::show_overlay_at(hwnd, x, y, HUD_W, HUD_H);
    }

    fn move_overlay_to(&self, x: i32, y: i32) {
        let (x, y) = self.on_screen(x, y);
        self.overlay_pos.set((x, y));
        win32::move_overlay(self.overlay_hwnd.get(), x, y);
    }

    fn on_screen(&self, x: i32, y: i32) -> (i32, i32) {
        let s = win32::scale_at(x, y, self.overlay_hwnd.get());
        win32::keep_on_screen(
            x,
            y,
            (HUD_W * s).round() as i32,
            (HUD_H * s).round() as i32,
        )
    }

    /// GPUI の窓 API が要る用事をまとめて行う（イベント処理のあと）
    fn flush(&self, cx: &mut gpui_kit::AsyncApp) {
        if self.want_activate_main.replace(false) {
            let handle = *self.main_handle.borrow();
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                self.main_shown_once.set(true);
            } else {
                // まだ窓が開ききっていない。次の機会にもう一度
                self.want_activate_main.set(true);
            }
        }
    }
}

impl Shell {
    pub fn new() -> Self {
        let (ev_tx, ev_rx) = async_channel::unbounded();
        Self {
            ev_tx,
            ev_rx,
            ui_rx: None,
            cfg: None,
        }
    }

    pub fn proxy(&self) -> EventProxy<UserEvent> {
        let tx = self.ev_tx.clone();
        EventProxy::new(move |event| tx.try_send(event).map_err(|_| ()))
    }

    pub fn build_ui(&mut self, cfg: &ShellConfig) -> Result<UiSink, Box<dyn std::error::Error>> {
        let (tx, rx) = async_channel::unbounded();
        self.ui_rx = Some(rx);
        self.cfg = Some(cfg.clone());
        Ok(UiSink::new(GpuiUi { tx }))
    }

    /// GPUI を起動して回す（戻らない）。`handler` は main.rs のイベント処理。
    pub fn run(self, mut handler: Box<dyn FnMut(UserEvent, &dyn WindowHost)>) -> ! {
        let Shell {
            ev_tx,
            ev_rx,
            ui_rx,
            cfg,
        } = self;
        let ui_rx = ui_rx.expect("build_ui を呼んでから run してください");
        let cfg = cfg.expect("build_ui を呼んでから run してください");
        let host = Rc::new(GpuiHost::default());
        host.overlay_pos.set((cfg.overlay_x, cfg.overlay_y));

        gpui_kit::application()
            .with_assets(gpui_kit::assets::Assets)
            .run(move |cx| {
                gpui_kit::init(cx);
                theme::apply(cx);

                let cmd = CommandSender(ev_tx.clone());
                let store = cx.new(|_| store::AppStore::new(cmd.clone()));

                // --- メイン画面（980×740、最小 680×500、通常のタイトルバー）
                let main_bounds = Bounds::centered(None, size(px(MAIN_W), px(MAIN_H)), cx);
                let main_opts = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(main_bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(crate::MAIN_WINDOW_TITLE.into()),
                        appears_transparent: false,
                        traffic_light_position: None,
                    }),
                    show: !cfg.start_minimized,
                    focus: !cfg.start_minimized,
                    window_min_size: Some(size(px(MAIN_MIN_W), px(MAIN_MIN_H))),
                    ..Default::default()
                };
                host.main_shown_once.set(!cfg.start_minimized);
                let main_host = host.clone();
                let close_tx = ev_tx.clone();
                let main_store = store.clone();
                let main_task = gpui_kit::open_window(main_opts, cx, move |window, cx| {
                    main_host.main_hwnd.set(win32::hwnd_of(window));
                    // ×は閉じずにイベント処理へ回す（トレイへ格納 or 終了を main.rs が決める）
                    window.on_window_should_close(cx, move |_, _| {
                        let _ = close_tx.try_send(UserEvent::MainCloseRequested);
                        false
                    });
                    cx.new(|cx| main_window::MainWindow::new(main_store, window, cx))
                });
                let handle_host = host.clone();
                cx.spawn(async move |cx| {
                    if let Ok((handle, _view)) = main_task.await {
                        *handle_host.main_handle.borrow_mut() = Some(handle);
                        handle_host.flush(cx);
                    }
                })
                .detach();

                // --- ミニ HUD（400×168、枠なし・透過・最前面）
                let hud_opts = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(cfg.overlay_x as f32), px(cfg.overlay_y as f32)),
                        size(px(HUD_W as f32), px(HUD_H as f32)),
                    ))),
                    titlebar: None,
                    show: false,
                    focus: false,
                    kind: WindowKind::PopUp,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                };
                let hud_host = host.clone();
                let hud_store = store.clone();
                let move_tx = ev_tx.clone();
                let hud_close_tx = ev_tx.clone();
                let overlay_visible = cfg.overlay_visible;
                let click_through = cfg.overlay_click_through;
                gpui_kit::open_window(hud_opts, cx, move |window, cx| {
                    let hwnd = win32::hwnd_of(window);
                    hud_host.overlay_hwnd.set(hwnd);
                    win32::set_click_through(hwnd, click_through);
                    if overlay_visible {
                        hud_host.show_overlay();
                    }
                    // Alt+F4 などで窓ごと消えると、再起動するまで二度と出せない。隠すだけにする
                    window.on_window_should_close(cx, move |_, _| {
                        let _ = hud_close_tx.try_send(UserEvent::OverlayCloseRequested);
                        false
                    });
                    let pos_host = hud_host.clone();
                    let view = cx.new(|cx| overlay::OverlayView::new(hud_store, window, cx));
                    // HUD を動かしたら位置を設定へ（tao 版の WindowEvent::Moved と同じ）
                    view.update(cx, |_, cx| {
                        cx.observe_window_bounds(window, move |_, _, _| {
                            let hwnd = pos_host.overlay_hwnd.get();
                            if let Some((x, y)) = win32::outer_position(hwnd) {
                                if win32::is_visible(hwnd)
                                    && !win32::is_minimized(hwnd)
                                    && pos_host.overlay_pos.get() != (x, y) {
                                    pos_host.overlay_pos.set((x, y));
                                    let _ = move_tx.try_send(UserEvent::OverlayMoved { x, y });
                                }
                            }
                        })
                        .detach();
                    });
                    view
                })
                .detach();

                // --- バックエンドのイベント処理（tao 版のイベントループの中身と同じ）
                let loop_host = host.clone();
                cx.spawn(async move |cx| {
                    while let Ok(event) = ev_rx.recv().await {
                        handler(event, &*loop_host);
                        loop_host.flush(cx);
                    }
                })
                .detach();

                // --- 画面への BackendEvent を AppStore へ（溜まった分はまとめて適用し、連続 AudioLevel は最新だけ残す）
                cx.spawn(async move |cx| {
                    while let Ok(first) = ui_rx.recv().await {
                        let mut batch = vec![first];
                        while let Ok(ev) = ui_rx.try_recv() {
                            if matches!(ev.1, BackendEvent::AudioLevel { .. })
                                && matches!(
                                    batch.last().map(|(_, e)| e),
                                    Some(BackendEvent::AudioLevel { .. })
                                )
                            {
                                *batch.last_mut().unwrap() = ev;
                            } else {
                                batch.push(ev);
                            }
                        }
                        let _ = store.update(cx, |store, cx| {
                            for (targets, event) in batch {
                                store.apply(targets, event, cx);
                            }
                        });
                    }
                })
                .detach();

                // WebView 版は読み込み時に JS が要求していた初期データ
                for c in [
                    ClientCommand::GetConfig,
                    ClientCommand::ListAudioDevices,
                    ClientCommand::ListSttModels,
                    ClientCommand::GetCatalogInventory,
                    ClientCommand::GetStats,
                    ClientCommand::GetNgramStatus,
                    ClientCommand::GetSpeakerProfileStatus,
                    ClientCommand::CheckAppUpdate,
                ] {
                    cmd.send(c);
                }
            });
        std::process::exit(0)
    }
}
