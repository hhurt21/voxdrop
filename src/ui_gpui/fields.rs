//! 設定に結び付いたテキスト入力（`<input type="text|number|password" class="input">`）。
//!
//! WebView 版は入力欄の中身を DOM に持ち、何かの保存（チェックの切替・「設定を保存」など）の
//! たびに collectConfigFromUi で全部集めていた。GPUI 版は入力のたびに AppStore の設定へ書き込み
//! （保存はしない）、次の保存でまとめて送る。設定を読み直したら、違うときだけ入力欄へ書き戻す。

use super::store::AppStore;
use crate::config::AppConfig;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Subscription, Window};

pub struct ConfigField {
    pub state: Entity<InputState>,
    get: fn(&AppConfig) -> String,
}

impl ConfigField {
    /// `get` は設定 → 表示文字列、`set` は入力文字列 → 設定（app.js の collect と同じ既定値の扱い）
    pub fn new<V: 'static>(
        store: &Entity<AppStore>,
        placeholder: &'static str,
        masked: bool,
        get: fn(&AppConfig) -> String,
        set: fn(&mut AppConfig, &str),
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .masked(masked)
        });
        let store = store.clone();
        subs.push(
            cx.subscribe_in(&state, window, move |_, state, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    let text = state.read(cx).value().to_string();
                    store.update(cx, |s, _| {
                        if let Some(c) = s.config.as_mut() {
                            set(c, &text);
                        }
                    });
                }
            }),
        );
        Self { state, get }
    }

    /// 設定の値を入力欄へ（同じなら触らない。入力中のカーソルを動かさないため）
    pub fn sync<V: 'static>(&self, cfg: &AppConfig, window: &mut Window, cx: &mut Context<V>) {
        let want = (self.get)(cfg);
        if self.state.read(cx).value().as_ref() != want.as_str() {
            self.state.update(cx, |s, cx| s.set_value(want, window, cx));
        }
    }

    pub fn value(&self, cx: &gpui_kit::App) -> String {
        self.state.read(cx).value().to_string()
    }
}

/// 画面だけで持つ入力欄（フォームの下書きなど、設定に直結しないもの）
pub fn plain_input<V: 'static>(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

pub fn set_text<V: 'static>(
    state: &Entity<InputState>,
    text: impl Into<String>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let text: String = text.into();
    state.update(cx, |s, cx| s.set_value(text, window, cx));
}

pub fn text_of(state: &Entity<InputState>, cx: &gpui_kit::App) -> String {
    state.read(cx).value().to_string()
}

/// app.js splitCsv（, と 、で区切る）
pub fn split_csv(val: &str) -> Vec<String> {
    val.split([',', '、'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// app.js joinCsv
pub fn join_csv(arr: &[String]) -> String {
    arr.join(", ")
}

/// app.js genId（prefix_時刻36進_乱数4桁）
pub fn gen_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ms = now.as_millis() as u64;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let rnd = (now.subsec_nanos() as u64 ^ seq.wrapping_mul(0x9E37_79B9)) % (36u64.pow(4));
    format!("{prefix}_{}_{:0>4}", base36(ms), base36(rnd))
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_and_ids() {
        assert_eq!(
            split_csv("たろう, たなか、 ,x"),
            vec!["たろう", "たなか", "x"]
        );
        assert_eq!(join_csv(&["a".into(), "b".into()]), "a, b");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        let a = gen_id("ch");
        let b = gen_id("ch");
        assert!(a.starts_with("ch_"));
        assert_ne!(a, b);
    }
}

/// btoa 相当（標準の base64）
pub fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod b64_tests {
    use super::base64_encode;

    #[test]
    fn b64() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(&[0xff, 0xfe, 0x00]), "//4A");
    }
}
