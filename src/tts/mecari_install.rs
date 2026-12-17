//! Downloads the two Mecari files into `%LOCALAPPDATA%\SharedAIModels\mecari\` (v1.10.0).
//!
//! These are kept out of `models_catalog.json` on purpose: older VoxDrop builds fetch that
//! file from `main`, and an entry with a new category or archive type would make their
//! whole online catalog fail to parse.

use crate::stt::catalog::ArchiveType;
use crate::stt::downloader::{compute_file_sha256, download_spec_into, ModelDownloadSpec};
use crate::tts::mecari::{MECARI_MODEL_FILE, MECARI_WASM_FILE};
use std::path::Path;

/// google/mecari release `models-20261212`, pitch-accent model.
const MODEL_URL: &str =
    "https://github.com/google/mecari/releases/download/models-20261212/mecari_prons_pitch.bin.xz";
const MODEL_XZ_SHA256: &str = "43c1a804539430e2551fcabe7b6f5ee8f5de0052d3d44602797afbee0a3f27f3";
const MODEL_XZ_BYTES: u64 = 25_876_900;
const MODEL_BIN_BYTES: u64 = 29_374_808;

/// Built by `.github/workflows/build-mecari-wasm.yml` and published on this repo's releases.
const WASM_URL: &str =
    "https://github.com/hhurt21/voxdrop/releases/download/mecari-wasm-v1/mecari_standalone.wasm";
/// SHA-256 of `mecari_standalone.wasm` in the `mecari-wasm-v1` release
/// (built from main 92efe1f, workflow run 49458405209). Size 3,542,276 bytes.
const WASM_SHA256: Option<&str> =
    Some("60831656cfb5b7015b87fc1bce77f618b80093c0c013b9139242e1602dd80330");

pub const MECARI_RUNTIME_ID: &str = "mecari-wasm-runtime";
pub const MECARI_MODEL_ID: &str = "mecari-prons-pitch";

fn model_spec() -> ModelDownloadSpec {
    ModelDownloadSpec {
        id: MECARI_MODEL_ID.into(),
        url: MODEL_URL.into(),
        mirror_urls: Vec::new(),
        filename: format!("{MECARI_MODEL_FILE}.xz"),
        is_tar_bz2: false,
        archive_type: ArchiveType::Xz,
        expected_sha256: Some(MODEL_XZ_SHA256.into()),
        expected_size_bytes: Some(MODEL_XZ_BYTES + MODEL_BIN_BYTES),
        download_size_mb: 25,
        skip_sha256: false,
    }
}

fn wasm_spec() -> ModelDownloadSpec {
    ModelDownloadSpec {
        id: MECARI_RUNTIME_ID.into(),
        url: WASM_URL.into(),
        mirror_urls: Vec::new(),
        filename: MECARI_WASM_FILE.into(),
        is_tar_bz2: false,
        archive_type: ArchiveType::RawFile,
        expected_sha256: WASM_SHA256.map(str::to_string),
        expected_size_bytes: None,
        download_size_mb: 8,
        skip_sha256: WASM_SHA256.is_none(),
    }
}

/// Downloads whatever is missing. `on_progress(id, percent, message)` matches the model
/// download progress used elsewhere in the app.
pub fn install_mecari<F>(dir: &Path, on_progress: F) -> Result<(), String>
where
    F: Fn(&str, u8, &str),
{
    let model_path = dir.join(MECARI_MODEL_FILE);
    let model_ok = std::fs::metadata(&model_path)
        .map(|m| m.len() == MODEL_BIN_BYTES)
        .unwrap_or(false);
    if !model_ok {
        download_spec_into(&model_spec(), dir, &on_progress)?;
        let len = std::fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);
        if len != MODEL_BIN_BYTES {
            let _ = std::fs::remove_file(&model_path);
            return Err(format!(
                "Mecari モデルの大きさが想定と違います ({} バイト)",
                len
            ));
        }
    }
    let wasm_path = dir.join(MECARI_WASM_FILE);
    let wasm_ok = if wasm_path.is_file() {
        match WASM_SHA256 {
            Some(expected) => compute_file_sha256(&wasm_path)
                .map(|actual| actual.eq_ignore_ascii_case(expected))
                .unwrap_or(false),
            None => std::fs::metadata(&wasm_path).map(|m| m.len() > 0).unwrap_or(false),
        }
    } else {
        false
    };
    if !wasm_ok {
        let _ = std::fs::remove_file(&wasm_path);
        download_spec_into(&wasm_spec(), dir, &on_progress)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_point_at_expected_files() {
        let m = model_spec();
        assert_eq!(m.archive_type, ArchiveType::Xz);
        assert_eq!(m.filename, "mecari_prons_pitch.bin.xz");
        assert_eq!(m.expected_sha256.as_deref().map(str::len), Some(64));
        assert!(m.url.starts_with("https://github.com/google/mecari/releases/download/"));
        let w = wasm_spec();
        assert_eq!(w.filename, "mecari_standalone.wasm");
        assert!(w.url.starts_with("https://github.com/hhurt21/voxdrop/releases/download/"));
    }
}
