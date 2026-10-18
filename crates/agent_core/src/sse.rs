//! Byte-oriented framing for streamed HTTP bodies (`text/event-stream` and
//! newline-delimited JSON). Decodes only complete lines: network chunks can
//! end inside a UTF-8 codepoint.

/// Splits a byte stream into lines, without their `\n` or `\r\n`.
#[derive(Default)]
pub struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    /// Feeds `bytes`; returns the lines they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let Some(end) = self.pending.iter().rposition(|b| *b == b'\n') else {
            return Vec::new();
        };
        let complete: Vec<u8> = self.pending.drain(..=end).collect();
        complete[..complete.len() - 1]
            .split(|b| *b == b'\n')
            .map(|line| {
                String::from_utf8_lossy(line)
                    .trim_end_matches('\r')
                    .to_owned()
            })
            .collect()
    }
}

/// Splits a `text/event-stream` body into the data of its events.
#[derive(Default)]
pub struct Events {
    lines: Lines,
    data: Vec<String>,
}

impl Events {
    /// Feeds `bytes`; returns the data of each event they complete, its
    /// `data:` lines joined with `\n`.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for line in self.lines.push(bytes) {
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data
                    .push(data.strip_prefix(' ').unwrap_or(data).to_string());
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_every_byte_boundary_and_retains_partial_lines() {
        let wire = "data: 🙂\r\n\r\ndata: é\n";
        for split in 0..=wire.len() {
            let mut lines = Lines::default();
            let mut result = lines.push(&wire.as_bytes()[..split]);
            result.extend(lines.push(&wire.as_bytes()[split..]));
            assert_eq!(result, ["data: 🙂", "", "data: é"]);
            assert!(lines.push(b"data: pending").is_empty());
            assert_eq!(lines.push(b"\n"), ["data: pending"]);
        }
    }

    #[test]
    fn splits_events_across_chunks() {
        let mut events = Events::default();
        assert!(events.push(b"event: message\r\ndata: {\"a\"").is_empty());
        assert_eq!(events.push(b":1}\r\n\r\ndata: x\n"), ["{\"a\":1}"]);
        assert_eq!(events.push(b"data: y\n\n"), ["x\ny"]);
    }
}
