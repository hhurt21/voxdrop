//! 読み上げ時間帯（決めた時間だけ Discord DM を読み上げる）の判定。
//!
//! - `enabled = false`（既定）のときは常に読み上げる
//! - 時間帯は PC のローカル時刻で "HH:MM"〜"HH:MM"。開始は含み、終了は含まない
//! - 開始 > 終了は日付をまたぐ時間帯（例: 22:00〜02:00）
//! - 開始 = 終了は 24 時間ずっと
//! - 正しく読めない時間帯は無視する。有効な時間帯が 1 つもなければ制限なし（全部ミュートにならないように）
//! - 時間外に来た DM は読み上げずに捨てる（時間帯が始まってからまとめて読むことはしない）

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadTimeRange {
    /// "HH:MM"（00:00〜23:59、24:00 も可）
    pub start: String,
    /// "HH:MM"（00:00〜23:59、24:00 も可）
    pub end: String,
}

impl Default for ReadTimeRange {
    fn default() -> Self {
        Self {
            start: "09:00".into(),
            end: "23:00".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadScheduleConfig {
    /// 決めた時間帯だけ読み上げる（既定: OFF = いつでも読み上げる）
    pub enabled: bool,
    pub ranges: Vec<ReadTimeRange>,
}

impl Default for ReadScheduleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ranges: vec![ReadTimeRange::default()],
        }
    }
}

const DAY_MINUTES: u16 = 24 * 60;

/// "HH:MM" を 0 時からの分に直す。24:00 は 1440。
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let s = s.trim();
    let (h, m) = s.split_once(':').or_else(|| s.split_once('：'))?;
    let h: u16 = h.trim().parse().ok()?;
    let m: u16 = m.trim().parse().ok()?;
    if m >= 60 {
        return None;
    }
    let total = h.checked_mul(60)?.checked_add(m)?;
    if total > DAY_MINUTES {
        return None;
    }
    Some(total)
}

impl ReadTimeRange {
    /// (開始分, 終了分)。読めなければ None。
    pub fn minutes(&self) -> Option<(u16, u16)> {
        Some((parse_hhmm(&self.start)?, parse_hhmm(&self.end)?))
    }

    /// `minute_of_day`（0〜1439）がこの時間帯に入っているか。
    pub fn contains(&self, minute_of_day: u16) -> Option<bool> {
        let (s, e) = self.minutes()?;
        let (s, e) = (s % DAY_MINUTES, e % DAY_MINUTES);
        let t = minute_of_day % DAY_MINUTES;
        Some(if s == e {
            true
        } else if s < e {
            t >= s && t < e
        } else {
            t >= s || t < e
        })
    }
}

impl ReadScheduleConfig {
    /// その時刻に読み上げてよいか。
    pub fn allows(&self, minute_of_day: u16) -> bool {
        if !self.enabled {
            return true;
        }
        let mut any_valid = false;
        for r in &self.ranges {
            if let Some(inside) = r.contains(minute_of_day) {
                any_valid = true;
                if inside {
                    return true;
                }
            }
        }
        !any_valid
    }

    pub fn allows_at(&self, hour: u8, minute: u8) -> bool {
        self.allows(hour as u16 * 60 + minute as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(ranges: &[(&str, &str)]) -> ReadScheduleConfig {
        ReadScheduleConfig {
            enabled: true,
            ranges: ranges
                .iter()
                .map(|(s, e)| ReadTimeRange {
                    start: s.to_string(),
                    end: e.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn parses_hhmm() {
        assert_eq!(parse_hhmm("09:00"), Some(540));
        assert_eq!(parse_hhmm("9:05"), Some(545));
        assert_eq!(parse_hhmm(" 23:59 "), Some(1439));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("21：30"), Some(1290));
        assert_eq!(parse_hhmm("24:01"), None);
        assert_eq!(parse_hhmm("12:60"), None);
        assert_eq!(parse_hhmm("1200"), None);
        assert_eq!(parse_hhmm(""), None);
        assert_eq!(parse_hhmm("ab:cd"), None);
    }

    #[test]
    fn disabled_always_allows() {
        let mut s = sched(&[("09:00", "10:00")]);
        s.enabled = false;
        assert!(s.allows_at(3, 0));
        assert!(s.allows_at(9, 30));
    }

    #[test]
    fn same_day_range_start_inclusive_end_exclusive() {
        let s = sched(&[("09:00", "17:30")]);
        assert!(!s.allows_at(8, 59));
        assert!(s.allows_at(9, 0));
        assert!(s.allows_at(17, 29));
        assert!(!s.allows_at(17, 30));
        assert!(!s.allows_at(23, 0));
    }

    #[test]
    fn range_crossing_midnight() {
        let s = sched(&[("22:00", "02:00")]);
        assert!(s.allows_at(22, 0));
        assert!(s.allows_at(23, 59));
        assert!(s.allows_at(0, 0));
        assert!(s.allows_at(1, 59));
        assert!(!s.allows_at(2, 0));
        assert!(!s.allows_at(12, 0));
        assert!(!s.allows_at(21, 59));
    }

    #[test]
    fn end_at_24_00_and_start_at_00_00() {
        let s = sched(&[("20:00", "24:00")]);
        assert!(s.allows_at(23, 59));
        assert!(!s.allows_at(0, 0));
        let s = sched(&[("00:00", "06:00")]);
        assert!(s.allows_at(0, 0));
        assert!(!s.allows_at(6, 0));
    }

    #[test]
    fn equal_start_end_means_all_day() {
        let s = sched(&[("00:00", "00:00")]);
        assert!(s.allows_at(0, 0));
        assert!(s.allows_at(12, 34));
        assert!(s.allows_at(23, 59));
    }

    #[test]
    fn multiple_ranges() {
        let s = sched(&[("07:00", "09:00"), ("19:00", "01:00")]);
        assert!(s.allows_at(8, 0));
        assert!(!s.allows_at(12, 0));
        assert!(s.allows_at(20, 0));
        assert!(s.allows_at(0, 30));
        assert!(!s.allows_at(1, 0));
    }

    #[test]
    fn invalid_ranges_are_ignored_and_none_valid_means_no_limit() {
        let s = sched(&[("bad", "10:00"), ("09:00", "10:00")]);
        assert!(s.allows_at(9, 30));
        assert!(!s.allows_at(11, 0));
        let s = sched(&[("bad", "10:00")]);
        assert!(s.allows_at(3, 0));
        let s = sched(&[]);
        assert!(s.allows_at(3, 0));
    }

    #[test]
    fn old_config_without_field_loads_with_defaults() {
        let cfg: ReadScheduleConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, ReadScheduleConfig::default());
        assert!(!cfg.enabled);
        let cfg: ReadScheduleConfig =
            serde_json::from_str(r#"{"enabled":true,"ranges":[{"start":"21:00","end":"01:00"}]}"#)
                .unwrap();
        assert!(cfg.allows_at(0, 30));
        assert!(!cfg.allows_at(1, 0));
    }
}
