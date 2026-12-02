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
//! The relay reads at most one fixed 16 KiB chunk past what it forwards; a chunk that
//! would cross the budget is discarded, not forwarded to genai. The over-limit reason
//! is recorded before either socket is released, so by the time genai can observe the
//! connection closing the reason is already readable on both its success and error paths.
//!
//! The relay owns at most one accepted connection. Dropping the `Relay` (request
//! finished, failed or cancelled) requests task cancellation with `JoinHandle::abort`;
//! the sockets close when the runtime next polls the aborted task, not synchronously
//! inside `drop`. It does not interpret HTTP and adds no retry.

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
            relay(client, server, limits, &flag).await;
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
    /// Set before the relay releases any socket (see the module notes).
    pub(crate) fn response_exceeded(&self) -> bool {
        self.response_exceeded.load(Ordering::SeqCst)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

enum Pump {
    Eof,
    OverLimit,
    Failed,
}

/// Both sockets close on return. `response_over` is set before that if the upstream
/// crossed its limit.
async fn relay(client: TcpStream, server: TcpStream, limits: Limits, response_over: &AtomicBool) {
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    let request_over = AtomicBool::new(false);
    let up = pump(client_read, server_write, limits.request, &request_over);
    let down = pump(server_read, client_write, limits.response, response_over);
    tokio::pin!(up, down);
    tokio::select! {
        _ = &mut down => {}
        result = &mut up => {
            // The client half-closed; let the response finish under its own limit.
            if matches!(result, Pump::Eof) {
                down.await;
            }
        }
    }
}

/// Copies bytes until EOF. It never writes a chunk that would take the running total
/// past `limit`; such a chunk is discarded, `over` is set while `to` is still open,
/// and the copy ends.
async fn pump<R, W>(mut from: R, mut to: W, limit: usize, over: &AtomicBool) -> Pump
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
            _ => {
                over.store(true, Ordering::SeqCst);
                return Pump::OverLimit;
            }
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
        let over = AtomicBool::new(false);
        let mut sink = Vec::new();
        assert!(matches!(
            pump(source, &mut sink, 99, &over).await,
            Pump::OverLimit
        ));
        assert!(sink.len() <= 99);
        assert!(over.load(Ordering::SeqCst));

        let over = AtomicBool::new(false);
        let mut sink = Vec::new();
        assert!(matches!(
            pump(source, &mut sink, 100, &over).await,
            Pump::Eof
        ));
        assert_eq!(sink.len(), 100);
        assert!(!over.load(Ordering::SeqCst));
    }
}
