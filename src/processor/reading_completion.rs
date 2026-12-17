//! v1.10.1: 音韻置換（`phonetic.rs`）で Lindera が読めなかった漢字の読みを Mecari で補う。
//!
//! - Lindera の品詞・区切りはそのまま使い、読みに漢字が残った形態素（未知語や
//!   `fallback_kanji_reading` で読みきれなかった漢字）だけを書き換える。
//! - Mecari は DM 読み上げと同じ [`MecariEngine`]（`Arc<Mutex<_>>`）を借りるので、二重に読み込まない。
//!   使わない時間が続いたら読み上げ側の待ち受けループがメモリから外す。
//! - Mecari が未導入・失敗のときは何も書き換えない（Lindera だけの動作のまま）。
//!
//! WebView2 にも画面にも依存しない（std と Mecari の型だけ）ので、GPUI 版へそのまま持っていける。

use crate::processor::phonetic::MorphemeToken;
use crate::tts::mecari::{MecariEngine, PronPart};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 文の読み（Mecari の形式）を返すもの。本番は DM 読み上げと共有する `Mutex<MecariEngine>`、
/// テストでは決まった答えを返す偽物を使う。
pub trait ReadingCompleter {
    fn predict_parts(&self, text: &str) -> Result<Vec<PronPart>, String>;
    /// 同じ語の読みを覚えておいてよいか（テストの偽物は false）。
    fn use_cache(&self) -> bool {
        true
    }
}

impl ReadingCompleter for Mutex<MecariEngine> {
    fn predict_parts(&self, text: &str) -> Result<Vec<PronPart>, String> {
        let mut engine = self
            .lock()
            .map_err(|_| "Mecari を使えません（ロックに失敗）".to_string())?;
        if !engine.is_installed() {
            return Err("Mecari が未導入です".into());
        }
        engine.predict(text)
    }
}

fn is_kanji(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
        || matches!(c, '々' | '〆' | 'ヶ')
}

/// 読みに漢字が残っている（= Lindera も予備の表も読めなかった）形態素か。
pub fn needs_completion(tok: &MorphemeToken) -> bool {
    tok.reading_hira.chars().any(is_kanji)
}

fn vowel_of(c: char) -> Option<char> {
    const ROWS: [(&str, char); 5] = [
        ("あかさたなはまやらわがざだばぱぁゃゎ", 'あ'),
        ("いきしちにひみりぎじぢびぴぃ", 'い'),
        ("うくすつぬふむゆるぐずづぶぷぅゅゔ", 'う'),
        ("えけせてねへめれげぜでべぺぇ", 'え'),
        ("おこそとのほもよろをごぞどぼぽぉょ", 'お'),
    ];
    ROWS.iter()
        .find(|(row, _)| row.contains(c))
        .map(|&(_, v)| v)
}

/// Mecari の発音（`とーきょー`）を Lindera と同じ書き方の読み（`とうきょう`）にする。
/// 長音は直前の母音で書き、お段は「う」、え段は「い」にする（漢字の読みの書き方）。
/// 読めない印（`*`）や仮名以外が混じるときは None。
pub fn pron_to_reading(pron: &str) -> Option<String> {
    if pron == "∅" || pron.starts_with("sil") {
        return Some(String::new());
    }
    let mut out = String::with_capacity(pron.len());
    for c in pron.chars() {
        // 念のため: アクセント記号（^ ! '）が混ざっていたら除く
        if matches!(c, '^' | '!' | '\'') {
            continue;
        }
        let code = c as u32;
        let c = if (0x30A1..=0x30F6).contains(&code) {
            char::from_u32(code - 0x60).unwrap_or(c)
        } else {
            c
        };
        if c == 'ー' {
            let prev = out.chars().last().and_then(vowel_of)?;
            out.push(match prev {
                'お' => 'う',
                'え' => 'い',
                v => v,
            });
        } else if ('\u{3041}'..='\u{3096}').contains(&c) {
            out.push(c);
        } else {
            return None;
        }
    }
    Some(out)
}

/// Mecari の部分を語ごとにまとめる（語の最初の部分にだけ表記が付く）。
/// 戻り値は (表記, 読み)。読めない語の読みは None。
pub fn group_words(parts: &[PronPart]) -> Vec<(String, Option<String>)> {
    let mut words: Vec<(String, Option<String>)> = Vec::new();
    for p in parts {
        let reading = if p.pron == "*" {
            None
        } else {
            pron_to_reading(&p.pron)
        };
        if p.surface.is_empty() {
            if let Some(last) = words.last_mut() {
                last.1 = match (last.1.take(), reading) {
                    (Some(a), Some(b)) => Some(a + &b),
                    _ => None,
                };
                continue;
            }
        }
        words.push((p.surface.clone(), reading));
    }
    words
}

/// Mecari は表記の全角英数を半角にして返すので、その違いを吸収して比べる。
fn fold_char(c: char) -> char {
    let code = c as u32;
    if (0xFF01..=0xFF5E).contains(&code) {
        char::from_u32(code - 0xFEE0).unwrap_or(c)
    } else if c == '\u{3000}' {
        ' '
    } else {
        c
    }
}

/// Mecari の語を元の文のバイト位置に当てはめる。表記が文と合わなければ None。
fn align_words(
    text: &str,
    words: &[(String, Option<String>)],
) -> Option<Vec<(usize, usize, Option<String>)>> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut ci = 0usize;
    let mut out = Vec::with_capacity(words.len());
    for (surface, reading) in words {
        while ci < chars.len() && chars[ci].1.is_whitespace() {
            ci += 1;
        }
        let start = chars.get(ci).map(|c| c.0).unwrap_or(text.len());
        for sc in surface.chars() {
            if sc.is_whitespace() {
                continue;
            }
            let (_, tc) = *chars.get(ci)?;
            if fold_char(tc) != fold_char(sc) {
                return None;
            }
            ci += 1;
        }
        let end = chars.get(ci).map(|c| c.0).unwrap_or(text.len());
        out.push((start, end, reading.clone()));
    }
    Some(out)
}

/// `[start, end)` にちょうど収まる Mecari の語の読みをつなげる。境目が合わない・読めない語があれば None。
fn reading_for_span(
    aligned: &[(usize, usize, Option<String>)],
    start: usize,
    end: usize,
) -> Option<String> {
    let mut out = String::new();
    let mut pos: Option<usize> = None;
    for (s, e, r) in aligned {
        if *e <= start || *s >= end {
            continue;
        }
        if *s < start || *e > end {
            return None;
        }
        if pos.is_none() && *s != start {
            return None;
        }
        out.push_str(r.as_deref()?);
        pos = Some(*e);
    }
    if pos != Some(end) || out.is_empty() {
        return None;
    }
    Some(out)
}

/// 同じ語（辞書の登録語など）を何度も Mecari に聞かないための覚え書き。
/// 形態素ごとの表層列をキーにして、形態素ごとの読み列をそのまま保持する。
type ReadingCache = HashMap<Vec<String>, Option<Vec<String>>>;

fn cache() -> &'static Mutex<ReadingCache> {
    static CACHE: OnceLock<Mutex<ReadingCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}
const CACHE_MAX: usize = 4096;

/// 警告を出しすぎない（同じ失敗が続いても 1 分に 1 回）。
fn warn_throttled(msg: &str) {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = last.lock() {
        if g.map(|t| t.elapsed() < Duration::from_secs(60))
            .unwrap_or(false)
        {
            return;
        }
        *g = Some(Instant::now());
    }
    eprintln!("[voxdrop phonetic] Mecari の読み補完を使わずに置換します: {msg}");
}

enum Predicted {
    /// 文に当てはめられた
    Aligned(Vec<(usize, usize, Option<String>)>),
    /// Mecari は答えたが、表記が文と合わなかった
    Misaligned,
    /// 未導入・読み込み失敗・推論失敗
    Failed,
}

/// 1 回の Mecari 呼び出しで、文 `text` を当てはめた結果を返す。失敗は警告だけ出す。
fn predict_aligned(text: &str, completer: &dyn ReadingCompleter) -> Predicted {
    match completer.predict_parts(text) {
        Ok(parts) => match align_words(text, &group_words(&parts)) {
            Some(al) => Predicted::Aligned(al),
            None => Predicted::Misaligned,
        },
        Err(e) => {
            warn_throttled(&e);
            Predicted::Failed
        }
    }
}

/// 読みに漢字が残った形態素だけ、Mecari の読みで書き換える。
/// 続けて並んだ対象はひとかたまりとして読む（複合語の音読みを取るため）。
/// 失敗・未導入・当てはまらないときは何も変えない（Lindera だけの結果のまま）。
pub fn complete_unresolved_readings(
    text: &str,
    tokens: &mut [MorphemeToken],
    completer: &dyn ReadingCompleter,
) {
    // 対象のかたまり [i, j) を集める
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if !needs_completion(&tokens[i]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < tokens.len()
            && needs_completion(&tokens[j])
            && tokens[j].byte_start == tokens[j - 1].byte_end
        {
            j += 1;
        }
        runs.push((i, j));
        i = j;
    }
    if runs.is_empty() {
        return;
    }

    // 覚え書きにあるかたまりはそのまま使う
    let mut pending: Vec<(usize, usize)> = Vec::new();
    for &(a, b) in &runs {
        let key: Vec<String> = (a..b)
            .map(|k| text[tokens[k].byte_start..tokens[k].byte_end].to_string())
            .collect();
        let hit = if completer.use_cache() {
            cache().lock().ok().and_then(|c| c.get(&key).cloned())
        } else {
            None
        };
        match hit {
            Some(Some(per_tok)) if per_tok.len() == b - a => {
                for (k, r) in (a..b).zip(per_tok) {
                    tokens[k].reading_hira = r;
                }
            }
            Some(None) => {}
            _ => pending.push((a, b)),
        }
    }
    if pending.is_empty() {
        return;
    }

    // まず文全体を 1 回だけ読ませる（前後の文脈が効く）。表記が合わなければかたまりごとに読む。
    let whole = match predict_aligned(text, completer) {
        Predicted::Failed => return,
        Predicted::Aligned(al) => Some(al),
        Predicted::Misaligned => None,
    };
    for (a, b) in pending {
        let s = tokens[a].byte_start;
        let e = tokens[b - 1].byte_end;
        let mut aligned = whole.clone();
        let mut reading = aligned.as_ref().and_then(|al| reading_for_span(al, s, e));
        if reading.is_none() {
            match predict_aligned(&text[s..e], completer) {
                Predicted::Failed => return,
                Predicted::Aligned(al) => {
                    let shifted: Vec<_> =
                        al.into_iter().map(|(x, y, r)| (x + s, y + s, r)).collect();
                    reading = reading_for_span(&shifted, s, e);
                    aligned = Some(shifted);
                }
                Predicted::Misaligned => {}
            }
        }
        let cached_val = if let Some(r) = reading.as_ref() {
            assign_run(tokens, a, b, r, aligned.as_deref());
            Some((a..b).map(|k| tokens[k].reading_hira.clone()).collect())
        } else {
            None
        };
        if !completer.use_cache() {
            continue;
        }
        let key: Vec<String> = (a..b)
            .map(|k| text[tokens[k].byte_start..tokens[k].byte_end].to_string())
            .collect();
        if let Ok(mut c) = cache().lock() {
            if c.len() >= CACHE_MAX {
                c.clear();
            }
            c.insert(key, cached_val);
        }
    }
}

/// かたまり [a, b) に読みを入れる。形態素ごとの境目が Mecari と合えばそれぞれに、
/// 合わなければ最初の形態素にまとめて入れ、残りは空にする（どちらでもつなげた読みは同じ）。
fn assign_run(
    tokens: &mut [MorphemeToken],
    a: usize,
    b: usize,
    reading: &str,
    aligned: Option<&[(usize, usize, Option<String>)]>,
) {
    if b - a > 1 {
        if let Some(al) = aligned {
            let each: Option<Vec<String>> = (a..b)
                .map(|k| reading_for_span(al, tokens[k].byte_start, tokens[k].byte_end))
                .collect();
            if let Some(each) = each {
                for (k, r) in (a..b).zip(each) {
                    tokens[k].reading_hira = r;
                }
                return;
            }
        }
    }
    tokens[a].reading_hira = reading.to_string();
    for t in tokens.iter_mut().take(b).skip(a + 1) {
        t.reading_hira.clear();
    }
}

/// Mecari を入れ直したときなどに覚え書きを捨てる。
pub fn clear_cache() {
    if let Ok(mut c) = cache().lock() {
        c.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(surface: &str, pron: &str) -> PronPart {
        PronPart {
            phrase_start: Some(true),
            down: 0,
            pron: pron.into(),
            surface: surface.into(),
        }
    }

    #[test]
    fn converts_mecari_pron_to_lindera_style_reading() {
        assert_eq!(pron_to_reading("とーきょー").as_deref(), Some("とうきょう"));
        assert_eq!(pron_to_reading("せんせー").as_deref(), Some("せんせい"));
        assert_eq!(pron_to_reading("じゅー").as_deref(), Some("じゅう"));
        assert_eq!(pron_to_reading("かー").as_deref(), Some("かあ"));
        assert_eq!(pron_to_reading("^しょ!ー").as_deref(), Some("しょう"));
        assert_eq!(pron_to_reading("sil-m").as_deref(), Some(""));
        assert_eq!(pron_to_reading("ー"), None);
        assert_eq!(pron_to_reading("abc"), None);
    }

    #[test]
    fn groups_parts_and_aligns_with_fullwidth_text() {
        // 語の 2 つ目以降の部分は表記が空。全角英字は Mecari が半角で返す
        let parts = vec![
            part("VC", "ぶい"),
            part("", "しー"),
            part("で", "で"),
            part("瘴", "しょー"),
            part("石", "いし"),
            part("", "*"),
        ];
        let words = group_words(&parts);
        assert_eq!(words.len(), 4);
        assert_eq!(words[0], ("VC".to_string(), Some("ぶいしい".to_string())));
        assert_eq!(words[3].1, None);
        let text = "ＶＣで瘴石";
        let al = align_words(text, &words).expect("align");
        let s = text.find('瘴').unwrap();
        assert_eq!(reading_for_span(&al, s, s + 3).as_deref(), Some("しょう"));
        // 読めない語を含む範囲は None
        assert_eq!(reading_for_span(&al, s, text.len()), None);
        // 表記が文と合わなければ当てはめない
        assert!(align_words("別の文", &words).is_none());
    }
}
