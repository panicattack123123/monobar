use crate::i18n::Lang;
use chrono::{Local, NaiveTime, Timelike};
use std::time::{Duration, Instant};

const MAX_TIMER_SECS: u64 = 365 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTimer {
    pub secs: u64,
    pub label: String,
    pub display: String,
}

#[derive(Debug, Clone, Default)]
pub struct StopwatchState {
    pub accumulated: Duration,
    pub started_at: Option<Instant>,
    pub laps: Vec<u64>,
}

impl StopwatchState {
    pub fn is_running(&self) -> bool {
        self.started_at.is_some()
    }

    pub fn elapsed(&self) -> Duration {
        match self.started_at {
            Some(t) => self.accumulated.saturating_add(t.elapsed()),
            None => self.accumulated,
        }
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    pub fn toggle(&mut self) {
        if let Some(t) = self.started_at.take() {
            self.accumulated = self.accumulated.saturating_add(t.elapsed());
        } else {
            self.started_at = Some(Instant::now());
        }
    }

    pub fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.started_at = None;
        self.laps.clear();
    }

    pub fn record_lap(&mut self) {
        let ms = self.elapsed_ms();
        if ms > 0 {
            self.laps.insert(0, ms);
        }
    }
}

#[allow(dead_code)]
pub fn parse_timer_command(input: &str) -> Option<ParsedTimer> {
    parse_timer_command_with_lang(input, Lang::En)
}

pub fn parse_timer_command_with_lang(input: &str, lang: Lang) -> Option<ParsedTimer> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Optional prefix ("timer ", "таймер ", "t ", "т ")
    let lower_full = trimmed.to_lowercase();
    let work = if let Some(rest) = strip_prefix_ci(trimmed, "timer ")
        .or_else(|| strip_prefix_ci(trimmed, "таймер "))
        .or_else(|| strip_prefix_ci(trimmed, "t "))
        .or_else(|| strip_prefix_ci(trimmed, "т "))
    {
        rest.trim()
    } else if lower_full == "timer" || lower_full == "таймер" {
        return None;
    } else {
        trimmed
    };

    if work.is_empty() {
        return None;
    }

    // Check wall-clock time format at start: "18:30" or "18:30 созвон"
    let first_tok = work.split_whitespace().next()?;
    if let Some((hh, mm)) = parse_hh_mm(first_tok) {
        let now = Local::now();
        let target = NaiveTime::from_hms_opt(hh, mm, 0)?;
        let now_secs = now.hour() * 3600 + now.minute() * 60 + now.second();
        let target_secs = target.hour() * 3600 + target.minute() * 60;
        let diff = if target_secs > now_secs {
            (target_secs - now_secs) as u64
        } else {
            (24 * 3600 - now_secs + target_secs) as u64
        };
        if diff == 0 {
            return None;
        }
        let rest_label = work[first_tok.len()..].trim();
        let label = if rest_label.is_empty() {
            if lang == Lang::Ru {
                format!("До {:02}:{:02}", hh, mm)
            } else {
                format!("Until {:02}:{:02}", hh, mm)
            }
        } else {
            rest_label.to_string()
        };
        return Some(ParsedTimer {
            secs: diff,
            label,
            display: format_countdown_ms(diff.saturating_mul(1000)),
        });
    }

    // Parse compact duration tokens at the beginning: e.g. "15m чай", "1h30m", "1ч 20м стрим", "45s"
    let mut total_secs: u64 = 0;
    let mut consumed_bytes = 0usize;
    let mut rest = work;

    // Support both glued ("1h30m") and spaced ("1ч 20м") unit chunks at the start
    loop {
        let leading_ws = rest.len() - rest.trim_start().len();
        let after_ws = &rest[leading_ws..];
        if after_ws.is_empty() {
            break;
        }

        // First see if the next chunk starts with digits
        let digit_end = after_ws
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_digit())
            .last()
            .map(|(i, c)| i + c.len_utf8());

        let Some(d_end) = digit_end else {
            break;
        };
        let num: u64 = after_ws[..d_end].parse().ok()?;
        let after_digits = &after_ws[d_end..];

        // Read alphabetic unit suffix (supports UTF-8 Cyrillic!)
        let unit_end = after_digits
            .char_indices()
            .take_while(|(_, c)| c.is_alphabetic())
            .last()
            .map(|(i, c)| i + c.len_utf8());

        let Some(u_end) = unit_end else {
            // Bare number without unit -> do NOT parse as timer (so search works for numbers!)
            if total_secs == 0 {
                return None;
            }
            break;
        };

        let unit_str = after_digits[..u_end].to_lowercase();
        let mult = match unit_str.as_str() {
            "s" | "sec" | "secs" | "с" | "сек" => 1u64,
            "m" | "min" | "mins" | "м" | "мин" => 60u64,
            "h" | "hr" | "hrs" | "ч" | "час" | "часа" | "часов" => 3600u64,
            _ => {
                if total_secs == 0 {
                    return None;
                }
                break;
            }
        };

        total_secs = total_secs.saturating_add(num.saturating_mul(mult));
        let advance = leading_ws + d_end + u_end;
        consumed_bytes += advance;
        rest = &rest[advance..];

        // Make sure next char isn't alphanumeric word continuation (already handled by take_while alphabetic)
    }

    if total_secs == 0 {
        return None;
    }
    total_secs = total_secs.min(MAX_TIMER_SECS);

    let label = work[consumed_bytes..].trim();
    let final_label = if label.is_empty() {
        if lang == Lang::Ru {
            format!("Таймер {}", format_duration_short(total_secs, lang))
        } else {
            format!("Timer {}", format_duration_short(total_secs, lang))
        }
    } else {
        label.to_string()
    };

    Some(ParsedTimer {
        secs: total_secs,
        label: final_label,
        display: format_countdown_ms(total_secs.saturating_mul(1000)),
    })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let s_chars: Vec<char> = s.chars().collect();
    let p_chars: Vec<char> = prefix.chars().collect();
    if s_chars.len() < p_chars.len() {
        return None;
    }
    let mut byte_len = 0usize;
    for (a, b) in s_chars.iter().zip(p_chars.iter()) {
        if a.to_lowercase().to_string() != b.to_lowercase().to_string() {
            return None;
        }
        byte_len += a.len_utf8();
    }
    Some(&s[byte_len..])
}

fn parse_hh_mm(tok: &str) -> Option<(u32, u32)> {
    let (h_s, m_s) = tok.split_once(':')?;
    if h_s.len() > 2 || m_s.len() != 2 {
        return None;
    }
    if !h_s.chars().all(|c| c.is_ascii_digit()) || !m_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let h: u32 = h_s.parse().ok()?;
    let m: u32 = m_s.parse().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

pub fn format_countdown_ms(ms: u64) -> String {
    let total_secs = ms.div_ceil(1000);
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

pub fn format_stopwatch_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let tenths = (ms % 1000) / 10;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}.{:02}", h, m, s, tenths)
    } else {
        format!("{:02}:{:02}.{:02}", m, s, tenths)
    }
}

pub fn format_duration_short(secs: u64, lang: Lang) -> String {
    let (su, mu, hu) = match lang {
        Lang::Ru => ("с", "м", "ч"),
        Lang::En => ("s", "m", "h"),
    };
    if secs < 60 {
        format!("{}{}", secs, su)
    } else if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{}{}", m, mu)
        } else {
            format!("{}{} {}{}", m, mu, s, su)
        }
    } else {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{}{}", h, hu)
        } else {
            format!("{}{} {}{}", h, hu, m, mu)
        }
    }
}

/// Builds a clean two-note notification chime WAV in memory (PCM 16-bit mono 44100 Hz).
pub fn build_chime_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44100;
    const DURATION_SECS: f32 = 0.50;
    let num_samples = (SAMPLE_RATE as f32 * DURATION_SECS) as usize;
    let data_bytes = (num_samples * 2) as u32;
    let file_size = 36 + data_bytes;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    let two_pi = std::f32::consts::TAU;
    for i in 0..num_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        // Note 1: C6 (1046.5 Hz) from t=0..0.28s
        let env1 = if t < 0.008 { t / 0.008 } else { (-9.0 * (t - 0.008)).exp() };
        let s1 = (two_pi * 1046.5 * t).sin() * env1 * 0.35;

        // Note 2: E6 (1318.5 Hz) starting at t=0.14s
        let s2 = if t >= 0.14 {
            let dt = t - 0.14;
            let env2 = if dt < 0.008 { dt / 0.008 } else { (-8.0 * (dt - 0.008)).exp() };
            (two_pi * 1318.5 * dt).sin() * env2 * 0.40
        } else {
            0.0
        };

        let sample = ((s1 + s2).clamp(-0.95, 0.95) * i16::MAX as f32) as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_durations() {
        let p = parse_timer_command("15m пельмени").unwrap();
        assert_eq!(p.secs, 900);
        assert_eq!(p.label, "пельмени");

        let p2 = parse_timer_command("1ч 20м стрим").unwrap();
        assert_eq!(p2.secs, 4800);
        assert_eq!(p2.label, "стрим");

        let p3 = parse_timer_command("2m30s").unwrap();
        assert_eq!(p3.secs, 150);

        let p4 = parse_timer_command("таймер 5м чай").unwrap();
        assert_eq!(p4.secs, 300);
        assert_eq!(p4.label, "чай");
    }

    #[test]
    fn test_parse_wall_clock() {
        let p = parse_timer_command("23:59 спать").unwrap();
        assert!(p.secs > 0 && p.secs <= 86400);
        assert_eq!(p.label, "спать");
    }

    #[test]
    fn test_reject_non_timers() {
        assert!(parse_timer_command("15").is_none());
        assert!(parse_timer_command("купить молоко").is_none());
        assert!(parse_timer_command("25:00").is_none());
    }

    #[test]
    fn test_chime_wav_header() {
        let wav = build_chime_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert!(wav.len() > 40000);
    }
}
