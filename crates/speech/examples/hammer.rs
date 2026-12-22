//! Reads odd text through the whole path; a panic here would close the browser.
use tsubu_speech::{frontend, ModelBytes, Speaker};
fn main() {
    let dir = std::env::args().nth(1).expect("dir");
    let secs: u64 = std::env::args().nth(2).map_or(40, |s| s.parse().expect("secs"));
    let seed: u64 = std::env::args().nth(3).map_or(1, |s| s.parse().expect("seed"));
    let file = |n: &str| std::fs::read(format!("{dir}/{n}")).expect(n);
    let (voice, reader) = (ModelBytes::new(&file("tts.gguf")), ModelBytes::new(&file("yomi.gguf")));
    let s = Speaker::new(&voice, &reader, &String::from_utf8(file("words.tsv")).expect("utf8")).expect("load");
    let pool: Vec<char> = "あいうえおかきくけこがぎっゃゅょんーアイウッャュョンヴヵヶ々ゝゞ〆〇日本語東京生行上下一二三十百千万億ABCxyzWhy0123456789.,:;/%$¥@#&*()[]{}<>「」『』。、！？!?…・〜~-—'\"’ \t\u{3000}\u{200b}\u{200d}\u{feff}\u{0301}\u{3099}😀👨‍👩‍👧🇯🇵①Ⅳ㍿ﾊﾝｶｸﾊﾟéßЖ中文한국어العربية\u{10ffff}\u{0}\u{7}".chars().collect();
    let mut r = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move |n: usize| { r ^= r << 13; r ^= r >> 7; r ^= r << 17; (r >> 11) as usize % n };
    for t in ["", "a", "hello world, this is English only.", "ん", "ー", "っ", "😀", "https://example.com/a?b=c&d=1", "。。。", "１／４", &"長い文章が続いて".repeat(80), &"あ".repeat(3000), &"ん".repeat(900), &"1".repeat(700), &"A".repeat(700), &"「".repeat(300), &"、".repeat(300)] {
        if seed > 10 { break; }
        let sentences = frontend::sentences(&frontend::finished(t));
        let us: Vec<_> = sentences.iter().flat_map(|x| s.utterances(x)).collect();
        let mut n = 0;
        for u in us.iter().take(4) { n += s.speak(u, 1, 1.0).map_or_else(|e| { println!("  refused: {e}"); 0 }, |a| { assert!(a.iter().all(|v| v.is_finite() && v.abs() <= 1.0)); a.len() }); }
        println!("{:<30} {} sentences {} parts, first 4: {:.1}s", t.chars().take(14).collect::<String>().escape_debug(), sentences.len(), us.len(), n as f32 / 24000.0);
    }
    let (start, mut n, mut refused) = (std::time::Instant::now(), 0, 0);
    while start.elapsed().as_secs() < secs {
        let len = 1 + next(if n % 20 == 0 { 400 } else { 40 });
        let text: String = (0..len).map(|_| pool[next(pool.len())]).collect();
        for x in frontend::sentences(&frontend::finished(&text)) {
            for u in s.utterances(&x) {
                match s.speak(&u, n % 2, 1.0) { Ok(a) => assert!(a.iter().all(|v| v.is_finite()), "{x}"), Err(e) => { refused += 1; println!("refused {e}: {x:?}"); } }
            }
        }
        n += 1;
    }
    println!("{n} random texts, {refused} refused, no panic");
}
