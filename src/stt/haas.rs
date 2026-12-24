//! Resident `haas-gguf.exe` engine for `third-intelligence/Haas-ja-v1.5` (GGUF / ggml).
//!
//! Keeps `haas-gguf[-avx2].exe` resident via `--live-stdin --method draft --pause 0.3`
//! so model loading (~0.6s) only happens once and utterances transcribe in ~0.2-0.3s on CPU.
//! Shares `%LOCALAPPDATA%\SharedAIModels\asr\haas-ja-v1.5-gguf` with sibling apps (e.g. SERAPHIM PULSE).

use crate::config::SttConfig;
use crate::stt::downloader::compute_file_sha256;
use crate::stt::local::{exe_dir_pub, resolve_model_search_dirs, shared_models_dir};
use crate::stt::{SttEngine, TranscribeContext};
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SHA_FILE: &str = "haas-gguf.sha256";
const PAD_SECS: f32 = 0.35;
const PAUSE_SECS: &str = "0.25";
const MAX_FRAME_SECS: usize = 55;
/// 確定しなかった文を押し出すために足す無音（0.4 秒）と、その回数。
const FLUSH_SAMPLES: usize = 6_400;
const FLUSH_TRIES: usize = 3;
const START_TIMEOUT: Duration = Duration::from_secs(60);
const READ_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_HOTWORDS: usize = 64;

/// Official `tools\build_haas.bat` MSVC 2022 builds (Haas-ASR b4c7a4f + ggml v1.2.0).
const TRUSTED_BINARIES: &[(&str, &str)] = &[
    (
        "haas-gguf-avx2.exe",
        "3b22774646799113941954396a30ec032a8f2e5bb39d7237cfbdaf3d362ac357",
    ),
    (
        "haas-gguf.exe",
        "1b1dfda738b2203b64407df378211255de499362d2dd36ce22fce611a67da30a",
    ),
];

/// Verified `(path, file_len, modified)` cache so `exe_path` does not re-hash repeatedly.
static VERIFIED_EXE: Mutex<Option<(PathBuf, u64, SystemTime)>> = Mutex::new(None);

/// Returns `true` when both `haas-gguf[-avx2].exe` and at least one Haas GGUF model are ready.
pub fn is_haas_ready_with_config(cfg: &SttConfig, runtime_dir: Option<&Path>) -> bool {
    discover_haas_exe(cfg, runtime_dir).is_some()
        && discover_haas_model(cfg, runtime_dir).is_some()
}

/// Default shared directory for Haas GGUF models and `haas-gguf.exe`.
pub fn haas_shared_dir() -> PathBuf {
    shared_models_dir().join("asr").join("haas-ja-v1.5-gguf")
}

/// Normalizes `haas_mode` to `"verbatim"` or `"intended"`.
pub fn normalize_mode(mode: &str) -> &'static str {
    if mode.trim().eq_ignore_ascii_case("verbatim") {
        "verbatim"
    } else {
        "intended"
    }
}

/// Parses a `sha256sum` text file (`"<64-hex>  <filename>"` lines).
pub fn parse_sha_file(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let hash = it.next()?.trim_start_matches('\\').to_ascii_lowercase();
            let name = it.next()?.trim_start_matches('*').to_string();
            (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
                .then_some((name, hash))
        })
        .collect()
}

pub fn binary_trusted(name: &str, actual_sha256: &str, sha_file: &[(String, String)]) -> bool {
    TRUSTED_BINARIES
        .iter()
        .any(|(n, h)| *n == name && h.eq_ignore_ascii_case(actual_sha256))
        || sha_file
            .iter()
            .any(|(n, h)| n == name && h.eq_ignore_ascii_case(actual_sha256))
}

fn collect_haas_search_dirs(cfg: &SttConfig, runtime_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut raw = vec![haas_shared_dir()];
    for d in resolve_model_search_dirs(&cfg.model_dir, runtime_dir) {
        raw.push(d.join("haas-ja-v1.5-gguf"));
        raw.push(d.join("asr").join("haas-ja-v1.5-gguf"));
        raw.push(d);
    }
    if let Some(ed) = exe_dir_pub() {
        raw.push(ed.join("bin"));
        raw.push(ed);
    }
    if let Some(rt) = runtime_dir {
        raw.push(rt.join("bin"));
        raw.push(rt.to_path_buf());
    }
    raw.push(crate::runtime::runtime_cache_dir().join("bin"));

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in raw {
        if !p.exists() || !p.is_dir() {
            continue;
        }
        let key = fs::canonicalize(&p)
            .unwrap_or_else(|_| p.clone())
            .to_string_lossy()
            .to_ascii_lowercase();
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

/// Discovers a SHA-256 verified `haas-gguf[-avx2].exe` binary across search directories.
pub fn discover_haas_exe(cfg: &SttConfig, runtime_dir: Option<&Path>) -> Option<PathBuf> {
    let explicit = cfg.cli_path.trim();
    if !explicit.is_empty() {
        let p = PathBuf::from(explicit);
        let lower = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if lower.contains("haas") && p.is_file() {
            return Some(p);
        }
    }

    let avx2 = cfg!(target_arch = "x86_64") && std::arch::is_x86_feature_detected!("avx2");
    let names: &[&str] = if avx2 {
        &["haas-gguf-avx2.exe", "haas-gguf.exe"]
    } else {
        &["haas-gguf.exe"]
    };

    for dir in collect_haas_search_dirs(cfg, runtime_dir) {
        let sha_entries = fs::read_to_string(dir.join(SHA_FILE))
            .map(|t| parse_sha_file(&t))
            .unwrap_or_default();
        for &name in names {
            let candidate = dir.join(name);
            let Ok(meta) = fs::metadata(&candidate) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let cache_key = (candidate.clone(), meta.len(), modified);
            if VERIFIED_EXE
                .lock()
                .ok()
                .is_some_and(|g| g.as_ref() == Some(&cache_key))
            {
                return Some(candidate);
            }
            match compute_file_sha256(&candidate) {
                Ok(actual) if binary_trusted(name, &actual, &sha_entries) => {
                    if let Ok(mut g) = VERIFIED_EXE.lock() {
                        *g = Some(cache_key);
                    }
                    return Some(candidate);
                }
                Ok(actual) => {
                    eprintln!(
                        "[haas] {} の SHA-256 が一致しないためスキップします ({})",
                        candidate.display(),
                        actual
                    );
                }
                Err(_) => {}
            }
        }
    }
    None
}

fn score_haas_model(path: &Path) -> i32 {
    let lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower.contains("f16") {
        300
    } else if lower.contains("q8") {
        200
    } else if lower.contains("q4") {
        150
    } else {
        100
    }
}

/// Lists installed `haas-ja*.gguf` filenames sorted by precision (`f16` -> `q8_0` -> `q4_k`).
pub fn list_available_haas_models(cfg: &SttConfig, runtime_dir: Option<&Path>) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for dir in collect_haas_search_dirs(cfg, runtime_dir) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("haas") && lower.ends_with(".gguf") && seen.insert(lower) {
                found.push(p);
            }
        }
    }
    found.sort_by(|a, b| score_haas_model(b).cmp(&score_haas_model(a)));
    found
        .into_iter()
        .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(|s| s.to_string()))
        .collect()
}

/// Discovers the requested (or highest-precision available) `haas-ja-v1.5-*.gguf` file.
pub fn discover_haas_model(cfg: &SttConfig, runtime_dir: Option<&Path>) -> Option<PathBuf> {
    let dirs = collect_haas_search_dirs(cfg, runtime_dir);
    let requested = cfg.model_file.trim();
    if !requested.is_empty() && requested.to_ascii_lowercase().contains("haas") {
        for dir in &dirs {
            let candidate = dir.join(requested);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for name in list_available_haas_models(cfg, runtime_dir) {
        for dir in &dirs {
            let candidate = dir.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Sanitizes a single vocabulary term for `haas-gguf --word` (`>= 2` chars, strip delimiter chars).
pub fn word_arg(word: &str) -> Option<String> {
    let cleaned: String = word
        .chars()
        .filter(|c| !matches!(c, '=' | '＝' | ',' | '、' | '，'))
        .collect::<String>()
        .trim()
        .to_string();
    (cleaned.chars().count() >= 2).then_some(cleaned)
}

fn parse_hint_words(hints: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in hints.split([',', '、', '，', '\n', '\r', ';']) {
        if let Some(w) = word_arg(raw) {
            if seen.insert(w.clone()) {
                out.push(w);
                if out.len() >= MAX_HOTWORDS {
                    break;
                }
            }
        }
    }
    out
}

/// Builds official `haas-gguf.exe` CLI flags for resident `--live-stdin --method draft`.
pub fn build_args(model: &Path, mode: &str, words: &[String], threads: u32) -> Vec<String> {
    let mut args = vec![
        "-m".to_string(),
        model.display().to_string(),
        "-t".into(),
        threads.clamp(1, 16).to_string(),
        "--mode".into(),
        normalize_mode(mode).into(),
        "--live-stdin".into(),
        "--method".into(),
        "draft".into(),
        "--pause".into(),
        PAUSE_SECS.into(),
    ];
    let mut seen = HashSet::new();
    for w in words.iter().filter_map(|raw| word_arg(raw)) {
        if seen.insert(w.clone()) {
            args.push("--word".into());
            args.push(w);
        }
    }
    args
}

/// Encodes `[u32 sample_count_le][f32 pcm_le...]` with `0.5s` trailing silence to finalize one phrase.
pub fn frame_bytes(samples_16k: &[f32]) -> Vec<u8> {
    let pad = (16_000.0 * PAD_SECS) as usize;
    let total = samples_16k.len() + pad;
    let mut out = Vec::with_capacity(4 + total * 4);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    for &s in samples_16k {
        out.extend_from_slice(&s.clamp(-1.0, 1.0).to_le_bytes());
    }
    out.resize(4 + total * 4, 0u8);
    out
}

/// Extracts newly committed text from one `--live-stdin` output line (`committed\tdraft`).
pub fn new_committed(line: &str, committed_before: &str) -> (String, String) {
    let line = line.trim_end_matches(['\r', '\n']);
    let committed = line.split('\t').next().unwrap_or("").to_string();
    let added = committed
        .strip_prefix(committed_before)
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let common = committed
                .chars()
                .zip(committed_before.chars())
                .take_while(|(a, b)| a == b)
                .count();
            committed.chars().skip(common).collect()
        });
    (added.trim().to_string(), committed)
}

/// 出力行のうち、まだ確定していない文（`committed\tdraft` の後ろ側）。
fn draft_of(line: &str) -> String {
    line.trim_end_matches(['\r', '\n'])
        .split_once('\t')
        .map(|(_, d)| d.trim().to_string())
        .unwrap_or_default()
}

#[derive(Clone, PartialEq, Eq)]
struct SpawnOpts {
    exe: PathBuf,
    model: PathBuf,
    mode: String,
    words: Vec<String>,
    threads: u32,
}

struct ResidentProcess {
    child: Child,
    stdin: ChildStdin,
    line_rx: mpsc::Receiver<Result<String, String>>,
    committed: String,
    opts: SpawnOpts,
}

impl ResidentProcess {
    fn spawn(opts: SpawnOpts) -> Result<Self, String> {
        let mut cmd = Command::new(&opts.exe);
        cmd.args(build_args(
            &opts.model,
            &opts.mode,
            &opts.words,
            opts.threads,
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("haas-gguf 起動失敗 ({}): {}", opts.exe.display(), e))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "haas-gguf の標準入力を開けませんでした".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "haas-gguf の標準出力を開けませんでした".to_string())?;

        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Err("haas-gguf プロセスが終了しました".into()));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("haas-gguf 出力読込エラー: {}", e)));
                        break;
                    }
                }
            }
        });

        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(first)) if first.trim() == "READY" => {
                eprintln!("[haas] 常駐開始: {}", opts.model.display());
                Ok(Self {
                    child,
                    stdin,
                    line_rx: rx,
                    committed: String::new(),
                    opts,
                })
            }
            Ok(Ok(other)) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(format!(
                    "haas-gguf 初期化応答が不正です: {}",
                    other.trim()
                ))
            }
            Ok(Err(e)) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(format!("haas-gguf 初期化に失敗しました: {}", e))
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err("haas-gguf の準備が 60 秒以内に完了しませんでした".into())
            }
        }
    }

    /// 1 発話を送って、確定した文を受け取る。
    ///
    /// 確定しないまま残った文（下書き）があると、次の発話の頭にくっついて出てしまう。
    /// 残っているあいだは無音を足して、この発話のうちに確定させる。
    /// 戻り値の bool が true なら、それでも残ったので常駐プロセスを作り直す必要がある。
    fn send_one(&mut self, samples_16k: &[f32]) -> Result<(String, bool), String> {
        let (mut text, mut draft) = self.exchange(samples_16k)?;
        for _ in 0..FLUSH_TRIES {
            if draft.is_empty() {
                return Ok((text, false));
            }
            let (more, rest) = self.exchange(&[0.0; FLUSH_SAMPLES])?;
            text.push_str(&more);
            draft = rest;
        }
        let stuck = !draft.is_empty();
        text.push_str(&draft);
        Ok((text, stuck))
    }

    /// 音声を送り、（新しく確定した文, まだ確定していない文）を受け取る。
    fn exchange(&mut self, samples_16k: &[f32]) -> Result<(String, String), String> {
        let bytes = frame_bytes(samples_16k);
        self.stdin
            .write_all(&bytes)
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("haas-gguf 送信エラー: {}", e))?;
        let line = self
            .line_rx
            .recv_timeout(READ_TIMEOUT)
            .map_err(|_| {
                format!(
                    "haas-gguf の応答が {} 秒以内に返りませんでした",
                    READ_TIMEOUT.as_secs()
                )
            })??;
        let (added, committed) = new_committed(&line, &self.committed);
        self.committed = committed;
        Ok((added, draft_of(&line)))
    }
}

impl Drop for ResidentProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Resident `SttEngine` backed by `haas-gguf.exe` (`Haas-ja-v1.5`).
pub struct HaasResidentEngine {
    label: String,
    device: String,
    exe: PathBuf,
    model: PathBuf,
    mode: &'static str,
    threads: u32,
    words: Arc<Mutex<Vec<String>>>,
    proc: Arc<Mutex<Option<ResidentProcess>>>,
}

impl HaasResidentEngine {
    /// Discovers `haas-gguf[-avx2].exe` and a Haas GGUF model, then warms the resident process.
    pub fn discover(cfg: &SttConfig, runtime_dir: Option<&Path>) -> Result<Self, String> {
        let exe = discover_haas_exe(cfg, runtime_dir).ok_or_else(|| {
            format!(
                "Haas-ja-v1.5 ランタイム (haas-gguf.exe) が見つかりません（配置先: {}）",
                haas_shared_dir().display()
            )
        })?;
        let model = discover_haas_model(cfg, runtime_dir).ok_or_else(|| {
            format!(
                "Haas-ja-v1.5 モデル (haas-ja-v1.5-*.gguf) が見つかりません（配置先: {}）",
                haas_shared_dir().display()
            )
        })?;
        let threads = if cfg.threads == 0 {
            std::thread::available_parallelism()
                .map(|n| (n.get() as u32 / 2).clamp(4, 8))
                .unwrap_or(6)
        } else {
            cfg.threads.clamp(1, 16)
        };
        let mode = normalize_mode(&cfg.haas_mode);
        let fname = model
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("haas-ja-v1.5.gguf")
            .to_ascii_lowercase();
        let tag = if fname.contains("f16") {
            "F16"
        } else if fname.contains("q8") {
            "Q8_0"
        } else if fname.contains("q4") {
            "Q4_K"
        } else {
            "GGUF"
        };
        let simd = if exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .contains("avx2")
        {
            "AVX2"
        } else {
            "CPU"
        };

        let opts = SpawnOpts {
            exe: exe.clone(),
            model: model.clone(),
            mode: mode.to_string(),
            words: Vec::new(),
            threads,
        };
        // Pre-warm at load time so first utterance has zero startup wait.
        let initial_proc = ResidentProcess::spawn(opts)?;

        Ok(Self {
            label: format!("Haas-ja-v1.5 ({tag})"),
            device: format!("CPU {simd} ({threads}T / ggml)"),
            exe,
            model,
            mode,
            threads,
            words: Arc::new(Mutex::new(Vec::new())),
            proc: Arc::new(Mutex::new(Some(initial_proc))),
        })
    }

    fn current_opts(&self) -> SpawnOpts {
        let words = self.words.lock().map(|g| g.clone()).unwrap_or_default();
        SpawnOpts {
            exe: self.exe.clone(),
            model: self.model.clone(),
            mode: self.mode.to_string(),
            words,
            threads: self.threads,
        }
    }
}

impl Drop for HaasResidentEngine {
    fn drop(&mut self) {
        if let Ok(mut g) = self.proc.lock() {
            *g = None;
        }
    }
}

impl SttEngine for HaasResidentEngine {
    fn id(&self) -> &'static str {
        "haas-gguf"
    }

    fn name(&self) -> String {
        self.label.clone()
    }

    fn device_name(&self) -> String {
        self.device.clone()
    }

    fn is_ready(&self) -> bool {
        true
    }

    fn set_prompt_hints(&self, hints: &str) {
        let parsed = parse_hint_words(hints);
        match self.words.lock() {
            Ok(mut g) if *g != parsed => *g = parsed,
            _ => return,
        }
        // 語は起動時の引数でしか渡せない。発話を待たせないように新しいプロセスを裏で用意し、
        // 準備ができてから入れ替える（それまでは今のプロセスで認識を続ける）。
        let wanted = self.current_opts();
        let (words, proc) = (Arc::clone(&self.words), Arc::clone(&self.proc));
        thread::spawn(move || match ResidentProcess::spawn(wanted) {
            Ok(fresh) => {
                let Ok(mut slot) = proc.lock() else { return };
                // 用意しているあいだに語がまた変わっていたら、あとから来たほうに任せる
                if words.lock().is_ok_and(|w| *w == fresh.opts.words) {
                    *slot = Some(fresh);
                }
            }
            Err(e) => eprintln!("[haas] 語のヒントを反映できませんでした: {e}"),
        });
    }

    fn transcribe(&self, samples_16k: &[f32]) -> Result<String, String> {
        if samples_16k.len() < 1600 {
            return Ok(String::new());
        }
        let mut guard = self
            .proc
            .lock()
            .map_err(|_| "Haas エンジンロック取得に失敗しました".to_string())?;
        if guard.is_none() {
            *guard = Some(ResidentProcess::spawn(self.current_opts())?);
        }
        let mut text = String::new();
        for chunk in samples_16k.chunks(16_000 * MAX_FRAME_SECS) {
            if guard.is_none() {
                *guard = Some(ResidentProcess::spawn(self.current_opts())?);
            }
            let res = {
                let proc_ref = guard
                    .as_mut()
                    .ok_or_else(|| "Haas 常駐プロセスが未準備です".to_string())?;
                proc_ref.send_one(chunk)
            };
            match res {
                Ok((part, stuck)) => {
                    text.push_str(&part);
                    if stuck {
                        // Drop stuck resident process immediately before the next 55s chunk.
                        *guard = None;
                    }
                }
                Err(e) => {
                    *guard = None;
                    return Err(e);
                }
            }
        }
        Ok(text)
    }

    fn transcribe_with_context(
        &self,
        samples_16k: &[f32],
        _ctx: &TranscribeContext,
    ) -> Result<String, String> {
        // ctx のヒントは直前の会話の語を含み発話ごとに変わる。反映には作り直しが要るので使わず、
        // `set_prompt_hints` で渡された語（辞書・コマンド・宛先）だけを使う。
        self.transcribe(samples_16k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_official_live_stdin_args() {
        let args = build_args(
            Path::new(r"C:\models\haas-ja-v1.5-q4_k.gguf"),
            "intended",
            &[
                "ハドソン".into(),
                "キリコ".into(),
                "ハドソン".into(),
                "A".into(),
                "X=Y".into(),
            ],
            8,
        );
        assert_eq!(
            &args[..11],
            &[
                "-m",
                r"C:\models\haas-ja-v1.5-q4_k.gguf",
                "-t",
                "8",
                "--mode",
                "intended",
                "--live-stdin",
                "--method",
                "draft",
                "--pause",
                "0.25"
            ]
        );
        assert_eq!(args.iter().filter(|a| *a == "--word").count(), 3);
        assert!(args.contains(&"XY".to_string()));

        let v = build_args(Path::new("m.gguf"), "VERBATIM", &[], 99);
        assert!(v.windows(2).any(|w| w == ["--mode", "verbatim"]));
        assert!(v.windows(2).any(|w| w == ["-t", "16"]));
    }

    #[test]
    fn extracts_delta_from_live_stdin_lines() {
        let (a, c1) = new_committed("こんにちは。\t\n", "");
        assert_eq!(a, "こんにちは。");
        let (b, c2) = new_committed(&format!("{c1}今日は晴れです。\t"), &c1);
        assert_eq!(b, "今日は晴れです。");
        let (d, _) = new_committed(&format!("{c2}\t下書き"), &c2);
        assert_eq!(d, "");
        let (e, _) = new_committed("あいうえお", "あいか");
        assert_eq!(e, "うえお");
    }

    #[test]
    fn frames_pcm_with_half_second_pad_and_clamping() {
        let b = frame_bytes(&[0.5, -2.0]);
        let expected_samples = 2 + (16_000.0 * PAD_SECS) as usize;
        assert_eq!(
            u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize,
            expected_samples
        );
        assert_eq!(b.len(), 4 + expected_samples * 4);
        assert_eq!(f32::from_le_bytes(b[4..8].try_into().unwrap()), 0.5);
        assert_eq!(f32::from_le_bytes(b[8..12].try_into().unwrap()), -1.0);
        assert!(b[12..].iter().all(|&x| x == 0));
    }

    #[test]
    fn validates_sha_trust_list_and_manifest_file() {
        let entries = parse_sha_file(
            "\\3B22774646799113941954396a30ec032a8f2e5bb39d7237cfbdaf3d362ac357 *haas-gguf-avx2.exe\nbad line\n",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "haas-gguf-avx2.exe");
        assert!(binary_trusted(
            "haas-gguf.exe",
            TRUSTED_BINARIES[1].1,
            &[]
        ));
        assert!(!binary_trusted(
            "haas-gguf.exe",
            TRUSTED_BINARIES[0].1,
            &[]
        ));
        assert!(binary_trusted("haas-gguf-avx2.exe", TRUSTED_BINARIES[0].1, &entries));
    }

    #[test]
    #[ignore]
    fn live_haas_resident_transcribes_sample_wav() {
        let wav_path = Path::new("models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/test_wavs/ja.wav");
        let wav = fs::read(wav_path).expect("sample ja.wav");
        let samples: Vec<f32> = wav[44..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let cfg = SttConfig {
            engine: "haas-gguf".into(),
            ..Default::default()
        };
        let eng = HaasResidentEngine::discover(&cfg, None).expect("discover haas");
        let txt = eng.transcribe(&samples).expect("transcribe");
        assert!(!txt.trim().is_empty(), "expected Japanese transcript");
        eprintln!("[live haas] {} -> {}", eng.name(), txt);
    }
}
