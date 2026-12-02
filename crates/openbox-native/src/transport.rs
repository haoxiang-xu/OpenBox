//! Byte-bounded loopback relay for one model HTTP exchange.
//!
//! genai 0.7.6 reads a non-streaming provider body with `reqwest::Response::text()`
//! before returning, and reqwest exposes no hook on that read. Bounding the decoded
//! JSON afterwards still lets a misbehaving provider make us buffer an arbitrary body.
//! This relay sits on the wire instead: genai connects to a private ephemeral loopback
//! port, the relay forwards exactly one connection to the configured endpoint, and it
//! drops both sockets the moment either direction would cross its byte budget. Nothing
//! past the budget is buffered or forwarded, so genai's read fails with a short body.
//!
//! The relay owns at most one accepted connection and lives no longer than its
//! `Relay` value: dropping it (request finished, failed or cancelled) aborts the task
//! and closes every socket. It does not interpret HTTP and adds no retry.

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};

const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CHUNK: usize = 16 * 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Wire bytes the client may send upstream (request line, headers and body).
    pub request: usize,
    /// Wire bytes the upstream may send back (status line, headers, framing and body).
    pub response: usize,
}

pub(crate) struct Relay {
    addr: SocketAddr,
    response_exceeded: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Relay {
    pub(crate) async fn start(upstream: SocketAddr, limits: Limits) -> io::Result<Self> {
        let local = if upstream.is_ipv4() {
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
        } else {
            SocketAddr::from((Ipv6Addr::LOCALHOST, 0))
        };
        let listener = TcpListener::bind(local).await?;
        let addr = listener.local_addr()?;
        let response_exceeded = Arc::new(AtomicBool::new(false));
        let flag = response_exceeded.clone();
        let task = tokio::spawn(async move {
            // One connection only. A non-loopback peer cannot reach a loopback
            // listener, but check anyway rather than rely on the bind address.
            let Ok((client, peer)) = listener.accept().await else {
                return;
            };
            drop(listener);
            if !peer.ip().is_loopback() {
                return;
            }
            let Ok(Ok(server)) =
                timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(upstream)).await
            else {
                return;
            };
            if relay(client, server, limits).await == Some(Direction::Response) {
                flag.store(true, Ordering::SeqCst);
            }
        });
        Ok(Self {
            addr,
            response_exceeded,
            task,
        })
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// True once the upstream tried to send more than `Limits::response` bytes.
    /// The relay records this before it closes the client socket.
    pub(crate) fn response_exceeded(&self) -> bool {
        self.response_exceeded.load(Ordering::SeqCst)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Direction {
    Request,
    Response,
}

enum Pump {
    Eof,
    OverLimit,
    Failed,
}

/// Returns the direction that crossed its limit, if any. Both sockets close on return.
async fn relay(client: TcpStream, server: TcpStream, limits: Limits) -> Option<Direction> {
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    let up = pump(client_read, server_write, limits.request);
    let down = pump(server_read, client_write, limits.response);
    tokio::pin!(up, down);
    tokio::select! {
        result = &mut down => match result {
            Pump::OverLimit => Some(Direction::Response),
            Pump::Eof | Pump::Failed => None,
        },
        result = &mut up => match result {
            Pump::OverLimit => Some(Direction::Request),
            Pump::Failed => None,
            // The client half-closed; let the response finish under its own limit.
            Pump::Eof => matches!(down.await, Pump::OverLimit).then_some(Direction::Response),
        },
    }
}

/// Copies bytes until EOF. It never writes a chunk that would take the running total
/// past `limit`; such a chunk ends the copy and is discarded.
async fn pump<R, W>(mut from: R, mut to: W, limit: usize) -> Pump
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = vec![0; CHUNK];
    let mut total = 0usize;
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) => {
                let _ = to.shutdown().await;
                return Pump::Eof;
            }
            Ok(n) => n,
            Err(_) => return Pump::Failed,
        };
        total = match total.checked_add(n) {
            Some(next) if next <= limit => next,
            _ => return Pump::OverLimit,
        };
        if to.write_all(&buf[..n]).await.is_err() {
            return Pump::Failed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pump_stops_before_forwarding_past_the_limit() {
        let source: &[u8] = &[7; 100];
        let mut sink = Vec::new();
        assert!(matches!(pump(source, &mut sink, 99).await, Pump::OverLimit));
        assert!(sink.len() <= 99);

        let mut sink = Vec::new();
        assert!(matches!(pump(source, &mut sink, 100).await, Pump::Eof));
        assert_eq!(sink.len(), 100);
    }
}
