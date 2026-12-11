//! Push notifications that only their device can read.
//!
//! The host seals a [`PushBody`] under the device's push key (given to it
//! at pairing) and hands the result to the relay, which sends it through
//! APNs. The app's Notification Service Extension opens it before showing
//! the notification; Apple and the relay see only the generic fallback.
//!
//! Sealed form, base64url in the APNs payload's `g` field:
//! `0x01 || nonce (12) || ChaCha20-Poly1305(key, nonce, aad = "girard-push/1", json)`.

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit as _,
    aead::{Aead as _, Payload},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const VERSION: u8 = 1;
pub const AAD: &[u8] = b"girard-push/1";
/// APNs payloads are at most 4 KiB; titles and text are cut well below that.
pub const MAX_TITLE: usize = 120;
pub const MAX_TEXT: usize = 180;
/// A longer request id is left out rather than cut, since a cut id names
/// nothing.
pub const MAX_REQUEST_ID: usize = 128;
/// APNs's limit on an alert's JSON payload.
pub const MAX_APNS_PAYLOAD: usize = 4096;
/// The most `seal` output a relay passes on. Base64 grows it by 4/3 in
/// `g`, so 2880 bytes are 3840 characters, which leaves room in
/// [`MAX_APNS_PAYLOAD`] for the generic alert. A full push seals to well
/// under this.
pub const MAX_SEALED: usize = 2880;
/// A relay or push service that delivers pushes for others serves
/// [`ForwardPush`] here, behind a shared bearer secret.
pub const FORWARD_PATH: &str = "/v1/push";
/// Set by a relay forwarding a push. A relay that would forward it again
/// refuses it instead (`forward_loop`), so a misconfigured chain that
/// comes back to itself ends at once.
pub const FORWARDED_HEADER: &str = "girard-forwarded";

/// What the notification says once opened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PushBody {
    pub session_id: String,
    pub project: String,
    pub title: String,
    pub kind: crate::rpc::AttentionKind,
    /// The card's request id, so the phone can answer it from the
    /// notification (`card.respond`) or open it; absent for errors,
    /// finished turns and review findings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// A short line such as the tool asking for permission; at most
    /// [`MAX_TEXT`] characters.
    pub text: String,
}

impl PushBody {
    /// Cuts the title and text to [`MAX_TITLE`] and [`MAX_TEXT`] characters,
    /// and drops a request id over [`MAX_REQUEST_ID`] bytes.
    pub fn trimmed(mut self) -> Self {
        if self
            .request_id
            .as_ref()
            .is_some_and(|id| id.len() > MAX_REQUEST_ID)
        {
            self.request_id = None;
        }
        cut(&mut self.title, MAX_TITLE);
        cut(&mut self.project, MAX_TITLE);
        cut(&mut self.text, MAX_TEXT);
        self
    }
}

fn cut(text: &mut String, chars: usize) {
    if let Some((ix, _)) = text.char_indices().nth(chars) {
        text.truncate(ix);
    }
}

/// `POST /v1/push`: a sealed push handed to a service that holds the APNs
/// key, so a self-hosted relay doesn't need it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ForwardPush {
    /// The device's APNs token, hex.
    pub apns_token: String,
    /// [`seal`] output, at most [`MAX_SEALED`] bytes.
    #[serde(with = "crate::b64_serde")]
    #[schemars(with = "String")]
    pub sealed: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapse_id: Option<String>,
}

/// The answer to a [`ForwardPush`]: whether APNs took it and, if not, why
/// (an APNs reason such as `BadDeviceToken` or `Unregistered`, or one of
/// the relay's own).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ForwardResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub fn seal(key: &[u8; 32], body: &PushBody) -> Result<Vec<u8>> {
    let mut nonce = [0; 12];
    crate::random(&mut nonce);
    seal_with_nonce(key, &nonce, body)
}

#[doc(hidden)]
pub fn seal_with_nonce(key: &[u8; 32], nonce: &[u8; 12], body: &PushBody) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(body)?;
    let cipher = ChaCha20Poly1305::new(key.into());
    let sealed = cipher
        .encrypt(
            nonce.into(),
            Payload {
                msg: &json,
                aad: AAD,
            },
        )
        .map_err(|_| Error::Decrypt)?;
    Ok([&[VERSION][..], nonce, &sealed].concat())
}

pub fn open(key: &[u8; 32], sealed: &[u8]) -> Result<PushBody> {
    let (&version, rest) = sealed.split_first().ok_or(Error::Malformed("push"))?;
    if version != VERSION || rest.len() < 12 {
        return Err(Error::Malformed("push"));
    }
    let (nonce, ciphertext) = rest.split_at(12);
    let nonce: &[u8; 12] = nonce.try_into().unwrap();
    let cipher = ChaCha20Poly1305::new(key.into());
    let json = cipher
        .decrypt(
            nonce.into(),
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map_err(|_| Error::Decrypt)?;
    Ok(serde_json::from_slice(&json)?)
}

/// The APNs request body for a sealed push: a generic alert, marked
/// mutable so the extension can replace it with the opened text.
pub fn apns_payload(sealed: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "aps": {
            "alert": { "title": "Girard", "body": "Something needs you" },
            "mutable-content": 1,
            "sound": "default",
        },
        "g": crate::b64(sealed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::AttentionKind;

    fn body() -> PushBody {
        PushBody {
            session_id: "s1".into(),
            project: "girard".into(),
            title: "Fix login".into(),
            kind: AttentionKind::Permission,
            request_id: Some("toolu_1".into()),
            text: "Bash: cargo test".into(),
        }
    }

    #[test]
    fn sealed_pushes_open_with_their_key_only() {
        let sealed = seal(&[5; 32], &body()).unwrap();
        assert_eq!(open(&[5; 32], &sealed).unwrap(), body());
        assert!(open(&[6; 32], &sealed).is_err());
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(open(&[5; 32], &tampered).is_err());
    }

    #[test]
    fn text_is_cut_on_a_character_boundary() {
        let long = PushBody {
            text: "é".repeat(500),
            ..body()
        }
        .trimmed();
        assert_eq!(long.text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn an_overlong_request_id_is_dropped_not_cut() {
        let long = PushBody {
            request_id: Some("r".repeat(MAX_REQUEST_ID + 1)),
            ..body()
        }
        .trimmed();
        assert_eq!(long.request_id, None);
    }

    #[test]
    fn a_body_without_a_request_id_still_opens() {
        let json = br#"{"session_id":"s1","project":"girard","title":"Fix login","kind":"error","text":"Failed"}"#;
        let body: PushBody = serde_json::from_slice(json).unwrap();
        assert_eq!(body.request_id, None);
        assert_eq!(serde_json::to_vec(&body).unwrap(), json);
    }

    #[test]
    fn a_full_push_fits_in_apns() {
        let big = PushBody {
            title: "é".repeat(500),
            project: "é".repeat(500),
            text: "é".repeat(500),
            request_id: Some("r".repeat(MAX_REQUEST_ID)),
            ..body()
        }
        .trimmed();
        assert!(big.request_id.is_some());
        let sealed = seal(&[5; 32], &big).unwrap();
        assert!(sealed.len() <= MAX_SEALED);
        let payload = apns_payload(&sealed);
        assert!(serde_json::to_vec(&payload).unwrap().len() < MAX_APNS_PAYLOAD);
    }

    #[test]
    fn the_largest_sealed_push_fits_in_apns() {
        let largest = serde_json::to_vec(&apns_payload(&[0xff; MAX_SEALED])).unwrap();
        assert!(largest.len() <= MAX_APNS_PAYLOAD, "{}", largest.len());
    }
}
