//! Text shown to people: cutting it short, times and durations, counts.

use chrono::{DateTime, Local, Utc};

/// The first `n` characters of `s`.
pub(crate) fn prefix_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(end, _)| &s[..end])
}

/// At most `n` bytes of `s`, cut on a character boundary.
pub(crate) fn prefix_bytes(s: &str, n: usize) -> &str {
    &s[..s.floor_char_boundary(n)]
}

/// `s` cut to `max` characters, with "…" added when cut.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    let cut = prefix_chars(s, max);
    if cut.len() == s.len() {
        s.to_string()
    } else {
        format!("{cut}…")
    }
}

/// `s` cut to `max` bytes on a character boundary, with "…" added when cut.
pub(crate) fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", prefix_bytes(s, max))
    }
}

/// `text` trimmed and cut to `max` characters, with "…" when cut.
pub fn excerpt(text: &str, max: usize) -> String {
    truncate(text.trim(), max)
}

/// `s` cut to `max` characters, saying so on a line of its own.
pub(crate) fn clip(s: &str, max: usize) -> String {
    let cut = prefix_chars(s, max);
    if cut.len() == s.len() {
        s.to_string()
    } else {
        format!("{cut}\n… (truncated)")
    }
}

/// The first line of `s`, cut to `max` characters, with "…" when cut or
/// when more lines follow.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or("");
    let mut out = prefix_chars(line, max).to_string();
    if out.len() < line.len() || s.lines().nth(1).is_some() {
        out.push('…');
    }
    out
}

/// Compact age of a timestamp for the sidebar: "now", "5m", "3h", "2d", "4w".
pub(crate) fn ago(at: DateTime<Utc>) -> String {
    compact_ago((Utc::now() - at).num_seconds())
}

fn compact_ago(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        _ => format!("{}w", secs / 604_800),
    }
}

/// When something ended: "now", "5m ago", "3h ago", "yesterday", "4d ago".
pub(crate) fn ended_ago(at: DateTime<Utc>) -> String {
    compact_ended_ago((Utc::now() - at).num_seconds())
}

fn compact_ended_ago(secs: i64) -> String {
    match secs {
        ..60 => "now".into(),
        86_400..172_800 => "yesterday".into(),
        secs => format!("{} ago", compact_ago(secs)),
    }
}

/// Compact time until `at` for the sidebar: "soon", "in 5m", "in 3h", "in 2d".
pub(crate) fn until(at: DateTime<Utc>) -> String {
    compact_until((at - Utc::now()).num_seconds())
}

fn compact_until(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => "soon".into(),
        60..3_600 => format!("in {}m", secs / 60),
        3_600..86_400 => format!("in {}h", secs / 3_600),
        86_400..604_800 => format!("in {}d", secs / 86_400),
        _ => format!("in {}w", secs / 604_800),
    }
}

/// "just now", "5 min ago", "3 h ago" today, then "yesterday" or "4 Dec".
pub(crate) fn ago_long(at: DateTime<Utc>) -> String {
    ago_long_at(at, Utc::now())
}

/// [`ago_long`] as of `now`.
pub(crate) fn ago_long_at(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - at).num_minutes().max(0);
    let day = at.with_timezone(&Local).date_naive();
    let today = now.with_timezone(&Local).date_naive();
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        _ if day == today => format!("{} h ago", minutes / 60),
        _ if today.pred_opt() == Some(day) => "yesterday".into(),
        _ => at.with_timezone(&Local).format("%-d %b").to_string(),
    }
}

/// "in 3 h 12 m", "in 4 min", or "Oct 10" when days away.
pub(crate) fn until_long(at: DateTime<Utc>) -> String {
    let secs = (at - Utc::now()).num_seconds();
    match secs {
        ..=59 => "soon".into(),
        60..3_600 => format!("in {} min", secs / 60),
        3_600..86_400 => format!("in {} h {} m", secs / 3_600, secs % 3_600 / 60),
        86_400..172_800 => format!("tomorrow {}", at.with_timezone(&Local).format("%H:%M")),
        _ => at.with_timezone(&Local).format("%b %-d").to_string(),
    }
}

/// `12s`, `1m 05s`, `1h 02m`, `2d 03h`.
pub fn format_elapsed(elapsed: std::time::Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        3600..86400 => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {:02}h", secs / 86400, secs % 86400 / 3600),
    }
}

/// [`format_elapsed`] of a span in milliseconds.
pub(crate) fn duration_ms(ms: u64) -> String {
    format_elapsed(std::time::Duration::from_millis(ms))
}

/// `950`, `12.3k`, `1.2M`.
pub fn human_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// "1 tool", "3 tools".
pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "Codex", "Codex and Claude Code", "Codex, Claude Code and Copilot CLI".
pub(crate) fn join_and(items: &[impl AsRef<str>]) -> String {
    match items {
        [] => String::new(),
        [one] => one.as_ref().to_string(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", rest.join(", "), last.as_ref())
        }
    }
}

/// A size in binary units (1 KB = 1024 B), as memory is counted: a tenth
/// below ten, e.g. "1.5 KB", "520 MB".
pub(crate) fn human_bytes(bytes: u64) -> String {
    bytes_in(bytes, 1024.)
}

/// A size on disk in decimal units (1 KB = 1000 B), as Finder and Nautilus
/// show it: "9.6 GB" for 9 600 000 000 bytes.
pub(crate) fn disk_bytes(bytes: u64) -> String {
    bytes_in(bytes, 1000.)
}

fn bytes_in(bytes: u64, base: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= base && unit < UNITS.len() - 1 {
        value /= base;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ if value < 10. => {
            let tenths = format!("{value:.1}");
            format!("{} {}", tenths.trim_end_matches(".0"), UNITS[unit])
        }
        _ => format!("{value:.0} {}", UNITS[unit]),
    }
}

/// Whether `url` starts with `http://` or `https://`.
pub(crate) fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// `base`, then `base{sep}2`, `base{sep}3`…, for picking a name not yet taken.
pub(crate) fn numbered<'a>(base: &'a str, sep: &'a str) -> impl Iterator<Item = String> + 'a {
    std::iter::once(base.to_string()).chain((2..).map(move |n| format!("{base}{sep}{n}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_lists_with_and() {
        assert_eq!(join_and(&[] as &[&str]), "");
        assert_eq!(join_and(&["Codex"]), "Codex");
        assert_eq!(join_and(&["A", "B"]), "A and B");
        assert_eq!(join_and(&["A", "B", "C"]), "A, B and C");
    }

    #[test]
    fn prefixes_respect_char_boundaries() {
        assert_eq!(prefix_chars("héllo", 2), "hé");
        assert_eq!(prefix_chars("hé", 5), "hé");
        assert_eq!(prefix_bytes("héllo", 2), "h");
        assert_eq!(prefix_bytes("héllo", 3), "hé");
        assert_eq!(prefix_bytes("hé", 10), "hé");
    }

    #[test]
    fn truncation_adds_the_ellipsis_past_the_limit() {
        assert_eq!(truncate("héllo", 5), "héllo");
        assert_eq!(truncate("héllo", 2), "hé…");
        assert_eq!(truncate_bytes("héllo", 6), "héllo");
        assert_eq!(truncate_bytes("héllo", 2), "h…");
        assert_eq!(excerpt("  hello  ", 5), "hello");
        assert_eq!(excerpt("  hello world ", 5), "hello…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("abcd", 3), "abc\n… (truncated)");
    }

    #[test]
    fn one_line_marks_cut_and_dropped_lines() {
        assert_eq!(one_line("short", 10), "short");
        assert_eq!(one_line("a long line", 6), "a long…");
        assert_eq!(one_line("first\nsecond", 10), "first…");
        assert_eq!(one_line("", 10), "");
    }

    #[test]
    fn times_read_at_a_glance() {
        assert_eq!(compact_ago(-5), "now");
        assert_eq!(compact_ago(59), "now");
        assert_eq!(compact_ago(300), "5m");
        assert_eq!(compact_ago(7_200), "2h");
        assert_eq!(compact_ago(172_800), "2d");
        assert_eq!(compact_ago(1_209_600), "2w");
        assert_eq!(compact_ended_ago(5), "now");
        assert_eq!(compact_ended_ago(7_200), "2h ago");
        assert_eq!(compact_ended_ago(90_000), "yesterday");
        assert_eq!(compact_ended_ago(200_000), "2d ago");
        assert_eq!(compact_until(30), "soon");
        assert_eq!(compact_until(300), "in 5m");
        assert_eq!(compact_until(1_209_600), "in 2w");
        use chrono::TimeZone as _;
        let local = |d, h| {
            Local
                .with_ymd_and_hms(2026, 6, d, h, 0, 0)
                .unwrap()
                .with_timezone(&Utc)
        };
        let now = local(10, 1);
        let ago = |secs| ago_long_at(now - chrono::Duration::seconds(secs), now);
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(300), "5 min ago");
        // Calendar days, not 24 h spans: 22:00 the day before is yesterday,
        // 23:00 two days before (26 h ago) is a date.
        assert_eq!(ago_long_at(local(9, 22), now), "yesterday");
        assert_eq!(ago_long_at(local(8, 23), now), "8 Jun");
        assert_eq!(ago_long_at(local(10, 0), local(10, 15)), "15 h ago");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1_536), "1.5 KB");
        assert_eq!(human_bytes(520 << 20), "520 MB");
        assert_eq!(human_bytes(3 << 20), "3 MB");
        assert_eq!(human_bytes(9_600 << 20), "9.4 GB");
        // Disk sizes read like a file manager's.
        assert_eq!(disk_bytes(512), "512 B");
        assert_eq!(disk_bytes(1_500), "1.5 KB");
        assert_eq!(disk_bytes(520_000_000), "520 MB");
        assert_eq!(disk_bytes(14_800_000_000), "15 GB");
        assert_eq!(disk_bytes(9_600_000_000), "9.6 GB");
        assert_eq!(duration_ms(65_000), "1m 05s");
        assert_eq!(human_tokens(950), "950");
        assert_eq!(human_tokens(12_345), "12.3k");
        assert_eq!(human_tokens(1_234_567), "1.2M");
    }

    #[test]
    fn counts_urls_and_names() {
        assert_eq!(count(0, "tool", "tools"), "0 tools");
        assert_eq!(count(1, "tool", "tools"), "1 tool");
        assert_eq!(count(3, "tool", "tools"), "3 tools");
        assert!(is_http_url("https://x") && is_http_url("http://x"));
        assert!(!is_http_url("ftp://x") && !is_http_url("HTTPS://x"));
        let names: Vec<_> = numbered("agent", "-").take(3).collect();
        assert_eq!(names, ["agent", "agent-2", "agent-3"]);
    }
}
