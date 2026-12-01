//! An in-memory controller that speaks `remote_protocol::noise`, for the
//! host's tests and the workspace's.

use remote_protocol::{
    HostId, NoiseKeypair, RelayKey,
    framing::{self, Reassembler},
    noise::{Handshake, Session, Side},
    pairing::{self, PairingOffer},
    rpc::{Call, ControllerMessage, HostMessage, PairRequest, PeerInfo, Request},
};

pub fn peer_info() -> PeerInfo {
    PeerInfo {
        name: "test".into(),
        version: "1".into(),
        platform: "ios".into(),
    }
}

pub fn hello() -> ControllerMessage {
    ControllerMessage::Hello {
        protocol: remote_protocol::PROTOCOL_VERSION,
        client: peer_info(),
        capabilities: Vec::new(),
    }
}

/// The phone's side of pairing, in memory.
pub struct Phone {
    pub noise: NoiseKeypair,
    pub relay: RelayKey,
    pub handshake: Option<Handshake>,
    session: Option<Session>,
    reassembler: Reassembler,
}

impl Phone {
    /// A paired phone after its `KK` handshake.
    pub fn connected(noise: NoiseKeypair, relay: RelayKey, session: Session) -> Self {
        Self {
            noise,
            relay,
            handshake: None,
            session: Some(session),
            reassembler: Reassembler::default(),
        }
    }

    /// Starts `KK` with the host: the first handshake message.
    pub fn dial(
        noise: &NoiseKeypair,
        host_public: &[u8; 32],
        host: &HostId,
    ) -> (Handshake, Vec<u8>) {
        let mut kk = Handshake::new(
            Side::SessionController {
                device: noise,
                host_public,
            },
            host,
        )
        .unwrap();
        let first = kk.write(b"").unwrap();
        (kk, first)
    }

    pub fn request(&mut self, id: u64, call: Call) -> Vec<Vec<u8>> {
        self.send(&ControllerMessage::Request(Request { id, call }))
    }

    pub fn scan(offer: &PairingOffer, secret: [u8; 32]) -> (Self, Vec<u8>) {
        let noise = NoiseKeypair::generate();
        let mut handshake = Handshake::new(
            Side::PairController {
                device: &noise,
                host_public: &offer.host_noise,
                secret: &secret,
            },
            &offer.host,
        )
        .unwrap();
        let first = handshake.write(b"").unwrap();
        let phone = Self {
            noise,
            relay: RelayKey::generate(),
            handshake: Some(handshake),
            session: None,
            reassembler: Reassembler::default(),
        };
        (phone, first)
    }

    /// Reads the host's handshake reply; the phone's confirmation code.
    pub fn finish(&mut self, reply: &[u8]) -> String {
        let mut handshake = self.handshake.take().unwrap();
        handshake.read(reply).unwrap();
        let code = pairing::confirmation_code(&handshake.handshake_hash());
        self.session = Some(handshake.into_session().unwrap());
        code
    }

    pub fn send(&mut self, message: &ControllerMessage) -> Vec<Vec<u8>> {
        let json = serde_json::to_vec(message).unwrap();
        let session = self.session.as_mut().unwrap();
        framing::split(&json)
            .iter()
            .map(|frame| session.seal(frame).unwrap())
            .collect()
    }

    pub fn pair_request(&mut self) -> Vec<Vec<u8>> {
        let request = ControllerMessage::Pair(PairRequest {
            protocol: remote_protocol::PROTOCOL_VERSION,
            client: peer_info(),
            device_name: "Jan’s iPhone".into(),
            relay_public: self.relay.public(),
        });
        self.send(&request)
    }

    pub fn receive(&mut self, frames: &[Vec<u8>]) -> Vec<HostMessage> {
        let session = self.session.as_mut().unwrap();
        frames
            .iter()
            .filter_map(|f| {
                let plain = session.open(f).unwrap();
                self.reassembler.push(&plain).unwrap()
            })
            .map(|json| serde_json::from_slice(&json).unwrap())
            .collect()
    }
}
