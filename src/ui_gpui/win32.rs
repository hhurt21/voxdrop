//! GPUI の窓に対する Win32 操作（設計書 5.1 / 5.2）。
//! 表示・非表示・最前面・クリックスルー・ドラッグ移動は HWND に直接かける。

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible, PostMessageW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWL_EXSTYLE, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, WM_SYSCOMMAND,
    WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

/// HWND は isize で持つ（0 = まだ無い）
pub fn hwnd_of(window: &gpui_kit::Window) -> isize {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

fn h(hwnd: isize) -> HWND {
    HWND(hwnd as *mut core::ffi::c_void)
}

pub fn is_visible(hwnd: isize) -> bool {
    hwnd != 0 && unsafe { IsWindowVisible(h(hwnd)).as_bool() }
}

pub fn hide(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = ShowWindow(h(hwnd), SW_HIDE);
        }
    }
}

/// 隠していたメイン画面を出して前面へ（一度表示済みの窓用）
pub fn show_and_focus(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = ShowWindow(h(hwnd), SW_SHOW);
        if IsIconic(h(hwnd)).as_bool() {
            let _ = ShowWindow(h(hwnd), SW_RESTORE);
        }
        let _ = SetForegroundWindow(h(hwnd));
    }
}

pub fn scale(hwnd: isize) -> f64 {
    if hwnd == 0 {
        return 1.0;
    }
    let dpi = unsafe { GetDpiForWindow(h(hwnd)) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f64 / 96.0
    }
}

pub fn scale_at(x: i32, y: i32, fallback_hwnd: isize) -> f64 {
    let mut dpi_x: u32 = 0;
    let mut dpi_y: u32 = 0;
    let mon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    if !mon.is_invalid()
        && unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x > 0
    {
        return dpi_x as f64 / 96.0;
    }
    scale(fallback_hwnd)
}

/// 窓がどの画面にも（ほぼ）入っていないとき、いちばん近い画面の中へ寄せた位置を返す。
/// モニターを外したときなどに、小窓が見えない場所へ行ったきりになるのを防ぐ。
/// 40px 以上見えていれば、わざと端へ寄せたものとして動かさない。
pub fn keep_on_screen(x: i32, y: i32, w: i32, hgt: i32) -> (i32, i32) {
    const MIN_SEEN: i32 = 40;
    let mut seen = RECT {
        left: x + MIN_SEEN,
        top: y + MIN_SEEN,
        right: x + w - MIN_SEEN,
        bottom: y + hgt - MIN_SEEN,
    };
    unsafe {
        if !MonitorFromRect(&seen, MONITOR_DEFAULTTONULL).is_invalid() {
            return (x, y);
        }
        seen = RECT { left: x, top: y, right: x + w, bottom: y + hgt };
        let mon = MonitorFromRect(&seen, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return (x, y);
        }
        let a = info.rcWork;
        (
            x.min(a.right - w).max(a.left),
            y.min(a.bottom - hgt).max(a.top),
        )
    }
}

pub fn is_minimized(hwnd: isize) -> bool {
    hwnd != 0 && unsafe { IsIconic(h(hwnd)).as_bool() }
}

/// ミニ HUD を物理座標 (x, y) に、論理サイズ (w, h) で、前面・非アクティブのまま出す
pub fn show_overlay_at(hwnd: isize, x: i32, y: i32, w: f64, hgt: f64) {
    if hwnd == 0 {
        return;
    }
    let s = scale_at(x, y, hwnd);
    unsafe {
        let _ = SetWindowPos(
            h(hwnd),
            Some(HWND_TOPMOST),
            x,
            y,
            (w * s).round() as i32,
            (hgt * s).round() as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// ミニ HUD を物理座標へ動かす（大きさ・表示状態はそのまま）
pub fn move_overlay(hwnd: isize, x: i32, y: i32) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            h(hwnd),
            Some(HWND_TOPMOST),
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        );
    }
}

/// クリックスルーの切替（設計書 5.1: WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW）
pub fn set_click_through(hwnd: isize, on: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) as u32;
        let next = if on {
            ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0
        } else {
            (ex & !WS_EX_TRANSPARENT.0) | WS_EX_TOOLWINDOW.0
        };
        if next != ex {
            SetWindowLongPtrW(h(hwnd), GWL_EXSTYLE, next as isize);
            if on {
                // レイヤード窓は不透明度を指定しないと描かれないことがある
                let _ = SetLayeredWindowAttributes(
                    h(hwnd),
                    windows::Win32::Foundation::COLORREF(0),
                    255,
                    LWA_ALPHA,
                );
            }
            let _ = SetWindowPos(
                h(hwnd),
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// マウス押下中に呼ぶと、そのまま窓のドラッグ移動になる。
/// WM_NCLBUTTONDOWN を送ると GPUI がそれをもう一度クリックとして画面へ流し、DragOverlay が
/// 繰り返し送られてしまうので、システムメニューの「移動（マウス）」SC_MOVE | HTCAPTION を使う。
pub fn begin_drag(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    const SC_DRAGMOVE: usize = 0xF012;
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(Some(h(hwnd)), WM_SYSCOMMAND, WPARAM(SC_DRAGMOVE), LPARAM(0));
    }
}

/// 窓の左上（物理座標）
pub fn outer_position(hwnd: isize) -> Option<(i32, i32)> {
    if hwnd == 0 {
        return None;
    }
    let mut r = RECT::default();
    unsafe { GetWindowRect(h(hwnd), &mut r).ok()? };
    Some((r.left, r.top))
}

/// `<input type="file" accept=".txt">` と同じ Windows 標準の「開く」ダイアログ（.txt とすべてのファイル）。
/// Chromium と同じく別スレッドで開き、親の窓を指定する。キャンセルなら None。
pub fn pick_txt_file(owner: isize) -> Option<std::path::PathBuf> {
    pick_file(owner, "テキスト ドキュメント (*.txt)", "*.txt")
}

/// `<input type="file" accept=".json">` と同じ「開く」ダイアログ（.json とすべてのファイル）
pub fn pick_json_file(owner: isize) -> Option<std::path::PathBuf> {
    pick_file(owner, "JSON ファイル (*.json)", "*.json")
}

fn pick_file(owner: isize, type_name: &str, type_spec: &str) -> Option<std::path::PathBuf> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};

    let name = HSTRING::from(type_name);
    let spec = HSTRING::from(type_spec);
    unsafe {
        let inited = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> windows::core::Result<std::path::PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name.as_ptr()),
                    pszSpec: PCWSTR(spec.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("すべてのファイル (*.*)"),
                    pszSpec: w!("*.*"),
                },
            ];
            dialog.SetFileTypes(&specs)?;
            dialog.SetFileTypeIndex(1)?;
            dialog.Show(if owner != 0 { Some(h(owner)) } else { None })?;
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string().unwrap_or_default();
            CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
            Ok(std::path::PathBuf::from(path))
        })();
        if inited {
            CoUninitialize();
        }
        result.ok().filter(|p| !p.as_os_str().is_empty())
    }
}

/// ユーザーの「ダウンロード」フォルダ
fn downloads_dir() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
        s.map(std::path::PathBuf::from)
    }
}

/// Chromium のダウンロードと同じく「ダウンロード」フォルダへ保存する。
/// 同じ名前があれば「名前 (1).拡張子」のように番号を付ける。保存先を返す。
pub fn save_to_downloads(file_name: &str, bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    let dir = downloads_dir().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "ダウンロード フォルダが見つかりません")
    })?;
    let path = unique_path(&dir, file_name, |p| p.exists());
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// `dir/name`、あれば `dir/stem (1).ext`、`dir/stem (2).ext` …
pub fn unique_path(
    dir: &std::path::Path,
    file_name: &str,
    exists: impl Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    let first = dir.join(file_name);
    if !exists(&first) {
        return first;
    }
    let (stem, ext) = match file_name.rfind('.') {
        Some(i) if i > 0 => (&file_name[..i], &file_name[i..]),
        _ => (file_name, ""),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !exists(p))
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::unique_path;
    use std::path::{Path, PathBuf};

    #[test]
    fn numbered_download_names() {
        let dir = Path::new("C:/Users/a/Downloads");
        let taken = |n: usize| {
            move |p: &Path| {
                (0..n).any(|i| {
                    let name = if i == 0 {
                        "voxdrop-backup-v1.6.json".to_string()
                    } else {
                        format!("voxdrop-backup-v1.6 ({i}).json")
                    };
                    p == dir.join(name)
                })
            }
        };
        assert_eq!(unique_path(dir, "voxdrop-backup-v1.6.json", taken(0)), dir.join("voxdrop-backup-v1.6.json"));
        assert_eq!(unique_path(dir, "voxdrop-backup-v1.6.json", taken(1)), dir.join("voxdrop-backup-v1.6 (1).json"));
        assert_eq!(unique_path(dir, "voxdrop-backup-v1.6.json", taken(3)), PathBuf::from(dir).join("voxdrop-backup-v1.6 (3).json"));
        assert_eq!(unique_path(dir, "noext", |p: &Path| p == dir.join("noext")), dir.join("noext (1)"));
    }
}
