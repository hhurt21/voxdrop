//! Converts Mecari pronunciation + pitch-accent output into the AquesTalk-style
//! kana that VOICEVOX ENGINE accepts on `POST /accent_phrases?is_kana=true`.
//!
//! Rules checked against VOICEVOX ENGINE 0.26.2 (Phase 0, Gate 0.2):
//! - Full-width katakana only. `ー` is rejected (`UNKNOWN_TEXT`), so long vowels
//!   are spelled out with the previous mora's vowel (トーキョー -> トオキョオ).
//! - Every accent phrase needs exactly one `'` (`ACCENT_NOTFOUND` otherwise).
//!   A flat (heiban) phrase is written with `'` after its last mora, which
//!   gives the same pitch as `/audio_query`'s flat phrases.
//! - `/` separates phrases, `、` separates with a pause, `？` ends a question.
//!   Empty phrases (`、、`, a trailing `/`), spaces and `。` are rejected.
//!
//! Pure Rust with no dependencies, so it is unit-tested on any OS.

use crate::tts::mecari::PronPart;

#[derive(Debug, Default, Clone)]
struct Phrase {
    moras: Vec<String>,
    accent: Option<usize>,
    pause_after: bool,
    question: bool,
}

impl Phrase {
    fn is_empty(&self) -> bool {
        self.moras.is_empty()
    }
}

/// Converts Mecari parts to AquesTalk-style kana. Returns `Err` when the text
/// cannot be expressed safely; callers then use the normal `/audio_query` path.
pub fn to_aquestalk(parts: &[PronPart]) -> Result<String, String> {
    let mut phrases: Vec<Phrase> = Vec::new();
    let mut cur = Phrase::default();

    for part in parts {
        let pron = part.pron.as_str();
        let surface_is_question = ends_with_question_mark(&part.surface);

        if pron.starts_with("sil") {
            if !cur.is_empty() {
                cur.pause_after = true;
                cur.question |= surface_is_question;
                phrases.push(std::mem::take(&mut cur));
            } else if let Some(last) = phrases.last_mut() {
                last.pause_after = true;
                last.question |= surface_is_question;
            }
            continue;
        }
        if pron == "∅" {
            if surface_is_question {
                mark_question(&mut cur, &mut phrases);
            }
            continue;
        }
        if pron == "*" {
            return Err(format!("Mecari が読めない語があります: {}", part.surface));
        }

        let moras = split_moras(pron)?;
        if moras.is_empty() {
            if surface_is_question {
                mark_question(&mut cur, &mut phrases);
            }
            continue;
        }
        if part.phrase_start == Some(true) && !cur.is_empty() {
            phrases.push(std::mem::take(&mut cur));
        }
        let base = cur.moras.len();
        let n = moras.len();
        cur.moras.extend(moras);
        if part.down > 0 && cur.accent.is_none() {
            cur.accent = Some(base + (part.down as usize).min(n));
        }
        if surface_is_question {
            cur.question = true;
        }
    }
    if !cur.is_empty() {
        phrases.push(cur);
    }
    if phrases.is_empty() {
        return Err("読み上げる仮名がありません".into());
    }

    let mut out = String::new();
    let last = phrases.len() - 1;
    for (i, ph) in phrases.iter().enumerate() {
        let accent = ph.accent.unwrap_or(ph.moras.len()).clamp(1, ph.moras.len());
        for (j, m) in ph.moras.iter().enumerate() {
            out.push_str(m);
            if j + 1 == accent {
                out.push('\'');
            }
        }
        if ph.question {
            out.push('？');
        }
        if i < last {
            out.push(if ph.pause_after { '、' } else { '/' });
        }
    }
    Ok(out)
}

fn mark_question(cur: &mut Phrase, phrases: &mut [Phrase]) {
    if !cur.is_empty() {
        cur.question = true;
    } else if let Some(last) = phrases.last_mut() {
        last.question = true;
    }
}

fn ends_with_question_mark(s: &str) -> bool {
    s.trim_end()
        .chars()
        .last()
        .map(|c| matches!(c, '?' | '？'))
        .unwrap_or(false)
}

/// Hiragana -> katakana (`ゔ` -> `ヴ`); other characters unchanged.
pub fn to_katakana(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
            'ゝ' => 'ヽ',
            'ゞ' => 'ヾ',
            _ => c,
        })
        .collect()
}

fn is_small_glide(c: char) -> bool {
    matches!(c, 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ')
}

/// Vowel katakana for the last kana of a mora (`キョ` -> `オ`).
fn vowel_of(mora: &str) -> Option<char> {
    let c = mora.chars().last()?;
    let v = match c {
        'ア' | 'カ' | 'ガ' | 'サ' | 'ザ' | 'タ' | 'ダ' | 'ナ' | 'ハ' | 'バ' | 'パ' | 'マ' | 'ヤ'
        | 'ラ' | 'ワ' | 'ァ' | 'ャ' | 'ヮ' => 'ア',
        'イ' | 'キ' | 'ギ' | 'シ' | 'ジ' | 'チ' | 'ヂ' | 'ニ' | 'ヒ' | 'ビ' | 'ピ' | 'ミ' | 'リ'
        | 'ヰ' | 'ィ' => 'イ',
        'ウ' | 'ク' | 'グ' | 'ス' | 'ズ' | 'ツ' | 'ヅ' | 'ヌ' | 'フ' | 'ブ' | 'プ' | 'ム' | 'ユ'
        | 'ル' | 'ヴ' | 'ゥ' | 'ュ' => 'ウ',
        'エ' | 'ケ' | 'ゲ' | 'セ' | 'ゼ' | 'テ' | 'デ' | 'ネ' | 'ヘ' | 'ベ' | 'ペ' | 'メ' | 'レ'
        | 'ヱ' | 'ェ' => 'エ',
        'オ' | 'コ' | 'ゴ' | 'ソ' | 'ゾ' | 'ト' | 'ド' | 'ノ' | 'ホ' | 'ボ' | 'ポ' | 'モ' | 'ヨ'
        | 'ロ' | 'ヲ' | 'ォ' | 'ョ' => 'オ',
        'ン' => 'ン',
        _ => return None,
    };
    Some(v)
}

fn is_valid_compound_mora(prev: char, small: char) -> bool {
    match small {
        'ャ' | 'ョ' => matches!(
            prev,
            'キ' | 'ギ' | 'シ' | 'ジ' | 'チ' | 'ニ' | 'ヒ' | 'ビ' | 'ピ' | 'ミ' | 'リ' | 'ヴ'
        ),
        'ュ' => matches!(
            prev,
            'キ' | 'ギ'
                | 'シ'
                | 'ジ'
                | 'チ'
                | 'テ'
                | 'デ'
                | 'ニ'
                | 'ヒ'
                | 'ビ'
                | 'ピ'
                | 'フ'
                | 'ミ'
                | 'リ'
                | 'ヴ'
        ),
        'ァ' => matches!(prev, 'ツ' | 'フ' | 'ヴ'),
        'ィ' => matches!(prev, 'ウ' | 'ツ' | 'テ' | 'デ' | 'フ' | 'ヴ'),
        'ゥ' => matches!(prev, 'ト' | 'ド'),
        'ェ' => matches!(prev, 'ウ' | 'シ' | 'ジ' | 'チ' | 'ツ' | 'フ' | 'ヴ'),
        'ォ' => matches!(prev, 'ウ' | 'ツ' | 'フ' | 'ヴ'),
        _ => false,
    }
}

fn is_plain_kana(c: char) -> bool {
    matches!(c, 'ア'..='ヴ') && !matches!(c, 'ヵ' | 'ヶ' | 'ヰ' | 'ヱ')
}

/// Splits a hiragana/katakana pronunciation into VOICEVOX-safe katakana moras.
/// `ー` is spelled out with the previous vowel. Punctuation is dropped. Latin
/// letters, digits and kanji are an error (Mecari should never emit them).
pub fn split_moras(pron: &str) -> Result<Vec<String>, String> {
    let kata = to_katakana(pron);
    let mut moras: Vec<String> = Vec::new();
    for c in kata.chars() {
        match c {
            'ー' | '〜' | '～' => {
                if let Some(v) = moras.last().and_then(|m| vowel_of(m)) {
                    moras.push(v.to_string());
                }
            }
            'ヵ' => moras.push("カ".into()),
            'ヶ' => moras.push("ケ".into()),
            'ヰ' => moras.push("イ".into()),
            'ヱ' => moras.push("エ".into()),
            c if is_small_glide(c) => {
                let attach = moras
                    .last()
                    .and_then(|m| {
                        let mut ch = m.chars();
                        let first = ch.next()?;
                        if ch.next().is_none() {
                            Some(is_valid_compound_mora(first, c))
                        } else {
                            None
                        }
                    })
                    .unwrap_or(false);
                if attach {
                    moras.last_mut().expect("checked").push(c);
                } else {
                    // Unsupported/lone small kana falls back to a valid full-size VOICEVOX mora.
                    let full = match c {
                        'ァ' => 'ア',
                        'ィ' => 'イ',
                        'ゥ' => 'ウ',
                        'ェ' => 'エ',
                        'ォ' => 'オ',
                        'ャ' => 'ヤ',
                        'ュ' => 'ユ',
                        'ョ' => 'ヨ',
                        'ヮ' => 'ワ',
                        _ => 'オ',
                    };
                    moras.push(full.to_string());
                }
            }
            c if is_plain_kana(c) => moras.push(c.to_string()),
            c if c.is_ascii_alphanumeric()
                || ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{FF10}'..='\u{FF5A}').contains(&c) =>
            {
                return Err(format!("仮名に変換できない文字があります: {c}"));
            }
            _ => {} // punctuation, spaces, symbols: dropped
        }
    }
    Ok(moras)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(label: &str, pron: &str, surface: &str) -> PronPart {
        let (start, down) = label.split_at(1);
        PronPart {
            phrase_start: match start {
                "^" => Some(true),
                ">" => Some(false),
                _ => None,
            },
            down: down.parse().unwrap(),
            pron: pron.into(),
            surface: surface.into(),
        }
    }

    #[test]
    fn expands_long_vowels_and_keeps_small_kana() {
        assert_eq!(split_moras("とーきょー").unwrap(), ["ト", "オ", "キョ", "オ"]);
        assert_eq!(split_moras("すーぱー").unwrap(), ["ス", "ウ", "パ", "ア"]);
        assert_eq!(split_moras("てぃっしゅ").unwrap(), ["ティ", "ッ", "シュ"]);
        assert_eq!(split_moras("ゔぁいおりん").unwrap(), ["ヴァ", "イ", "オ", "リ", "ン"]);
        assert_eq!(split_moras("せんせー").unwrap(), ["セ", "ン", "セ", "エ"]);
        assert_eq!(split_moras("ー").unwrap(), Vec::<String>::new());
        assert!(split_moras("abc").is_err());
        assert!(split_moras("東京").is_err());
    }

    #[test]
    fn heiban_gets_accent_on_last_mora() {
        // これは (flat)
        let parts = [p("^0", "これ", "これ"), p(">0", "わ", "は")];
        assert_eq!(to_aquestalk(&parts).unwrap(), "コレワ'");
    }

    #[test]
    fn atamadaka_nakadaka_odaka() {
        // 箸 (atamadaka), お菓子 (nakadaka), 橋が (odaka: drop after ハシ)
        assert_eq!(to_aquestalk(&[p("^1", "はし", "箸")]).unwrap(), "ハ'シ");
        assert_eq!(to_aquestalk(&[p("^2", "おかし", "お菓子")]).unwrap(), "オカ'シ");
        assert_eq!(
            to_aquestalk(&[p("^2", "はし", "橋"), p(">0", "が", "が")]).unwrap(),
            "ハシ'ガ"
        );
    }

    #[test]
    fn date_counter_and_phrases() {
        // 12月15日 (prons style output, two phrases)
        let parts = [
            p("^0", "じゅーに", "12"),
            p(">0", "がつ", "月"),
            p("^4", "じゅーごにち", "15日"),
        ];
        assert_eq!(
            to_aquestalk(&parts).unwrap(),
            "ジュウニガツ'/ジュウゴニ'チ"
        );
        // 3本, 1,500円
        assert_eq!(
            to_aquestalk(&[p("^1", "さんぼん", "3本")]).unwrap(),
            "サ'ンボン"
        );
        assert_eq!(
            to_aquestalk(&[p("^3", "せんごひゃく", "1,500"), p(">0", "えん", "円")]).unwrap(),
            "センゴ'ヒャクエン"
        );
    }

    #[test]
    fn accent_inside_later_part_counts_from_phrase_start() {
        // 東京に行きます: と'ーきょーに / いきま'す
        let parts = [
            p("^0", "とーきょー", "東京"),
            p(">0", "に", "に"),
            p("^0", "いき", "行き"),
            p(">1", "ます", "ます"),
        ];
        assert_eq!(
            to_aquestalk(&parts).unwrap(),
            "トオキョオニ'/イキマ'ス"
        );
    }

    #[test]
    fn pause_question_and_special_prons() {
        let parts = [
            p("^1", "へー", "へえ"),
            p("-0", "sil", "、"),
            p("^1", "そー", "そう"),
            p(">0", "なんだ", "なんだ"),
            p("-0", "∅", "？"),
        ];
        assert_eq!(to_aquestalk(&parts).unwrap(), "ヘ'エ、ソ'オナンダ？");
        // trailing silence does not leave an empty phrase
        let parts = [p("^1", "はい", "はい"), p("-0", "sil", "。")];
        assert_eq!(to_aquestalk(&parts).unwrap(), "ハ'イ");
        // consecutive silences collapse
        let parts = [
            p("^1", "あ", "あ"),
            p("-0", "sil", "、"),
            p("-0", "sil", "、"),
            p("^1", "い", "い"),
        ];
        assert_eq!(to_aquestalk(&parts).unwrap(), "ア'、イ'");
        // empty / unknown -> Err so the caller falls back to /audio_query
        assert!(to_aquestalk(&[]).is_err());
        assert!(to_aquestalk(&[p("-0", "sil", "。")]).is_err());
        assert!(to_aquestalk(&[p("^0", "*", "★")]).is_err());
    }

    #[test]
    fn english_mixed_text_uses_mecari_kana() {
        // Mecari's foreign-script model gives kana for Latin words.
        let parts = [
            p("^1", "でぃすこーど", "Discord"),
            p(">0", "で", "で"),
        ];
        assert_eq!(to_aquestalk(&parts).unwrap(), "ディ'スコオドデ");
    }
}
