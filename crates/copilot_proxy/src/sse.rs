//! Byte-oriented line framing shared by the Chat Completions translators.
//! Decode only complete lines: network chunks can end inside a UTF-8 codepoint.
#[derive(Default)]
pub(crate) struct Lines {
    pending: Vec<u8>,
}

impl Lines {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<String> {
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
}
