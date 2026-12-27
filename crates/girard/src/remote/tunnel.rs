//! Tunnels: a paired *Control* device's connections to servers on this
//! computer, such as an agent's `vite`. The device listens on its own
//! loopback and passes the bytes on, so pages, forms and WebSockets work as
//! they are.
//!
//! Only loopback is ever dialed, and never a port Girard itself listens on.
//! The device acknowledges what it handled, so a page faster than the
//! phone's network waits here rather than filling the relay's queue.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::channel::oneshot;
use remote_protocol::rpc::{self, ErrorCode, Reply, TUNNEL_CHUNK, TUNNEL_WINDOW};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};

use super::RemoteResult;

/// Most tunnels one device session has open: browsers open six per host,
/// and a page may use a few servers.
const MAX_TUNNELS: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

type Answer = oneshot::Sender<RemoteResult>;
/// Sends an event to the device session a tunnel belongs to.
pub type Send = Arc<dyn Fn(rpc::Event) + std::marker::Send + Sync>;

struct Tunnel {
    writes: mpsc::UnboundedSender<(Vec<u8>, Answer)>,
    /// Bytes that may still go to the device before it acknowledges some.
    window: Arc<Semaphore>,
    /// Whether the device spoke: until then it may not know the id yet.
    started: AtomicBool,
    task: tokio::task::JoinHandle<()>,
}

impl Tunnel {
    fn start(&self) {
        if !self.started.swap(true, Ordering::Relaxed) {
            self.window.add_permits(TUNNEL_WINDOW);
        }
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The open tunnels, by device session and id.
#[derive(Default)]
pub struct Tunnels {
    open: HashMap<(u32, u32), Tunnel>,
    last: u32,
}

fn gone() -> RemoteResult {
    Err((ErrorCode::NotFound, "This connection is closed.".into()))
}

/// The TCP ports open on this computer's loopback, with who listens.
/// Blocking.
pub fn listening() -> Vec<(u16, u32)> {
    let listeners = listeners::get_all().unwrap_or_else(|error| {
        tracing::warn!("listing the listening ports: {error}");
        Default::default()
    });
    listeners
        .into_iter()
        .filter(|l| {
            l.protocol == listeners::Protocol::TCP
                && l.state == listeners::SocketState::Listen
                && (l.socket.ip().is_loopback() || l.socket.ip().is_unspecified())
        })
        .map(|l| (l.socket.port(), l.process.pid))
        .collect()
}

/// Whether Girard, or its browser, listens on `port`. Blocking.
fn is_ours(port: u16) -> bool {
    let me = std::process::id();
    let exe = std::env::current_exe().ok();
    listeners::get_process_by_port(port, listeners::Protocol::TCP).is_ok_and(|process| {
        process.pid == me || exe.is_some_and(|exe| exe == std::path::Path::new(&process.path))
    })
}

async fn connect(port: u16) -> Result<TcpStream, (ErrorCode, String)> {
    let loopback: [IpAddr; 2] = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    for ip in loopback {
        let connecting = TcpStream::connect(SocketAddr::new(ip, port));
        if let Ok(Ok(stream)) = tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
            stream.set_nodelay(true).ok();
            return Ok(stream);
        }
    }
    Err((
        ErrorCode::Unavailable,
        format!("Nothing answers on port {port}."),
    ))
}

/// Passes bytes both ways until either side is done.
async fn run(
    id: u32,
    stream: TcpStream,
    mut writes: mpsc::UnboundedReceiver<(Vec<u8>, Answer)>,
    window: Arc<Semaphore>,
    send: Send,
) {
    let (mut reader, mut writer) = stream.into_split();
    let to_device = async {
        let mut buffer = vec![0; TUNNEL_CHUNK];
        loop {
            // Room for one byte is enough to read; more makes fewer events.
            let Ok(first) = window.acquire().await else {
                return;
            };
            first.forget();
            let room = 1 + window.forget_permits(TUNNEL_CHUNK - 1);
            let read = reader.read(&mut buffer[..room]).await.unwrap_or(0);
            window.add_permits(room - read);
            if read == 0 {
                return;
            }
            send(rpc::Event::TunnelData {
                id,
                data: buffer[..read].to_vec(),
            });
        }
    };
    let to_server = async {
        while let Some((data, answer)) = writes.recv().await {
            let written = writer.write_all(&data).await.is_ok();
            answer
                .send(if written { Ok(Reply::Done) } else { gone() })
                .ok();
            if !written {
                break;
            }
        }
        // The server may still be answering.
        std::future::pending::<()>().await
    };
    tokio::select! {
        () = to_device => {}
        () = to_server => {}
    }
    send(rpc::Event::TunnelClosed { id });
}

impl Tunnels {
    /// Connects device session `channel` to `port`, answering with the
    /// tunnel's id once it is connected.
    pub fn open(&mut self, channel: u32, port: u16, send: Send) -> oneshot::Receiver<RemoteResult> {
        let (reply, answer) = oneshot::channel();
        self.open.retain(|_, tunnel| !tunnel.task.is_finished());
        if self.open.keys().filter(|(c, _)| *c == channel).count() >= MAX_TUNNELS {
            reply
                .send(Err((
                    ErrorCode::Unavailable,
                    "Too many connections are open.".into(),
                )))
                .ok();
            return answer;
        }
        self.last = self.last.wrapping_add(1);
        let id = self.last;
        let (writes, queue) = mpsc::unbounded_channel();
        let window = Arc::new(Semaphore::new(0));
        let permits = window.clone();
        let task = crate::runtime::rt().spawn(async move {
            let ours = tokio::task::spawn_blocking(move || is_ours(port)).await;
            if ours.unwrap_or(true) {
                let message = "Girard itself uses this port.".to_string();
                reply.send(Err((ErrorCode::Forbidden, message))).ok();
                return;
            }
            match connect(port).await {
                Ok(stream) => {
                    if reply.send(Ok(Reply::Tunnel { id })).is_ok() {
                        run(id, stream, queue, permits, send).await;
                    }
                }
                Err(error) => {
                    reply.send(Err(error)).ok();
                }
            }
        });
        self.open.insert(
            (channel, id),
            Tunnel {
                writes,
                window,
                started: AtomicBool::new(false),
                task,
            },
        );
        answer
    }

    /// Hands `data` to the server, answered once it took it.
    pub fn write(
        &self,
        channel: u32,
        id: u32,
        data: Vec<u8>,
    ) -> Result<oneshot::Receiver<RemoteResult>, (ErrorCode, String)> {
        if data.len() > TUNNEL_CHUNK {
            return Err((ErrorCode::Invalid, "That is too much at once.".into()));
        }
        let closed = || {
            (
                ErrorCode::NotFound,
                "This connection is closed.".to_string(),
            )
        };
        let tunnel = self.open.get(&(channel, id)).ok_or_else(closed)?;
        tunnel.start();
        let (reply, answer) = oneshot::channel();
        tunnel.writes.send((data, reply)).map_err(|_| closed())?;
        Ok(answer)
    }

    /// The device handled `bytes` more.
    pub fn ack(&self, channel: u32, id: u32, bytes: u32) {
        let Some(tunnel) = self.open.get(&(channel, id)) else {
            return;
        };
        let started = tunnel.started.load(Ordering::Relaxed);
        tunnel.start();
        if started {
            // Never more than the whole window, whatever a device claims.
            let room = TUNNEL_WINDOW.saturating_sub(tunnel.window.available_permits());
            tunnel.window.add_permits(room.min(bytes as usize));
        }
    }

    pub fn close(&mut self, channel: u32, id: u32) {
        self.open.remove(&(channel, id));
    }

    /// The device session ended.
    pub fn close_channel(&mut self, channel: u32) {
        self.open.retain(|(c, _), _| *c != channel);
    }

    pub fn clear(&mut self) {
        self.open.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    type Events = mpsc::UnboundedReceiver<rpc::Event>;

    fn events() -> (Send, Events) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(move |event| drop(tx.send(event))), rx)
    }

    async fn soon<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), future)
            .await
            .expect("timed out")
    }

    /// A listener in this process is Girard's own, so tests connect past
    /// the check.
    fn tunnel(stream: TcpStream, send: Send) -> Tunnels {
        let mut tunnels = Tunnels::default();
        let (writes, queue) = mpsc::unbounded_channel();
        let window = Arc::new(Semaphore::new(0));
        let task = tokio::spawn(run(1, stream, queue, window.clone(), send));
        let started = AtomicBool::new(false);
        tunnels.open.insert(
            (7, 1),
            Tunnel {
                writes,
                window,
                started,
                task,
            },
        );
        tunnels
    }

    async fn pair(address: &str) -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(address).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (near, far) = tokio::join!(connect(port), listener.accept());
        (near.unwrap(), far.unwrap().0)
    }

    #[tokio::test]
    async fn passes_bytes_both_ways() {
        // Vite listens on `::1` alone on some systems.
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let (near, mut far) = pair(address).await;
            let (send, mut events) = events();
            let tunnels = tunnel(near, send);
            // Nothing is sent before the device speaks: it may not know the
            // id yet.
            far.write_all(b"early").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(events.try_recv().is_err());

            let answer = tunnels.write(7, 1, b"ping".to_vec()).unwrap();
            assert_eq!(soon(answer).await.unwrap(), Ok(Reply::Done));
            let mut got = [0; 4];
            soon(far.read_exact(&mut got)).await.unwrap();
            assert_eq!(&got, b"ping");
            assert_eq!(
                soon(events.recv()).await,
                Some(rpc::Event::TunnelData {
                    id: 1,
                    data: b"early".to_vec()
                })
            );
            // Another device session can't use it.
            assert!(tunnels.write(8, 1, vec![1]).is_err());
            drop(far);
            assert_eq!(
                soon(events.recv()).await,
                Some(rpc::Event::TunnelClosed { id: 1 })
            );
        }
    }

    #[tokio::test]
    async fn waits_for_the_device_to_keep_up() {
        let (near, mut far) = pair("127.0.0.1:0").await;
        let (send, mut events) = events();
        let mut tunnels = tunnel(near, send);
        let total = 3 * TUNNEL_WINDOW;
        let sending = tokio::spawn(async move {
            far.write_all(&vec![5; total]).await.ok();
            far
        });
        tunnels.ack(7, 1, 0);
        let mut got = 0;
        let mut drain = async |tunnels: &Tunnels, until: usize| {
            while got < until {
                if let Some(rpc::Event::TunnelData { data, .. }) = soon(events.recv()).await {
                    assert!(data.len() <= TUNNEL_CHUNK);
                    got += data.len();
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(events.try_recv().is_err(), "more than the window");
            assert_eq!(got, until);
            tunnels.ack(7, 1, u32::MAX);
        };
        drain(&tunnels, TUNNEL_WINDOW).await;
        drain(&tunnels, 2 * TUNNEL_WINDOW).await;
        drain(&tunnels, total).await;

        // Closing hangs up on the server.
        let mut far = soon(sending).await.unwrap();
        tunnels.close_channel(8);
        assert_eq!(tunnels.open.len(), 1);
        tunnels.close_channel(7);
        assert_eq!(soon(far.read(&mut [0; 1])).await.unwrap_or(0), 0);
    }

    #[tokio::test]
    async fn refuses_girards_own_ports_and_silent_ones() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(listening().contains(&(port, std::process::id())));
        let mut tunnels = Tunnels::default();
        let (send, _events) = events();
        let own = soon(tunnels.open(1, port, send.clone())).await.unwrap();
        assert_eq!(own.unwrap_err().0, ErrorCode::Forbidden);
        drop(listener);
        let silent = soon(tunnels.open(1, port, send)).await.unwrap();
        assert_eq!(silent.unwrap_err().0, ErrorCode::Unavailable);
        assert!(tunnels.write(1, 1, vec![0; TUNNEL_CHUNK + 1]).is_err());
    }
}
