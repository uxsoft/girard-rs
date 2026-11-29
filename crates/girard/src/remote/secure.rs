//! One controller channel's encrypted session once its handshake is done:
//! messages framed and sealed for sending, frames opened and reassembled.

use remote_protocol::{framing, noise::Session, rpc::HostMessage};

/// What a channel's handshake or session asks the socket to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// A binary frame for `channel`.
    Frame { channel: u32, message: Vec<u8> },
    /// Ask the relay to drop `channel`.
    Close(u32),
}

pub struct Secure {
    pub channel: u32,
    session: Session,
    reassembler: framing::Reassembler,
}

/// What an opened frame came to.
pub enum Opened {
    /// More frames to come.
    Partial,
    Message(Vec<u8>),
    /// Too large: skipped, the session carries on.
    Skipped,
    /// The peer is broken or tampered with: close the channel.
    Broken,
}

impl Secure {
    pub fn new(channel: u32, session: Session) -> Self {
        Self {
            channel,
            session,
            reassembler: framing::Reassembler::default(),
        }
    }

    /// `message` as sealed frames.
    pub fn send(&mut self, message: &HostMessage) -> Vec<Out> {
        let json = match serde_json::to_vec(message) {
            Ok(json) => json,
            Err(err) => {
                tracing::warn!("remote: encoding a message: {err}");
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for frame in framing::split(&json) {
            match self.session.seal(&frame) {
                Ok(message) => out.push(Out::Frame {
                    channel: self.channel,
                    message,
                }),
                Err(err) => {
                    tracing::warn!("remote: sealing a frame: {err}");
                    return vec![Out::Close(self.channel)];
                }
            }
        }
        out
    }

    pub fn open(&mut self, ciphertext: &[u8]) -> Opened {
        let Ok(frame) = self.session.open(ciphertext) else {
            return Opened::Broken;
        };
        match self.reassembler.push(&frame) {
            Ok(Some(message)) => Opened::Message(message),
            Ok(None) => Opened::Partial,
            Err(remote_protocol::Error::TooLarge) => Opened::Skipped,
            Err(_) => Opened::Broken,
        }
    }
}
