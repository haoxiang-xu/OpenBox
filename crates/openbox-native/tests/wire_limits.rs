//! H02: provider responses are bounded while they are read, not after genai has
//! buffered them. The fixture is a raw HTTP/1.1 server so it can send bodies that
//! never end, are compressed, or are delimited only by closing the connection, and
//! observe when the client side stops reading.

use std::{
    collections::VecDeque,
    future,
    io::Write,
    net::SocketAddr,
    time::{Duration, Instant},
};

use flate2::{Compression, write::GzEncoder};
use openbox_execution::{ApprovalDecision, Outcome, sha256};
use openbox_native::{NativeModel, RunError};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const MODEL: &str = "fixture:local";
const PROMPT: &str = "Hash the text 工具 🧰, then return a receipt.";
const TEXT: &str = "工具 🧰";
const DIGEST: &str = "b022e5662e3026c4e0219a1c533fc2fcd001276b55127b22da59da36577f9b30";
const CHUNK: usize = 64 * 1024;
const OVERSIZED: &str = "Ollama response exceeds the byte limit";

enum Reply {
    Json(Value),
    /// A chunked JSON body that keeps growing until the peer stops reading.
    Endless,
    /// A small gzip body that inflates to `inflated` bytes, with this status.
    Gzip {
        status: u16,
        inflated: usize,
    },
    /// A complete valid body with no length or chunking, then endless whitespace.
    /// Only closing the connection ends it.
    CloseDelimitedPadded(Value),
    /// Headers and part of a body, then nothing; reports when the peer closes.
    Stall,
    /// Like `Stall`, but waits long enough for the client's idle limit to act.
    Pause,
}

/// What the fixture saw for one connection.
#[derive(Debug)]
struct Served {
    request: Value,
    body_bytes_sent: usize,
    peer_closed: bool,
}

struct Fixture {
    endpoint: SocketAddr,
    served: mpsc::UnboundedReceiver<Served>,
    streaming: mpsc::UnboundedReceiver<()>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(replies: impl IntoIterator<Item = Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let mut replies: VecDeque<_> = replies.into_iter().collect();
        let (send, served) = mpsc::unbounded_channel();
        let (started, streaming) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            while let Some(reply) = replies.pop_front() {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                let served = respond(&mut socket, reply, request, &started).await;
                send.send(served).unwrap();
            }
        });
        Self {
            endpoint,
            served,
            streaming,
            server,
        }
    }

    fn model(&self) -> NativeModel {
        NativeModel::ollama(self.endpoint, MODEL, 32_768).unwrap()
    }

    async fn next_served(&mut self) -> Served {
        timeout(Duration::from_secs(5), self.served.recv())
            .await
            .expect("the fixture never saw the client stop reading")
            .unwrap()
    }

    fn assert_no_more_connections(&mut self) {
        assert!(self.served.try_recv().is_err());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut data = Vec::new();
    let mut buf = [0; 16 * 1024];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "client closed before sending a request");
        data.extend_from_slice(&buf[..n]);
        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
        assert!(
            !head.contains("accept-encoding"),
            "client advertised a decoder: {head}"
        );
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map(|value| value.trim().parse().unwrap())
            .unwrap_or(0);
        if data.len() >= end + 4 + length {
            return serde_json::from_slice(&data[end + 4..end + 4 + length]).unwrap();
        }
    }
}

/// Writes until the peer stops accepting bytes or `cap` is reached.
async fn write_until_closed(socket: &mut TcpStream, piece: &[u8], cap: usize) -> (usize, bool) {
    let mut sent = 0;
    while sent < cap {
        if socket.write_all(piece).await.is_err() {
            return (sent, true);
        }
        sent += piece.len();
    }
    (sent, false)
}

async fn respond(
    socket: &mut TcpStream,
    reply: Reply,
    request: Value,
    started: &mpsc::UnboundedSender<()>,
) -> Served {
    // Stop instead of filling memory if nothing cuts us off.
    const SELF_CAP: usize = 512 * 1024 * 1024;
    let opening = format!(r#"{{"model":"{MODEL}","message":{{"role":"assistant","content":""#);
    let (body_bytes_sent, peer_closed) = match reply {
        Reply::Json(body) => {
            let body = body.to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
            (body.len(), false)
        }
        Reply::Endless => {
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            let first = format!("{:x}\r\n{opening}\r\n", opening.len());
            socket.write_all(first.as_bytes()).await.unwrap();
            let filler = format!("{CHUNK:x}\r\n{}\r\n", "x".repeat(CHUNK));
            write_until_closed(socket, filler.as_bytes(), SELF_CAP).await
        }
        Reply::Gzip { status, inflated } => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
            encoder.write_all(opening.as_bytes()).unwrap();
            let spaces = vec![b' '; CHUNK];
            for _ in 0..inflated / CHUNK {
                encoder.write_all(&spaces).unwrap();
            }
            encoder.write_all(br#""},"done":true}"#).unwrap();
            let body = encoder.finish().unwrap();
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-encoding: gzip\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            let closed = socket.write_all(&body).await.is_err();
            (body.len(), closed)
        }
        Reply::CloseDelimitedPadded(body) => {
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.to_string().as_bytes()).await.unwrap();
            write_until_closed(socket, &[b' '; CHUNK], SELF_CAP).await
        }
        Reply::Stall | Reply::Pause => {
            let wait = if matches!(reply, Reply::Pause) { 20 } else { 5 };
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            let first = format!("{:x}\r\n{opening}\r\n", opening.len());
            socket.write_all(first.as_bytes()).await.unwrap();
            started.send(()).unwrap();
            // The client never sends more, so a read only returns once it closes.
            let mut buf = [0; 1];
            let closed = matches!(
                timeout(Duration::from_secs(wait), socket.read(&mut buf)).await,
                Ok(Ok(0) | Err(_))
            );
            (opening.len(), closed)
        }
    };
    Served {
        request,
        body_bytes_sent,
        peer_closed,
    }
}

fn tool_proposal(text: &str) -> Value {
    json!({
        "model": MODEL,
        "message": {"role": "assistant", "content": "", "tool_calls": [
            {"id": "fixture-call", "function": {"name": "sha256_text", "arguments": {"text": text}}}
        ]},
        "done": true, "done_reason": "stop",
        "prompt_eval_count": 30, "eval_count": 12
    })
}

fn final_reply() -> Value {
    json!({
        "model": MODEL, "message": {"role": "assistant", "content": "receipt verified"},
        "done": true, "done_reason": "stop", "prompt_eval_count": 72, "eval_count": 4
    })
}

fn no_approval(_: openbox_native::ApprovalRequest) -> future::Ready<ApprovalDecision> {
    panic!("an oversized provider turn reached approval");
}

/// The relay forwards at most the response wire budget; anything the fixture got
/// out beyond that sat in kernel socket buffers, which are bounded by the OS.
fn assert_cut_early(served: &Served) {
    assert!(served.peer_closed, "{served:?}");
    assert!(
        served.body_bytes_sent < 32 * 1024 * 1024,
        "client kept reading: {served:?}"
    );
}

fn assert_oversized(result: &Result<String, RunError>) {
    assert!(
        matches!(result, Err(RunError::ModelOutput(OVERSIZED))),
        "{result:?}"
    );
}

#[tokio::test]
async fn endless_first_turn_is_cut_on_the_wire_before_approval() {
    let mut fixture = Fixture::start([Reply::Endless]).await;
    let started = Instant::now();
    let report = timeout(
        Duration::from_secs(10),
        fixture
            .model()
            .run(PROMPT, &CancellationToken::new(), no_approval),
    )
    .await
    .expect("an endless body must fail fast, not wait for the 90 s request timeout");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_oversized(&report.result);
    assert_eq!(report.model_requests, 1);
    assert!(report.turns.is_empty());
    assert!(report.tool.is_none());
    assert_cut_early(&fixture.next_served().await);
}

#[tokio::test]
async fn endless_continuation_keeps_the_receipt_and_does_not_retry() {
    let mut fixture = Fixture::start([Reply::Json(tool_proposal(TEXT)), Reply::Endless]).await;
    let report = timeout(
        Duration::from_secs(10),
        fixture.model().run(PROMPT, &CancellationToken::new(), |_| {
            future::ready(ApprovalDecision::Allow)
        }),
    )
    .await
    .expect("an endless continuation must fail fast");
    assert_oversized(&report.result);
    assert_eq!(report.model_requests, 2);
    assert_eq!(report.turns.len(), 1);
    let tool = report.tool.unwrap();
    assert_eq!(tool.outcome, Outcome::Completed);
    assert_eq!(tool.digest.as_deref(), Some(DIGEST));
    assert!(!fixture.next_served().await.peer_closed);
    assert_cut_early(&fixture.next_served().await);
    fixture.assert_no_more_connections();
}

// F3: the cut is classified as oversized on every run, also on a multi-threaded
// runtime where the relay task and the request run in parallel.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn oversize_classification_is_stable_across_threads() {
    for _ in 0..25 {
        let mut fixture = Fixture::start([Reply::Endless]).await;
        let report = fixture
            .model()
            .run(PROMPT, &CancellationToken::new(), no_approval)
            .await;
        assert_oversized(&report.result);
        assert_cut_early(&fixture.next_served().await);
    }
}

// F3: a complete, valid tool proposal delimited only by connection close, followed
// by padding. Cutting it leaves parseable JSON; it must still not reach approval.
#[tokio::test]
async fn close_delimited_body_cut_at_the_limit_is_not_accepted() {
    let mut fixture = Fixture::start([Reply::CloseDelimitedPadded(tool_proposal(TEXT))]).await;
    let report = timeout(
        Duration::from_secs(10),
        fixture
            .model()
            .run(PROMPT, &CancellationToken::new(), no_approval),
    )
    .await
    .unwrap();
    assert_oversized(&report.result);
    assert!(report.tool.is_none());
    assert_eq!(report.model_requests, 1);
    assert_cut_early(&fixture.next_served().await);
}

// F1: a gzip body far below the wire budget that inflates far above it, as a
// success and as an error status. Neither may be inflated or reach approval.
#[tokio::test]
async fn compressed_bodies_are_not_inflated() {
    for status in [200, 500] {
        let mut fixture = Fixture::start([Reply::Gzip {
            status,
            inflated: 64 * 1024 * 1024,
        }])
        .await;
        let report = timeout(
            Duration::from_secs(10),
            fixture
                .model()
                .run(PROMPT, &CancellationToken::new(), no_approval),
        )
        .await
        .unwrap();
        let served = fixture.next_served().await;
        assert!(served.body_bytes_sent < 256 * 1024, "{served:?}");
        // Without decoding the client sees gzip bytes, which are not JSON.
        assert!(
            matches!(report.result, Err(RunError::Provider(_))),
            "{:?}",
            report.result
        );
        assert!(report.tool.is_none());
        assert!(report.turns.is_empty());
        assert_eq!(report.model_requests, 1);
    }
}

// F2: the largest argument the tool accepts completes both turns. One ASCII case at
// the tool's limit, and one whose JSON escaping makes it ~6x larger on the wire.
#[tokio::test]
async fn largest_legal_arguments_complete_the_continuation() {
    let ascii = "a".repeat(sha256::MAX_TEXT_BYTES);
    let escaped = "\u{1}".repeat(40_000);
    for text in [ascii, escaped] {
        let mut fixture = Fixture::start([
            Reply::Json(tool_proposal(&text)),
            Reply::Json(final_reply()),
        ])
        .await;
        // The escaped case is ~60k estimated tokens; give it a window that fits.
        let report = NativeModel::ollama(fixture.endpoint, MODEL, 131_072)
            .unwrap()
            .run(PROMPT, &CancellationToken::new(), |request| {
                assert_eq!(request.text, text);
                future::ready(ApprovalDecision::Allow)
            })
            .await;
        assert_eq!(report.result.unwrap(), "receipt verified");
        assert_eq!(report.model_requests, 2);
        assert_eq!(report.tool.unwrap().outcome, Outcome::Completed);
        fixture.next_served().await;
        let second = fixture.next_served().await.request;
        assert_eq!(
            second["messages"][1]["tool_calls"][0]["function"]["arguments"]["text"],
            json!(text)
        );
    }
}

// The fixture confirms the body has started streaming (below the limit) before we
// cancel, so only cancellation can end this exchange.
#[tokio::test]
async fn cancelling_while_a_body_streams_closes_the_connection() {
    let mut fixture = Fixture::start([Reply::Stall]).await;
    let token = CancellationToken::new();
    let model = fixture.model();
    let streaming = &mut fixture.streaming;
    let (report, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(model.run(PROMPT, &token, no_approval), async {
            streaming.recv().await.unwrap();
            token.cancel();
        })
    })
    .await
    .unwrap();
    assert!(
        matches!(report.result, Err(RunError::Cancelled)),
        "{:?}",
        report.result
    );
    assert_eq!(report.model_requests, 1);
    assert!(report.tool.is_none());
    let served = fixture.next_served().await;
    assert!(
        served.peer_closed,
        "cancellation left the upstream connection open"
    );
    fixture.assert_no_more_connections();
}

// After the first response byte, a silent upstream is cut by the relay's idle
// limit (10 s) rather than holding the run until the 90 s overall timeout.
#[tokio::test]
async fn a_response_that_stops_mid_body_is_cut_as_stalled() {
    let mut fixture = Fixture::start([Reply::Pause]).await;
    let started = Instant::now();
    let report = timeout(
        Duration::from_secs(20),
        fixture
            .model()
            .run(PROMPT, &CancellationToken::new(), no_approval),
    )
    .await
    .expect("a stalled body must not wait for the overall timeout");
    let elapsed = started.elapsed();
    assert!(
        matches!(
            report.result,
            Err(RunError::ModelOutput("Ollama response stalled"))
        ),
        "{:?}",
        report.result
    );
    assert!(
        elapsed >= Duration::from_secs(9) && elapsed < Duration::from_secs(15),
        "{elapsed:?}"
    );
    assert!(report.tool.is_none());
    assert!(fixture.next_served().await.peer_closed);
}
