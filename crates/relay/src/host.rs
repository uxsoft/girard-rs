//! `GET /v1/host`: one socket per host, carrying all its controllers.

use std::{sync::Arc, time::Duration};

use axum::extract::ws::{Message, WebSocket};
use remote_protocol::relay::{AuthRole, ClientMessage, MAX_HOST_FRAME, RelayError, RelayMessage};

use crate::{
    conn::{Event, Socket},
    log::short_id,
    state::Relay,
};

pub async fn run(relay: Arc<Relay>, ws: WebSocket) {
    let limits = &relay.config.limits;
    let (mut socket, conn) = Socket::new(ws, limits, MAX_HOST_FRAME);
    let timeout = Duration::from_secs(limits.auth_timeout_secs);
    let Ok((id, _, _)) = socket.authenticate(AuthRole::Host, None, timeout).await else {
        tracing::debug!("host refused: unauthorized");
        return;
    };
    let host = short_id(id.as_str());
    let generation = match relay.register_host(&id, conn.clone()) {
        Ok(generation) => generation,
        Err(code) => {
            tracing::info!(%host, ?code, "host refused");
            let _ = socket.refuse::<()>(code).await;
            return;
        }
    };
    if socket.send(&RelayMessage::Ready).await.is_ok() {
        tracing::info!(%host, "host ready");
        while let Ok(event) = socket.next().await {
            match event {
                Event::Text(text) => match serde_json::from_str::<ClientMessage>(&text) {
                    Ok(ClientMessage::Allow { devices, pairing }) => {
                        relay.set_allow(&id, generation, devices, pairing);
                    }
                    Ok(ClientMessage::Close { channel }) => {
                        relay.host_close(&id, generation, channel);
                    }
                    Ok(ClientMessage::Push { id: push, .. }) => {
                        let result = RelayMessage::PushResult {
                            id: push,
                            ok: false,
                            reason: Some("push_unavailable".into()),
                        };
                        if socket.send(&result).await.is_err() {
                            break;
                        }
                    }
                    Ok(ClientMessage::Unknown) => {}
                    Ok(ClientMessage::AuthHost { .. } | ClientMessage::AuthController { .. })
                    | Err(_) => {
                        let _ = socket.refuse::<()>(RelayError::Protocol).await;
                        break;
                    }
                },
                Event::Binary(frame) => {
                    // `channel (u32 BE) || Noise message`, as `HostData`;
                    // the message is passed on without copying.
                    let Some(channel) = frame.get(..4) else {
                        let _ = socket.refuse::<()>(RelayError::Protocol).await;
                        break;
                    };
                    let channel = u32::from_be_bytes(channel.try_into().unwrap());
                    relay.to_controller(
                        &id,
                        generation,
                        channel,
                        Message::Binary(frame.slice(4..)),
                    );
                }
            }
        }
    }
    relay.remove_host(&id, generation);
    tracing::info!(%host, "host gone");
}
