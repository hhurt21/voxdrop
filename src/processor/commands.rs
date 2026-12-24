#[allow(unused_imports)]
use crate::ssort::SSort;
use crate::automation::discord;
use crate::config::{DiscordTargetsConfig, VoiceCommandsConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCommand {
    Send,
    ClearAll,
    Undo,
    Newline,
    Mute,
    Resume,
    // Discord remote control commands (bidirectional / reversible)
    DiscordMuteMic,
    DiscordUnmuteMic,
    DiscordDeafen,
    DiscordUndeafen,
    DiscordNavBack,
    DiscordNavForward,
    DiscordNextChannel,
    DiscordPrevChannel,
    DiscordPrevUnread,
    DiscordNextUnread,
    DiscordNextServer,
    DiscordPrevServer,
    DiscordScrollUp,
    DiscordScrollDown,
    DiscordJumpPresent,
    DiscordEditLast,
    DiscordCancelEscape,
    DiscordMarkRead,
    DiscordToggleMembers,
    DiscordTogglePins,
    DiscordToggleInbox,
    DiscordSearch,
    DiscordQuickSwitcher,
}

impl VoiceCommand {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::ClearAll => "clear_all",
            Self::Undo => "undo",
            Self::Newline => "newline",
            Self::Mute => "mute",
            Self::Resume => "resume",
            Self::DiscordMuteMic => "discord_mute_mic",
            Self::DiscordUnmuteMic => "discord_unmute_mic",
            Self::DiscordDeafen => "discord_deafen",
            Self::DiscordUndeafen => "discord_undeafen",
            Self::DiscordNavBack => "discord_nav_back",
            Self::DiscordNavForward => "discord_nav_forward",
            Self::DiscordNextChannel => "discord_next_channel",
            Self::DiscordPrevChannel => "discord_prev_channel",
            Self::DiscordPrevUnread => "discord_prev_unread",
            Self::DiscordNextUnread => "discord_next_unread",
            Self::DiscordNextServer => "discord_next_server",
            Self::DiscordPrevServer => "discord_prev_server",
            Self::DiscordScrollUp => "discord_scroll_up",
            Self::DiscordScrollDown => "discord_scroll_down",
            Self::DiscordJumpPresent => "discord_jump_present",
            Self::DiscordEditLast => "discord_edit_last",
            Self::DiscordCancelEscape => "discord_cancel_escape",
            Self::DiscordMarkRead => "discord_mark_read",
            Self::DiscordToggleMembers => "discord_toggle_members",
            Self::DiscordTogglePins => "discord_toggle_pins",
            Self::DiscordToggleInbox => "discord_toggle_inbox",
            Self::DiscordSearch => "discord_search",
            Self::DiscordQuickSwitcher => "discord_quick_switcher",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationReply {
    Yes,
    Next,
    Prev,
    Cancel,
}

/// Detects spoken cancel phrases during the pre-send countdown window.
pub fn parse_countdown_cancel(input: &str) -> bool {
    let s = trim_trailing_punct(input.trim())
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '、' | ','))
        .trim();
    if s.is_empty() || s.chars().count() > 16 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    const PHRASES: &[&str] = &[
        "取り消し",
        "とりけし",
        "待って",
        "まって",
        "ちょっと待って",
        "ちょっとまって",
        "ストップ",
        "キャンセル",
        "やめて",
        "やめ",
        "中止",
        "cancel",
        "stop",
        "wait",
    ];
    PHRASES.iter().any(|&p| lower == p || s == p)
}

/// Parses spoken responses while VoxDrop is asking "この人で合っていますか？".
/// Only matches short standalone confirmation replies so normal conversation is never hijacked.
pub fn parse_confirmation_reply(input: &str) -> Option<ConfirmationReply> {
    let s = trim_trailing_punct(input.trim())
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '、' | ','))
        .trim();
    if s.is_empty() || s.chars().count() > 14 {
        return None;
    }
    let lower = s.to_ascii_lowercase();

    const CANCEL: &[&str] = &[
        "いいえ",
        "いーえ",
        "いや",
        "no",
        "キャンセル",
        "やめて",
        "やめ",
        "中止",
        "閉じる",
        "とじて",
    ];
    if CANCEL.iter().any(|&w| lower == w || s == w) {
        return Some(ConfirmationReply::Cancel);
    }

    const PREV: &[&str] = &["前", "まえ", "戻って", "もどって", "前の人", "ひとつ前"];
    if PREV.iter().any(|&w| lower == w || s == w) {
        return Some(ConfirmationReply::Prev);
    }

    const NEXT: &[&str] = &[
        "違う",
        "ちがう",
        "ちがいます",
        "違います",
        "次",
        "つぎ",
        "別の人",
        "べつのひと",
        "別",
        "ほか",
        "他の人",
        "次の人",
        "next",
    ];
    if NEXT.iter().any(|&w| lower == w || s == w) {
        return Some(ConfirmationReply::Next);
    }

    const YES: &[&str] = &[
        "はい",
        "はいよ",
        "はいはい",
        "うん",
        "そう",
        "そうです",
        "合ってる",
        "あってる",
        "合ってます",
        "あってます",
        "オッケー",
        "おっけー",
        "ok",
        "yes",
        "この人",
        "その人",
        "決定",
        "開いて",
        "ひらいて",
    ];
    if YES.iter().any(|&w| lower == w || s == w) {
        return Some(ConfirmationReply::Yes);
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSwitchAction {
    /// Switch by exact target ID (unambiguous single registered passphrase match)
    SwitchExact(String),
    /// Switch/confirm by spoken friend or channel query (may match multiple registered targets or Quick Switcher)
    QueryFriend(String),
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSwitchResult {
    pub action: TargetSwitchAction,
    pub remaining_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandParseResult {
    pub remaining_text: String,
    pub command: Option<VoiceCommand>,
}

/// Detects voice target switching via passphrase (合言葉) or friend name calling:
/// - Reset phrases: e.g. `"宛先解除"`
/// - Prefix form: e.g. `"合言葉 雑談"`, `"合言葉 たろう、今行くよ送信して"`, `"DM たなか"`
/// - Suffix form: e.g. `"雑談に切り替えて"`, `"たなかにDM"`, `"たなかを開いて"`, `"たなかと話す"`
/// - Optional standalone passphrase (when `allow_standalone_passphrase` is true)
pub fn parse_target_switch(
    input: &str,
    cfg: &DiscordTargetsConfig,
) -> Option<TargetSwitchResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let stripped = trim_trailing_punct(trimmed);

    // 1. Check target reset phrases
    let mut resets: Vec<&str> = cfg
        .reset_phrases
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    resets.ssort_by(|a, b| b.chars().count().cmp(&a.chars().count()));
    for phrase in resets {
        if stripped.eq_ignore_ascii_case(phrase) {
            return Some(TargetSwitchResult {
                action: TargetSwitchAction::Reset,
                remaining_text: String::new(),
            });
        }
        if let Some(rest) = strip_prefix_ci(stripped, phrase) {
            if rest.is_empty() || starts_with_separator(rest) {
                return Some(TargetSwitchResult {
                    action: TargetSwitchAction::Reset,
                    remaining_text: trim_leading_sep(rest).to_string(),
                });
            }
        }
    }

    let mut prefixes: Vec<&str> = cfg
        .switch_prefixes
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    prefixes.ssort_by(|a, b| b.chars().count().cmp(&a.chars().count()));

    let mut suffixes: Vec<&str> = cfg
        .switch_suffixes
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    suffixes.ssort_by(|a, b| b.chars().count().cmp(&a.chars().count()));

    // Collect registered (target_id, passphrase/name) pairs sorted longest first
    let mut passphrases: Vec<(&str, &str)> = Vec::new();
    for target in &cfg.targets {
        for p in &target.passphrases {
            let pt = p.trim();
            if !pt.is_empty() {
                passphrases.push((target.id.as_str(), pt));
            }
        }
    }
    passphrases.ssort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));

    // 2. Prefix form: "<prefix>[、,\s]*<passphrase_or_friend_name>[<suffix>][、,\s]*<remaining>"
    for prefix in &prefixes {
        if let Some(after_prefix) = strip_prefix_ci(stripped, prefix) {
            // Avoid hijacking words like "DMM..." when an ASCII prefix continues directly into ASCII letters/digits.
            let prefix_ends_ascii = prefix
                .chars()
                .last()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
            let next_is_ascii = after_prefix
                .chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
            if prefix_ends_ascii && next_is_ascii {
                continue;
            }
            let body = trim_leading_sep(after_prefix);
            if body.is_empty() {
                continue;
            }
            // First check registered passphrases (longest first), ensuring ambiguity triggers QueryFriend!
            for &(_target_id, pass) in &passphrases {
                if let Some(after_pass) = strip_prefix_ci(body, pass) {
                    let mut rem = after_pass;
                    for suf in &suffixes {
                        if let Some(after_suf) = strip_prefix_ci(rem, suf) {
                            rem = after_suf;
                            break;
                        }
                    }
                    let rem_clean = trim_leading_sep(rem).to_string();
                    let (cands, is_single_exact) =
                        discord::find_matching_targets(pass, &cfg.targets);
                    let action = if is_single_exact && cands.len() == 1 {
                        TargetSwitchAction::SwitchExact(cands[0].id.clone())
                    } else {
                        TargetSwitchAction::QueryFriend(pass.to_string())
                    };
                    return Some(TargetSwitchResult {
                        action,
                        remaining_text: rem_clean,
                    });
                }
            }

            // Otherwise split at first comma/space to extract arbitrary friend name (for fuzzy / Quick Switcher!)
            let (raw_query, rem) = split_first_clause(body);
            let mut query_clean = raw_query;
            for suf in &suffixes {
                if let Some(q_before) = strip_suffix_ci(query_clean, suf) {
                    query_clean = trim_trailing_sep(q_before);
                    break;
                }
            }
            if !query_clean.is_empty() {
                return Some(TargetSwitchResult {
                    action: TargetSwitchAction::QueryFriend(query_clean.to_string()),
                    remaining_text: rem.to_string(),
                });
            }
        }
    }

    // 3. Suffix form: "<friend_or_passphrase><suffix>" (e.g. "たなかにDM", "雑談に切り替えて", "やまだを開いて")
    for suf in &suffixes {
        if let Some(before_suf) = strip_suffix_ci(stripped, suf) {
            let query = trim_trailing_sep(before_suf);
            if !query.is_empty() && query.chars().count() <= 20 {
                let (cands, is_single_exact) = discord::find_matching_targets(query, &cfg.targets);
                if is_single_exact && cands.len() == 1 {
                    return Some(TargetSwitchResult {
                        action: TargetSwitchAction::SwitchExact(cands[0].id.clone()),
                        remaining_text: String::new(),
                    });
                }
                if !cands.is_empty() || cfg.use_quick_switcher_for_unknown {
                    return Some(TargetSwitchResult {
                        action: TargetSwitchAction::QueryFriend(query.to_string()),
                        remaining_text: String::new(),
                    });
                }
            }
        }
    }

    // 4. Optional standalone passphrase match (only if user explicitly enabled it)
    if cfg.allow_standalone_passphrase && !cfg.targets.is_empty() {
        let (cands, is_single_exact) = discord::find_matching_targets(stripped, &cfg.targets);
        if is_single_exact && cands.len() == 1 {
            return Some(TargetSwitchResult {
                action: TargetSwitchAction::SwitchExact(cands[0].id.clone()),
                remaining_text: String::new(),
            });
        } else if !cands.is_empty() {
            return Some(TargetSwitchResult {
                action: TargetSwitchAction::QueryFriend(stripped.to_string()),
                remaining_text: String::new(),
            });
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecialVoiceAction {
    QuickReplyDm(String),
    PartialReplace { from: String, to: String },
    PasteClipboard { press_enter: bool },
    LockTarget,
    UnlockTarget,
    CallFriend { query: String },
    JoinVoiceChannel { query: String },
    LeaveVoiceCall,
}

fn strip_leading_filler_for_command(mut s: &str) -> &str {
    for p in ["えーと", "えっと", "あのー", "あの", "じゃあ", "ちょっと"] {
        if let Some(rest) = s.strip_prefix(p) {
            let next = trim_leading_sep(rest);
            if !next.is_empty() && starts_with_separator(rest) {
                s = next;
            }
        }
    }
    s
}

/// Detects special v1.6.0+ chat/target/call manipulation voice commands (#13, #14, #25, #32).
pub fn parse_special_voice_action(input: &str) -> Option<SpecialVoiceAction> {
    let trimmed = strip_leading_filler_for_command(trim_trailing_punct(input.trim()).trim());
    if trimmed.is_empty() {
        return None;
    }

    if matches!(trimmed, "宛先ロック" | "あてさきロック" | "ターゲットロック") {
        return Some(SpecialVoiceAction::LockTarget);
    }
    if matches!(trimmed, "宛先ロック解除" | "ロック解除" | "ターゲットロック解除") {
        return Some(SpecialVoiceAction::UnlockTarget);
    }
    if matches!(trimmed, "クリップボード貼って" | "クリップボード貼り付け") {
        return Some(SpecialVoiceAction::PasteClipboard { press_enter: false });
    }
    if matches!(trimmed, "クリップボード送って" | "URL送って" | "リンク送って") {
        return Some(SpecialVoiceAction::PasteClipboard { press_enter: true });
    }

    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "電話を切る"
            | "電話を切って"
            | "電話切って"
            | "電話切る"
            | "通話を切る"
            | "通話を切って"
            | "通話切って"
            | "通話を終了"
            | "通話終了"
            | "通話から抜ける"
            | "通話から抜けて"
            | "電話から抜ける"
            | "ボイスチャンネルから抜ける"
            | "ボイスチャンネルから抜けて"
            | "ボイスチャンネルを出る"
            | "ボイスチャンネル出て"
            | "ボイスチャンネルを退出"
            | "ボイスから抜ける"
            | "ボイスから抜けて"
            | "vcから抜ける"
            | "vcから抜けて"
            | "vcを出る"
    ) {
        return Some(SpecialVoiceAction::LeaveVoiceCall);
    }

    if matches!(
        trimmed,
        "電話をかけて"
            | "電話かけて"
            | "電話をして"
            | "電話して"
            | "電話をする"
            | "電話をかける"
            | "通話をかけて"
            | "通話かけて"
            | "通話をして"
            | "通話して"
            | "通話開始"
    ) {
        return Some(SpecialVoiceAction::CallFriend {
            query: String::new(),
        });
    }

    const VC_SUFFIXES: &[&str] = &[
        "のボイスチャンネルに入って",
        "のボイスチャンネルに入る",
        "のボイスチャンネルへ入って",
        "のボイスチャンネルへ入る",
        "のボイスチャンネルに参加して",
        "のボイスチャンネルに参加",
        "のボイスチャンネルへ",
        "のボイスチャンネル",
        "のボイスチャットに入って",
        "のボイスチャットに入る",
        "のボイスに入って",
        "のボイスに入る",
        "のvcに入って",
        "のvcに入る",
        "のvcに参加",
        "のブイシーに入って",
        "のブイシーに入る",
        "のブイシーに参加",
        "の通話に入って",
        "の通話に入る",
        "の通話に参加",
        "ボイスチャンネルに入って",
        "ボイスチャンネルに入る",
        "ボイスチャンネルへ",
        "ボイスチャンネル",
    ];
    for suf in VC_SUFFIXES {
        if let Some(before) = strip_suffix_kana_ci(trimmed, suf) {
            let query = trim_trailing_sep(before).trim_end_matches('の').trim();
            if !query.is_empty()
                && query.chars().count() <= 24
                && !query.chars().any(|c| matches!(c, '。' | '！' | '？'))
            {
                return Some(SpecialVoiceAction::JoinVoiceChannel {
                    query: query.to_string(),
                });
            }
        }
    }

    const CALL_SUFFIXES: &[&str] = &[
        "に電話をかけて",
        "に電話かけて",
        "に電話をして",
        "に電話して",
        "に電話",
        "へ電話をかけて",
        "へ電話かけて",
        "へ電話して",
        "へ電話",
        "と電話して",
        "と電話",
        "に通話をかけて",
        "に通話かけて",
        "に通話をして",
        "に通話して",
        "に通話",
        "と通話して",
        "と通話",
    ];
    for suf in CALL_SUFFIXES {
        if let Some(before) = strip_suffix_kana_ci(trimmed, suf) {
            let query = trim_trailing_sep(before);
            if !query.is_empty()
                && query.chars().count() <= 24
                && !query.chars().any(|c| matches!(c, '。' | '！' | '？'))
            {
                return Some(SpecialVoiceAction::CallFriend {
                    query: query.to_string(),
                });
            }
        }
    }

    let raw_trimmed = input.trim();
    for (p, needs_sep) in [("返信して", false), ("リプライして", false), ("返信", true)] {
        if let Some(rest) = raw_trimmed.strip_prefix(p) {
            if needs_sep && !starts_with_separator(rest) {
                continue;
            }
            let body = trim_leading_sep(rest);
            if !body.is_empty() {
                return Some(SpecialVoiceAction::QuickReplyDm(body.to_string()));
            }
        }
    }

    for suf in ["に変えて", "に直して", "に変更して", "に置換して"] {
        if let Some(stem) = trimmed.strip_suffix(suf) {
            if let Some(sep_idx) = stem.rfind('を') {
                let from = stem[..sep_idx].trim();
                let to = stem[sep_idx + 'を'.len_utf8()..].trim();
                if !from.is_empty() && !to.is_empty() {
                    return Some(SpecialVoiceAction::PartialReplace {
                        from: from.to_string(),
                        to: to.to_string(),
                    });
                }
            }
        }
    }

    None
}

/// Detects standalone or suffix voice commands and strips the command phrase from the text.
#[cfg_attr(not(test), allow(dead_code))] // 本体からは呼ばない（テストで使う）
pub fn parse_voice_command(input: &str, cfg: &VoiceCommandsConfig) -> CommandParseResult {
    parse_voice_command_ex(input, cfg, true)
}

/// Configurable version of `parse_voice_command` supporting mora-level phonetic tolerance (#4).
pub fn parse_voice_command_ex(
    input: &str,
    cfg: &VoiceCommandsConfig,
    phonetic_fuzzy: bool,
) -> CommandParseResult {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return CommandParseResult {
            remaining_text: String::new(),
            command: None,
        };
    }

    let without_trailing_punct = trim_trailing_punct(trimmed);

    if let Some(command) = standalone_short_command(without_trailing_punct, cfg) {
        return CommandParseResult {
            remaining_text: String::new(),
            command: Some(command),
        };
    }

    let mut candidates: Vec<(VoiceCommand, String)> = Vec::new();
    let groups: &[(VoiceCommand, &[String])] = &[
        (VoiceCommand::Send, &cfg.send),
        (VoiceCommand::ClearAll, &cfg.clear_all),
        (VoiceCommand::Undo, &cfg.undo),
        (VoiceCommand::Newline, &cfg.newline),
        (VoiceCommand::Mute, &cfg.mute),
        (VoiceCommand::Resume, &cfg.resume),
        (VoiceCommand::DiscordMuteMic, &cfg.discord_mute_mic),
        (VoiceCommand::DiscordUnmuteMic, &cfg.discord_unmute_mic),
        (VoiceCommand::DiscordDeafen, &cfg.discord_deafen),
        (VoiceCommand::DiscordUndeafen, &cfg.discord_undeafen),
        (VoiceCommand::DiscordNavBack, &cfg.discord_nav_back),
        (VoiceCommand::DiscordNavForward, &cfg.discord_nav_forward),
        (VoiceCommand::DiscordNextChannel, &cfg.discord_next_channel),
        (VoiceCommand::DiscordPrevChannel, &cfg.discord_prev_channel),
        (VoiceCommand::DiscordPrevUnread, &cfg.discord_prev_unread),
        (VoiceCommand::DiscordNextUnread, &cfg.discord_next_unread),
        (VoiceCommand::DiscordNextServer, &cfg.discord_next_server),
        (VoiceCommand::DiscordPrevServer, &cfg.discord_prev_server),
        (VoiceCommand::DiscordScrollUp, &cfg.discord_scroll_up),
        (VoiceCommand::DiscordScrollDown, &cfg.discord_scroll_down),
        (VoiceCommand::DiscordJumpPresent, &cfg.discord_jump_present),
        (VoiceCommand::DiscordEditLast, &cfg.discord_edit_last),
        (VoiceCommand::DiscordCancelEscape, &cfg.discord_cancel_escape),
        (VoiceCommand::DiscordMarkRead, &cfg.discord_mark_read),
        (VoiceCommand::DiscordToggleMembers, &cfg.discord_toggle_members),
        (VoiceCommand::DiscordTogglePins, &cfg.discord_toggle_pins),
        (VoiceCommand::DiscordToggleInbox, &cfg.discord_toggle_inbox),
        (VoiceCommand::DiscordSearch, &cfg.discord_search),
        (VoiceCommand::DiscordQuickSwitcher, &cfg.discord_quick_switcher),
    ];
    for (cmd, list) in groups {
        for p in *list {
            let pt = p.trim();
            if !pt.is_empty() {
                candidates.push((*cmd, pt.to_string()));
            }
        }
    }

    // Built-in phonetic & common Japanese STT mishearing aliases for Send so users
    // never get stuck when slurred speech or radio noise turns "送信して" into "そうしって"/"応戦して"
    // or "エンター" into "エンタ"/"エンサー"/"enter"
    if !cfg.send.is_empty() {
        for alias in [
            "送信してください",
            "送ってください",
            "送信してね",
            "送ってね",
            "そうしんして",
            "そうしんって",
            "そう信して",
            "そう信って",
            "そ信して",
            "そ信って",
            "ど信って",
            "そうしって",
            "どうしって",
            "そうしん",
            "送信って",
            "送信する",
            "送信し",
            "そうしんし",
            "ソーシーして",
            "そーしーして",
            "そうしーして",
            "そっしんして",
            "率進して",
            "通信って",
            "応戦して",
            "送進して",
            "送ってて",
            "送っって",
            "おくってて",
            "送って",
            "おくって",
            "エンターキー",
            "えんたー",
            "エンサー",
            "エンザー",
        ] {
            candidates.push((VoiceCommand::Send, alias.to_string()));
        }
    }

    candidates.ssort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));

    for (cmd, phrase) in &candidates {
        if let Some(prefix) = strip_suffix_kana_ci(without_trailing_punct, phrase) {
            let cleaned_prefix = trim_trailing_sep(prefix);
            return CommandParseResult {
                remaining_text: cleaned_prefix.to_string(),
                command: Some(*cmd),
            };
        }
    }

    if phonetic_fuzzy {
        for (cmd, list) in groups {
            if let Some((_matched, prefix)) =
                crate::processor::phonetic::fuzzy_match_suffix(without_trailing_punct, list)
            {
                let cleaned_prefix = trim_trailing_sep(prefix);
                return CommandParseResult {
                    remaining_text: cleaned_prefix.to_string(),
                    command: Some(*cmd),
                };
            }
        }
    }

    CommandParseResult {
        remaining_text: trimmed.to_string(),
        command: None,
    }
}

/// 「削除」「さくじょ、一つ戻」のように、発話の全部が短い命令だけのときの判定。
///
/// 文の途中や終わりに出てきただけの「削除」などは普通の会話なので、ここでは拾わない。
/// 続けて言い直したときは、最後の命令を採る。
fn standalone_short_command(text: &str, cfg: &VoiceCommandsConfig) -> Option<VoiceCommand> {
    const SEND_SHORT: &[&str] = &["送信", "そうしん", "えんた", "エンタ", "enter"];
    const CLEAR: &[&str] = &["削除", "さくじょ", "削除して", "さくじょして", "全部削除", "全部削除して"];
    const UNDO: &[&str] = &[
        "一つ戻", "ひとつもど", "ひとつ戻", "1つ戻", "一つ戻る", "ひとつ戻る", "ひとつもどる", "1つ戻る",
        "一つ戻し", "ひとつもどし", "ひとつもどして", "1つ戻して", "一個戻して", "1個戻して",
    ];
    let mut last = None;
    for part in text.split(|c: char| c.is_whitespace() || "、。，．,.！？!?".contains(c)) {
        if part.is_empty() {
            continue;
        }
        let is = |list: &[&str]| list.iter().any(|p| strip_suffix_kana_ci(part, p) == Some(""));
        let said = |list: &[String]| list.iter().any(|p| strip_suffix_kana_ci(part, p.trim()) == Some(""));
        last = Some(if !cfg.send.is_empty() && (is(SEND_SHORT) || said(&cfg.send)) {
            VoiceCommand::Send
        } else if !cfg.clear_all.is_empty() && (is(CLEAR) || said(&cfg.clear_all)) {
            VoiceCommand::ClearAll
        } else if !cfg.undo.is_empty() && (is(UNDO) || said(&cfg.undo)) {
            VoiceCommand::Undo
        } else {
            return None;
        });
    }
    last
}

/// Case-insensitive + Katakana/Hiragana-insensitive suffix strip that returns the original prefix slice.
fn strip_suffix_kana_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    if let Some(rest) = text.strip_suffix(suffix) {
        return Some(rest);
    }
    let s_chars: Vec<char> = suffix.chars().map(fold_kana_ascii).collect();
    let t_indices: Vec<(usize, char)> = text.char_indices().collect();
    if s_chars.is_empty() || s_chars.len() > t_indices.len() {
        return None;
    }
    let start_idx = t_indices.len() - s_chars.len();
    for (offset, &sc) in s_chars.iter().enumerate() {
        let tc = fold_kana_ascii(t_indices[start_idx + offset].1);
        if tc != sc {
            return None;
        }
    }
    Some(&text[..t_indices[start_idx].0])
}

fn fold_kana_ascii(c: char) -> char {
    let code = c as u32;
    if (0x30A1..=0x30F6).contains(&code) {
        char::from_u32(code - 0x60).unwrap_or(c)
    } else {
        c.to_ascii_lowercase()
    }
}

fn split_first_clause(s: &str) -> (&str, &str) {
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace() || matches!(ch, '、' | ',' | '：' | ':') {
            let left = s[..idx].trim();
            let right = trim_leading_sep(&s[idx..]);
            return (left, right);
        }
    }
    (s.trim(), "")
}

fn trim_trailing_punct(s: &str) -> &str {
    s.trim_end_matches(|c: char| matches!(c, '。' | '、' | '！' | '？' | '!' | '?' | '.'))
}

fn trim_leading_sep(s: &str) -> &str {
    s.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '、' | ',' | '：' | ':' | '「' | '」')
    })
    .trim()
}

fn trim_trailing_sep(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '、' | ',' | '：' | ':'))
        .trim()
}

fn starts_with_separator(s: &str) -> bool {
    s.chars()
        .next()
        .map(|c| c.is_whitespace() || matches!(c, '、' | ',' | '。' | '：' | ':'))
        .unwrap_or(false)
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if let Some(rest) = text.strip_prefix(prefix) {
        return Some(rest);
    }
    let p_len = prefix.chars().count();
    if p_len == 0 {
        return Some(text);
    }
    for (i, ch) in text.char_indices() {
        let byte_idx = i + ch.len_utf8();
        if text[..byte_idx].chars().count() == p_len {
            if text[..byte_idx].eq_ignore_ascii_case(prefix) {
                return Some(&text[byte_idx..]);
            }
            return None;
        }
    }
    None
}

fn strip_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    if let Some(rest) = text.strip_suffix(suffix) {
        return Some(rest);
    }
    let s_chars = suffix.chars().count();
    let t_chars = text.chars().count();
    if s_chars > t_chars {
        return None;
    }
    let split_char_idx = t_chars - s_chars;
    let byte_idx = text
        .char_indices()
        .nth(split_char_idx)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    if text[byte_idx..].eq_ignore_ascii_case(suffix) {
        Some(&text[..byte_idx])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DiscordTarget, DiscordTargetKind};

    fn sample_targets_cfg() -> DiscordTargetsConfig {
        let mut cfg = DiscordTargetsConfig::default();
        cfg.targets = vec![
            DiscordTarget {
                id: "ch_chat".into(),
                name: "雑談".into(),
                passphrases: vec!["ざつだん".into(), "雑談".into()],
                kind: DiscordTargetKind::Channel,
                guild_id: "111".into(),
                channel_id: "222".into(),
                ..Default::default()
            },
            DiscordTarget {
                id: "dm_taro".into(),
                name: "太郎".into(),
                passphrases: vec!["たろう".into(), "太郎".into()],
                kind: DiscordTargetKind::Dm,
                channel_id: "333".into(),
                user_id: "444".into(),
                ..Default::default()
            },
        ];
        cfg
    }

    #[test]
    fn short_commands_work_only_when_said_alone() {
        let cfg = VoiceCommandsConfig::default();
        for (said, want) in [
            ("さくじょ、一つ戻", VoiceCommand::Undo),
            ("削除。", VoiceCommand::ClearAll),
            ("さくじょ", VoiceCommand::ClearAll),
            ("ひとつもどし。", VoiceCommand::Undo),
            ("送信", VoiceCommand::Send),
            ("送信。", VoiceCommand::Send),
        ] {
            let got = parse_voice_command(said, &cfg);
            assert_eq!(got.command, Some(want), "{said}");
            assert_eq!(got.remaining_text, "", "{said}");
        }
        for talk in ["そのファイルは削除", "明日、削除", "画面が一つ戻る", "メールを送信", "テスト送信"] {
            assert_eq!(parse_voice_command(talk, &cfg).command, None, "{talk}");
        }
    }

    #[test]
    fn parses_suffix_and_standalone_commands() {
        let cfg = VoiceCommandsConfig::default();

        let r1 = parse_voice_command("おはよう送信して。", &cfg);
        assert_eq!(r1.remaining_text, "おはよう");
        assert_eq!(r1.command, Some(VoiceCommand::Send));

        let r2 = parse_voice_command("キャンセル！", &cfg);
        assert_eq!(r2.remaining_text, "");
        assert_eq!(r2.command, Some(VoiceCommand::ClearAll));

        // Phonetic & common Japanese STT mishearing aliases for Send
        let r3 = parse_voice_command("どうですか？応戦して。", &cfg);
        assert_eq!(r3.remaining_text, "どうですか？");
        assert_eq!(r3.command, Some(VoiceCommand::Send));

        let r3b = parse_voice_command("おい！ソーシーして", &cfg);
        assert_eq!(r3b.remaining_text, "おい！");
        assert_eq!(r3b.command, Some(VoiceCommand::Send));

        let r3c = parse_voice_command("テストーストを、率進して", &cfg);
        assert_eq!(r3c.remaining_text, "テストーストを");
        assert_eq!(r3c.command, Some(VoiceCommand::Send));

        let r4 = parse_voice_command("おはようえんたー", &cfg);
        assert_eq!(r4.remaining_text, "おはよう");
        assert_eq!(r4.command, Some(VoiceCommand::Send));

        let r5 = parse_voice_command("送信。", &cfg);
        assert_eq!(r5.remaining_text, "");
        assert_eq!(r5.command, Some(VoiceCommand::Send));

        // Bidirectional Discord remote control commands
        assert_eq!(
            parse_voice_command("ミュート解除", &cfg).command,
            Some(VoiceCommand::DiscordUnmuteMic)
        );
        assert_eq!(
            parse_voice_command("デフン解除", &cfg).command,
            Some(VoiceCommand::DiscordUndeafen)
        );
        assert_eq!(
            parse_voice_command("前の未読", &cfg).command,
            Some(VoiceCommand::DiscordPrevUnread)
        );
        assert_eq!(
            parse_voice_command("前の画面", &cfg).command,
            Some(VoiceCommand::DiscordNavBack)
        );
        assert_eq!(
            parse_voice_command("編集キャンセル", &cfg).command,
            Some(VoiceCommand::DiscordCancelEscape)
        );
    }

    #[test]
    fn normal_text_has_no_command() {
        let cfg = VoiceCommandsConfig::default();
        let r = parse_voice_command("今日はいい天気ですね", &cfg);
        assert_eq!(r.remaining_text, "今日はいい天気ですね");
        assert_eq!(r.command, None);
    }

    #[test]
    fn parses_passphrase_and_friend_dm_queries() {
        let cfg = sample_targets_cfg();

        // Registered exact match
        let r1 = parse_target_switch("合言葉 雑談。", &cfg).expect("prefix match");
        assert_eq!(r1.action, TargetSwitchAction::SwitchExact("ch_chat".into()));
        assert_eq!(r1.remaining_text, "");

        // Prefix + message in one utterance
        let r2 = parse_target_switch("合言葉 たろう、今からログインするよ送信して", &cfg)
            .expect("prefix+msg");
        assert_eq!(r2.action, TargetSwitchAction::SwitchExact("dm_taro".into()));
        assert_eq!(r2.remaining_text, "今からログインするよ送信して");

        // Unregistered friend called by suffix -> QueryFriend (opens Discord Quick Switcher!)
        let r3 = parse_target_switch("やまだにDM", &cfg).expect("unregistered friend dm");
        assert_eq!(r3.action, TargetSwitchAction::QueryFriend("やまだ".into()));

        // Confirmation replies
        assert_eq!(parse_confirmation_reply("はい！"), Some(ConfirmationReply::Yes));
        assert_eq!(parse_confirmation_reply("いいえ。"), Some(ConfirmationReply::Cancel));
        assert_eq!(parse_confirmation_reply("違う"), Some(ConfirmationReply::Next));
        assert_eq!(parse_confirmation_reply("別の人"), Some(ConfirmationReply::Next));
        assert_eq!(parse_confirmation_reply("前の人"), Some(ConfirmationReply::Prev));
        assert_eq!(parse_confirmation_reply("キャンセル"), Some(ConfirmationReply::Cancel));
        // Long normal utterances containing "そう"/"うん"/"それ" must NOT be mistaken for confirmation
        assert_eq!(parse_confirmation_reply("まあでもこれでよさそうだしテストしてみよう"), None);
    }

    #[test]
    fn parses_countdown_cancel_and_v15_edit_commands() {
        assert!(parse_countdown_cancel("待って"));
        assert!(parse_countdown_cancel("取り消し！"));
        assert!(parse_countdown_cancel("キャンセル。"));
        assert!(parse_countdown_cancel("やめて"));
        assert!(!parse_countdown_cancel("こんにちは"));

        let cfg = VoiceCommandsConfig::default();
        assert_eq!(
            parse_voice_command("ひとつ戻して", &cfg).command,
            Some(VoiceCommand::Undo)
        );
        assert_eq!(
            parse_voice_command("改行", &cfg).command,
            Some(VoiceCommand::Newline)
        );
        assert_eq!(
            parse_special_voice_action("返信して 今すぐ行く！"),
            Some(SpecialVoiceAction::QuickReplyDm("今すぐ行く！".into()))
        );
        assert_eq!(
            parse_special_voice_action("ばんだるをヴァンダルに変えて"),
            Some(SpecialVoiceAction::PartialReplace {
                from: "ばんだる".into(),
                to: "ヴァンダル".into(),
            })
        );
        assert_eq!(
            parse_special_voice_action("宛先ロック"),
            Some(SpecialVoiceAction::LockTarget)
        );
        assert_eq!(
            parse_special_voice_action("たろうに電話をかけて。"),
            Some(SpecialVoiceAction::CallFriend {
                query: "たろう".into()
            })
        );
        assert_eq!(
            parse_special_voice_action("えーと、かげろーさんに通話して！"),
            Some(SpecialVoiceAction::CallFriend {
                query: "かげろーさん".into()
            })
        );
        assert_eq!(
            parse_special_voice_action("電話をかけて"),
            Some(SpecialVoiceAction::CallFriend {
                query: String::new()
            })
        );
        assert_eq!(
            parse_special_voice_action("雑談のボイスチャンネルに入る。"),
            Some(SpecialVoiceAction::JoinVoiceChannel {
                query: "雑談".into()
            })
        );
        assert_eq!(
            parse_special_voice_action("ロビーのVCに入って"),
            Some(SpecialVoiceAction::JoinVoiceChannel {
                query: "ロビー".into()
            })
        );
        assert_eq!(
            parse_special_voice_action("ボイスチャンネルから抜ける"),
            Some(SpecialVoiceAction::LeaveVoiceCall)
        );
        assert_eq!(
            parse_special_voice_action("通話を切る"),
            Some(SpecialVoiceAction::LeaveVoiceCall)
        );
        // Normal long conversational sentence mentioning calling someone should not be misparsed
        assert_eq!(
            parse_special_voice_action("さっき友達がゲームしながら誰かに電話をかけてたみたいで笑ったに電話"),
            None
        );
        // Normal sentences starting with "返信" without separator should not auto-reply DM
        assert_eq!(parse_special_voice_action("返信遅れてごめん"), None);
        assert_eq!(parse_special_voice_action("返信ありがとうございます"), None);
        assert_eq!(
            parse_special_voice_action("返信：今行くね"),
            Some(SpecialVoiceAction::QuickReplyDm("今行くね".into()))
        );
    }
}
