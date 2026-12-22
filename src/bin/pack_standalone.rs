use flate2::write::GzEncoder;
use flate2::Compression;
use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;

const BUNDLE_MAGIC: &[u8; 16] = b"VOXDROP_BNDL_V01";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        eprintln!("Usage: pack_standalone <input_exe> <output_exe> <bin_dir> <model_dir>");
        std::process::exit(1);
    }

    let input_exe = PathBuf::from(&args[1]);
    let output_exe = PathBuf::from(&args[2]);
    let bin_dir = PathBuf::from(&args[3]);
    let model_dir = PathBuf::from(&args[4]);

    let mut files: Vec<(String, PathBuf)> = Vec::new();

    // 軽量版: モデルは同梱せず、アプリが初回起動時にダウンロードする（第4引数に "none"）
    let lite = args[4].eq_ignore_ascii_case("none");
    if lite {
        for dll in [
            "whisper.dll",
            "ggml-whisper.dll",
            "ggml-base-whisper.dll",
            "ggml-cpu-whisper.dll",
            "ggml-vulkan-whisper.dll",
        ] {
            let p = bin_dir.join(dll);
            if p.is_file() {
                files.push((format!("bin/{}", dll), p));
            } else {
                return Err(format!("Missing required Vulkan Whisper DLL: {}", p.display()).into());
            }
        }
        // 声の検出（Silero VAD）。アプリはファイルがあれば自動で使うので、設定は要らない
        for (rel, p) in [
            ("bin/onnxruntime.dll", bin_dir.join("onnxruntime.dll")),
            ("bin/onnxruntime_providers_shared.dll", bin_dir.join("onnxruntime_providers_shared.dll")),
            ("bin/sherpa-onnx-c-api.dll", bin_dir.join("sherpa-onnx-c-api.dll")),
            ("models/silero_vad.onnx", bin_dir.with_file_name("models").join("silero_vad.onnx")),
        ] {
            if !p.is_file() {
                return Err(format!("Missing required Silero VAD file: {}", p.display()).into());
            }
            files.push((rel.into(), p));
        }
    }

    // Mode A: Whisper.cpp Vulkan GPU + Kotoba-Whisper v2.0 GGML model (single .bin file!)
    if lite {
        // DLL は上で追加済み
    } else if model_dir.is_file() && model_dir.extension().and_then(|s| s.to_str()) == Some("bin") {
        for dll in [
            "whisper.dll",
            "ggml-whisper.dll",
            "ggml-base-whisper.dll",
            "ggml-cpu-whisper.dll",
            "ggml-vulkan-whisper.dll",
        ] {
            let p = bin_dir.join(dll);
            if p.is_file() {
                files.push((format!("bin/{}", dll), p));
            } else {
                return Err(format!("Missing required Vulkan Whisper DLL: {}", p.display()).into());
            }
        }
        let fname = model_dir.file_name().unwrap().to_string_lossy().into_owned();
        files.push((format!("models/{}", fname), model_dir.clone()));

        // Optionally bundle Silero VAD + sherpa-onnx C API DLLs so standalone EXE also gets Silero VAD!
        if let Some(model_parent) = model_dir.parent() {
            let silero = model_parent.join("silero_vad.onnx");
            if silero.is_file() {
                let mut has_vad_dlls = true;
                for vad_dll in [
                    "onnxruntime.dll",
                    "onnxruntime_providers_shared.dll",
                    "sherpa-onnx-c-api.dll",
                ] {
                    if !bin_dir.join(vad_dll).is_file() {
                        has_vad_dlls = false;
                        break;
                    }
                }
                if has_vad_dlls {
                    for vad_dll in [
                        "onnxruntime.dll",
                        "onnxruntime_providers_shared.dll",
                        "sherpa-onnx-c-api.dll",
                    ] {
                        files.push((format!("bin/{}", vad_dll), bin_dir.join(vad_dll)));
                    }
                    files.push(("models/silero_vad.onnx".into(), silero));
                }
            }
        }
    } else {
        for dll in [
            "onnxruntime.dll",
            "onnxruntime_providers_shared.dll",
            "sherpa-onnx-c-api.dll",
        ] {
            let p = bin_dir.join(dll);
            if p.is_file() {
                files.push((format!("bin/{}", dll), p));
            } else {
                return Err(format!("Missing required DLL: {}", p.display()).into());
            }
        }

        // Auto-detect Whisper Large-v3-Turbo, Moonshine, or SenseVoice model files
        let find_matching = |pred: fn(&str) -> bool| -> Option<PathBuf> {
            fs::read_dir(&model_dir)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|s| s.to_str())
                            .map(pred)
                            .unwrap_or(false)
                })
        };

        let w_enc = find_matching(|n| {
            let l = n.to_ascii_lowercase();
            l.contains("encoder") && l.ends_with(".int8.onnx")
        });
        let w_dec = find_matching(|n| {
            let l = n.to_ascii_lowercase();
            l.contains("decoder") && l.ends_with(".int8.onnx")
        });
        let w_tok = find_matching(|n| n.to_ascii_lowercase().ends_with("tokens.txt"));

        let ms_enc = model_dir.join("encoder_model.ort");
        let ms_dec = model_dir.join("decoder_model_merged.ort");
        let sv_model = model_dir.join("model.int8.onnx");
        let tokens = model_dir.join("tokens.txt");

        if let (Some(enc), Some(dec), Some(tok)) = (w_enc, w_dec, w_tok) {
            let enc_name = enc.file_name().unwrap().to_string_lossy().into_owned();
            let dec_name = dec.file_name().unwrap().to_string_lossy().into_owned();
            let tok_name = tok.file_name().unwrap().to_string_lossy().into_owned();
            files.push((format!("models/whisper-turbo/{}", enc_name), enc));
            files.push((format!("models/whisper-turbo/{}", dec_name), dec));
            files.push((format!("models/whisper-turbo/{}", tok_name), tok));
        } else if ms_enc.is_file() && ms_dec.is_file() && tokens.is_file() {
            files.push(("models/moonshine-ja/encoder_model.ort".into(), ms_enc));
            files.push(("models/moonshine-ja/decoder_model_merged.ort".into(), ms_dec));
            files.push(("models/moonshine-ja/tokens.txt".into(), tokens));
        } else if sv_model.is_file() && tokens.is_file() {
            files.push(("models/sense-voice/model.int8.onnx".into(), sv_model));
            files.push(("models/sense-voice/tokens.txt".into(), tokens));
        } else {
            return Err(
                format!("No supported ONNX/ORT model found in {}", model_dir.display()).into(),
            );
        }

        // Also bundle DPDFNet2 (high-fidelity radio/noisy speech enhancer) or GTCRN if present alongside models!
        for enhancer_name in ["dpdfnet2.onnx", "gtcrn_simple.onnx"] {
            let local = model_dir.join(enhancer_name);
            let parent = model_dir
                .parent()
                .map(|p| p.join(enhancer_name))
                .filter(|p| p.is_file());
            if local.is_file() {
                files.push((format!("models/{}", enhancer_name), local));
                break;
            } else if let Some(p) = parent {
                files.push((format!("models/{}", enhancer_name), p));
                break;
            }
        }
    }

    // 日本語辞書（IPADIC）。exe に埋め込まず圧縮部分に入れる（46 MB → 約 10 MB）
    let dict_dir = bin_dir
        .parent()
        .map(|p| p.join("dict").join("ipadic"))
        .unwrap_or_else(|| PathBuf::from("dict").join("ipadic"));
    if dict_dir.join("dict.words").is_file() {
        for entry in fs::read_dir(&dict_dir)?.flatten() {
            let p = entry.path();
            if p.is_file() {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                files.push((format!("dict/ipadic/{}", name), p));
            }
        }
    } else {
        eprintln!(
            "Warning: 日本語辞書が {} にありません（形態素解析なしで動きます）",
            dict_dir.display()
        );
    }

    // Bundle MSVC/OpenMP runtime DLLs required by whisper.dll / ggml-*.dll / onnxruntime.dll
    // so clean Windows PCs without VC++ Redistributable installed can load the runtime immediately.
    let sys32 = env::var("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32"))
        .unwrap_or_else(|_| PathBuf::from(r"C:\Windows\System32"));
    for msvc_dll in [
        "vcomp140.dll",
        "msvcp140.dll",
        "msvcp140_1.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
    ] {
        let in_bin = bin_dir.join(msvc_dll);
        let in_sys = sys32.join(msvc_dll);
        if in_bin.is_file() {
            files.push((format!("bin/{}", msvc_dll), in_bin));
        } else if in_sys.is_file() {
            files.push((format!("bin/{}", msvc_dll), in_sys));
        } else {
            eprintln!("Warning: optional MSVC runtime DLL not found in bin/ or System32: {}", msvc_dll);
        }
    }

    println!(
        "Packing {} runtime files (max compression) into standalone {} ...",
        files.len(),
        output_exe.display()
    );

    let mut raw_exe = fs::read(&input_exe)?;
    if raw_exe.len() >= 24 && &raw_exe[raw_exe.len() - 16..] == BUNDLE_MAGIC {
        let old_len = u64::from_le_bytes(
            raw_exe[raw_exe.len() - 24..raw_exe.len() - 16]
                .try_into()
                .unwrap(),
        ) as usize;
        let cut = raw_exe.len().saturating_sub(24 + old_len);
        raw_exe.truncate(cut);
    }

    let mut out_file = File::create(&output_exe)?;
    out_file.write_all(&raw_exe)?;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&(files.len() as u32).to_le_bytes())?;

    for (rel, abs) in &files {
        let size = fs::metadata(abs)?.len();
        println!("  + {} ({:.2} MB)", rel, size as f64 / (1024.0 * 1024.0));
        encoder.write_all(&(rel.len() as u32).to_le_bytes())?;
        encoder.write_all(rel.as_bytes())?;
        encoder.write_all(&size.to_le_bytes())?;
        let mut src = File::open(abs)?;
        io::copy(&mut src, &mut encoder)?;
    }

    let payload = encoder.finish()?;
    let payload_len = payload.len() as u64;
    out_file.write_all(&payload)?;
    out_file.write_all(&payload_len.to_le_bytes())?;
    out_file.write_all(BUNDLE_MAGIC)?;
    out_file.flush()?;

    let final_size = fs::metadata(&output_exe)?.len();
    println!(
        "Done! Standalone {} = {:.2} MB (base exe {:.2} MB + compressed payload {:.2} MB)",
        output_exe.display(),
        final_size as f64 / (1024.0 * 1024.0),
        raw_exe.len() as f64 / (1024.0 * 1024.0),
        payload_len as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}
