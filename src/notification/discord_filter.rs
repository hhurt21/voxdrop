//! Discord Windows Toast notification parser, DM vs Server Channel classifier,
//! sender allow/block filter, ring-buffer deduplicator, and TTS text sanitizer.

use crate::config::DiscordTtsConfig;
use crate::notification::toast_watcher::RawToastNotification;
use regex::Regex;
use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDiscordNotification {
    pub sender: String,
    pub raw_body: String,
    pub sanitized_body: String,
    pub speech_text: String,
    pub is_server_channel: bool,
}

/// Fixed-capacity ring buffer deduplicator preventing double-reading identical toast notifications
/// within `dedup_window_ms`.
pub struct NotificationDeduplicator {
    cap: usize,
    entries: VecDeque<(u64, String, bool, Instant)>,
}

impl NotificationDeduplicator {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(4),
            entries: VecDeque::with_capacity(cap.max(4)),
        }
    }

    pub fn is_duplicate_and_record(
        &mut self,
        sender: &str,
        body: &str,
        window_ms: u64,
        now: Instant,
    ) -> bool {
        let key = hash_pair(sender, body);
        let window = Duration::from_millis(window_ms);
        if self
            .entries
            .iter()
            .any(|(h, _, _, ts)| *h == key && now.saturating_duration_since(*ts) <= window)
        {
            return true;
        }
        while self.entries.len() >= self.cap {
            self.entries.pop_front();
        }
        let is_real_body = !body.starts_with("__badge_");
        self.entries
            .push_back((key, normalize_sender_key(sender), is_real_body, now));
        false
    }

    pub fn seen_sender_recently(&self, sender: &str, window_ms: u64, now: Instant) -> bool {
        let s = normalize_sender_key(sender);
        let window = Duration::from_millis(window_ms);
        self.entries.iter().any(|(_, prev_s, is_real_body, ts)| {
            *is_real_body && *prev_s == s && now.saturating_duration_since(*ts) <= window
        })
    }
}

/// Discord の通知タイトルは名前を `U+2068 … U+2069`（双方向テキストの分離記号）で囲む。
/// 見えない記号のせいで同じ相手が別人扱いになるので、比較・読み上げの前に取り除く。
pub fn strip_bidi_controls(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !matches!(
                *c,
                '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
            )
        })
        .collect()
}

fn normalize_sender_key(sender: &str) -> String {
    strip_bidi_controls(sender).trim().to_lowercase()
}

fn hash_pair(a: &str, b: &str) -> u64 {
    let a = normalize_sender_key(a);
    let b_clean = strip_bidi_controls(b);
    let mut hasher = DefaultHasher::new();
    a.hash(&mut hasher);
    0xffu8.hash(&mut hasher);
    // Normalize internal newlines/whitespace so multi-line WpnWatcher & ToastWatcher/UIA match.
    for (idx, word) in b_clean.split_whitespace().enumerate() {
        if idx > 0 {
            ' '.hash(&mut hasher);
        }
        word.hash(&mut hasher);
    }
    hasher.finish()
}

fn is_discord_app_label(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    l == "discord" || l == "discord ptb" || l == "discord canary" || l.starts_with("discord ")
}

fn is_toast_chrome_noise(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let l = t.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "閉じる"
            | "通知を閉じる"
            | "無視"
            | "返信"
            | "送信"
            | "設定"
            | "今"
            | "close"
            | "dismiss"
            | "reply"
            | "send"
            | "settings"
            | "just now"
            | "新しい通知"
            | "new notification"
    )
}

fn has_server_paren_pair(t: &str) -> bool {
    for (open, close) in [('(', ')'), ('（', '）')] {
        if let Some(rest) = t.strip_suffix(close) {
            if let Some(pos) = rest.rfind(open) {
                let inside = &rest[pos + open.len_utf8()..];
                if let Some((ch, srv)) = inside.split_once(',').or_else(|| inside.split_once('、')) {
                    if !ch.trim().is_empty() && !srv.trim().is_empty() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Checks if a Discord notification title represents a server channel rather than a DM.
/// Handles classic `"Taro (#general, MyServer)"`, threads/voice `"Taro (一般, 鯖名)"`,
/// `"#general (MyServer)"`, `"Taro | #general"`, `"Taro • #general"`, `"Taro in #general"`, etc.
pub fn is_server_channel_title(title: &str) -> bool {
    let t = title.trim();
    if t.starts_with('#') {
        return true;
    }
    for marker in [
        "(#", "( #", "（#", "（ #", " - #", " | #", " • #", " ・ #", "・#", " / #", " in #",
    ] {
        if t.contains(marker) {
            return true;
        }
    }
    has_server_paren_pair(t)
}

/// Extracts clean sender name from title (e.g. `"Taro (#general, MyServer)"` -> `"Taro"`).
pub fn extract_sender_name(title: &str) -> String {
    let t = title.trim();
    for sep in [
        "(#", "( #", "（#", "（ #", " - #", " | #", " • #", " ・ #", "・#", " in #",
    ] {
        if let Some((left, _)) = t.split_once(sep) {
            let trimmed = left.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if has_server_paren_pair(t) {
        if let Some(pos) = t.rfind(['(', '（']) {
            let left = t[..pos].trim();
            if !left.is_empty() {
                return left.to_string();
            }
        }
    }
    t.to_string()
}

/// Sanitizes Discord message body for natural VOICEVOX TTS output:
/// - Code blocks ```...``` -> "コード省略"
/// - URLs `https?://...` -> `url_replacement`
/// - Custom emojis `<a?:name:123>` -> removed
/// - Raw ID mentions `<@123>` / `<#123>` / `<@&123>` -> removed
/// - Markdown formatting (`**`, `~~`, `||`, `` ` ``, `__`) -> removed
/// - Truncates to `max_chars` with `"以下略"` suffix if exceeded
pub fn sanitize_message_for_tts(raw: &str, url_replacement: &str, max_chars: usize) -> String {
    static RE_CODEBLOCK: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();
    static RE_CUSTOM_EMOJI: OnceLock<Regex> = OnceLock::new();
    static RE_MENTION: OnceLock<Regex> = OnceLock::new();
    static RE_MULTI_WS: OnceLock<Regex> = OnceLock::new();

    let re_code = RE_CODEBLOCK.get_or_init(|| Regex::new(r"(?s)```.*?```").unwrap());
    let re_url = RE_URL.get_or_init(|| Regex::new(r"https?://\S+").unwrap());
    let re_emoji = RE_CUSTOM_EMOJI.get_or_init(|| Regex::new(r"<a?:[A-Za-z0-9_]+:\d+>").unwrap());
    let re_mention = RE_MENTION.get_or_init(|| Regex::new(r"<(?:@!?|@&|#)\d+>").unwrap());
    let re_ws = RE_MULTI_WS.get_or_init(|| Regex::new(r"[\r\n\t ]+").unwrap());

    let raw = strip_bidi_controls(raw);
    let mut text = re_code.replace_all(&raw, "コード省略").into_owned();
    let url_rep = if url_replacement.trim().is_empty() {
        "URL省略"
    } else {
        url_replacement.trim()
    };
    text = re_url.replace_all(&text, url_rep).into_owned();
    text = re_emoji.replace_all(&text, "").into_owned();
    text = re_mention.replace_all(&text, "").into_owned();

    // Strip Discord markdown symbols
    for sym in ["**", "~~", "||", "__", "`"] {
        if text.contains(sym) {
            text = text.replace(sym, "");
        }
    }

    text = re_ws.replace_all(&text, " ").trim().to_string();
    if text.is_empty() {
        return text;
    }

    let limit = max_chars.max(5);
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > limit {
        let truncated: String = chars[..limit].iter().collect();
        format!("{}以下略", truncated.trim_end())
    } else {
        text
    }
}

/// Discord でよく使う略語を読みやすい形に直す（v1.10.0）。
/// - 半角・全角の w の連続（「www」「草w」）→「わら」
/// - 単語として独立した gg / afk / vc / fps / ult / glhf → 読み
/// - 「ーーー」「！！！」「？？？」「〜〜〜」などの連続 → 1 文字
/// 単語の判定は英数字の並びごとに行うので、「fpsgame」や「vcr」は変えない。
pub fn normalize_discord_slang(text: &str) -> String {
    fn is_ascii_word(c: char) -> bool {
        c.is_ascii_alphanumeric()
    }
    fn is_w(c: char) -> bool {
        matches!(c, 'w' | 'W' | 'ｗ' | 'Ｗ')
    }
    fn slang_reading(word: &str) -> Option<&'static str> {
        match word.to_ascii_lowercase().as_str() {
            "gg" => Some("じーじー"),
            "afk" => Some("離席"),
            "vc" => Some("ぶいしー"),
            "fps" => Some("えふぴーえす"),
            "ult" => Some("ウルト"),
            "glhf" => Some("ぐっどらっく"),
            _ => None,
        }
    }
    fn collapses(c: char) -> bool {
        matches!(c, 'ー' | '～' | '〜' | '！' | '？' | '!' | '?' | '。' | '、' | '…')
    }

    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };

        // 全角ｗの連続（前後に英字が無い場合）
        if (c == 'ｗ' || c == 'Ｗ') && prev.map_or(true, |p| !is_ascii_word(p)) {
            let mut j = i;
            while j < chars.len() && is_w(chars[j]) {
                j += 1;
            }
            let next_is_word = chars.get(j).map_or(false, |n| is_ascii_word(*n));
            if !next_is_word {
                out.push_str("わら");
                i = j;
                continue;
            }
        }

        if is_ascii_word(c) {
            let mut j = i;
            while j < chars.len() && is_ascii_word(chars[j]) {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let all_w = word.chars().all(is_w);
            // w だけの並び: 2 文字以上、または日本語などの直後の 1 文字（「草w」）
            let after_non_ascii = prev.map_or(false, |p| !p.is_ascii());
            if all_w && (word.chars().count() >= 2 || after_non_ascii) {
                out.push_str("わら");
            } else if let Some(reading) = slang_reading(&word) {
                out.push_str(reading);
            } else {
                out.push_str(&word);
            }
            i = j;
            continue;
        }

        if collapses(c) {
            let mut j = i;
            while j < chars.len() && chars[j] == c {
                j += 1;
            }
            out.push(c);
            i = j;
            continue;
        }

        out.push(c);
        i += 1;
    }
    out
}

pub fn sender_permitted(sender: &str, cfg: &DiscordTtsConfig) -> bool {
    if !cfg.allow_senders.is_empty() && !sender_matches_list(sender, &cfg.allow_senders) {
        return false;
    }
    if sender_matches_list(sender, &cfg.block_senders) {
        return false;
    }
    true
}

pub fn format_speech_text(sender: &str, sanitized_body: &str, cfg: &DiscordTtsConfig) -> String {
    let normalized;
    let sanitized_body = if cfg.slang_normalize {
        normalized = normalize_discord_slang(sanitized_body);
        normalized.as_str()
    } else {
        sanitized_body
    };
    if cfg.read_sender_name {
        let tpl = if cfg.template.trim().is_empty() {
            "{sender}さんから。{message}"
        } else {
            cfg.template.as_str()
        };
        tpl.replace("{sender}", sender)
            .replace("{message}", sanitized_body)
    } else {
        sanitized_body.to_string()
    }
}

fn sender_matches_list(sender: &str, list: &[String]) -> bool {
    let s = normalize_sender_key(sender);
    if s.is_empty() {
        return false;
    }
    list.iter()
        .map(|x| normalize_sender_key(x))
        .filter(|x| !x.is_empty())
        .any(|pat| s == pat || s.contains(&pat))
}

/// Parses, filters, deduplicates, and formats a raw Windows toast notification for Discord TTS.
pub fn filter_and_format_toast(
    raw: &RawToastNotification,
    cfg: &DiscordTtsConfig,
    dedup: &mut NotificationDeduplicator,
) -> Option<ParsedDiscordNotification> {
    filter_and_format_toast_at(raw, cfg, dedup, Instant::now())
}

pub fn filter_and_format_toast_at(
    raw: &RawToastNotification,
    cfg: &DiscordTtsConfig,
    dedup: &mut NotificationDeduplicator,
    now: Instant,
) -> Option<ParsedDiscordNotification> {
    // 1. Verify notification originated from Discord
    let mut is_discord = raw.app_name_hint.to_ascii_lowercase().contains("discord")
        || raw.window_name.to_ascii_lowercase().contains("discord");

    let mut content_lines: Vec<String> = Vec::new();
    for line in &raw.texts {
        let cleaned = strip_bidi_controls(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_discord_app_label(trimmed) {
            is_discord = true;
            continue;
        }
        if is_toast_chrome_noise(trimmed) {
            continue;
        }
        // Avoid duplicate consecutive text nodes (UIA sometimes exposes Name on both wrapper & child)
        if content_lines.last().map(|s| s.as_str()) == Some(trimmed) {
            continue;
        }
        content_lines.push(trimmed.to_string());
    }

    if !is_discord || content_lines.len() < 2 {
        return None;
    }

    // 2. Split into title (sender / channel header) and body lines
    let title = &content_lines[0];
    let second_is_channel_header = content_lines.len() >= 3
        && content_lines[1].chars().count() <= 56
        && is_server_channel_title(&content_lines[1]);

    let hint_lower = raw.app_name_hint.to_ascii_lowercase();
    let is_server = if hint_lower.contains("[server]") {
        true
    } else if hint_lower.contains("[dm]") {
        false
    } else {
        is_server_channel_title(title) || second_is_channel_header
    };

    let raw_body = if second_is_channel_header {
        content_lines[2..].join(" ")
    } else {
        content_lines[1..].join(" ")
    };

    if cfg.dm_only && is_server {
        return None;
    }

    let sender = extract_sender_name(title);
    if sender.is_empty() {
        return None;
    }

    // 3. Sender allowlist / blocklist filtering
    if !cfg.allow_senders.is_empty() && !sender_matches_list(&sender, &cfg.allow_senders) {
        return None;
    }
    if sender_matches_list(&sender, &cfg.block_senders) {
        return None;
    }

    // 4. Deduplication within `dedup_window_ms`
    if dedup.is_duplicate_and_record(&sender, &raw_body, cfg.dedup_window_ms, now) {
        return None;
    }

    // 5. Sanitize & format speech text
    let sanitized_body = sanitize_message_for_tts(&raw_body, &cfg.url_replacement, cfg.max_chars);
    if sanitized_body.is_empty() {
        return None;
    }

    let speech_text = format_speech_text(&sender, &sanitized_body, cfg);

    Some(ParsedDiscordNotification {
        sender,
        raw_body,
        sanitized_body,
        speech_text,
        is_server_channel: is_server,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_discord_slang() {
        assert_eq!(normalize_discord_slang("それなwww"), "それなわら");
        assert_eq!(normalize_discord_slang("草w"), "草わら");
        assert_eq!(normalize_discord_slang("ｗｗｗ"), "わら");
        assert_eq!(normalize_discord_slang("gg!"), "じーじー!");
        assert_eq!(normalize_discord_slang("GG また今度"), "じーじー また今度");
        assert_eq!(normalize_discord_slang("ちょっとafk"), "ちょっと離席");
        assert_eq!(normalize_discord_slang("VC入れる？"), "ぶいしー入れる？");
        assert_eq!(normalize_discord_slang("fps落ちる"), "えふぴーえす落ちる");
        assert_eq!(normalize_discord_slang("ult溜まった"), "ウルト溜まった");
        assert_eq!(normalize_discord_slang("glhf"), "ぐっどらっく");
        assert_eq!(normalize_discord_slang("すごーーーい！！！"), "すごーい！");
        assert_eq!(normalize_discord_slang("まじ？？？"), "まじ？");
        // 単語の一部や無関係な語は変えない
        assert_eq!(normalize_discord_slang("fpsgame vcr wow"), "fpsgame vcr wow");
        assert_eq!(normalize_discord_slang("w"), "w");
    }

    #[test]
    fn speech_text_applies_slang_only_when_enabled() {
        let mut cfg = DiscordTtsConfig::default();
        assert!(cfg.slang_normalize);
        assert_eq!(
            format_speech_text("Taro", "ggwww", &cfg),
            "Taroさんから。ggwww"
        );
        assert_eq!(
            format_speech_text("Taro", "gg www", &cfg),
            "Taroさんから。じーじー わら"
        );
        cfg.slang_normalize = false;
        assert_eq!(format_speech_text("Taro", "gg www", &cfg), "Taroさんから。gg www");
    }

    #[test]
    fn strips_discord_bidi_isolates_so_badge_and_toast_match() {
        let cfg = DiscordTtsConfig {
            enabled: true,
            ..Default::default()
        };
        let mut dedup = NotificationDeduplicator::new(8);
        let now = Instant::now();
        let dm = filter_and_format_toast_at(
            &toast(&["Discord", "\u{2068}Suicune\u{2069}", "こんにちは"]),
            &cfg,
            &mut dedup,
            now,
        )
        .expect("dm");
        assert_eq!(dm.sender, "Suicune");
        assert_eq!(dm.speech_text, "Suicuneさんから。こんにちは");
        // UIA のバッジ側は記号なし・大文字小文字違いでも同じ相手として扱う
        assert!(dedup.seen_sender_recently("suicune", 5000, now));
        // UIA の開いている DM 画面で同じ本文を拾っても二重に読まない
        assert!(dedup.is_duplicate_and_record("Suicune", "こんにちは", 4000, now));

        let srv = filter_and_format_toast_at(
            &toast(&[
                "Discord",
                "\u{2068}Dyn V6\u{2069} (\u{2068}#announcements\u{2069}, \u{2068}📣 Info\u{2069})",
                "お知らせ",
            ]),
            &cfg,
            &mut dedup,
            now,
        );
        assert!(srv.is_none(), "サーバー通知は DM のみ設定で読まない");
    }

    fn toast(texts: &[&str]) -> RawToastNotification {
        RawToastNotification {
            window_name: "新しい通知".into(),
            class_name: "Windows.UI.Core.CoreWindow".into(),
            automation_id: "NormalToastView".into(),
            app_name_hint: String::new(),
            texts: texts.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn accepts_discord_dm_and_rejects_server_channel_when_dm_only() {
        let cfg = DiscordTtsConfig {
            enabled: true,
            dm_only: true,
            ..Default::default()
        };
        let mut dedup = NotificationDeduplicator::new(20);
        let now = Instant::now();

        let dm = toast(&["Discord", "Taro", "今ログインできる？"]);
        let parsed = filter_and_format_toast_at(&dm, &cfg, &mut dedup, now).expect("DM parsed");
        assert_eq!(parsed.sender, "Taro");
        assert!(!parsed.is_server_channel);
        assert_eq!(parsed.speech_text, "Taroさんから。今ログインできる？");

        let srv = toast(&["Discord", "Taro (#general, MyServer)", "雑談メッセージ"]);
        assert!(filter_and_format_toast_at(&srv, &cfg, &mut dedup, now).is_none());

        // Voice text / thread channel without '#' (Author (channel, Server)) must be rejected when dm_only
        let voice_txt = toast(&["Discord", "Taro (一般, MyServer)", "これみて"]);
        assert!(filter_and_format_toast_at(&voice_txt, &cfg, &mut dedup, now).is_none());

        // Multi-line header [Server, #channel, body] must be rejected when dm_only
        let multiline_srv = toast(&["Discord", "MyServer", "#general", "Taro: msg"]);
        assert!(filter_and_format_toast_at(&multiline_srv, &cfg, &mut dedup, now).is_none());

        // Explicit [server] / [dm] hint from WPN XML launch URL
        let mut wpn_srv = toast(&["Taro", "サーバーの何か"]);
        wpn_srv.app_name_hint = "Discord [server]".into();
        assert!(filter_and_format_toast_at(&wpn_srv, &cfg, &mut dedup, now).is_none());

        // Non-Discord toast must be ignored
        let other = toast(&["Slack", "Taro", "会議です"]);
        assert!(filter_and_format_toast_at(&other, &cfg, &mut dedup, now).is_none());
    }

    #[test]
    fn sanitizes_urls_codeblocks_emojis_markdown_and_truncates() {
        let msg = "これ見て！ https://example.com/very/long/url <:nice:123456> **重要** ```let x = 1;```";
        let out = sanitize_message_for_tts(msg, "URL省略", 80);
        assert_eq!(out, "これ見て！ URL省略 重要 コード省略");

        let long = "あ".repeat(100);
        let trunc = sanitize_message_for_tts(&long, "URL省略", 10);
        assert_eq!(trunc, format!("{}以下略", "あ".repeat(10)));
    }

    #[test]
    fn deduplicates_identical_notifications_within_window() {
        let cfg = DiscordTtsConfig {
            enabled: true,
            dedup_window_ms: 3000,
            ..Default::default()
        };
        let mut dedup = NotificationDeduplicator::new(20);
        let t0 = Instant::now();

        let dm = toast(&["Discord", "Alice", "おつかれ！"]);
        assert!(filter_and_format_toast_at(&dm, &cfg, &mut dedup, t0).is_some());
        // Within 3s -> skipped
        assert!(
            filter_and_format_toast_at(&dm, &cfg, &mut dedup, t0 + Duration::from_millis(1500))
                .is_none()
        );
        // After 3s -> accepted again
        assert!(
            filter_and_format_toast_at(&dm, &cfg, &mut dedup, t0 + Duration::from_millis(3500))
                .is_some()
        );
    }

    #[test]
    fn respects_sender_allow_and_block_lists() {
        let mut cfg = DiscordTtsConfig {
            enabled: true,
            block_senders: vec!["spam".into()],
            ..Default::default()
        };
        let mut dedup = NotificationDeduplicator::new(20);
        let now = Instant::now();

        assert!(
            filter_and_format_toast_at(&toast(&["Discord", "SpamBot", "広告"]), &cfg, &mut dedup, now)
                .is_none()
        );
        assert!(
            filter_and_format_toast_at(&toast(&["Discord", "Taro", "おはよう"]), &cfg, &mut dedup, now)
                .is_some()
        );

        cfg.allow_senders = vec!["hanako".into()];
        assert!(
            filter_and_format_toast_at(&toast(&["Discord", "Taro", "別メッセージ"]), &cfg, &mut dedup, now)
                .is_none()
        );
        assert!(
            filter_and_format_toast_at(&toast(&["Discord", "Hanako", "よろしく"]), &cfg, &mut dedup, now)
                .is_some()
        );
    }

    #[test]
    fn deduplicates_multiline_dm_across_newline_and_space() {
        let cfg = DiscordTtsConfig {
            enabled: true,
            ..Default::default()
        };
        let mut dedup = NotificationDeduplicator::new(20);
        let t0 = Instant::now();

        let from_wpn = toast(&["Discord", "Alice", "1行目\r\n2行目"]);
        let from_uia = toast(&["Discord", "Alice", "1行目 2行目"]);
        assert!(filter_and_format_toast_at(&from_wpn, &cfg, &mut dedup, t0).is_some());
        assert!(
            filter_and_format_toast_at(&from_uia, &cfg, &mut dedup, t0 + Duration::from_millis(500))
                .is_none()
        );
    }
}
