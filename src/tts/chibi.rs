//! VOICEVOX が使えないときの予備の声（chibi-tts。Tsubu Browser の読み上げと同じもの）。
//!
//! 純 Rust で CPU だけで動き、別のソフトを起動しない。声のデータ約 10 MB は初めて必要になったときに
//! 一度だけ取得し、`%LOCALAPPDATA%\SharedAIModels\chibi` に置く。文章は外部へ送らない。
//! 使うたびに読み込んで、終わったらメモリから外す。

use crate::stt::catalog::ArchiveType;
use crate::stt::downloader::{download_spec_into, ModelDownloadSpec};
use std::path::{Path, PathBuf};
use tsubu_speech::{frontend, ModelBytes, Speaker};

struct DataFile {
    file: &'static str,
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
}

const VOICE: DataFile = DataFile {
    file: "chibi-tts-int4-f1d9706.gguf",
    url: "https://huggingface.co/simulacra-inc/chibi-tts/resolve/f1d97065f3bd87586e2af41aef24e9acc8569c95/chibi-runtime/chibi-tts-int4.gguf",
    sha256: "1679d028b8a70e3fe5838b1b96be94ec3f97dd375dfd7122b038b9cdd1004fe2",
    bytes: 3_100_096,
};
const READER: DataFile = DataFile {
    file: "chibi-yomi-int4-d76d99c.gguf",
    url: "https://huggingface.co/simulacra-inc/chibi-yomi/resolve/d76d99c3c193db5bdd3086cb1723e80fb70749fd/chibi-runtime/chibi-yomi-int4.gguf",
    sha256: "a3257c28c7c8666c9918bcd59e9865098d94382af58bb515198816bade85a873",
    bytes: 6_764_960,
};
const WORDS: DataFile = DataFile {
    file: "words-d76d99c.tsv",
    url: "https://huggingface.co/simulacra-inc/chibi-yomi/resolve/d76d99c3c193db5bdd3086cb1723e80fb70749fd/words.tsv",
    sha256: "81fe65501b38d1428b8b23b721163d4cd80a2add9789f30fa1b66f799c0e5c3e",
    bytes: 193_974,
};

pub fn default_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("SharedAIModels")
        .join("chibi")
}

fn has(dir: &Path, d: &DataFile) -> bool {
    std::fs::metadata(dir.join(d.file)).is_ok_and(|m| m.len() == d.bytes)
}

pub fn is_installed(dir: &Path) -> bool {
    [&VOICE, &READER, &WORDS].iter().all(|d| has(dir, d))
}

/// 足りないファイルだけ取得する（SHA-256 を確かめる）。終わるまで戻らない。
pub fn install(dir: &Path) -> Result<(), String> {
    for d in [&WORDS, &VOICE, &READER] {
        if has(dir, d) {
            continue;
        }
        let _ = std::fs::remove_file(dir.join(d.file));
        let spec = ModelDownloadSpec {
            id: "chibi-tts".into(),
            url: d.url.into(),
            mirror_urls: Vec::new(),
            filename: d.file.into(),
            is_tar_bz2: false,
            archive_type: ArchiveType::RawFile,
            expected_sha256: Some(d.sha256.into()),
            expected_size_bytes: Some(d.bytes),
            download_size_mb: 1 + (d.bytes >> 20) as u32,
            skip_sha256: false,
        };
        download_spec_into(&spec, dir, |_, _, _| {})
            .map_err(|e| format!("予備の声のデータを取得できません: {e}"))?;
    }
    Ok(())
}

/// 文章を WAV（16bit モノラル）にする。声の大きさと速さは VOICEVOX の設定に合わせる。
pub fn synthesize(dir: &Path, text: &str, speed: f32, volume: f32) -> Result<Vec<u8>, String> {
    let load = |d: &DataFile| {
        std::fs::read(dir.join(d.file)).map_err(|e| format!("予備の声のデータを開けません: {e}"))
    };
    let words = String::from_utf8(load(&WORDS)?).map_err(|e| e.to_string())?;
    let (voice, reader) = (ModelBytes::new(&load(&VOICE)?), ModelBytes::new(&load(&READER)?));
    let speaker = Speaker::new(&voice, &reader, &words)
        .map_err(|e| format!("予備の声のデータを使えません: {e}"))?;

    let mut pcm: Vec<u8> = Vec::new();
    for sentence in frontend::sentences(&frontend::finished(&nfkc(text))) {
        for u in speaker.utterances(&sentence) {
            // 読めない部分は飛ばして、残りを読む
            let Ok(audio) = speaker.speak(&u, 0, speed.clamp(0.5, 2.0)) else {
                continue;
            };
            pcm.extend(audio.iter().flat_map(|v| {
                ((v * volume.clamp(0.0, 2.0)).clamp(-1.0, 1.0) * 32767.0).round() as i16
            }
            .to_le_bytes()));
        }
    }
    if pcm.is_empty() {
        return Err("予備の声では読めない文章です".into());
    }
    Ok(wav(&pcm, speaker.sample_rate()))
}

fn wav(pcm: &[u8], rate: u32) -> Vec<u8> {
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend(b"RIFF");
    w.extend((36 + pcm.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(rate.to_le_bytes());
    w.extend((rate * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend((pcm.len() as u32).to_le_bytes());
    w.extend(pcm);
    w
}

/// 全角英数・半角カナなどを普通の形にそろえる（読みのモデルが NFKC で学習されているため）。
fn nfkc(text: &str) -> String {
    use windows::Win32::Globalization::{NormalizationKC, NormalizeString};
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return String::new();
    }
    let mut out = vec![0u16; wide.len() * 3 + 64];
    // SAFETY: どちらも長さつきのスライスで渡している
    let n = unsafe { NormalizeString(NormalizationKC, &wide, Some(&mut out)) };
    match usize::try_from(n) {
        Ok(n) if n > 0 => String::from_utf16_lossy(&out[..n]),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfkc_and_wav_header() {
        assert_eq!(nfkc("ＡＢＣ１２３ｶﾞ"), "ABC123ガ");
        let w = wav(&[0, 0, 1, 0], 24_000);
        assert_eq!(w.len(), 48);
        assert_eq!(&w[24..28], &24_000u32.to_le_bytes());
    }

    #[test]
    fn missing_data_is_an_error() {
        let dir = std::env::temp_dir().join("voxdrop_no_chibi_here");
        assert!(!is_installed(&dir));
        assert!(synthesize(&dir, "こんにちは", 1.0, 1.0).is_err());
    }

    /// 本物のデータを取得して合成する。`VOXDROP_CHIBI_OUT` に WAV を書く。
    #[test]
    #[ignore]
    fn live_chibi_install_and_speak() {
        let dir = default_dir();
        let t = std::time::Instant::now();
        install(&dir).unwrap();
        println!("install {:?}", t.elapsed());
        for (i, text) in ["リンパさんから。了解です", "テストさんから。明日の夜は9時からゲームをする予定なので、時間があれば一緒に遊びませんか？"].iter().enumerate() {
            let t = std::time::Instant::now();
            let w = synthesize(&dir, text, 1.0, 1.0).unwrap();
            println!("{:?} で {:.1} 秒の音声", t.elapsed(), (w.len() - 44) as f32 / 48_000.0);
            if let Ok(out) = std::env::var("VOXDROP_CHIBI_OUT") {
                std::fs::write(Path::new(&out).join(format!("chibi{i}.wav")), w).unwrap();
            }
        }
    }
}
