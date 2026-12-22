//! 認識エンジンが作ってしまう「同じ言葉の連呼」を消す。
//!
//! 「送信」と 1 回言っただけなのに「送信、送信、送信。」と出ることがある。本当に繰り返して言ったなら
//! その分だけ時間がかかっているはずなので、話していた長さと拍の数を比べて判断する。

use super::phonetic::to_normalized_mora;

/// 人が続けて話せる速さの上限（拍/秒）。早口でも 9 前後。
const FASTEST_MORA_PER_SEC: f32 = 9.5;
/// 繰り返しの 1 単位として調べる最大の文字数。
const LONGEST_UNIT: usize = 24;

fn is_gap(c: char) -> bool {
    c.is_whitespace() || "、。，．,.！？!?…・".contains(c)
}

/// ありえない連呼を 1 回にまとめる。`speech_sec` は話していた長さ（前後の無音を除く）。
/// はっきり繰り返して言ったと考えられる長さがあれば、そのまま残す。
pub fn collapse_impossible_repeats(text: &str, speech_sec: Option<f32>) -> String {
    let mut out = text.to_string();
    // まとめると残りの速さも変わるので、変わらなくなるまで見直す
    for _ in 0..4 {
        let too_fast = speech_sec.is_some_and(|sec| {
            to_normalized_mora(&out).chars().count() as f32 / sec.max(0.2) > FASTEST_MORA_PER_SEC
        });
        match collapse_one(&out, too_fast) {
            Some(next) => out = next,
            None => break,
        }
    }
    out
}

fn collapse_one(text: &str, too_fast: bool) -> Option<String> {
    // 句読点と空白を除いた文字と、元の位置
    let chars: Vec<(usize, char)> = text.char_indices().filter(|&(_, c)| !is_gap(c)).collect();
    let same = |a: usize, b: usize, len: usize| (0..len).all(|k| chars[a + k].1 == chars[b + k].1);
    for i in 0..chars.len() {
        for len in (2..=LONGEST_UNIT.min((chars.len() - i) / 2)).rev() {
            let unit = &chars[i..i + len];
            // 「あああ」「www」は伸ばした声や笑いなので触らない
            if unit.iter().all(|&(_, c)| c == unit[0].1) {
                continue;
            }
            let mut reps = 1;
            while i + (reps + 1) * len <= chars.len() && same(i, i + reps * len, len) {
                reps += 1;
            }
            if reps < 2 {
                continue;
            }
            let end = |n: usize| {
                let (at, c) = chars[i + n * len - 1];
                at + c.len_utf8()
            };
            let separated = chars[i + len].0 > end(1);
            let mora = to_normalized_mora(&text[unit[0].0..end(1)]).chars().count();
            let impossible = match reps {
                // 「いろいろ」「一つ一つ」のような言葉は残す
                2 => too_fast && (mora >= 4 || separated && mora >= 3),
                3 => too_fast,
                // 4 回以上は、短い相づち（はいはいはいはい）でなければエンジンの空回り
                _ => too_fast || mora >= 4,
            };
            if impossible {
                return Some(format!("{}{}", &text[..end(1)], &text[end(reps)..]));
            }
        }
    }
    None
}

/// 「は、い、い、い。」のように 1 音ずつばらばらになった言葉をつなぐ。
pub fn join_scattered_kana(text: &str) -> String {
    let kana = |c: char| matches!(c, 'ぁ'..='ん' | 'ァ'..='ヶ');
    let chars: Vec<char> = text.chars().collect();
    let starts_here = |i: usize| i == 0 || is_gap(chars[i - 1]);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let mut run = Vec::new();
        let mut at = i;
        let mut last = i;
        while starts_here(i) && at < chars.len() && kana(chars[at]) {
            if chars.get(at + 1).is_some_and(|&c| !is_gap(c)) {
                break;
            }
            run.push(chars[at]);
            last = at;
            at += 1;
            while at < chars.len() && is_gap(chars[at]) {
                at += 1;
            }
        }
        let mut word = run.clone();
        word.dedup();
        if run.len() >= 3 && word.len() >= 2 {
            out.extend(word);
            i = last + 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_that_could_not_have_been_spoken_are_collapsed() {
        for (heard, sec, want) in [
            ("送信、送信、送信。", 0.8, "送信。"),
            ("妖怪です。妖怪です。", 1.1, "妖怪です。"),
            ("送信して、 送信して、", 0.9, "送信して、"),
            ("ありがとうありがとうありがとうありがとうありがとう", 6.0, "ありがとう"),
            ("今日は今日は今日は今日は休みです", 5.0, "今日は休みです"),
        ] {
            assert_eq!(collapse_impossible_repeats(heard, Some(sec)), want);
        }
    }

    #[test]
    fn clearly_spoken_repeats_and_ordinary_words_stay() {
        for (heard, sec) in [
            ("はい、はい、はい。", 1.2),
            ("送信、送信", 1.4),
            ("待って待って待って", 1.5),
            ("いろいろまあまあ", 0.6),
            ("一つ一つ見ていきます", 1.0),
            ("もしもし、聞こえますか", 1.5),
            ("ああああwwww", 0.5),
            ("今日は休みなので家にいます。", 1.6),
        ] {
            assert_eq!(collapse_impossible_repeats(heard, Some(sec)), heard);
        }
    }

    #[test]
    fn scattered_kana_are_joined() {
        assert_eq!(join_scattered_kana("は、い、い、い。"), "はい。");
        assert_eq!(join_scattered_kana("あ、い、今行く"), "あ、い、今行く");
        assert_eq!(join_scattered_kana("え、そ、それで"), "え、そ、それで");
        assert_eq!(join_scattered_kana("そうだね、いいよ"), "そうだね、いいよ");
    }
}
