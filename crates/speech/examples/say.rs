//! `say <models dir> <out.wav> <voice 0|1> <text file>`: writes the speech and prints how long each step took.
use std::time::Instant;
use tsubu_speech::{frontend, ModelBytes, Speaker};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let file = |n: &str| std::fs::read(std::path::Path::new(&a[1]).join(n)).expect(n);
    let t = Instant::now();
    let (voice, reader) = (ModelBytes::new(&file("tts.gguf")), ModelBytes::new(&file("yomi.gguf")));
    let s = Speaker::new(&voice, &reader, &String::from_utf8(file("words.tsv")).expect("utf-8")).expect("load");
    println!("load {:?} voices {:?}", t.elapsed(), s.voices());
    let text = std::fs::read_to_string(&a[4]).expect("text");
    let (mut all, start) = (Vec::new(), Instant::now());
    for sentence in frontend::sentences(&frontend::finished(&text)) {
        let t = Instant::now();
        let us = s.utterances(&sentence);
        let read = t.elapsed();
        let before = all.len();
        for u in &us {
            all.extend(s.speak(u, a[3].parse().expect("voice"), 1.0).expect("speak"));
        }
        println!("{read:?} read, {:?} total, {:.2}s audio, {} parts: {sentence}", t.elapsed(), (all.len() - before) as f32 / 24000.0, us.len());
    }
    let secs = all.len() as f32 / s.sample_rate() as f32;
    println!("{secs:.1}s audio in {:?} = {:.1}x", start.elapsed(), secs / start.elapsed().as_secs_f32());
    let data: Vec<u8> = all.iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect();
    let rate = s.sample_rate();
    let mut w = Vec::new();
    w.extend(b"RIFF"); w.extend((36 + data.len() as u32).to_le_bytes()); w.extend(b"WAVEfmt "); w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); w.extend(1u16.to_le_bytes()); w.extend(rate.to_le_bytes()); w.extend((rate * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes()); w.extend(16u16.to_le_bytes()); w.extend(b"data"); w.extend((data.len() as u32).to_le_bytes()); w.extend(data);
    std::fs::write(&a[2], w).expect("write");
}
