//! `GET /v1/connect/{host_id}`: one socket per controller session, spliced
//! onto a channel of its host's socket.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::extract::ws::{Message, WebSocket};
use remote_protocol::{
    DeviceId, HostId,
    relay::{AuthRole, ClientMessage, MAX_CONTROLLER_FRAME, Peer, RelayError, RelayMessage},
};

use crate::{
    conn::{Event, Socket},
    log::short_id,
    state::Relay,
};

pub async fn run(relay: Arc<Relay>, ws: WebSocket, host_id: String) {
    let limits = &relay.config.limits;
    let (mut socket, conn) = Socket::new(ws, limits, MAX_CONTROLLER_FRAME);
    let id = HostId(host_id);
    let host = short_id(id.as_str());
    let timeout = Duration::from_secs(limits.auth_timeout_secs);
    let Ok((_, relay_public, token)) = socket
        .authenticate(AuthRole::Controller, Some(&id), timeout)
        .await
    else {
        tracing::debug!(%host, "controller refused: unauthorized");
        return;
    };
    let device = short_id(DeviceId::from_relay_public(&relay_public).as_str());
    let opened = relay.open_channel(&id, relay_public, token, unix_now(), conn.clone());
    let channel = match opened {
        Ok(channel) => channel,
        Err(code) => {
            tracing::info!(%host, %device, ?code, "controller refused");
            let _ = socket.refuse::<()>(code).await;
            return;
        }
    };
    let opened = RelayMessage::Opened {
        channel: channel.channel,
        peer: Peer {
            relay_public,
            pairing: channel.pairing,
        },
    };
    if !channel.host.send_control(&opened).await {
        // The host is gone or too slow to be told: it never learns of this
        // channel, so the controller is refused as if it were offline.
        relay.close_channel(&id, channel.generation, channel.channel);
        tracing::info!(%host, %device, "controller refused: host not reachable");
        let _ = socket.refuse::<()>(RelayError::Unavailable).await;
        return;
    }
    tracing::info!(%host, %device, channel = channel.channel, "channel opened");
    if socket.send(&RelayMessage::Ready).await.is_ok() {
        while let Ok(event) = socket.next().await {
            match event {
                Event::Binary(message) => {
                    let mut frame = Vec::with_capacity(4 + message.len());
                    frame.extend_from_slice(&channel.channel.to_be_bytes());
                    frame.extend_from_slice(&message);
                    // Waits while the host's queue is full, so a burst slows
                    // only this controller rather than dropping the host.
                    if !channel.host.send(Message::Binary(frame.into())).await {
                        break;
                    }
                }
                Event::Text(text) => match serde_json::from_str::<ClientMessage>(&text) {
                    Ok(ClientMessage::Unknown) => {}
                    _ => {
                        let _ = socket.refuse::<()>(RelayError::Protocol).await;
                        break;
                    }
                },
            }
        }
    }
    if let Some(host_conn) = relay.close_channel(&id, channel.generation, channel.channel) {
        host_conn
            .send_control(&RelayMessage::Closed {
                channel: channel.channel,
            })
            .await;
    }
    tracing::info!(%host, %device, channel = channel.channel, "channel closed");
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
