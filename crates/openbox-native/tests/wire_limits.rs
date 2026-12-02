//! H02: provider responses are bounded while they are read, not after genai has
//! buffered them. The fixture is a raw HTTP/1.1 server so it can send a body that
//! never ends and observe when the client side stops reading.

use std::{
    collections::VecDeque,
    future,
    net::SocketAddr,
    time::{Duration, Instant},
};

use openbox_execution::{ApprovalDecision, Outcome};
use openbox_native::{NativeModel, RunError};
use serde_json::json;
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
const DIGEST: &str = "b022e5662e3026c4e0219a1c533fc2fcd001276b55127b22da59da36577f9b30";
const CHUNK: usize = 64 * 1024;

enum Reply {
    Json(String),
    /// A chunked JSON body that keeps growing until the peer stops reading.
    Endless,
}

/// What the fixture saw for one connection.
#[derive(Debug)]
struct Served {
    body_bytes_sent: usize,
    peer_closed: bool,
}

struct Fixture {
    endpoint: SocketAddr,
    served: mpsc::UnboundedReceiver<Served>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(replies: impl IntoIterator<Item = Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let mut replies: VecDeque<_> = replies.into_iter().collect();
        let (send, served) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            while let Some(reply) = replies.pop_front() {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_request(&mut socket).await;
                send.send(respond(&mut socket, reply).await).unwrap();
            }
        });
        Self {
            endpoint,
            served,
            server,
        }
    }

    fn model(&self) -> NativeModel {
        NativeModel::ollama(self.endpoint, MODEL).unwrap()
    }

    async fn next_served(&mut self) -> Served {
        timeout(Duration::from_secs(5), self.served.recv())
            .await
            .expect("the fixture never saw the client stop reading")
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn read_request(socket: &mut TcpStream) {
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "client closed before sending a request");
        data.extend_from_slice(&buf[..n]);
        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map(|value| value.trim().parse().unwrap())
            .unwrap_or(0);
        if data.len() >= end + 4 + length {
            return;
        }
    }
}

async fn respond(socket: &mut TcpStream, reply: Reply) -> Served {
    match reply {
        Reply::Json(body) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
            Served {
                body_bytes_sent: body.len(),
                peer_closed: false,
            }
        }
        Reply::Endless => {
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            let opening =
                format!(r#"{{"model":"{MODEL}","message":{{"role":"assistant","content":""#);
            let filler = "x".repeat(CHUNK);
            let mut sent = 0;
            for piece in std::iter::once(opening.as_str()).chain(std::iter::repeat(filler.as_str()))
            {
                let frame = format!("{:x}\r\n{piece}\r\n", piece.len());
                if socket.write_all(frame.as_bytes()).await.is_err() {
                    return Served {
                        body_bytes_sent: sent,
                        peer_closed: true,
                    };
                }
                sent += piece.len();
                // Fail the test instead of filling memory if nothing stops us.
                if sent > 512 * 1024 * 1024 {
                    break;
                }
            }
            Served {
                body_bytes_sent: sent,
                peer_closed: false,
            }
        }
    }
}

fn tool_proposal() -> Reply {
    Reply::Json(
        json!({
            "model": MODEL,
            "message": {"role": "assistant", "content": "", "tool_calls": [
                {"id": "fixture-call", "function": {"name": "sha256_text", "arguments": {"text": "工具 🧰"}}}
            ]},
            "done": true, "done_reason": "stop",
            "prompt_eval_count": 30, "eval_count": 12
        })
        .to_string(),
    )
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

#[tokio::test]
async fn endless_first_turn_is_cut_on_the_wire_before_approval() {
    let mut fixture = Fixture::start([Reply::Endless]).await;
    let started = Instant::now();
    let report = timeout(
        Duration::from_secs(10),
        fixture.model().run(
            PROMPT,
            &CancellationToken::new(),
            |_| -> future::Ready<ApprovalDecision> {
                panic!("an oversized provider turn reached approval");
            },
        ),
    )
    .await
    .expect("an endless body must fail fast, not wait for the 90 s request timeout");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "Ollama response exceeds the byte limit"
        ))
    ));
    assert_eq!(report.model_requests, 1);
    assert!(report.turns.is_empty());
    assert!(report.tool.is_none());
    assert_cut_early(&fixture.next_served().await);
}

#[tokio::test]
async fn endless_continuation_keeps_the_receipt_and_does_not_retry() {
    let mut fixture = Fixture::start([tool_proposal(), Reply::Endless]).await;
    let report = timeout(
        Duration::from_secs(10),
        fixture.model().run(PROMPT, &CancellationToken::new(), |_| {
            future::ready(ApprovalDecision::Allow)
        }),
    )
    .await
    .expect("an endless continuation must fail fast");
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "Ollama response exceeds the byte limit"
        ))
    ));
    assert_eq!(report.model_requests, 2);
    assert_eq!(report.turns.len(), 1);
    let tool = report.tool.unwrap();
    assert_eq!(tool.outcome, Outcome::Completed);
    assert_eq!(tool.digest.as_deref(), Some(DIGEST));
    assert!(!fixture.next_served().await.peer_closed);
    assert_cut_early(&fixture.next_served().await);
    // No third connection: the failed exchange is not retried.
    assert!(fixture.served.try_recv().is_err());
}

#[tokio::test]
async fn cancelling_while_an_endless_body_streams_returns_cancelled() {
    let mut fixture = Fixture::start([Reply::Endless]).await;
    let token = CancellationToken::new();
    let model = fixture.model();
    let cancel_soon = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        token.cancel();
    };
    let (report, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            model.run(PROMPT, &token, |_| future::ready(ApprovalDecision::Allow)),
            cancel_soon
        )
    })
    .await
    .unwrap();
    // Either the cut or the cancel wins the race; both end the exchange promptly
    // and neither reaches approval.
    assert!(matches!(
        report.result,
        Err(RunError::Cancelled | RunError::ModelOutput(_))
    ));
    assert!(report.tool.is_none());
    assert_cut_early(&fixture.next_served().await);
}
