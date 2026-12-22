//! Text to what the voice model reads: sentence splitting and vowel devoicing.
//!
//! A port of `js/frontend.js` of chibi-runtime (Apache-2.0), the parts used with chibi-yomi.

use std::collections::HashMap;

const UNK: &str = "<unk>";
const FALL: u8 = 3;
const HIGH: u8 = 2;
const BREAKS: [&str; 5] = ["<sp>", "<eos>", "_", "?", "!"];
const FINAL: [&str; 4] = ["_", "?", "!", "<eos>"];
const NOT_PHONES: [&str; 8] = ["<pad>", "<bos>", "<eos>", "<sp>", UNK, "_", "?", "!"];
const MORA_END: [&str; 12] = ["a", "i", "u", "e", "o", "A", "I", "U", "E", "O", "N", "cl"];
const VOICELESS: [&str; 15] =
    ["k", "s", "t", "h", "p", "f", "sh", "ch", "ts", "ky", "hy", "py", "fy", "ty", "kw"];
const FRICATIVES: [&str; 6] = ["s", "sh", "h", "f", "hy", "fy"];

const ENDS: &str = "。．！？!?…";
const OPENING: &str = "「『（(【〈《“‘";
const CLOSING: &str = "」』）)】〉》\"'”’";

/// The model's symbols by name.
pub struct Symbols(HashMap<String, usize>);

/// One stretch the voice model speaks in one go.
#[derive(Debug, PartialEq, Eq)]
pub struct Utterance {
    pub ids: Vec<usize>,
    pub stress: Vec<usize>,
}

struct Mora {
    onset: Vec<String>,
    end: usize,
    pitch: u8,
    /// The break after it; empty for none.
    after: String,
}

impl Symbols {
    #[must_use]
    pub fn new(names: &[String]) -> Self {
        Self(names.iter().enumerate().map(|(i, s)| (s.clone(), i)).collect())
    }

    fn is_phone(&self, s: &str) -> bool {
        self.0.contains_key(s) && !NOT_PHONES.contains(&s)
    }

    /// What the model reads of a reading's symbols and pitches; `None` with nothing to pronounce.
    #[must_use]
    pub fn utterance<S: AsRef<str>>(&self, layer: &[S], pitch: &[u8], pitch_values: usize) -> Option<Utterance> {
        let named: Vec<String> = layer
            .iter()
            .map(|s| if self.0.contains_key(s.as_ref()) { s.as_ref() } else { UNK }.to_owned())
            .collect();
        if !named.iter().any(|s| self.is_phone(s) || s == UNK) {
            return None;
        }
        let ids = self.devoice(&named, pitch).iter().map(|s| self.0.get(s).copied()).collect::<Option<_>>()?;
        let stress = pitch
            .iter()
            .map(|&p| usize::from(if pitch_values != 4 && p == FALL { HIGH } else { p }))
            .collect();
        Some(Utterance { ids, stress })
    }

    /// Rule devoice-v2 of chibi-tts: the vowels that are whispered, as in です and した, in upper case.
    fn devoice(&self, symbols: &[String], pitch: &[u8]) -> Vec<String> {
        let mut morae: Vec<Mora> = Vec::new();
        let mut onset: Vec<String> = Vec::new();
        for (i, s) in symbols.iter().enumerate() {
            if BREAKS.contains(&s.as_str()) {
                if let Some(last) = morae.last_mut() {
                    if last.after.is_empty() || last.after == "<sp>" {
                        last.after.clone_from(s);
                    }
                }
            } else if MORA_END.contains(&s.as_str()) {
                morae.push(Mora { onset: std::mem::take(&mut onset), end: i, pitch: pitch[i], after: String::new() });
            } else if self.is_phone(s) {
                onset.push(s.clone());
            }
        }
        let is_final = |m: &Mora| FINAL.contains(&m.after.as_str());
        let candidate = |m: &Mora| {
            matches!(symbols[m.end].as_str(), "i" | "u")
                && m.onset.last().is_some_and(|o| VOICELESS.contains(&o.as_str()))
        };
        let can_go = |k: usize| {
            let m = &morae[k];
            let Some(next) = morae.get(k + 1).filter(|_| !is_final(m)) else {
                return m.onset.last().is_some_and(|o| o == "s") && symbols[m.end] == "u";
            };
            m.pitch != FALL
                && symbols[next.end] != "cl"
                && next.onset.first().is_some_and(|o| VOICELESS.contains(&o.as_str()))
        };
        let mut done = vec![false; morae.len()];
        let mut k = 0;
        while k < morae.len() {
            if !candidate(&morae[k]) || (k > 0 && done[k - 1]) || !can_go(k) {
                k += 1;
                continue;
            }
            let second = morae.get(k + 1).is_some_and(|next| {
                !is_final(&morae[k])
                    && next.onset.first().is_some_and(|o| FRICATIVES.contains(&o.as_str()))
                    && candidate(next)
                    && can_go(k + 1)
            });
            done[k + usize::from(second)] = true;
            k += 1 + usize::from(second);
        }
        let mut out = symbols.to_vec();
        for (m, _) in morae.iter().zip(&done).filter(|(_, d)| **d) {
            out[m.end] = out[m.end].to_uppercase();
        }
        out
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// The sentences of `text`: they end after 。！？ outside brackets, and at line breaks.
#[must_use]
pub fn sentences(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in text.split(['\r', '\n']) {
        let line = line.split(|c: char| c.is_whitespace() || c == '\u{feff}').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        let chars: Vec<char> = line.chars().collect();
        let (mut current, mut depth, mut ended) = (String::new(), 0usize, false);
        for (i, &c) in chars.iter().enumerate() {
            if ended && (CLOSING.contains(c) || ENDS.contains(c)) {
                if let Some(last) = parts.last_mut() {
                    last.push(c);
                }
                continue;
            }
            ended = false;
            current.push(c);
            // A full-width point between two digits is a decimal point.
            let decimal = c == '．'
                && i > 0
                && chars[i - 1].is_numeric()
                && chars.get(i + 1).is_some_and(|n| n.is_numeric());
            if OPENING.contains(c) {
                depth += 1;
            } else if CLOSING.contains(c) && depth > 0 {
                depth -= 1;
            } else if ENDS.contains(c) && depth == 0 && !decimal {
                parts.push(std::mem::take(&mut current));
                ended = true;
            }
        }
        if !current.trim().is_empty() {
            parts.push(current);
        }
    }
    let mut merged: Vec<String> = Vec::new();
    for part in parts {
        match merged.last_mut() {
            Some(last) if !part.chars().any(is_word) => last.push_str(&part),
            _ => merged.push(part),
        }
    }
    merged.retain(|p| p.chars().any(is_word));
    merged.iter().map(|p| p.trim().to_owned()).collect()
}

/// `text` with 。 added when it ends without a final mark.
#[must_use]
pub fn finished(text: &str) -> String {
    let body = text.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    match body.chars().rev().find(|c| !CLOSING.contains(*c)) {
        Some(c) if !ENDS.contains(c) && !"、，,".contains(c) => format!("{body}。"),
        _ => body.to_owned(),
    }
}

/// `text` in pieces of at most `most` characters, cut after commas where it can be.
#[must_use]
pub fn pieces(text: &str, most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut size = usize::MAX;
    for clause in text.split_inclusive(['、', '，', ',', '；', ';', '：', ':']) {
        let chars: Vec<char> = clause.chars().collect();
        for part in chars.chunks(most.max(1)) {
            match out.last_mut() {
                Some(last) if size.saturating_add(part.len()) <= most => {
                    last.extend(part);
                    size += part.len();
                }
                _ => {
                    out.push(part.iter().collect());
                    size = part.len();
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_keep_quotes_and_decimals_together() {
        assert_eq!(sentences("行こう！」と言った。次だ！？はい\n二行目"), ["行こう！」", "と言った。", "次だ！？", "はい", "二行目"]);
        assert_eq!(sentences("「そう。いいね。」と笑う。"), ["「そう。いいね。」と笑う。"]);
        assert_eq!(sentences("約１．５倍です。"), ["約１．５倍です。"]);
        assert_eq!(sentences("……\n。"), Vec::<String>::new());
    }

    #[test]
    fn a_final_mark_is_added_once() {
        assert_eq!(finished("今日は晴れ  "), "今日は晴れ。");
        assert_eq!(finished("晴れ。」"), "晴れ。」");
        assert_eq!(finished("晴れ、"), "晴れ、");
    }

    #[test]
    fn long_text_is_cut_at_commas_where_it_can_be() {
        assert_eq!(pieces("あ、い、うえ", 4), ["あ、い、", "うえ"]);
        assert_eq!(pieces("あいうえお、か", 3), ["あいう", "えお、", "か"]);
        assert_eq!(pieces("あ", 3), ["あ"]);
        assert!(pieces("", 3).is_empty());
    }

    #[test]
    fn vowels_are_whispered_as_in_desu() {
        let names: Vec<String> =
            ["<pad>", "<bos>", "<eos>", "<sp>", "<unk>", "_", "?", "!", "d", "e", "s", "u", "U", "k", "i", "I", "t", "a"]
                .map(str::to_owned)
                .to_vec();
        let symbols = Symbols::new(&names);
        let read = |layer: &[&str], pitch: &[u8]| -> Vec<String> {
            symbols.utterance(layer, pitch, 4).expect("read").ids.iter().map(|&i| names[i].clone()).collect()
        };
        assert_eq!(read(&["<bos>", "d", "e", "s", "u", "_", "<eos>"], &[0, 3, 3, 1, 1, 0, 0])[4], "U");
        assert_eq!(read(&["<bos>", "k", "i", "t", "a", "<eos>"], &[0, 1, 1, 2, 2, 0])[2], "I");
        // Not where the pitch falls.
        assert_eq!(read(&["<bos>", "k", "i", "t", "a", "<eos>"], &[0, 3, 3, 1, 1, 0])[2], "i");
        assert!(symbols.utterance(&["<bos>", "<eos>"], &[0, 0], 4).is_none());
    }
}
