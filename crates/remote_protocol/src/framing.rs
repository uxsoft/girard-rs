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
///
/// A message over [`MAX_MESSAGE`] is refused once with [`Error::TooLarge`],
/// and the rest of its frames are dropped up to its last one, so the session
/// carries on with the next message. A malformed frame (empty, or with an
/// unknown flag) means the peer is broken: it is refused with
/// [`Error::Malformed`] and so is every frame after it, so callers must close
/// the session.
#[derive(Default)]
pub struct Reassembler {
    buf: Vec<u8>,
    state: State,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Collecting,
    /// Dropping an oversized message's frames up to its last one.
    Discarding,
    Broken,
}

impl Reassembler {
    /// Adds one opened frame; returns the message it completes.
    pub fn push(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.state == State::Broken {
            return Err(Error::Malformed("frame after a malformed frame"));
        }
        let Some((&flag, data)) = frame
            .split_first()
            .filter(|(f, _)| matches!(**f, LAST | MORE))
        else {
            self.buf = Vec::new();
            self.state = State::Broken;
            return Err(Error::Malformed("frame"));
        };
        if self.state == State::Discarding {
            if flag == LAST {
                self.state = State::Collecting;
            }
            return Ok(None);
        }
        if self.buf.len() + data.len() > MAX_MESSAGE {
            self.buf = Vec::new();
            if flag == MORE {
                self.state = State::Discarding;
            }
            return Err(Error::TooLarge);
        }
        self.buf.extend_from_slice(data);
        Ok((flag == LAST).then(|| std::mem::take(&mut self.buf)))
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
    fn a_malformed_frame_breaks_the_stream() {
        for bad in [&[][..], &[7, b'a', b'b', b'c'][..]] {
            let mut r = Reassembler::default();
            assert!(r.push(&[MORE, b'x']).unwrap().is_none());
            assert!(matches!(r.push(bad), Err(Error::Malformed(_))));
            // Nothing of the broken stream comes out later.
            assert!(r.push(&[LAST, b'{', b'}']).is_err());
        }
    }

    #[test]
    fn an_oversized_message_is_dropped_whole() {
        let more = [&[MORE][..], &vec![0; MAX_CHUNK]].concat();
        let last = [LAST, 1, 1, 1];
        let mut r = Reassembler::default();
        let frames_to_fill = MAX_MESSAGE / MAX_CHUNK;
        for _ in 0..frames_to_fill {
            assert_eq!(r.push(&more).unwrap(), None);
        }
        assert!(matches!(r.push(&more), Err(Error::TooLarge)));
        // The rest of that message, its last frame included, is dropped...
        assert_eq!(r.push(&more).unwrap(), None);
        assert_eq!(r.push(&last).unwrap(), None);
        // ...and the next message comes through whole.
        assert_eq!(r.push(&[LAST, b'o', b'k']).unwrap(), Some(b"ok".to_vec()));
    }

    #[test]
    fn an_oversized_last_frame_needs_no_discarding() {
        let mut r = Reassembler::default();
        let more = [&[MORE][..], &vec![0; MAX_CHUNK]].concat();
        for _ in 0..MAX_MESSAGE / MAX_CHUNK {
            r.push(&more).unwrap();
        }
        let last = [&[LAST][..], &vec![0; MAX_CHUNK]].concat();
        assert!(matches!(r.push(&last), Err(Error::TooLarge)));
        assert_eq!(r.push(&[LAST, b'o', b'k']).unwrap(), Some(b"ok".to_vec()));
    }
}
