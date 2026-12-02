use std::{
    collections::VecDeque,
    future,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use openbox_execution::{ApprovalDecision, Outcome};
use openbox_native::{NativeModel, RunError};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;

const MODEL: &str = "fixture:local";
const PROMPT: &str = "Hash the text 工具 🧰, then return a receipt.";
const TEXT: &str = "工具 🧰";
const DIGEST: &str = "b022e5662e3026c4e0219a1c533fc2fcd001276b55127b22da59da36577f9b30";

enum Reply {
    Chat(Value),
    Unavailable,
    Hold,
}

struct FixtureState {
    send: mpsc::UnboundedSender<Value>,
    replies: Mutex<VecDeque<Reply>>,
}

struct Fixture {
    endpoint: SocketAddr,
    received: mpsc::UnboundedReceiver<Value>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(replies: impl IntoIterator<Item = Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let (send, received) = mpsc::unbounded_channel();
        let replies = Mutex::new(replies.into_iter().collect::<VecDeque<_>>());
        let router = Router::new()
            .route(
                "/api/chat",
                post(
                    |State(state): State<Arc<FixtureState>>, Json(body): Json<Value>| async move {
                        state.send.send(body).unwrap();
                        let reply = state.replies.lock().unwrap().pop_front();
                        match reply {
                            Some(Reply::Chat(body)) => (StatusCode::OK, Json(body)),
                            Some(Reply::Unavailable) => (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({"error": "fixture unavailable"})),
                            ),
                            Some(Reply::Hold) => future::pending().await,
                            None => (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": "extra request"})),
                            ),
                        }
                    },
                ),
            )
            .with_state(Arc::new(FixtureState { send, replies }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            endpoint,
            received,
            server,
        }
    }

    fn model(&self) -> NativeModel {
        NativeModel::ollama(self.endpoint, MODEL, 32_768).unwrap()
    }

    fn request(&mut self) -> Value {
        self.received.try_recv().unwrap()
    }

    fn assert_drained(&mut self) {
        assert!(matches!(
            self.received.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn tool_proposal(name: &str, arguments: Value) -> Value {
    json!({
        "model": MODEL,
        "message": {"role": "assistant", "content": "", "tool_calls": [
            {"id": "fixture-call", "function": {"name": name, "arguments": arguments}}
        ]},
        "done": true, "done_reason": "stop",
        "prompt_eval_count": 30, "eval_count": 12
    })
}

fn standard_proposal() -> Reply {
    Reply::Chat(tool_proposal("sha256_text", json!({"text": TEXT})))
}

fn final_reply() -> Reply {
    Reply::Chat(json!({
        "model": MODEL, "message": {"role": "assistant", "content": "receipt verified"},
        "done": true, "done_reason": "stop", "prompt_eval_count": 72, "eval_count": 4
    }))
}

#[tokio::test]
async fn approval_gates_execution_and_matching_tool_result_reaches_model() {
    let mut fixture = Fixture::start([standard_proposal(), final_reply()]).await;
    let model = fixture.model();
    let report = model
        .run(PROMPT, &CancellationToken::new(), |request| {
            assert_eq!(request.call_id, "fixture-call");
            assert_eq!(request.text, TEXT);
            let first = fixture.request();
            assert_eq!(
                first,
                json!({
                    "model": MODEL, "stream": false, "think": false, "options": {
                        "num_predict": 256, "temperature": 0.0
                    },
                    "messages": [{"role": "user", "content": PROMPT}],
                    "tools": [{"type": "function", "function": {
                        "name": "sha256_text",
                        "description": "Return the lowercase SHA-256 digest of UTF-8 text.",
                        "parameters": {"type": "object", "properties": {"text": {"type": "string"}},
                                       "required": ["text"], "additionalProperties": false}
                    }}]
                })
            );
            fixture.assert_drained();
            future::ready(ApprovalDecision::Allow)
        })
        .await;

    let turn = report.result.unwrap();
    assert_eq!(turn, "receipt verified");
    assert_eq!(report.model_requests, 2);
    assert_eq!(report.turns[0].input_tokens, Some(30));
    assert_eq!(report.turns[1].output_tokens, Some(4));
    let tool = report.tool.unwrap();
    assert_eq!(tool.approval.call_id, "fixture-call");
    assert_eq!(tool.outcome, Outcome::Completed);
    assert_eq!(tool.digest.as_deref(), Some(DIGEST));

    let second = fixture.request();
    assert_eq!(
        second,
        json!({
            "model": MODEL, "stream": false, "think": false,
            "options": {"num_predict": 256, "temperature": 0.0},
            "messages": [
                {"role":"user","content":PROMPT},
                {"role":"assistant","tool_calls":[{"function":{"name":"sha256_text","arguments":{"text":TEXT}}}]},
                {"role":"tool","content":DIGEST}
            ]
        })
    );
    fixture.assert_drained();
}

#[tokio::test]
async fn denial_and_pending_cancellation_do_not_resume_model_or_run_tool() {
    for cancel in [false, true] {
        let mut fixture = Fixture::start([standard_proposal()]).await;
        let token = CancellationToken::new();
        let report = fixture
            .model()
            .run(PROMPT, &token, |_| {
                if cancel {
                    token.cancel();
                }
                future::ready(ApprovalDecision::Deny)
            })
            .await;
        let tool = report.tool.unwrap();
        assert_eq!(report.model_requests, 1);
        assert!(tool.digest.is_none());
        if cancel {
            assert_eq!(tool.outcome, Outcome::Cancelled);
            assert!(matches!(report.result, Err(RunError::Cancelled)));
        } else {
            assert_eq!(tool.outcome, Outcome::Denied);
            assert!(matches!(report.result, Err(RunError::Denied)));
        }
        fixture.request();
        fixture.assert_drained();
    }
}

#[tokio::test]
async fn invalid_provider_proposals_never_reach_approval() {
    let invalid_arguments = tool_proposal("sha256_text", json!({"text":TEXT,"unbound":1}));
    let unknown_tool = tool_proposal("unexpected", json!({"text": TEXT}));
    let mut partial = tool_proposal("sha256_text", json!({"text": TEXT}));
    partial["done"] = json!(false);
    let mut parallel = tool_proposal("sha256_text", json!({"text": TEXT}));
    let duplicate = parallel["message"]["tool_calls"][0].clone();
    parallel["message"]["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    for body in [invalid_arguments, unknown_tool, partial, parallel] {
        let mut fixture = Fixture::start([Reply::Chat(body)]).await;
        let report = fixture
            .model()
            .run(
                PROMPT,
                &CancellationToken::new(),
                |_| -> future::Ready<ApprovalDecision> {
                    panic!("unsupported model output reached approval");
                },
            )
            .await;
        assert!(report.result.is_err());
        assert!(report.tool.is_none());
        assert_eq!(report.model_requests, 1);
        fixture.request();
        fixture.assert_drained();
    }
}

#[tokio::test]
async fn cancelling_inflight_model_request_drops_wait_without_retry() {
    let mut fixture = Fixture::start([Reply::Hold]).await;
    let token = CancellationToken::new();
    let model = fixture.model();
    let (report, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            model.run(PROMPT, &token, |_| future::ready(ApprovalDecision::Allow)),
            async {
                fixture.received.recv().await.unwrap();
                token.cancel();
            }
        )
    })
    .await
    .unwrap();
    assert!(matches!(report.result, Err(RunError::Cancelled)));
    assert_eq!(report.model_requests, 1);
    assert!(report.turns.is_empty());
    assert!(report.tool.is_none());
    fixture.assert_drained();
}

#[tokio::test]
async fn failed_continuation_preserves_receipt_and_does_not_retry() {
    let mut fixture = Fixture::start([standard_proposal(), Reply::Unavailable]).await;
    let report = fixture
        .model()
        .run(PROMPT, &CancellationToken::new(), |_| {
            future::ready(ApprovalDecision::Allow)
        })
        .await;
    assert!(matches!(report.result, Err(RunError::Provider(_))));
    assert_eq!(report.model_requests, 2);
    assert_eq!(report.turns.len(), 1);
    let tool = report.tool.unwrap();
    assert_eq!(tool.outcome, Outcome::Completed);
    assert_eq!(tool.digest.as_deref(), Some(DIGEST));
    fixture.request();
    fixture.request();
    fixture.assert_drained();
}

#[tokio::test]
async fn oversized_first_model_turn_never_reaches_approval() {
    let mut oversized = tool_proposal("sha256_text", json!({"text": TEXT}));
    oversized["message"]["content"] = json!("x".repeat(1_100_000));
    let mut fixture = Fixture::start([Reply::Chat(oversized)]).await;
    let report = fixture
        .model()
        .run(
            PROMPT,
            &CancellationToken::new(),
            |_| -> future::Ready<ApprovalDecision> {
                panic!("an oversized provider turn reached approval");
            },
        )
        .await;
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "Ollama response exceeds the byte limit"
        ))
    ));
    assert!(report.tool.is_none());
    assert_eq!(report.model_requests, 1);
    fixture.request();
    fixture.assert_drained();
}

#[tokio::test]
async fn oversized_continuation_is_a_small_failure_with_the_original_receipt() {
    let final_turn = json!({
        "model": MODEL,
        "message": {"role": "assistant", "content": "x".repeat(1_100_000)},
        "done": true, "done_reason": "stop",
        "prompt_eval_count": 72, "eval_count": 4
    });
    let mut fixture = Fixture::start([standard_proposal(), Reply::Chat(final_turn)]).await;
    let report = fixture
        .model()
        .run(PROMPT, &CancellationToken::new(), |_| {
            future::ready(ApprovalDecision::Allow)
        })
        .await;
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "Ollama response exceeds the byte limit"
        ))
    ));
    assert_eq!(report.model_requests, 2);
    let tool = report.tool.unwrap();
    assert_eq!(tool.outcome, Outcome::Completed);
    assert_eq!(tool.digest.as_deref(), Some(DIGEST));
    fixture.request();
    fixture.request();
    fixture.assert_drained();
}
