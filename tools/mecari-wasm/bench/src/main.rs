//! usage: mecari-bench <mecari_standalone.wasm> <mecari_prons_pitch.bin[.xz]>
//! Loads the module on wasmi, runs sample sentences and prints timings.
#![allow(dead_code)]

mod tts;

use std::time::Instant;

const SAMPLES: &[&str] = &[
    // 44 characters (Gate 0.3 reference length)
    "今日は12月15日です。新しいアップデートが来たので、19時からVCで一緒に遊びませんか？",
    "東京駅で3本買って1,500円でした。",
    "このゲーム、fpsが安定しなくてつらい",
    "今日の配信はDiscordで告知します",
    "明日の朝は早いので先に寝ます。おやすみ！",
];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: {} <wasm> <model.bin[.xz]>", args[0]);
        std::process::exit(2);
    }
    let wasm = std::fs::read(&args[1]).expect("read wasm");
    let raw_model = std::fs::read(&args[2]).expect("read model");
    let t = Instant::now();
    let model = if args[2].ends_with(".xz") {
        let mut out = Vec::with_capacity(32 << 20);
        lzma_rs::xz_decompress(&mut std::io::Cursor::new(&raw_model), &mut out).expect("xz");
        println!("xz decompress (lzma-rs): {:.1} ms -> {} bytes", ms(t), out.len());
        out
    } else {
        raw_model
    };

    let t = Instant::now();
    let mut m = tts::mecari::LoadedMecari::load(&wasm, &model).expect("load");
    println!("load + mecari_init: {:.1} ms, wasm memory {:.1} MiB", ms(t), mib(m.memory_bytes()));

    let mut failures = 0;
    for (i, s) in SAMPLES.iter().enumerate() {
        let t = Instant::now();
        let raw = m.predict_raw(s).expect("predict");
        let first = ms(t);
        let n = 5;
        let t = Instant::now();
        for _ in 0..n {
            m.predict_raw(s).expect("predict");
        }
        let avg = ms(t) / n as f64;
        let parts = tts::mecari::parse_prediction(&raw).expect("parse");
        let kana = tts::aquestalk::to_aquestalk(&parts);
        println!("--- [{}] {} ({} chars)", i, s, s.chars().count());
        println!("    first {:.1} ms, avg {:.1} ms", first, avg);
        for line in raw.lines() {
            println!("    | {line}");
        }
        match kana {
            Ok(k) => println!("    => {k}"),
            Err(e) => {
                failures += 1;
                println!("    => ERR {e}");
            }
        }
    }
    println!("wasm memory after runs: {:.1} MiB", mib(m.memory_bytes()));
    drop(m);
    if failures > 0 {
        eprintln!("{failures} sample(s) failed to convert");
        std::process::exit(1);
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn mib(b: usize) -> f64 {
    b as f64 / 1024.0 / 1024.0
}
