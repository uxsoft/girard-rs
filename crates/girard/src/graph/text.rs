//! Turning what Graph returns into text agents read well: mail and chat
//! bodies from HTML, meeting transcripts from WebVTT, capped in size.

/// The longest body or file text a tool returns, in characters.
pub const MAX_TEXT_CHARS: usize = 40_000;

/// `text` cut to `max` characters, saying how much was left out.
pub fn cap(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n… [{} more characters left out]", count - max)
}

/// The readable text of an HTML body: tags dropped, blocks on lines of
/// their own, entities decoded, runs of blank lines collapsed.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    // Skipped whole, contents included.
    let mut skip_until: Option<&str> = None;
    while let Some(lt) = rest.find('<') {
        if skip_until.is_none() {
            out.push_str(&decode_entities(&rest[..lt]));
        }
        rest = &rest[lt..];
        let Some(gt) = rest.find('>') else {
            rest = "";
            break;
        };
        let tag = rest[1..gt].trim().to_ascii_lowercase();
        rest = &rest[gt + 1..];
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_string();
        if let Some(end) = skip_until {
            if tag.starts_with('/') && name == end {
                skip_until = None;
            }
            continue;
        }
        match name.as_str() {
            "style" | "script" | "head" | "title" if !tag.starts_with('/') => {
                skip_until = Some(match name.as_str() {
                    "style" => "style",
                    "script" => "script",
                    "head" => "head",
                    _ => "title",
                });
            }
            "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "blockquote" | "table" | "ul" | "ol" | "hr" => {
                if name == "li" && !tag.starts_with('/') {
                    out.push_str("\n• ");
                } else {
                    out.push('\n');
                }
            }
            "td" | "th" if tag.starts_with('/') => out.push('\t'),
            _ => {}
        }
    }
    if skip_until.is_none() {
        out.push_str(&decode_entities(rest));
    }
    tidy(&out)
}

/// Lines trimmed at the end, no more than one blank line in a row.
fn tidy(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.replace('\u{a0}', " ");
        let line = line.trim_end();
        if line.trim().is_empty() {
            if lines.last().is_some_and(|l| l.is_empty()) || lines.is_empty() {
                continue;
            }
            lines.push(String::new());
        } else {
            lines.push(line.trim_start_matches([' ', '\t']).to_string());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.replace(['\r', '\n'], " ");
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let end = rest.find(';').filter(|e| *e <= 10);
        let decoded = end.and_then(|end| {
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ => entity
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.replace(['\r', '\n'], " ")
}

/// A Teams transcript (WebVTT, `<v Speaker>` voice tags) as one line per
/// turn: `[00:12:04] Eva: …`, consecutive cues of one speaker joined.
pub fn vtt_to_text(vtt: &str) -> String {
    let mut turns: Vec<(String, String, String)> = Vec::new();
    let mut start = String::new();
    for line in vtt.lines() {
        let line = line.trim();
        if line.is_empty() || line == "WEBVTT" || line.starts_with("NOTE") {
            continue;
        }
        if let Some((from, _)) = line.split_once("-->") {
            start = from.trim().split('.').next().unwrap_or("").to_string();
            continue;
        }
        let (speaker, said) = match line.strip_prefix("<v ") {
            Some(voiced) => match voiced.split_once('>') {
                Some((speaker, said)) => (speaker.trim().to_string(), said),
                None => (String::new(), voiced),
            },
            None => (String::new(), line),
        };
        let said = said.replace("</v>", "");
        let said = said.trim();
        if said.is_empty() {
            continue;
        }
        let speaker = if speaker.is_empty() {
            turns.last().map(|t| t.1.clone()).unwrap_or_default()
        } else {
            speaker
        };
        match turns.last_mut() {
            Some(last) if last.1 == speaker => {
                last.2.push(' ');
                last.2.push_str(said);
            }
            _ => turns.push((start.clone(), speaker, said.to_string())),
        }
    }
    turns
        .into_iter()
        .map(|(at, speaker, said)| match speaker.as_str() {
            "" => format!("[{at}] {said}"),
            speaker => format!("[{at}] {speaker}: {said}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_bodies_become_text() {
        let html = "<html><head><style>p{color:red}</style></head><body><p>Hi&nbsp;Martin,</p>\
<p>We can start on <b>11&nbsp;January</b> &amp; run six weeks.</p><ul><li>One</li><li>Two</li></ul>\
<br><br><br><div>Best,<br>Jan</div></body></html>";
        assert_eq!(
            html_to_text(html),
            "Hi Martin,\nWe can start on 11 January & run six weeks.\n• One\n• Two\n\nBest,\nJan"
        );
        assert_eq!(html_to_text("a &#233; &#xe9; &bogus b"), "a é é &bogus b");
    }

    #[test]
    fn transcripts_join_turns() {
        let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\n<v Eva Svobodová>Good morning.</v>\n\n\
00:00:04.500 --> 00:00:06.000\n<v Eva Svobodová>Let's start.</v>\n\n\
00:00:07.000 --> 00:00:09.000\n<v Petr>Sure.</v>\n";
        assert_eq!(
            vtt_to_text(vtt),
            "[00:00:01] Eva Svobodová: Good morning. Let's start.\n[00:00:07] Petr: Sure."
        );
    }

    #[test]
    fn caps_long_text() {
        assert_eq!(cap("abc", 5), "abc");
        assert_eq!(cap("abcdef", 3), "abc\n… [3 more characters left out]");
    }
}
