//! Local LLM "Slurred Speech & Mishearing" Phonetic Context Post-Corrector (#3, #11, #34, #37).
//! Talks cleanly to OpenAI-compatible `llama-server` (Vulkan / CPU, zero CUDA) via WinHTTP.

use crate::config::{DictionaryEntry, LlmCorrectionConfig, SpeechStyle};
use crate::stt::http_asr::parse_url;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static OWNED_LLM_CHILD: Mutex<Option<Child>> = Mutex::new(None);
static LLM_LAUNCH_LOCK: Mutex<()> = Mutex::new(());

pub struct LlmCorrectionRequest<'a> {
    pub primary_text: &'a str,
    pub annotated_primary_text: Option<&'a str>,
    pub secondary_text: Option<&'a str>,
    pub recent_messages: &'a [String],
    pub target_label: &'a str,
    pub game_name: Option<&'a str>,
    pub dictionary: &'a [DictionaryEntry],
    pub style: SpeechStyle,
}

fn build_system_prompt(style: SpeechStyle) -> &'static str {
    match style {
        SpeechStyle::Normal => {
            "あなたは日本語の音声認識の聞き違いを直す係です。意味の通らない言葉だけを、読みの似た普通の日本語に直します。意味の通る文は一文字も変えずにそのまま返します。言い換え・要約・返事・追加はしません。[?語句] は聞き違いの可能性が高い所です。直した文だけを出力します。"
        }
        SpeechStyle::Casual => {
            "あなたは日本語チャット補正器です。音韻と文脈から誤認識（[?語句] は低確信度箇所）を最小限で直し、親しい友人向けの自然なタメ口・チャット調に整えてテキストのみを出力してください（[? や ] は出力に含めないこと）。"
        }
        SpeechStyle::Polite => {
            "あなたは日本語チャット補正器です。誤認識（[?語句] は低確信度箇所）を最小限で直し、丁寧語（です・ます調）に整えてテキストのみを出力してください（[? や ] は出力に含めないこと）。"
        }
        SpeechStyle::GameShort => {
            "あなたはFPS・チームゲーム通話テキスト補正器です。誤認識（[?語句] は低確信度箇所）を直し、簡潔で読みやすい短いゲーム報告テキストのみを出力してください（[? や ] は出力に含めないこと）。"
        }
    }
}

const FIX_EXAMPLES: [(&str, &str); 4] = [
    ("これどう家うこと？", "これどういうこと？"),
    ("今日は休みなので家にいます。", "今日は休みなので家にいます。"),
    ("明日は歯医者に言ってくる", "明日は歯医者に行ってくる"),
    ("一緒に遊びませんか？", "一緒に遊びませんか？"),
];

/// 元の文に無い「。」を LLM が足したときは外す（句読点は後の整形が設定に従って付ける）。
fn match_ending(heard: &str, mut fixed: String, style: SpeechStyle) -> String {
    if fixed.ends_with('。') && !heard.trim_end().ends_with('。') {
        fixed.pop();
    }
    // ふつうの口調の文に「です」を足しただけの丁寧化も外す
    if style == SpeechStyle::Normal && fixed.ends_with("いです") && !heard.contains("です") {
        fixed.truncate(fixed.len() - "です".len());
    }
    fixed
}

/// 変わった所が、漢字・カタカナの聞き違いか「は／わ」「ず／づ」の書き違いだけか。
/// ひらがなの語尾や助詞だけの書き換えは、直しではなく言い換えか、文を壊したもの。
fn changes_only_misheard_words(heard: &str, fixed: &str) -> bool {
    let a: Vec<char> = heard.chars().collect();
    let b: Vec<char> = fixed.chars().collect();
    let word = |c: &char| matches!(c, '\u{4e00}'..='\u{9fff}' | 'ァ'..='ヶ' | '々');
    let spelling = |x: char, y: char| {
        x == y || ["はわ", "ずづ", "じぢ", "おを", "えへ"].iter().any(|p| p.contains(x) && p.contains(y))
    };
    let hunk_ok = |old: &[char], new: &[char]| {
        // 日本語の文に外国語を混ぜたものは使わない
        let latin = |s: &[char]| s.iter().any(|c| c.is_ascii_alphabetic());
        if latin(new) && !latin(old) {
            return false;
        }
        old.iter().any(word)
            || !old.is_empty() && old.len() == new.len() && old.iter().zip(new).all(|(&x, &y)| spelling(x, y))
    };

    // 共通の文字を最長一致でそろえ、変わった所を 1 か所ずつ調べる
    let mut lcs = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let (from_i, from_j) = (i, j);
        while (i < a.len() || j < b.len()) && !(i < a.len() && j < b.len() && a[i] == b[j]) {
            if j == b.len() || i < a.len() && lcs[i + 1][j] >= lcs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        if (i, j) != (from_i, from_j) && !hunk_ok(&a[from_i..i], &b[from_j..j]) {
            return false;
        }
        i += 1;
        j += 1;
    }
    true
}

/// LLM の返事を「聞き違いの直し」として使ってよいか。
///
/// 聞き違いなら読みはほとんど変わらない。読みが離れているときは、LLM が返事をしたり
/// 文を作り替えたりしているので、認識したままの文を使う。
fn is_safe_correction(heard: &str, fixed: &str, style: SpeechStyle) -> bool {
    use crate::processor::phonetic::{levenshtein_chars, phonetic_similarity, to_normalized_mora};
    if fixed.trim().is_empty() || fixed.contains("STT1") || fixed.lines().count() > heard.lines().count().max(1) {
        return false;
    }
    // 読みが同じでも、漢字の文をひらがなに崩したものは使わない
    let kanji = |s: &str| s.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
    if kanji(fixed) + 1 < kanji(heard) {
        return false;
    }
    let digits = |s: &str| s.chars().filter(|c| c.is_numeric()).collect::<String>();
    // 「足りない→足りる」のような逆の意味や、質問と答えの入れ替わりは使わない
    let count = |s: &str, words: &[&str]| words.iter().map(|w| s.matches(w).count()).sum::<usize>();
    let (no, ask) = (["ない", "ません", "なかった", "ねえ", "ねぇ"], ["？", "?"]);
    if count(heard, &no) != count(fixed, &no) || (count(heard, &ask) > 0) != (count(fixed, &ask) > 0) {
        return false;
    }
    // 口調を変える設定では語尾が変わるぶん、ゆるく見る
    let (closest, same_digits) = match style {
        SpeechStyle::Normal => (0.7, digits(heard) == digits(fixed)),
        _ => (0.4, true),
    };
    // 漢字の読み違え（「周って」を「しゅうって」と読むなど）があるので、長い文では 3 拍まで認める
    let changed = levenshtein_chars(&to_normalized_mora(heard), &to_normalized_mora(fixed));
    let near = style != SpeechStyle::Normal
        || changed <= 2
        || changed == 3 && phonetic_similarity(heard, fixed) >= 0.8;
    same_digits
        && near
        && (style != SpeechStyle::Normal || changes_only_misheard_words(heard, fixed))
        && phonetic_similarity(heard, fixed) >= closest
        && crate::processor::repetition::collapse_impossible_repeats(fixed, None).chars().count()
            >= fixed.chars().count().min(heard.chars().count())
}

pub fn build_user_prompt(req: &LlmCorrectionRequest<'_>) -> String {
    let mut parts = Vec::new();
    // 読みのひらがなは渡さない。小さいモデルはそれをそのまま答えにして、漢字の文をひらがなに崩す
    let display_primary = req
        .annotated_primary_text
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(req.primary_text)
        .trim();
    parts.push(format!("第一認識(STT1): {}", display_primary));
    if let Some(sec) = req.secondary_text {
        if !sec.trim().is_empty() && sec.trim() != req.primary_text.trim() {
            parts.push(format!("第二認識(STT2合議用): {}", sec.trim()));
        }
    }
    if !req.target_label.trim().is_empty() {
        parts.push(format!("宛先: {}", req.target_label.trim()));
    }
    if let Some(g) = req.game_name {
        if !g.trim().is_empty() {
            parts.push(format!("アクティブゲーム: {}", g.trim()));
        }
    }
    if !req.recent_messages.is_empty() {
        let ctx: Vec<&str> = req.recent_messages.iter().rev().take(3).map(|s| s.as_str()).collect();
        parts.push(format!("直近発言: {}", ctx.join(" / ")));
    }
    if !req.dictionary.is_empty() {
        let dict_hint: Vec<String> = req
            .dictionary
            .iter()
            .take(15)
            .map(|d| format!("{}->{}", d.from, d.to))
            .collect();
        parts.push(format!("辞書ヒント: {}", dict_hint.join(", ")));
    }
    parts.push("出力（補正後テキストのみ）:".into());
    parts.join("\n")
}

pub fn parse_chat_completion_response(body: &[u8]) -> Result<String, String> {
    let val: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("LLM JSON解析失敗: {}", e))?;
    if let Some(err) = val.get("error").and_then(|e| e.get("message")).and_then(|v| v.as_str()) {
        return Err(err.to_string());
    }
    let text = val
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|f| f.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim_matches('「')
        .trim_matches('」')
        .replace("</s>", "")
        .replace("<|im_end|>", "")
        .replace("[?", "")
        .replace(']', "")
        .trim()
        .to_string();
    Ok(text)
}

/// 自分の PC のサーバーが動いているかを先に確かめる。
///
/// Windows は閉じているポートへの接続を約 2 秒かけてあきらめる。サーバーが止まっていると
/// 発話のたびにそのぶん待たされるので、動いていれば 1 ms 未満で済む確認で先に見切る。
fn local_server_listening(host: &str, port: u16) -> bool {
    let ip = match host.trim_matches(['[', ']']) {
        h if h.eq_ignore_ascii_case("localhost") => std::net::Ipv4Addr::LOCALHOST.into(),
        h => match h.parse::<std::net::IpAddr>() {
            Ok(ip) if ip.is_loopback() => ip,
            _ => return true, // ほかの PC のサーバーは、これまでどおり接続してみる
        },
    };
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::new(ip, port),
        std::time::Duration::from_millis(100),
    )
    .is_ok()
}

pub fn correct_transcript_with_llm(
    cfg: &LlmCorrectionConfig,
    req: &LlmCorrectionRequest<'_>,
) -> Result<String, String> {
    if !cfg.enabled || req.primary_text.trim().is_empty() {
        return Ok(req.primary_text.to_string());
    }
    let parsed = parse_url(&cfg.base_url)?;
    if !local_server_listening(&parsed.host, parsed.port) {
        return Err("LLM サーバーが起動していません".into());
    }
    let ep = cfg.endpoint_path.trim();
    let ep = if ep.is_empty() {
        "/v1/chat/completions".to_string()
    } else if ep.starts_with('/') {
        ep.to_string()
    } else {
        format!("/{}", ep)
    };
    let full_path = if parsed.base_path.is_empty() {
        ep
    } else {
        format!("{}{}", parsed.base_path.trim_end_matches('/'), ep)
    };

    let mut messages = vec![json!({ "role": "system", "content": build_system_prompt(req.style) })];
    if req.style == SpeechStyle::Normal {
        // 小さいモデルは説明だけでは返事や言い換えをしやすいので、例を見せる
        for (heard, fixed) in FIX_EXAMPLES {
            messages.push(json!({ "role": "user", "content": format!("第一認識(STT1): {heard}\n出力（補正後テキストのみ）:") }));
            messages.push(json!({ "role": "assistant", "content": fixed }));
        }
    }
    messages.push(json!({ "role": "user", "content": build_user_prompt(req) }));
    let payload = json!({
        "model": if cfg.model.trim().is_empty() { "qwen3-1.7b" } else { cfg.model.trim() },
        "messages": messages,
        // Qwen3 が考えごとを書き出して時間切れになるのを防ぐ（ほかのモデルでは無視される）
        "chat_template_kwargs": { "enable_thinking": false },
        "cache_prompt": true,
        "temperature": 0.0,
        "max_tokens": 180
    });
    let body_bytes = serde_json::to_vec(&payload).map_err(|e| format!("JSON生成失敗: {}", e))?;

    let ua_w: Vec<u16> = "VoxDrop-LLM/1.6\0".encode_utf16().collect();
    let host_w: Vec<u16> = parsed.host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = full_path.encode_utf16().chain(std::iter::once(0)).collect();
    let timeout_ms = cfg.timeout_ms.clamp(250, 10_000) as i32;

    let mut header_str = String::from("Content-Type: application/json\r\n");
    if !cfg.api_key.trim().is_empty() {
        header_str.push_str(&format!("Authorization: Bearer {}\r\n", cfg.api_key.trim()));
    }
    let headers_w: Vec<u16> = header_str.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("LLM WinHTTP session初期化失敗".into());
        }

        let out = (|| -> Result<(u32, Vec<u8>), String> {
            let _ = WinHttpSetTimeouts(session, 500, 1000, timeout_ms, timeout_ms);
            let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), parsed.port, 0);
            if connect.is_null() {
                return Err("LLM WinHttpConnect失敗".into());
            }
            let flags = if parsed.is_https {
                WINHTTP_FLAG_SECURE
            } else {
                Default::default()
            };
            let req_h = WinHttpOpenRequest(
                connect,
                w!("POST"),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            );
            if req_h.is_null() {
                let _ = WinHttpCloseHandle(connect);
                return Err("LLM OpenRequest失敗".into());
            }

            let _ = WinHttpAddRequestHeaders(
                req_h,
                &headers_w[..headers_w.len().saturating_sub(1)],
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );

            let sent = WinHttpSendRequest(
                req_h,
                None,
                Some(body_bytes.as_ptr() as *const c_void),
                body_bytes.len() as u32,
                body_bytes.len() as u32,
                0,
            )
            .map_err(|e| format!("LLM送信失敗: {}", e))
            .and_then(|_| {
                WinHttpReceiveResponse(req_h, std::ptr::null_mut())
                    .map_err(|e| format!("LLM応答待機失敗: {}", e))
            });
            if let Err(e) = sent {
                let _ = WinHttpCloseHandle(req_h);
                let _ = WinHttpCloseHandle(connect);
                return Err(e);
            }

            let mut status: u32 = 0;
            let mut slen = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req_h,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut slen,
                std::ptr::null_mut(),
            );

            let mut resp = Vec::new();
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(req_h, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let mut chunk = vec![0u8; avail as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    req_h,
                    chunk.as_mut_ptr() as *mut c_void,
                    avail,
                    &mut read,
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                resp.extend_from_slice(&chunk[..read as usize]);
            }
            let _ = WinHttpCloseHandle(req_h);
            let _ = WinHttpCloseHandle(connect);
            Ok((status, resp))
        })();
        let _ = WinHttpCloseHandle(session);

        let (status, bytes) = out?;
        if status >= 400 {
            return Err(format!("LLM HTTP {}", status));
        }
        let corrected = parse_chat_completion_response(&bytes)?;
        let corrected = match_ending(req.primary_text, corrected, req.style);
        if !is_safe_correction(req.primary_text, &corrected, req.style) {
            eprintln!("[voxdrop llm] 元の文から離れすぎた補正は使いません: {corrected}");
            Ok(req.primary_text.to_string())
        } else {
            Ok(corrected)
        }
    }
}

pub fn check_llm_health(base_url: &str) -> Result<String, String> {
    let parsed = parse_url(base_url)?;
    let health_path = if parsed.base_path.is_empty() {
        "/health".to_string()
    } else {
        format!("{}/health", parsed.base_path.trim_end_matches('/'))
    };
    let ua_w: Vec<u16> = "VoxDrop-LLM/1.6\0".encode_utf16().collect();
    let host_w: Vec<u16> = parsed.host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = health_path.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHTTP 初期化失敗".into());
        }
        let _ = WinHttpSetTimeouts(session, 400, 600, 800, 800);
        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), parsed.port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("接続失敗".into());
        }
        let flags = if parsed.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let req_h = WinHttpOpenRequest(
            connect,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        let ok = if !req_h.is_null() {
            let sent = WinHttpSendRequest(req_h, None, None, 0, 0, 0).is_ok()
                && WinHttpReceiveResponse(req_h, std::ptr::null_mut()).is_ok();
            let mut status: u32 = 0;
            let mut slen = std::mem::size_of::<u32>() as u32;
            if sent {
                let _ = WinHttpQueryHeaders(
                    req_h,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some(&mut status as *mut u32 as *mut c_void),
                    &mut slen,
                    std::ptr::null_mut(),
                );
            }
            let _ = WinHttpCloseHandle(req_h);
            sent && status < 500
        } else {
            false
        };
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        if ok {
            Ok(format!("ローカルLLM接続OK ({})", parsed.host))
        } else {
            Err("ローカルLLMサーバーに接続できませんでした".into())
        }
    }
}

/// Splits a Windows CLI argument string honoring `"quoted paths with spaces"`.
pub fn parse_windows_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

pub fn ensure_llm_server_running_with_dirs(
    cfg: &LlmCorrectionConfig,
    stt_cfg: &crate::config::SttConfig,
    runtime_dir: Option<&Path>,
) -> Result<String, String> {
    let _launch_guard = LLM_LAUNCH_LOCK.lock().ok();
    if check_llm_health(&cfg.base_url).is_ok() {
        return Ok("ローカルLLMサーバーは既に稼働中です".into());
    }
    if let Ok(mut g) = OWNED_LLM_CHILD.lock() {
        if let Some(ref mut ch) = *g {
            match ch.try_wait() {
                Ok(None) => {
                    // Already launched by us and still starting up — wait briefly instead of spawning a duplicate.
                    drop(g);
                    let deadline = Instant::now() + Duration::from_secs(6);
                    while Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(350));
                        if check_llm_health(&cfg.base_url).is_ok() {
                            return Ok("ローカルLLMサーバーを起動し接続を確認しました".into());
                        }
                    }
                    return Ok("ローカルLLMサーバーを起動しました（モデル読込中の可能性があります）".into());
                }
                _ => {
                    *g = None;
                }
            }
        }
    }
    let discovered_exe = crate::stt::local::discover_llama_server_exe(stt_cfg, runtime_dir);
    let exe_path = if !cfg.server_exe_path.trim().is_empty() && Path::new(cfg.server_exe_path.trim()).is_file() {
        PathBuf::from(cfg.server_exe_path.trim())
    } else if let Some(p) = discovered_exe {
        p
    } else {
        return Err("llama-server.exe が見つかりません。「ローカルLLM補正」タブの「llama-server (Vulkan) を自動ダウンロード」を押してください".into());
    };

    let mut args = parse_windows_args(&cfg.server_args);
    // モデルは共有の置き場へ移ることがある。引数に残った古い場所のままだとサーバーがすぐ落ちる
    if let Some(i) = args.iter().position(|a| a == "-m" || a == "--model") {
        if args.get(i + 1).is_some_and(|p| !Path::new(p).is_file()) {
            if let Some(found) = crate::stt::local::find_llm_model_path(&cfg.model_file, stt_cfg, runtime_dir) {
                args[i + 1] = found.display().to_string();
            }
        }
    }
    if args.is_empty() {
        let gguf = crate::stt::local::find_llm_model_path(&cfg.model_file, stt_cfg, runtime_dir)
            .ok_or_else(|| {
                "GGUF モデルが見つかりません。「ローカルLLM補正」タブから Qwen3-1.7B または 4B をダウンロードしてください".to_string()
            })?;
        let port = parse_url(&cfg.base_url).map(|p| p.port).unwrap_or(8081);
        args = vec![
            "-m".into(),
            gguf.display().to_string(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "-ngl".into(),
            "99".into(),
            "-c".into(),
            "2048".into(),
        ];
    }

    let mut cmd = Command::new(&exe_path);
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Some(parent) = exe_path.parent() {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for a in &args {
        cmd.arg(a);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("ローカルLLMサーバー起動失敗 ({}): {}", exe_path.display(), e))?;
    if let Ok(mut g) = OWNED_LLM_CHILD.lock() {
        *g = Some(child);
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(350));
        if check_llm_health(&cfg.base_url).is_ok() {
            return Ok("ローカルLLMサーバーを起動し接続を確認しました".into());
        }
    }
    Ok("ローカルLLMサーバーを起動しました（モデル読込中の可能性があります）".into())
}

#[allow(dead_code)]
pub fn ensure_llm_server_running(cfg: &LlmCorrectionConfig) -> Result<String, String> {
    ensure_llm_server_running_with_dirs(cfg, &crate::config::SttConfig::default(), None)
}

pub fn stop_llm_server_if_started_by_us() {
    if let Ok(mut g) = OWNED_LLM_CHILD.lock() {
        if let Some(mut c) = g.take() {
            let pid = c.id();
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = c.kill();
            let deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < deadline {
                if matches!(c.try_wait(), Ok(Some(_)) | Err(_)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_near_homophone_corrections_are_used() {
        let ok = |a, b| is_safe_correction(a, b, SpeechStyle::Normal);
        assert!(ok("これどう家うこと？", "これどういうこと？"));
        assert!(ok("明日は歯医者に言ってくる", "明日は歯医者に行ってくる"));
        assert!(!ok("今日は家ですか？", "はい、今日は家にいます。"));
        assert!(!ok("9時から始めよう", "8時から始めよう"));
        assert!(!ok("了解です", ""));
        assert!(ok("回復薬が足りないから戻るは", "回復薬が足りないから戻るわ"));
        assert!(!ok("さっきのやつ、もう一回やろう", "さっきるやつ、もう一回やろう"));
        assert!(!ok("ガチャ全然当たらないわ", "ガチャ全然当たらないだわ"));
        assert!(!ok("ガチャ全然当たらないわ", "ガチャが全然当たらないだわ"));
        assert!(!ok("右から適が来てる", "右から光が来てる"));
        assert!(ok("右から適が来てる", "右から敵が来てる"));
        assert!(ok("ボスの後ろに周って攻撃して", "ボスの後ろに回って攻撃して"));
        assert!(ok("ちょっと飲み者買ってくる", "ちょっと飲み物買ってくる"));
        assert!(!ok("右から適が来てる", "Rightから適が来てる"));
        assert!(!ok("回復薬が足りないから戻るは", "回復薬が足りるから戻るは"));
        assert!(!ok("リンパさんは今日は家ですか？", "リンパさんは今日は家にいます"));
        assert!(!ok("昨日の試合は感動下", "昨日の試合は感動的だった"));
        assert!(!ok("明日は会社を休みます", "あしたはかいしゃをやすみます"));
        assert!(!ok("了解です", "了解です。了解です。了解です。了解です。"));
    }

    #[test]
    fn parses_openai_chat_completion_cleanly() {
        let json = r#"{"choices":[{"message":{"content":"「ヴァンダル買ってミッド見よう」"}}]}"#.as_bytes();
        let out = parse_chat_completion_response(json).unwrap();
        assert_eq!(out, "ヴァンダル買ってミッド見よう");
    }

    #[test]
    fn formats_user_prompt_with_dual_candidates_and_context() {
        let dict = vec![DictionaryEntry {
            from: "ばんだる".into(),
            to: "ヴァンダル".into(),
        }];
        let recent = vec!["次どうする？".into()];
        let req = LlmCorrectionRequest {
            primary_text: "ばんだるかう",
            annotated_primary_text: Some("[?ばんだる]かう"),
            secondary_text: Some("ヴァンダル買う"),
            recent_messages: &recent,
            target_label: "雑談 (#general)",
            game_name: Some("VALORANT"),
            dictionary: &dict,
            style: SpeechStyle::GameShort,
        };
        let p = build_user_prompt(&req);
        assert!(p.contains("STT1"));
        assert!(p.contains("[?ばんだる]"));
        assert!(p.contains("STT2"));
        assert!(p.contains("VALORANT"));
        assert!(p.contains("ばんだる->ヴァンダル"));
    }

    #[test]
    fn parses_windows_cli_args_preserving_quoted_paths() {
        let raw = r#"-m "C:\Users\山田 太郎\AppData\Local\VoxDrop\models\Qwen3-1.7B-Q4_K_M.gguf" --host 127.0.0.1 --port 8081 -ngl 99"#;
        let args = parse_windows_args(raw);
        assert_eq!(
            args,
            vec![
                "-m",
                r"C:\Users\山田 太郎\AppData\Local\VoxDrop\models\Qwen3-1.7B-Q4_K_M.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8081",
                "-ngl",
                "99"
            ]
        );
    }
}
