use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const BUNDLE_MAGIC: &[u8; 16] = b"VOXDROP_BNDL_V01";
const FOOTER_SIZE: u64 = 24; // [payload_len: u64 LE][magic: 16 bytes]

/// Returns the local runtime cache directory (`%LOCALAPPDATA%\VoxDrop\runtime\v7`).
pub fn runtime_cache_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("VoxDrop")
                .join("runtime")
                .join("v7");
        }
    }
    std::env::temp_dir().join("VoxDrop").join("runtime").join("v7")
}

/// ほかのアプリ（SERAPHIM PULSE）と共有する whisper.cpp の部品のフォルダ（版ごとに分ける）
pub fn shared_whisper_bin_dir() -> PathBuf {
    crate::stt::local::shared_models_dir().join("whisper").join("bin-v1.8.5-vulkan")
}

const WHISPER_DLLS: &[&str] = &["whisper.dll", "ggml-whisper.dll", "ggml-base-whisper.dll", "ggml-cpu-whisper.dll", "ggml-vulkan-whisper.dll"];
/// whisper.dll が要る VC++ の部品（sherpa-onnx も使うので runtime\v7\bin にも残し、共有の置き場にはハードリンクで置く）
const VC_DLLS: &[&str] = &["msvcp140.dll", "msvcp140_1.dll", "vcomp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

/// 同梱のファイルのうち、共有の置き場（%LOCALAPPDATA%\SharedAIModels）に1つだけ置くものの置き先。
/// whisper.cpp の部品・Whisper のモデル・Silero VAD。ほかは runtime\v7 に置く
pub fn shared_path_for(rel: &str, shared_root: &Path) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    if let Some(name) = rel.strip_prefix("bin/") {
        if WHISPER_DLLS.iter().any(|d| d.eq_ignore_ascii_case(name)) {
            return Some(shared_root.join("whisper").join("bin-v1.8.5-vulkan").join(name));
        }
    }
    if let Some(name) = rel.strip_prefix("models/") {
        if name.eq_ignore_ascii_case("silero_vad.onnx") {
            return Some(shared_root.join("vad").join(name));
        }
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("ggml-") && lower.ends_with(".bin") && !name.contains('/') {
            return Some(shared_root.join("whisper").join(name));
        }
    }
    None
}

fn is_safe_relative_bundle_path(rel_path: &str) -> bool {
    if rel_path.is_empty() || Path::new(rel_path).is_absolute() {
        return false;
    }
    let mut comps = Path::new(rel_path).components().peekable();
    if comps.peek().is_none() {
        return false;
    }
    comps.all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn dest_for(rel: &str, target_dir: &Path, shared_root: &Path) -> PathBuf {
    shared_path_for(rel, shared_root).unwrap_or_else(|| target_dir.join(rel))
}

/// 前の版で runtime\v7 に展開したものを共有の置き場へ移す（共有の置き場に同じ大きさのものがあれば、v7 の方を消す）。
/// whisper.dll の VC++ の部品は共有の置き場へハードリンクで置く（同じファイル）
fn move_shared_files(target_dir: &Path, listed: &[String], shared_root: &Path) {
    for rel in listed {
        let Some(shared) = shared_path_for(rel, shared_root) else { continue };
        let old = target_dir.join(rel);
        let Ok(old_meta) = fs::metadata(&old) else { continue };
        match fs::metadata(&shared) {
            Ok(m) if m.len() == old_meta.len() => {
                let _ = fs::remove_file(&old);
            }
            Ok(_) => {}
            Err(_) => {
                if let Some(p) = shared.parent() {
                    let _ = fs::create_dir_all(p);
                }
                if fs::rename(&old, &shared).is_err() {
                    // 別のドライブなどで移せないときは、v7 のまま使う（探す場所に v7 も残っている）
                }
            }
        }
    }
    let shared_bin = shared_root.join("whisper").join("bin-v1.8.5-vulkan");
    if shared_bin.join("whisper.dll").is_file() {
        for dll in VC_DLLS {
            let (from, to) = (target_dir.join("bin").join(dll), shared_bin.join(dll));
            if from.is_file() && !to.is_file() && fs::hard_link(&from, &to).is_err() {
                let _ = fs::copy(&from, &to);
            }
        }
    }
}

/// 前の置き場（%LOCALAPPDATA%\\VoxDrop\\models）のモデルを、共有の置き場へ自動で移す（起動のたびに。移すものが無ければ何もしない）。
/// gguf は llm\\、llama-server は llama-server\\b12811-vulkan\\、ほかは同じ名前で共有の置き場の1段目へ。
/// 共有の置き場に同じ名前があれば移さない（前の置き場のまま使える）。使用中で移せないもの（動いている llama-server）も次の起動で移す
pub fn migrate_user_models_to_shared() -> Vec<String> {
    migrate_models_dir(&crate::stt::local::user_models_dir(), &crate::stt::local::shared_models_dir())
}

pub fn shared_dest_for_user_model(name: &str, is_dir: bool, shared_root: &Path) -> PathBuf {
    let lower = name.to_ascii_lowercase();
    if is_dir && lower == "llama-server" {
        return shared_root.join("llama-server").join("b12811-vulkan");
    }
    if !is_dir && lower.ends_with(".gguf") {
        return shared_root.join("llm").join(name);
    }
    if !is_dir && lower.starts_with("ggml-") && lower.ends_with(".bin") {
        return shared_root.join("whisper").join(name);
    }
    if !is_dir && lower == "silero_vad.onnx" {
        return shared_root.join("vad").join(name);
    }
    shared_root.join(name)
}

fn migrate_models_dir(old_root: &Path, shared_root: &Path) -> Vec<String> {
    let mut moved = Vec::new();
    let Ok(rd) = fs::read_dir(old_root) else { return moved };
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        // 取っている途中のファイルは触らない
        if name.ends_with(".part") || name.ends_with(".tmp") || name.ends_with(".download") {
            continue;
        }
        let dest = shared_dest_for_user_model(&name, path.is_dir(), shared_root);
        if dest.exists() {
            continue;
        }
        if let Some(p) = dest.parent() {
            if fs::create_dir_all(p).is_err() {
                continue;
            }
        }
        if fs::rename(&path, &dest).is_ok() {
            moved.push(format!("{} → {}", path.display(), dest.display()));
        }
    }
    moved
}

/// Checks if the running `voxdrop.exe` carries an appended self-contained runtime bundle
/// (sherpa-onnx DLLs + SenseVoice model). If so, extracts it once into `%LOCALAPPDATA%\VoxDrop\runtime\v1`
/// and returns that directory so VoxDrop runs cleanly as a single standalone `.exe`.
pub fn ensure_embedded_runtime_extracted() -> Result<Option<PathBuf>, String> {
    for line in migrate_user_models_to_shared() {
        eprintln!("[models] 共有の置き場へ移しました: {line}");
    }
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("実行ファイルパスの取得に失敗しました: {}", e))?;
    extract_bundle_from_file(&exe_path, &runtime_cache_dir())
}

pub fn extract_bundle_from_file(exe_path: &Path, target_dir: &Path) -> Result<Option<PathBuf>, String> {
    let mut file = File::open(exe_path)
        .map_err(|e| format!("実行ファイルのオープンに失敗しました: {}", e))?;
    let file_len = file
        .metadata()
        .map_err(|e| e.to_string())?
        .len();
    if file_len < FOOTER_SIZE {
        return Ok(None);
    }

    file.seek(SeekFrom::End(-(FOOTER_SIZE as i64)))
        .map_err(|e| e.to_string())?;
    let mut footer = [0u8; 24];
    file.read_exact(&mut footer).map_err(|e| e.to_string())?;

    if &footer[8..24] != BUNDLE_MAGIC {
        return Ok(None);
    }

    let payload_len = u64::from_le_bytes(footer[0..8].try_into().unwrap());
    if payload_len == 0 || payload_len + FOOTER_SIZE > file_len {
        return Err("内蔵ランタイムバンドルのサイズが不正です".into());
    }

    let shared_root = crate::stt::local::shared_models_dir();
    let marker_path = target_dir.join(".bundle_ready");
    let expected_header = format!("v2:{}", payload_len);
    if let Ok(existing) = fs::read_to_string(&marker_path) {
        let mut lines = existing.lines();
        if lines.next().map(str::trim) == Some(expected_header.as_str()) {
            let listed: Vec<String> = lines.map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
            move_shared_files(target_dir, &listed, &shared_root);
            if !listed.is_empty() && listed.iter().all(|rel| dest_for(rel, target_dir, &shared_root).is_file()) {
                return Ok(Some(target_dir.to_path_buf()));
            }
        }
    }

    fs::create_dir_all(target_dir)
        .map_err(|e| format!("ランタイム展開先フォルダの作成に失敗しました: {}", e))?;

    let payload_start = file_len - FOOTER_SIZE - payload_len;
    file.seek(SeekFrom::Start(payload_start))
        .map_err(|e| e.to_string())?;

    let limited = file.take(payload_len);
    let mut decoder = GzDecoder::new(limited);

    let mut count_buf = [0u8; 4];
    decoder
        .read_exact(&mut count_buf)
        .map_err(|e| format!("内蔵ランタイムのヘッダ展開に失敗しました: {}", e))?;
    let file_count = u32::from_le_bytes(count_buf);
    let mut extracted_files: Vec<String> = Vec::with_capacity(file_count as usize);

    for _ in 0..file_count {
        let mut plen_buf = [0u8; 4];
        decoder
            .read_exact(&mut plen_buf)
            .map_err(|e| format!("バンドル内パスの読み込みに失敗: {}", e))?;
        let plen = u32::from_le_bytes(plen_buf) as usize;
        let mut path_bytes = vec![0u8; plen];
        decoder
            .read_exact(&mut path_bytes)
            .map_err(|e| format!("バンドル内パス文字列の読み込みに失敗: {}", e))?;
        let rel_path = String::from_utf8(path_bytes)
            .map_err(|_| "バンドル内のファイルパスがUTF-8ではありません".to_string())?;

        // Prevent path traversal (including Windows drive-relative prefixes like `C:foo.dll`)
        if !is_safe_relative_bundle_path(&rel_path) {
            return Err(format!("不正なバンドル内パス: {}", rel_path));
        }

        let mut dlen_buf = [0u8; 8];
        decoder
            .read_exact(&mut dlen_buf)
            .map_err(|e| format!("バンドル内サイズ読み込みに失敗: {}", e))?;
        let data_len = u64::from_le_bytes(dlen_buf);

        let dest = dest_for(&rel_path, target_dir, &shared_root);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // 共有の置き場に同じ大きさのものがもうあれば、書かずに読み飛ばす（ほかのアプリが使っていても壊さない）
        if shared_path_for(&rel_path, &shared_root).is_some() && fs::metadata(&dest).map(|m| m.len() == data_len).unwrap_or(false) {
            std::io::copy(&mut (&mut decoder).take(data_len), &mut std::io::sink())
                .map_err(|e| format!("展開データの読み飛ばしに失敗 ({}): {}", rel_path, e))?;
            extracted_files.push(rel_path);
            continue;
        }
        let mut out_file = File::create(&dest)
            .map_err(|e| format!("展開ファイルの作成に失敗 ({}): {}", dest.display(), e))?;

        let mut remaining = data_len;
        let mut buf = vec![0u8; 64 * 1024];
        while remaining > 0 {
            let chunk = remaining.min(buf.len() as u64) as usize;
            decoder
                .read_exact(&mut buf[..chunk])
                .map_err(|e| format!("展開データの読み込みに失敗 ({}): {}", rel_path, e))?;
            std::io::Write::write_all(&mut out_file, &buf[..chunk])
                .map_err(|e| format!("展開データの書き込みに失敗 ({}): {}", rel_path, e))?;
            remaining -= chunk as u64;
        }
        extracted_files.push(rel_path);
    }

    let mut manifest = expected_header;
    for rel in extracted_files {
        manifest.push('\n');
        manifest.push_str(&rel);
    }
    fs::write(&marker_path, manifest)
        .map_err(|e| format!("完了マーカーの書き込みに失敗: {}", e))?;
    let listed: Vec<String> = fs::read_to_string(&marker_path).unwrap_or_default().lines().skip(1).map(String::from).collect();
    move_shared_files(target_dir, &listed, &shared_root);

    Ok(Some(target_dir.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;

    #[test]
    fn shared_files_go_to_one_place_and_old_models_move_there() {
        let root = std::env::temp_dir().join(format!("voxdrop_shared_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let shared = root.join("SharedAIModels");
        assert_eq!(shared_path_for("bin/whisper.dll", &shared), Some(shared.join("whisper").join("bin-v1.8.5-vulkan").join("whisper.dll")));
        assert_eq!(shared_path_for("models/silero_vad.onnx", &shared), Some(shared.join("vad").join("silero_vad.onnx")));
        assert_eq!(shared_path_for("models/ggml-large-v3-turbo-q8_0.bin", &shared), Some(shared.join("whisper").join("ggml-large-v3-turbo-q8_0.bin")));
        assert_eq!(shared_path_for("bin/sherpa-onnx-c-api.dll", &shared), None, "sherpa は VoxDrop だけが使う");
        let old = root.join("models");
        fs::create_dir_all(old.join("llama-server")).unwrap();
        fs::write(old.join("llama-server").join("llama-server.exe"), b"x").unwrap();
        fs::write(old.join("Qwen3-1.7B-Q4_K_M.gguf"), b"q").unwrap();
        fs::write(old.join("half.gguf.part"), b"p").unwrap();
        fs::create_dir_all(shared.join("llm")).unwrap();
        fs::write(shared.join("llm").join("Qwen3-1.7B-Q4_K_M.gguf"), b"already").unwrap();
        let moved = migrate_models_dir(&old, &shared);
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert!(shared.join("llama-server").join("b12811-vulkan").join("llama-server.exe").is_file());
        assert_eq!(fs::read(shared.join("llm").join("Qwen3-1.7B-Q4_K_M.gguf")).unwrap(), b"already", "上書きしない");
        assert!(old.join("half.gguf.part").is_file(), "取っている途中は触らない");
        let _ = fs::remove_dir_all(&root);
    }
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn roundtrip_bundle_append_and_extract() {
        let dir = std::env::temp_dir().join(format!("voxdrop_bundle_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let fake_exe = dir.join("fake.exe");
        let extract_dir = dir.join("extracted");

        // Build compressed payload containing 2 test files
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&2u32.to_le_bytes()).unwrap();
        for (rel, data) in [
            ("bin/sherpa-onnx-c-api.dll", b"FAKE_DLL_BYTES".as_slice()),
            ("models/sense-voice/tokens.txt", b"0 <blk>\n".as_slice()),
        ] {
            gz.write_all(&(rel.len() as u32).to_le_bytes()).unwrap();
            gz.write_all(rel.as_bytes()).unwrap();
            gz.write_all(&(data.len() as u64).to_le_bytes()).unwrap();
            gz.write_all(data).unwrap();
        }
        let payload = gz.finish().unwrap();

        let mut exe_bytes = b"MZ_FAKE_PE_HEADER".to_vec();
        exe_bytes.extend_from_slice(&payload);
        exe_bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        exe_bytes.extend_from_slice(BUNDLE_MAGIC);
        fs::write(&fake_exe, exe_bytes).unwrap();

        let res = extract_bundle_from_file(&fake_exe, &extract_dir).unwrap();
        assert_eq!(res, Some(extract_dir.clone()));
        assert_eq!(
            fs::read(extract_dir.join("bin/sherpa-onnx-c-api.dll")).unwrap(),
            b"FAKE_DLL_BYTES"
        );
        assert_eq!(
            fs::read(extract_dir.join("models/sense-voice/tokens.txt")).unwrap(),
            b"0 <blk>\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_drive_relative_and_traversal_bundle_paths() {
        assert!(is_safe_relative_bundle_path("bin/whisper.dll"));
        assert!(!is_safe_relative_bundle_path(""));
        assert!(!is_safe_relative_bundle_path("../evil.dll"));
        assert!(!is_safe_relative_bundle_path("bin/../../evil.dll"));
        assert!(!is_safe_relative_bundle_path("C:evil.dll"));
        assert!(!is_safe_relative_bundle_path("C:\\evil.dll"));
        assert!(!is_safe_relative_bundle_path("/etc/passwd"));
    }
}
