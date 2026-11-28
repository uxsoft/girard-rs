//! Splitting messages into Noise-sized frames.
//!
//! Each frame's plaintext is one flag byte and up to [`MAX_CHUNK`] bytes of
//! the message: `0x01` marks the last frame, `0x00` one that more follow.
//! A session carries one message at a time in order, so frames need no ids.

use crate::{Error, Result, noise::MAX_PLAINTEXT};

pub const LAST: u8 = 0x01;
pub const MORE: u8 = 0x00;
pub const MAX_CHUNK: usize = MAX_PLAINTEXT - 1;
/// The largest message either side accepts once reassembled.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// The frame plaintexts for `message`, each to be sealed in turn.
pub fn split(message: &[u8]) -> Vec<Vec<u8>> {
    split_at(message, MAX_CHUNK)
}

pub(crate) fn split_at(message: &[u8], chunk: usize) -> Vec<Vec<u8>> {
    if message.is_empty() {
        return vec![vec![LAST]];
    }
    let count = message.len().div_ceil(chunk);
    message
        .chunks(chunk)
        .enumerate()
        .map(|(ix, part)| {
            let flag = if ix + 1 == count { LAST } else { MORE };
            [&[flag][..], part].concat()
        })
        .collect()
}

/// Collects frame plaintexts back into messages.
#[derive(Default)]
pub struct Reassembler {
    buf: Vec<u8>,
}

impl Reassembler {
    /// Adds one opened frame; returns the message it completes.
    pub fn push(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>> {
        let (&flag, data) = frame.split_first().ok_or(Error::Malformed("frame"))?;
        if self.buf.len() + data.len() > MAX_MESSAGE {
            self.buf.clear();
            return Err(Error::TooLarge);
        }
        self.buf.extend_from_slice(data);
        match flag {
            LAST => Ok(Some(std::mem::take(&mut self.buf))),
            MORE => Ok(None),
            _ => Err(Error::Malformed("frame flag")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(message: &[u8]) -> Vec<u8> {
        let mut r = Reassembler::default();
        let frames = split(message);
        let (last, rest) = frames.split_last().unwrap();
        for frame in rest {
            assert!(frame.len() <= MAX_PLAINTEXT);
            assert_eq!(r.push(frame).unwrap(), None);
        }
        r.push(last).unwrap().unwrap()
    }

    #[test]
    fn messages_survive_splitting_at_every_boundary() {
        for len in [0, 1, MAX_CHUNK - 1, MAX_CHUNK, MAX_CHUNK + 1, 3 * MAX_CHUNK] {
            let message: Vec<u8> = (0..len).map(|i| i as u8).collect();
            assert_eq!(round_trip(&message), message, "length {len}");
        }
        assert_eq!(split(&vec![0; MAX_CHUNK]).len(), 1);
        assert_eq!(split(&vec![0; MAX_CHUNK + 1]).len(), 2);
    }

    #[test]
    fn oversized_messages_and_bad_flags_are_refused() {
        let mut r = Reassembler::default();
        assert!(r.push(&[]).is_err());
        assert!(r.push(&[7, 1]).is_err());
        let big = vec![MORE; MAX_CHUNK + 1];
        let mut r = Reassembler::default();
        let err = (0..=MAX_MESSAGE / MAX_CHUNK).find_map(|_| r.push(&big).err());
        assert!(matches!(err, Some(Error::TooLarge)));
    }
}
