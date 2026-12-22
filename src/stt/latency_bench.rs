//! 本物のエンジンで「話し終わってから文字になるまで」を測る計測テスト（普段は走らない）。
//!
//! `VOXDROP_BENCH_WAVS` に 16 kHz / 16bit / mono の `*.wav` と、同じ名前の `*.txt`（正解文）を
//! 置いたフォルダを入れて、
//! `cargo test --bins latency_bench -- --ignored --nocapture --test-threads=1` で走らせる。

use crate::config::{LlmCorrectionConfig, SttConfig};
use crate::stt::{SttEngine, TranscribeContext};
use std::path::PathBuf;
use std::time::Instant;

struct Clip {
    name: String,
    expected: String,
    samples: Vec<f32>,
}

fn load_clips() -> Vec<Clip> {
    let dir = PathBuf::from(std::env::var("VOXDROP_BENCH_WAVS").expect("VOXDROP_BENCH_WAVS"));
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("wav dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "wav"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let wav = std::fs::read(&p).expect("wav");
            let data = wav
                .windows(4)
                .position(|w| w == b"data")
                .expect("data chunk")
                + 8;
            Clip {
                name: p.file_stem().unwrap().to_string_lossy().into_owned(),
                expected: std::fs::read_to_string(p.with_extension("txt")).unwrap_or_default(),
                samples: wav[data..]
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                    .collect(),
            }
        })
        .collect()
}

fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn run(label: &str, eng: &dyn SttEngine, clips: &[Clip], ctx_for: impl Fn(usize) -> TranscribeContext) {
    // 1回目は準備の時間が混ざるので捨てる
    let _ = eng.transcribe_with_confidence(&clips[0].samples, &ctx_for(0));
    let mut total = 0u128;
    let mut worst = 0u128;
    let mut edits = 0usize;
    let mut chars = 0usize;
    for (i, c) in clips.iter().enumerate() {
        let t = Instant::now();
        let out = eng
            .transcribe_with_confidence(&c.samples, &ctx_for(i))
            .map(|r| r.text)
            .unwrap_or_else(|e| format!("ERR {e}"));
        let ms = t.elapsed().as_millis();
        total += ms;
        worst = worst.max(ms);
        let (a, b) = (plain(&c.expected), plain(&out));
        edits += crate::processor::phonetic::levenshtein_chars(&a, &b);
        chars += a.chars().count();
        println!(
            "  [{label}] {} {:.1}s {ms:>5}ms  {out}",
            c.name,
            c.samples.len() as f32 / 16_000.0
        );
    }
    println!(
        "== {label}: 平均 {}ms / 最大 {worst}ms / 文字誤り {edits}/{chars}",
        total / clips.len() as u128
    );
}

#[test]
#[ignore]
fn latency_bench_haas() {
    let clips = load_clips();
    let cfg = SttConfig::default();
    let eng = crate::stt::haas::HaasResidentEngine::discover(&cfg, None).expect("haas");
    eng.set_prompt_hints("Discord, 送信して, 一つ戻して");
    let same = |_: usize| TranscribeContext {
        hotwords_prompt: Some("Discord, 送信して, 一つ戻して".into()),
        ..Default::default()
    };
    run("haas ヒント固定", &eng, &clips, same);
    // 実際のアプリでは直前の会話の語が足されるので、発話ごとにヒントが変わる
    let varying = |i: usize| TranscribeContext {
        hotwords_prompt: Some(format!("Discord, 送信して, 一つ戻して, 会話{}番", i)),
        ..Default::default()
    };
    run("haas ヒント毎回変化", &eng, &clips, varying);
}

#[test]
#[ignore]
fn latency_bench_whisper() {
    let clips = load_clips();
    let cfg = SttConfig {
        engine: "whisper-cpp".into(),
        ..Default::default()
    };
    let eng = crate::stt::create_engine(&cfg, None);
    assert!(eng.is_ready(), "{}", eng.name());
    println!("{} / {}", eng.name(), eng.device_name());
    let beams = std::env::var("VOXDROP_BENCH_BEAMS").unwrap_or_else(|_| "5".into());
    for beam in beams.split(',').filter_map(|b| b.trim().parse().ok()) {
        run(&format!("whisper beam{beam}"), eng.as_ref(), &clips, |_| {
            TranscribeContext {
                beam_size: beam,
                hotwords_prompt: Some("Discord, 送信して, 一つ戻して".into()),
                ..Default::default()
            }
        });
    }
}

/// 手元の LLM が聞き違いを直せるか、正しい文を壊さないか。サーバーは試験用のポートで起動して止める。
/// `VOXDROP_BENCH_LLM` にモデルのファイル名を入れる。起動引数はわざと存在しないモデルを指す。
#[test]
#[ignore]
fn latency_bench_llm_fixes() {
    use crate::stt::llm_corrector as llm;
    let port = std::env::var("VOXDROP_BENCH_PORT").unwrap_or_else(|_| "18097".into());
    let cfg = LlmCorrectionConfig {
        enabled: true,
        base_url: format!("http://127.0.0.1:{port}"),
        model_file: std::env::var("VOXDROP_BENCH_LLM").unwrap_or_default(),
        server_exe_path: String::new(),
        server_args: format!("-m \"C:\\no\\such.gguf\" --host 127.0.0.1 --port {port} -ngl 99 -c 2048"),
        timeout_ms: 5000,
        ..Default::default()
    };
    llm::ensure_llm_server_running_with_dirs(&cfg, &SttConfig::default(), None).expect("server");
    let t = Instant::now();
    while llm::check_llm_health(&cfg.base_url).is_err() && t.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // 調整に使っていない文（`VOXDROP_BENCH_FRESH` を付けるとこちらを使う）
    let fresh = [
        ("今日の夕飯は花麗ライスだよ", "今日の夕飯はカレーライスだよ"),
        ("もう少しで月から待ってて", "もう少しで着くから待ってて"),
        ("このステージ難しすぎて無理", "このステージ難しすぎて無理"),
        ("機能の動画見た？", "昨日の動画見た？"),
        ("画面が真っ黒になって動かない", "画面が真っ黒になって動かない"),
        ("雨が振ってきたから帰る", "雨が降ってきたから帰る"),
        ("さっきのやつ、もう一回やろう", "さっきのやつ、もう一回やろう"),
        ("右から適が来てる", "右から敵が来てる"),
        ("それマジで草なんだけど", "それマジで草なんだけど"),
        ("荷物が問どいた", "荷物が届いた"),
        ("ちょっと席外すね", "ちょっと席外すね"),
        ("電車が送れてるみたい", "電車が遅れてるみたい"),
        ("え、まって、なんで？", "え、まって、なんで？"),
        ("ギルドのみんなに報告しといて", "ギルドのみんなに報告しといて"),
        ("パソコンが思くて動かない", "パソコンが重くて動かない"),
        ("ガチャ全然当たらないわ", "ガチャ全然当たらないわ"),
    ];
    let wrong = [
        ("全部同じになるんだけど、どう家うこと？", "全部同じになるんだけど、どういうこと？"),
        ("昨日の試合は感動下", "昨日の試合は感動した"),
        ("駅前の橋で待ち合わせしよう", "駅前の橋で待ち合わせしよう"),
        ("ちょっと飲み者買ってくる", "ちょっと飲み物買ってくる"),
        ("五分後に業流するね", "五分後に合流するね"),
        ("今から風呂に入って来る", "今から風呂に入って来る"),
        ("回復薬が足りないから戻るは", "回復薬が足りないから戻るわ"),
        ("先に初めておいて", "先に始めておいて"),
        ("明日は会社を休みます", "明日は会社を休みます"),
        ("この部器強くない？", "この武器強くない？"),
        ("リンパさんは今日は家ですか？", "リンパさんは今日は家ですか？"),
        ("マイクの音が小さくて聞こえずらい", "マイクの音が小さくて聞こえづらい"),
        ("了解です", "了解です"),
        ("それは以外と簡単だった", "それは意外と簡単だった"),
        ("今日は休みなので家にいます。", "今日は休みなので家にいます。"),
        ("ボスの後ろに周って攻撃して", "ボスの後ろに回って攻撃して"),
    ];
    let wrong = if std::env::var_os("VOXDROP_BENCH_FRESH").is_some() { fresh } else { wrong };
    let (mut fixed, mut broken, mut ms) = (0, 0, 0);
    let (need, keep) = (wrong.iter().filter(|w| w.0 != w.1).count(), wrong.iter().filter(|w| w.0 == w.1).count());
    for (i, (heard, want)) in wrong.iter().enumerate() {
        let t = Instant::now();
        let out = llm::correct_transcript_with_llm(
            &cfg,
            &llm::LlmCorrectionRequest {
                primary_text: heard,
                annotated_primary_text: None,
                secondary_text: None,
                recent_messages: &[],
                target_label: "",
                game_name: None,
                dictionary: &[],
                style: cfg.style,
            },
        );
        if i > 0 {
            ms += t.elapsed().as_millis();
        }
        let out = out.unwrap_or_else(|e| format!("ERR {e}"));
        let good = plain(&out) == plain(want);
        if heard != want && good {
            fixed += 1;
        } else if plain(&out) != plain(heard) && !good {
            broken += 1;
        }
        println!("  {} {heard} => {out}", if good { "○" } else { "×" });
    }
    println!("== {}: 直せた {fixed}/{need} / 壊した {broken} (正しい文 {keep}) / 平均 {}ms", cfg.model_file, ms / 15);
    llm::stop_llm_server_if_started_by_us();
}

/// LLM サーバーが居ないときに、1発話あたり何 ms 待たされるか。
#[test]
#[ignore]
fn latency_bench_llm_server_down() {
    let cfg = LlmCorrectionConfig {
        enabled: true,
        base_url: "http://127.0.0.1:18099".into(),
        ..Default::default()
    };
    for i in 0..3 {
        let t = Instant::now();
        let res = crate::stt::llm_corrector::correct_transcript_with_llm(
            &cfg,
            &crate::stt::llm_corrector::LlmCorrectionRequest {
                primary_text: "今日は休みです",
                annotated_primary_text: None,
                secondary_text: None,
                recent_messages: &[],
                target_label: "",
                game_name: None,
                dictionary: &[],
                style: cfg.style,
            },
        );
        println!("LLM 不在 {i}: {}ms {:?}", t.elapsed().as_millis(), res.err());
    }
}

/// 話し終わってから「発話の終わり」と判断するまでの時間と、1 文がいくつに分かれたか。
/// アプリと同じく RNNoise → Silero → 発話の区切り、の順に通す。
#[test]
#[ignore]
fn latency_bench_end_of_speech() {
    use crate::audio::silero_vad::SileroVadDetector;
    use crate::audio::vad::{VadEvent, VadSegmenter};
    const FRAME: usize = 160;
    let short_only = std::env::var_os("VOXDROP_BENCH_SHORT").is_some();
    let clips: Vec<Clip> = load_clips().into_iter().filter(|c| (c.samples.len() > 32_000) != short_only).collect();
    let mut det = SileroVadDetector::discover("", None).expect("silero");
    // 配布版には Silero が入らない。`VOXDROP_BENCH_NOSILERO` で同じ条件にする
    let silero = std::env::var_os("VOXDROP_BENCH_NOSILERO").is_none();
    let mut seed = 1u32;
    let mut noise = move |rms: f32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * rms * 1.732
    };
    // 比べたい無音待ち（ms）。例: VOXDROP_BENCH_SILENCE=250
    let silences = std::env::var("VOXDROP_BENCH_SILENCE")
        .unwrap_or_else(|_| crate::config::VadConfig::default().silence_ms.to_string());
    for silence_ms in silences.split(',').filter_map(|s| s.trim().parse::<u64>().ok()) {
        // （名前, ずっと鳴っている雑音, 話し終わりから 2 秒間の物音）
        // `VOXDROP_BENCH_FAN` を付けると、ずっと鳴っている扇風機の音（小・大）で測る
        let fan_mode = std::env::var_os("VOXDROP_BENCH_FAN").is_some();
        let scenes = if fan_mode {
            vec![("扇風機 小", 0.015, 0.0), ("扇風機 大", 0.04, 0.0)]
        } else {
            vec![("静か", 0.0005, 0.0), ("雑音", 0.008, 0.0), ("直後に物音", 0.002, 0.012)]
        };
        for (label, steady, after) in scenes {
            let (mut waits, mut extra, mut missed, mut phantom) = (Vec::new(), 0usize, 0usize, 0usize);
            for c in &clips {
                let lead = 56_000; // 部屋の音を覚える時間
                let last = c.samples.iter().rposition(|s| s.abs() > 0.02).unwrap_or(0) + lead;
                let total = last + 16_000 * 4;
                let fan = if fan_mode { fan_noise(total) } else { Vec::new() };
                let pcm: Vec<f32> = (0..total)
                    .map(|i| {
                        let voice = i.checked_sub(lead).and_then(|j| c.samples.get(j)).copied().unwrap_or(0.0);
                        let bump = if i > last && i < last + 32_000 { noise(after) } else { 0.0 };
                        voice + fan.get(i).map_or_else(|| noise(steady), |f| f * steady) + bump
                    })
                    .collect();
                det.reset();
                let mut denoiser = crate::audio::denoise::AudioDenoiser::new(crate::config::NoiseCancelConfig {
                    strength: std::env::var("VOXDROP_BENCH_NC").ok().and_then(|v| v.parse().ok()).unwrap_or(0.2),
                    ..Default::default()
                });
                let mut vad = VadSegmenter::new(crate::config::VadConfig { silence_ms, ..Default::default() });
                let (mut ends, mut last_end, mut early_ms, mut started) = (0, None, 0usize, false);
                let (mut before, mut after_voice, mut prob_max, mut silero_on, mut after_n, mut begun) = (0f32, 0f32, 0f32, 0usize, 0usize, None);
                for (n, f) in pcm.chunks_exact(FRAME).enumerate() {
                    let up: Vec<f32> = f.iter().flat_map(|&s| [s; 3]).collect();
                    let (clean, _, prob, on) = denoiser.process_dual(&up);
                    let clean: Vec<f32> = clean.chunks_exact(3).map(|c| c.iter().sum::<f32>() / 3.0).collect();
                    let speech = det.accept_and_detect(&clean);
                    let level = (clean.iter().map(|v| v * v).sum::<f32>() / clean.len().max(1) as f32).sqrt();
                    if n * FRAME < lead {
                        before = before.max(level);
                    } else if n * FRAME > last + 8_000 {
                        after_voice = after_voice.max(level);
                        prob_max = prob_max.max(prob);
                        silero_on += speech as usize;
                        after_n += 1;
                    }
                    if started && begun.is_none() {
                        begun = Some(n * 10);
                    }
                    let (_, _, evs) = vad.push_frame_dual(&clean, f, prob, on, silero.then_some(speech));
                    started |= evs.iter().any(|e| matches!(e, VadEvent::SpeechStart));
                    if evs.iter().any(|e| matches!(e, VadEvent::SpeechEnd(_))) {
                        early_ms = last.saturating_sub((n + 1) * FRAME) / 16;
                        if last_end.is_some() {
                            phantom += 1;
                        } else {
                            ends += 1;
                        }
                        if (n + 1) * FRAME > last && last_end.is_none() {
                            last_end = Some(((n + 1) * FRAME - last) / 16);
                        }
                    }
                }
                extra += ends.max(1) - 1;
                match last_end {
                    Some(ms) => waits.push(ms),
                    None => {
                        missed += 1;
                        println!("    {} 始まった={started} 区切り={ends} 最後の区切りは話し終わりの {early_ms}ms 前 / 開始 {begun:?}ms 部屋の音 {:.4} 前の最大 {before:.4} 後の最大 {after_voice:.4} 声らしさ最大 {prob_max:.2} Silero {silero_on}/{after_n}", c.name, vad.noise_floor());
                    }
                }
            }
            println!(
                "無音待ち{silence_ms}ms {label}: 平均 {}ms / 最大 {}ms / 余分な分割 {extra} / 物音だけの発話 {phantom} / 終わらず {missed} ({}文)",
                waits.iter().sum::<usize>() / waits.len().max(1),
                waits.iter().max().copied().unwrap_or(0),
                clips.len()
            );
        }
    }
}

/// 大型扇風機に似せた音（低いうなり＋風切り音、ゆっくりした強弱つき）。RMS はおよそ 1。
fn fan_noise(len: usize) -> Vec<f32> {
    let mut seed = 7u32;
    let (mut low, mut mid) = (0.0f32, 0.0f32);
    let raw: Vec<f32> = (0..len)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
            low += (white - low) * 0.05;
            mid += (white - mid) * 0.4;
            let t = i as f32 / 16_000.0;
            let turn = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
            (low * 4.0 + mid * 0.5 + turn(95.0) * 0.4 + turn(190.0) * 0.2) * (1.0 + 0.2 * turn(3.0))
        })
        .collect();
    let rms = (raw.iter().map(|v| v * v).sum::<f32>() / len as f32).sqrt();
    raw.iter().map(|v| v / rms).collect()
}

/// 扇風機の音の中で、文字にする前の雑音除去を入れると誤字が減るか。
#[test]
#[ignore]
fn latency_bench_fan_noise() {
    use crate::config::{NoiseCancelConfig, NoiseEngineKind};
    let clips = load_clips();
    let cfg = SttConfig::default();
    let eng = crate::stt::haas::HaasResidentEngine::discover(&cfg, None).expect("haas");
    let dpdf = |db: f32| {
        crate::stt::local::discover_stt_denoiser(NoiseEngineKind::DpdfNet16k, &cfg, None, db).expect("dpdfnet")
    };
    let kinds = [("除去なし", None), ("DPDFNet 12dB", Some(dpdf(12.0))), ("DPDFNet 24dB", Some(dpdf(24.0)))];
    for snr in [99.0f32, 10.0, 5.0, 0.0] {
        let inputs: Vec<Vec<f32>> = clips
            .iter()
            .map(|c| {
                // 声の前後に、話していない区間も付ける
                let len = c.samples.len() + 12_000;
                let voice = (c.samples.iter().map(|v| v * v).sum::<f32>() / c.samples.len() as f32).sqrt();
                let gain = voice / 10f32.powf(snr / 20.0);
                let mixed: Vec<f32> = fan_noise(len)
                    .iter()
                    .enumerate()
                    .map(|(i, n)| n * gain + i.checked_sub(7_000).and_then(|j| c.samples.get(j)).copied().unwrap_or(0.0))
                    .collect();
                // アプリの「文字にする側」の経路（低い音を切るだけ）
                let mut path = crate::audio::denoise::AudioDenoiser::new(NoiseCancelConfig {
                    vad_engine: NoiseEngineKind::OffHpf,
                    stt_engine: NoiseEngineKind::OffHpf,
                    ..Default::default()
                });
                let up: Vec<f32> = mixed.iter().flat_map(|&s| [s; 3]).collect();
                let (_, stt, _, _) = path.process_dual(&up);
                stt.chunks_exact(3).map(|c| c.iter().sum::<f32>() / 3.0).collect()
            })
            .collect();
        for (label, den) in &kinds {
            let (mut edits, mut chars, mut ms) = (0, 0, 0);
            let mut sample = String::new();
            for (c, input) in clips.iter().zip(&inputs) {
                let t = Instant::now();
                let clean = den.as_ref().map(|d| d.denoise(input, 16_000).expect("denoise"));
                ms += t.elapsed().as_millis();
                let out = eng.transcribe(clean.as_ref().unwrap_or(input)).unwrap_or_default();
                let (a, b) = (plain(&c.expected), plain(&out));
                let e = crate::processor::phonetic::levenshtein_chars(&a, &b);
                if e > 2 {
                    sample.push_str(&format!(" [{}→{}]", c.expected, out));
                }
                edits += e;
                chars += a.chars().count();
            }
            println!("声と扇風機の差 {snr}dB {label}: 文字誤り {edits}/{chars} / 除去の時間 平均 {}ms{sample}", ms / clips.len() as u128);
        }
    }
}
