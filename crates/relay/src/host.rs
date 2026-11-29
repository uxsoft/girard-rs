//! `GET /v1/host`: one socket per host, carrying all its controllers.

use std::{sync::Arc, time::Duration};

use axum::extract::ws::{Message, WebSocket};
use remote_protocol::{
    push::ForwardPush,
    relay::{AuthRole, ClientMessage, MAX_HOST_FRAME, RelayError, RelayMessage},
};

use crate::{
    conn::{Event, Socket},
    log::short_id,
    push::RATE_LIMITED,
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
                        if relay.host_close(&id, generation, channel)
                            && socket
                                .send(&RelayMessage::Closed { channel })
                                .await
                                .is_err()
                        {
                            break;
                        }
                    }
                    Ok(ClientMessage::Push {
                        id: push,
                        apns_token,
                        sealed,
                        collapse_id,
                    }) => {
                        let request = ForwardPush {
                            apns_token,
                            sealed,
                            collapse_id,
                        };
                        // A push nobody would be asked about is answered
                        // here, and doesn't count against the host's limit.
                        let refusal = relay.pusher.check(&request).err().or_else(|| {
                            (!relay.pushes.allow(&id, limits.pushes_per_host_minute))
                                .then(|| RATE_LIMITED.to_string())
                        });
                        if let Some(reason) = refusal {
                            let result = RelayMessage::PushResult {
                                id: push,
                                ok: false,
                                reason: Some(reason),
                            };
                            if socket.send(&result).await.is_err() {
                                break;
                            }
                            continue;
                        }
                        // Delivery takes a round trip to APNs; the host's
                        // frames keep flowing meanwhile, and the result
                        // goes through its queue.
                        let (relay, conn, host) = (relay.clone(), conn.clone(), host.clone());
                        tokio::spawn(async move {
                            let outcome = relay.pusher.send(&request).await;
                            if let Err(reason) = &outcome {
                                tracing::info!(%host, %reason, "push failed");
                            }
                            let reason = outcome.err();
                            conn.send_control(&RelayMessage::PushResult {
                                id: push,
                                ok: reason.is_none(),
                                reason,
                            })
                            .await;
                        });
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
                    // A full controller queue holds this host back, up to
                    // the write timeout, after which that controller is
                    // dropped; a channel that has just closed is skipped.
                    if let Some(controller) = relay.controller(&id, generation, channel) {
                        controller.send(Message::Binary(frame.slice(4..))).await;
                    }
                }
            }
        }
    }
    relay.remove_host(&id, generation);
    tracing::info!(%host, "host gone");
}
