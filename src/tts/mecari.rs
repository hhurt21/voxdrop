//! Mecari (google/mecari) reading + pitch-accent prediction, run as a standalone
//! WebAssembly module on the `wasmi` interpreter (pure Rust, no WebView2, no C).
//!
//! - The `.wasm` is built by `.github/workflows/build-mecari-wasm.yml` from
//!   `tools/mecari-wasm/` and the model is Google's `mecari_prons_pitch.bin`,
//!   both stored under `%LOCALAPPDATA%\SharedAIModels\mecari\`.
//! - [`MecariEngine`] loads lazily on the first request and drops the whole
//!   wasm `Store` (and its ~40 MiB linear memory) after `idle_unload` without use.
//!
//! This file depends only on `std` and `wasmi`, so it is also compiled by
//! `tools/mecari-wasm/bench` on Linux for the CI smoke test and timing.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wasmi::{
    Caller, Engine, Extern, Func, Instance, Linker, Memory, Module, Store, TypedFunc, Val,
};

pub const MECARI_DIR_NAME: &str = "mecari";
pub const MECARI_WASM_FILE: &str = "mecari_standalone.wasm";
pub const MECARI_MODEL_FILE: &str = "mecari_prons_pitch.bin";

/// `%LOCALAPPDATA%\SharedAIModels\mecari` (falls back to `$HOME/.local/share/SharedAIModels/mecari`
/// off Windows, which only the Linux bench uses).
pub fn default_mecari_dir() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(local).join("SharedAIModels").join(MECARI_DIR_NAME));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".local/share/SharedAIModels").join(MECARI_DIR_NAME))
}

/// Both files Mecari needs are in place.
pub fn is_installed(dir: &Path) -> bool {
    file_nonempty(&dir.join(MECARI_WASM_FILE)) && file_nonempty(&dir.join(MECARI_MODEL_FILE))
}

fn file_nonempty(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

/// One pronunciation part as returned by the wasm module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PronPart {
    /// `Some(true)` = an accent phrase starts here, `Some(false)` = continues,
    /// `None` = Mecari gave no accent label (silence, unknown, ...).
    pub phrase_start: Option<bool>,
    /// Down-pitch mora index inside this part (0 = no down step in this part).
    pub down: u8,
    /// Hiragana pronunciation (`prons` style: とーきょー), or a special pron
    /// (`∅`, `*`, `sil...`).
    pub pron: String,
    /// Surface text of the token (only on the token's first part).
    pub surface: String,
}

/// Parses the line format documented in `tools/mecari-wasm/mecari_c_api.cc`.
pub fn parse_prediction(raw: &str) -> Result<Vec<PronPart>, String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let mut cols = line.splitn(3, '\t');
        let label = cols.next().unwrap_or("");
        let pron = cols.next().ok_or_else(|| format!("Mecari 出力の形式が不正です: {line}"))?;
        let surface = cols.next().unwrap_or("");
        let mut chars = label.chars();
        let phrase_start = match chars.next() {
            Some('^') => Some(true),
            Some('>') => Some(false),
            Some('-') => None,
            _ => return Err(format!("Mecari 出力の形式が不正です: {line}")),
        };
        let down: u8 = chars
            .as_str()
            .parse()
            .map_err(|_| format!("Mecari 出力の形式が不正です: {line}"))?;
        out.push(PronPart {
            phrase_start,
            down,
            pron: pron.to_string(),
            surface: surface.to_string(),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// wasm host
// ---------------------------------------------------------------------------

/// Error codes of `mecari_predict` (see the C wrapper).
const E_CODE_FLOOR: i32 = -1_000_000_000;
/// Longest text handed to Mecari in one call (characters). DM text is already
/// capped by `max_chars`; this only guards the wasm heap.
const MAX_INPUT_CHARS: usize = 2000;

#[derive(Default)]
struct HostState {
    /// Last stderr line the module wrote (abseil/ICU diagnostics), for error messages.
    stderr_tail: Vec<u8>,
}

/// A live wasm instance with the model loaded (`mecari_init` succeeded).
pub struct LoadedMecari {
    store: Store<HostState>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    free: TypedFunc<(i32, i32), ()>,
    predict: TypedFunc<(i32, i32, i32, i32), i32>,
    last_error: Option<TypedFunc<(i32, i32), i32>>,
}

impl LoadedMecari {
    /// Instantiates the wasm module and hands it the uncompressed model.
    pub fn load(wasm: &[u8], model: &[u8]) -> Result<Self, String> {
        let engine = Engine::default();
        let module = Module::new(&engine, wasm)
            .map_err(|e| format!("Mecari Wasm の読み込みに失敗しました: {e}"))?;
        let mut store = Store::new(&engine, HostState::default());
        let mut linker = Linker::<HostState>::new(&engine);
        define_wasi(&mut linker)?;
        define_missing_import_stubs(&mut linker, &mut store, &module)?;
        let instance: Instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("Mecari Wasm の初期化に失敗しました: {e}"))?;

        // Emscripten reactor: run static constructors once.
        if let Ok(init) = instance.get_typed_func::<(), ()>(&store, "_initialize") {
            init.call(&mut store, ())
                .map_err(|e| format!("Mecari Wasm の _initialize に失敗しました: {e}"))?;
        }

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("Mecari Wasm に memory がありません")?;
        let get = |name: &str| format!("Mecari Wasm に {name} がありません");
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "mecari_alloc")
            .map_err(|_| get("mecari_alloc"))?;
        let free = instance
            .get_typed_func::<(i32, i32), ()>(&store, "mecari_free")
            .map_err(|_| get("mecari_free"))?;
        let init = instance
            .get_typed_func::<(i32, i32), i32>(&store, "mecari_init")
            .map_err(|_| get("mecari_init"))?;
        let predict = instance
            .get_typed_func::<(i32, i32, i32, i32), i32>(&store, "mecari_predict")
            .map_err(|_| get("mecari_predict"))?;
        let last_error = instance
            .get_typed_func::<(i32, i32), i32>(&store, "mecari_last_error")
            .ok();

        let mut me = Self {
            store,
            memory,
            alloc,
            free,
            predict,
            last_error,
        };

        let len = i32::try_from(model.len()).map_err(|_| "Mecari モデルが大きすぎます")?;
        let ptr = me.alloc_bytes(model)?;
        let rc = init
            .call(&mut me.store, (ptr, len))
            .map_err(|e| format!("mecari_init が異常終了しました: {e}"))?;
        // mecari_init owns the buffer from here on, even on failure.
        if rc != 0 {
            return Err(format!("mecari_init が失敗しました ({rc}): {}", me.error_text()));
        }
        Ok(me)
    }

    /// Raw line output of `mecari_predict`.
    pub fn predict_raw(&mut self, text: &str) -> Result<String, String> {
        let text: String = text.chars().take(MAX_INPUT_CHARS).collect();
        if text.trim().is_empty() {
            return Ok(String::new());
        }
        let text_len = text.len() as i32;
        let text_ptr = self.alloc_bytes(text.as_bytes())?;
        let mut cap = (text.len() * 24).max(4096) as i32;
        let result = (|| {
            loop {
                let out_ptr = self.call_alloc(cap)?;
                let rc = self
                    .predict
                    .call(&mut self.store, (text_ptr, text_len, out_ptr, cap))
                    .map_err(|e| format!("mecari_predict が異常終了しました: {e}"));
                let rc = match rc {
                    Ok(rc) => rc,
                    Err(e) => {
                        let _ = self.free.call(&mut self.store, (out_ptr, cap));
                        return Err(e);
                    }
                };
                if rc >= 0 {
                    let mut buf = vec![0u8; rc as usize];
                    let read = self.memory.read(&self.store, out_ptr as usize, &mut buf);
                    let _ = self.free.call(&mut self.store, (out_ptr, cap));
                    read.map_err(|e| format!("Mecari 出力の読み出しに失敗しました: {e}"))?;
                    return String::from_utf8(buf)
                        .map_err(|_| "Mecari 出力が UTF-8 ではありません".to_string());
                }
                let _ = self.free.call(&mut self.store, (out_ptr, cap));
                if rc > E_CODE_FLOOR && -rc > cap {
                    cap = -rc;
                    continue;
                }
                return Err(format!("Mecari 推論に失敗しました: {}", self.error_text()));
            }
        })();
        let _ = self.free.call(&mut self.store, (text_ptr, text_len));
        result
    }

    /// Parsed prediction.
    pub fn predict(&mut self, text: &str) -> Result<Vec<PronPart>, String> {
        parse_prediction(&self.predict_raw(text)?)
    }

    /// Current wasm linear memory size in bytes.
    pub fn memory_bytes(&self) -> usize {
        self.memory.data_size(&self.store)
    }

    fn call_alloc(&mut self, len: i32) -> Result<i32, String> {
        let ptr = self
            .alloc
            .call(&mut self.store, len)
            .map_err(|e| format!("mecari_alloc が異常終了しました: {e}"))?;
        if ptr == 0 {
            return Err("Mecari Wasm のメモリ確保に失敗しました".into());
        }
        Ok(ptr)
    }

    fn alloc_bytes(&mut self, bytes: &[u8]) -> Result<i32, String> {
        let len = i32::try_from(bytes.len()).map_err(|_| "データが大きすぎます")?;
        let ptr = self.call_alloc(len)?;
        self.memory
            .write(&mut self.store, ptr as usize, bytes)
            .map_err(|e| format!("Mecari Wasm への書き込みに失敗しました: {e}"))?;
        Ok(ptr)
    }

    fn error_text(&mut self) -> String {
        let mut msg = String::new();
        if let Some(f) = self.last_error.clone() {
            if let Ok(ptr) = self.call_alloc(1024) {
                if let Ok(n) = f.call(&mut self.store, (ptr, 1024)) {
                    let mut buf = vec![0u8; n.clamp(0, 1024) as usize];
                    if self.memory.read(&self.store, ptr as usize, &mut buf).is_ok() {
                        msg = String::from_utf8_lossy(&buf).into_owned();
                    }
                }
                let _ = self.free.call(&mut self.store, (ptr, 1024));
            }
        }
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&self.store.data().stderr_tail)
                .trim()
                .to_string();
        }
        if msg.is_empty() {
            "詳細不明".into()
        } else {
            msg
        }
    }
}

// --- minimal WASI preview1 (no files, no env, no args) ---------------------

const WASI: &str = "wasi_snapshot_preview1";
const ERRNO_SUCCESS: i32 = 0;
const ERRNO_BADF: i32 = 8;
const ERRNO_INVAL: i32 = 28;
const ERRNO_NOSYS: i32 = 52;

fn mem_of(caller: &Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory").and_then(Extern::into_memory)
}

fn write_u32(caller: &mut Caller<'_, HostState>, ptr: i32, v: u32) -> bool {
    match mem_of(caller) {
        Some(m) => m.write(caller, ptr as usize, &v.to_le_bytes()).is_ok(),
        None => false,
    }
}

fn write_u64(caller: &mut Caller<'_, HostState>, ptr: i32, v: u64) -> bool {
    match mem_of(caller) {
        Some(m) => m.write(caller, ptr as usize, &v.to_le_bytes()).is_ok(),
        None => false,
    }
}

/// WASI functions `define_wasi` provides. `Linker::get` does not see host
/// functions added with `func_wrap`, so the stub pass checks this list instead.
const WASI_DEFINED: &[&str] = &[
    "fd_write",
    "proc_exit",
    "clock_time_get",
    "clock_res_get",
    "environ_sizes_get",
    "args_sizes_get",
    "environ_get",
    "args_get",
    "random_get",
    "sched_yield",
    "fd_close",
    "fd_fdstat_get",
    "fd_prestat_get",
    "fd_seek",
    "fd_read",
];

fn define_wasi(linker: &mut Linker<HostState>) -> Result<(), String> {
    let err = |e: wasmi::errors::LinkerError| format!("WASI の登録に失敗しました: {e}");

    // fd_write: stdout is dropped, stderr is kept (last 512 bytes) for error messages.
    linker
        .func_wrap(
            WASI,
            "fd_write",
            |mut caller: Caller<'_, HostState>, fd: i32, iovs: i32, iovs_len: i32, nwritten: i32| -> i32 {
                let Some(mem) = mem_of(&caller) else { return ERRNO_INVAL };
                let mut total: u32 = 0;
                let mut collected = Vec::new();
                for i in 0..iovs_len.max(0) {
                    let mut iov = [0u8; 8];
                    if mem.read(&caller, (iovs + i * 8) as usize, &mut iov).is_err() {
                        return ERRNO_INVAL;
                    }
                    let base = u32::from_le_bytes([iov[0], iov[1], iov[2], iov[3]]) as usize;
                    let len = u32::from_le_bytes([iov[4], iov[5], iov[6], iov[7]]) as usize;
                    if fd == 2 && len > 0 {
                        let mut chunk = vec![0u8; len.min(4096)];
                        if mem.read(&caller, base, &mut chunk).is_ok() {
                            collected.extend_from_slice(&chunk);
                        }
                    }
                    total = total.saturating_add(len as u32);
                }
                if !collected.is_empty() {
                    let tail = &mut caller.data_mut().stderr_tail;
                    tail.extend_from_slice(&collected);
                    if tail.len() > 512 {
                        let cut = tail.len() - 512;
                        tail.drain(..cut);
                    }
                }
                if write_u32(&mut caller, nwritten, total) {
                    ERRNO_SUCCESS
                } else {
                    ERRNO_INVAL
                }
            },
        )
        .map_err(err)?;

    linker
        .func_wrap(WASI, "proc_exit", |code: i32| -> Result<(), wasmi::Error> {
            Err(wasmi::Error::i32_exit(code))
        })
        .map_err(err)?;

    linker
        .func_wrap(
            WASI,
            "clock_time_get",
            |mut caller: Caller<'_, HostState>, clock_id: i32, _precision: i64, out: i32| -> i32 {
                let nanos = if clock_id == 0 {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0)
                } else {
                    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
                };
                if write_u64(&mut caller, out, nanos) {
                    ERRNO_SUCCESS
                } else {
                    ERRNO_INVAL
                }
            },
        )
        .map_err(err)?;

    linker
        .func_wrap(
            WASI,
            "clock_res_get",
            |mut caller: Caller<'_, HostState>, _id: i32, out: i32| -> i32 {
                if write_u64(&mut caller, out, 1_000) {
                    ERRNO_SUCCESS
                } else {
                    ERRNO_INVAL
                }
            },
        )
        .map_err(err)?;

    // No environment variables / arguments.
    for name in ["environ_sizes_get", "args_sizes_get"] {
        linker
            .func_wrap(WASI, name, |mut caller: Caller<'_, HostState>, count: i32, size: i32| -> i32 {
                if write_u32(&mut caller, count, 0) && write_u32(&mut caller, size, 0) {
                    ERRNO_SUCCESS
                } else {
                    ERRNO_INVAL
                }
            })
            .map_err(err)?;
    }
    for name in ["environ_get", "args_get"] {
        linker
            .func_wrap(WASI, name, |_a: i32, _b: i32| -> i32 { ERRNO_SUCCESS })
            .map_err(err)?;
    }

    // Deterministic, non-cryptographic fill (only used for hash seeds).
    linker
        .func_wrap(
            WASI,
            "random_get",
            |mut caller: Caller<'_, HostState>, buf: i32, len: i32| -> i32 {
                let Some(mem) = mem_of(&caller) else { return ERRNO_INVAL };
                let mut x: u64 = 0x9E37_79B9_7F4A_7C15
                    ^ std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                let mut bytes = vec![0u8; len.max(0) as usize];
                for b in bytes.iter_mut() {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    *b = x as u8;
                }
                if mem.write(&mut caller, buf as usize, &bytes).is_ok() {
                    ERRNO_SUCCESS
                } else {
                    ERRNO_INVAL
                }
            },
        )
        .map_err(err)?;

    linker
        .func_wrap(WASI, "sched_yield", || -> i32 { ERRNO_SUCCESS })
        .map_err(err)?;
    linker
        .func_wrap(WASI, "fd_close", |_fd: i32| -> i32 { ERRNO_BADF })
        .map_err(err)?;
    linker
        .func_wrap(WASI, "fd_fdstat_get", |_fd: i32, _out: i32| -> i32 { ERRNO_BADF })
        .map_err(err)?;
    linker
        .func_wrap(WASI, "fd_prestat_get", |_fd: i32, _out: i32| -> i32 { ERRNO_BADF })
        .map_err(err)?;
    linker
        .func_wrap(WASI, "fd_seek", |_fd: i32, _off: i64, _wh: i32, _out: i32| -> i32 {
            ERRNO_BADF
        })
        .map_err(err)?;
    linker
        .func_wrap(WASI, "fd_read", |_fd: i32, _iovs: i32, _n: i32, _out: i32| -> i32 {
            ERRNO_BADF
        })
        .map_err(err)?;
    Ok(())
}

/// Any other function import (a WASI call we did not expect) returns `ENOSYS`
/// instead of making instantiation fail; non-function imports are an error.
fn define_missing_import_stubs(
    linker: &mut Linker<HostState>,
    store: &mut Store<HostState>,
    module: &Module,
) -> Result<(), String> {
    for import in module.imports() {
        if import.module() == WASI && WASI_DEFINED.contains(&import.name()) {
            continue;
        }
        let Some(ty) = import.ty().func().cloned() else {
            return Err(format!(
                "Mecari Wasm が未対応のインポートを要求しています: {}.{}",
                import.module(),
                import.name()
            ));
        };
        // Emscripten tells the embedder about memory.grow; nothing to do on our side.
        if import.module() == "env" && import.name() == "emscripten_notify_memory_growth" {
            let func = Func::new(&mut *store, ty, |_caller, _params, _results| Ok(()));
            linker
                .define(import.module(), import.name(), func)
                .map_err(|e| format!("スタブの登録に失敗しました: {e}"))?;
            continue;
        }
        if import.module() != WASI {
            return Err(format!(
                "Mecari Wasm が JS 側の関数を要求しています: {}.{}",
                import.module(),
                import.name()
            ));
        }
        let func = Func::new(&mut *store, ty, |_caller, _params, results| {
            for r in results.iter_mut() {
                *r = Val::I32(ERRNO_NOSYS);
            }
            Ok(())
        });
        linker
            .define(import.module(), import.name(), func)
            .map_err(|e| format!("スタブの登録に失敗しました: {e}"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lazy-loading holder with idle unload
// ---------------------------------------------------------------------------

/// Owns at most one [`LoadedMecari`]. Not thread-safe by itself; keep it on the
/// TTS worker thread (or behind a `Mutex`).
pub struct MecariEngine {
    dir: PathBuf,
    loaded: Option<LoadedMecari>,
    last_used: Instant,
    /// After a load failure, do not retry on every message.
    load_failed_at: Option<Instant>,
}

const LOAD_RETRY_AFTER: Duration = Duration::from_secs(60);

impl MecariEngine {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            loaded: None,
            last_used: Instant::now(),
            load_failed_at: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.is_some()
    }

    pub fn is_installed(&self) -> bool {
        is_installed(&self.dir)
    }

    /// Bytes held by the wasm instance (0 when unloaded).
    pub fn memory_bytes(&self) -> usize {
        self.loaded.as_ref().map(|l| l.memory_bytes()).unwrap_or(0)
    }

    fn ensure_loaded(&mut self) -> Result<&mut LoadedMecari, String> {
        if self.loaded.is_none() {
            if let Some(t) = self.load_failed_at {
                if t.elapsed() < LOAD_RETRY_AFTER {
                    return Err("Mecari の読み込みに失敗したため、しばらく使いません".into());
                }
            }
            let wasm = std::fs::read(self.dir.join(MECARI_WASM_FILE))
                .map_err(|e| format!("{MECARI_WASM_FILE} を読めません: {e}"))?;
            let model = std::fs::read(self.dir.join(MECARI_MODEL_FILE))
                .map_err(|e| format!("{MECARI_MODEL_FILE} を読めません: {e}"))?;
            match LoadedMecari::load(&wasm, &model) {
                Ok(l) => {
                    self.loaded = Some(l);
                    self.load_failed_at = None;
                }
                Err(e) => {
                    self.load_failed_at = Some(Instant::now());
                    return Err(e);
                }
            }
        }
        Ok(self.loaded.as_mut().expect("loaded above"))
    }

    /// Predicts readings/accents; loads the module on first use.
    pub fn predict(&mut self, text: &str) -> Result<Vec<PronPart>, String> {
        self.last_used = Instant::now();
        let res = self.ensure_loaded()?.predict(text);
        if res.is_err() {
            // A trap can leave the instance in a bad state; start fresh next time.
            self.loaded = None;
        }
        self.last_used = Instant::now();
        res
    }

    /// Predicts and converts to VOICEVOX AquesTalk-style kana.
    pub fn predict_aquestalk(&mut self, text: &str) -> Result<String, String> {
        let parts = self.predict(text)?;
        crate::tts::aquestalk::to_aquestalk(&parts)
    }

    /// Drops the instance if it has not been used for `idle`. Returns `true` if it unloaded.
    pub fn unload_if_idle(&mut self, idle: Duration) -> bool {
        if self.loaded.is_some() && self.last_used.elapsed() >= idle {
            self.loaded = None;
            return true;
        }
        false
    }

    /// Drops the instance and forgets an earlier load failure (e.g. after reinstalling).
    pub fn unload(&mut self) {
        self.loaded = None;
        self.load_failed_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasi_defined_list_matches_define_wasi() {
        let src = include_str!("mecari.rs");
        let body = &src[src.find("fn define_wasi(").unwrap()..src.find("fn define_missing_import_stubs(").unwrap()];
        for name in WASI_DEFINED {
            assert!(body.contains(&format!("\"{name}\"")), "{name} not defined in define_wasi");
        }
    }

    #[test]
    fn parses_prediction_lines() {
        let raw = "^1\tとー\t東京\n>0\tきょー\t\n>0\tに\tに\n-0\tsil\t。\n";
        let parts = parse_prediction(raw).unwrap();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].phrase_start, Some(true));
        assert_eq!(parts[0].down, 1);
        assert_eq!(parts[0].pron, "とー");
        assert_eq!(parts[0].surface, "東京");
        assert_eq!(parts[1].surface, "");
        assert_eq!(parts[3].phrase_start, None);
        assert!(parse_prediction("x\tあ\t").is_err());
        assert!(parse_prediction("^x\tあ\t").is_err());
        assert_eq!(parse_prediction("").unwrap(), vec![]);
    }
}
