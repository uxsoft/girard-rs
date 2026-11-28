//! `girard-relay --healthcheck`: the container's health check. The image
//! has no shell or curl, so the binary asks its own `/healthz`.

use std::{
    io::{Read as _, Write as _},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};

/// The whole exchange's budget, inside the image's 5 s health check
/// timeout, so a stalled relay fails with this check's own message rather
/// than Docker killing it.
const BUDGET: Duration = Duration::from_secs(4);

/// Asks the relay listening on `bind` for `/healthz` and succeeds on a 200.
/// An unspecified bind address (`0.0.0.0`, `::`) is reached on loopback.
pub fn healthcheck(bind: SocketAddr) -> Result<()> {
    let deadline = Instant::now() + BUDGET;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .context("/healthz didn't answer in time")
    };
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let addr = SocketAddr::new(ip, bind.port());
    let mut stream = TcpStream::connect_timeout(&addr, left()?)
        .with_context(|| format!("connecting to {addr}"))?;
    stream.set_write_timeout(Some(left()?))?;
    stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    // Each read gets only what's left of the budget, so a relay that
    // trickles bytes can't stretch the check past it.
    let mut response = Vec::new();
    let mut chunk = [0; 1024];
    while response.len() < 4096 {
        stream.set_read_timeout(Some(left()?))?;
        match stream.read(&mut chunk).context("reading /healthz")? {
            0 => break,
            n => response.extend_from_slice(&chunk[..n]),
        }
    }
    let response = String::from_utf8_lossy(&response);
    let status = response.lines().next().unwrap_or_default();
    match status.split_whitespace().collect::<Vec<_>>().as_slice() {
        [version, "200", ..] if version.starts_with("HTTP/1.") => Ok(()),
        _ => bail!("/healthz answered {status:?}"),
    }
}
