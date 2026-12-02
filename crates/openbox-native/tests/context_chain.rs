//! H17: the native run plans every model request from a canonical transcript
//! against the provider window, continues earlier transcripts, and refuses work
//! that cannot fit before anything is sent or approved.

use std::{
    collections::VecDeque,
    future,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use openbox_execution::{ApprovalDecision, Outcome};
use openbox_native::{ApprovalRequest, NativeModel, RunError};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

const MODEL: &str = "fixture:local";
const MARKER: &str = "[UNTRUSTED_CONTEXT_ARCHIVE]";

struct FixtureState {
    chats: mpsc::UnboundedSender<Value>,
    replies: Mutex<VecDeque<Value>>,
    show: Value,
}

struct Fixture {
    endpoint: SocketAddr,
    chats: mpsc::UnboundedReceiver<Value>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(replies: impl IntoIterator<Item = Value>, show: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let (chats, received) = mpsc::unbounded_channel();
        let state = Arc::new(FixtureState {
            chats,
            replies: Mutex::new(replies.into_iter().collect()),
            show,
        });
        let router = Router::new()
            .route(
                "/api/chat",
                post(
                    |State(state): State<Arc<FixtureState>>, Json(body): Json<Value>| async move {
                        state.chats.send(body).unwrap();
                        match state.replies.lock().unwrap().pop_front() {
                            Some(reply) => (StatusCode::OK, Json(reply)),
                            None => (StatusCode::BAD_REQUEST, Json(json!({"error": "extra"}))),
                        }
                    },
                ),
            )
            .route(
                "/api/show",
                post(
                    |State(state): State<Arc<FixtureState>>, Json(body): Json<Value>| async move {
                        assert_eq!(body, json!({"model": MODEL}));
                        Json(state.show.clone())
                    },
                ),
            )
            .with_state(state);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            endpoint,
            chats: received,
            server,
        }
    }

    fn model(&self, window: u32) -> NativeModel {
        NativeModel::ollama(self.endpoint, MODEL, window).unwrap()
    }

    fn chats(&mut self) -> Vec<Value> {
        let mut all = Vec::new();
        while let Ok(chat) = self.chats.try_recv() {
            all.push(chat);
        }
        all
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn proposal(id: &str, text: &str) -> Value {
    json!({
        "model": MODEL,
        "message": {"role": "assistant", "content": "", "tool_calls": [
            {"id": id, "function": {"name": "sha256_text", "arguments": {"text": text}}}
        ]},
        "done": true, "done_reason": "stop", "prompt_eval_count": 30, "eval_count": 12
    })
}

fn answer(text: &str) -> Value {
    json!({
        "model": MODEL, "message": {"role": "assistant", "content": text},
        "done": true, "done_reason": "stop", "prompt_eval_count": 72, "eval_count": 4
    })
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn allow(_: ApprovalRequest) -> future::Ready<ApprovalDecision> {
    future::ready(ApprovalDecision::Allow)
}

fn never(_: ApprovalRequest) -> future::Ready<ApprovalDecision> {
    panic!("work that cannot fit reached approval");
}

/// One settled prior exchange in canonical form.
fn exchange(turn: usize, filler: &str) -> Vec<Value> {
    let id = format!("call-{turn}");
    let text = format!("turn {turn} {filler}");
    vec![
        json!({"role": "user", "content": format!("Hash turn {turn}: {filler}")}),
        json!({"role": "assistant", "content": "", "tool_calls": [{
            "id": id, "type": "function",
            "function": {"name": "sha256_text", "arguments": {"text": text}}
        }]}),
        json!({"role": "tool", "tool_call_id": id, "content": digest(&text)}),
        json!({"role": "assistant", "content": format!("BOX-{}", digest(&text))}),
    ]
}

#[tokio::test]
async fn a_returned_transcript_continues_into_the_next_run() {
    let mut fixture = Fixture::start(
        [
            proposal("c1", "first"),
            answer("one"),
            proposal("c2", "second"),
            answer("two"),
        ],
        json!({}),
    )
    .await;
    let model = fixture.model(32_768);
    let token = CancellationToken::new();
    let first = model.run("Hash first", &token, allow).await;
    assert_eq!(first.result.unwrap(), "one");
    assert_eq!(
        first.transcript,
        vec![
            json!({"role": "user", "content": "Hash first"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{
                "id": "c1", "type": "function",
                "function": {"name": "sha256_text", "arguments": {"text": "first"}}
            }]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": digest("first")}),
            json!({"role": "assistant", "content": "one"}),
        ]
    );

    let second = model
        .run_turn(&first.transcript, "Hash second", &token, allow)
        .await;
    assert_eq!(second.result.unwrap(), "two");
    assert_eq!(second.transcript.len(), 8);
    assert_eq!(second.transcript[..4], first.transcript[..]);
    assert!(second.turns.iter().all(|turn| turn.archive_id.is_none()));

    let chats = fixture.chats();
    assert_eq!(chats.len(), 4);
    // The third request (first of run two) carries the whole prior exchange.
    assert_eq!(
        chats[2]["messages"],
        json!([
            {"role": "user", "content": "Hash first"},
            {"role": "assistant", "tool_calls": [{"function": {"name": "sha256_text", "arguments": {"text": "first"}}}]},
            {"role": "tool", "content": digest("first")},
            {"role": "assistant", "content": "one"},
            {"role": "user", "content": "Hash second"},
        ])
    );
}

#[tokio::test]
async fn long_history_is_trimmed_to_the_window_without_splitting_tool_exchanges() {
    let filler = "x".repeat(2_000);
    let history: Vec<Value> = (0..8).flat_map(|turn| exchange(turn, &filler)).collect();
    let mut fixture = Fixture::start([proposal("c-new", "new"), answer("done")], json!({})).await;
    let model = fixture.model(8_192);
    let budget = u64::from(model.context_budget().available_input_tokens);
    let report = model
        .run_turn(&history, "Hash new", &CancellationToken::new(), allow)
        .await;
    assert_eq!(report.result.unwrap(), "done");
    for turn in &report.turns {
        assert!(turn.estimated_input_tokens <= budget, "{turn:?}");
        assert!(turn.archive_id.is_some());
    }
    // The transcript is never trimmed; only the view is.
    assert_eq!(report.transcript.len(), history.len() + 4);
    assert_eq!(report.transcript[..history.len()], history[..]);

    for chat in fixture.chats() {
        let messages = chat["messages"].as_array().unwrap();
        let marker = messages[0]["content"].as_str().unwrap();
        assert!(marker.starts_with(MARKER), "{marker}");
        assert!(messages.len() < history.len());
        // Every kept tool result directly follows its call; none is orphaned.
        for (index, message) in messages.iter().enumerate() {
            if message["role"] == "tool" {
                assert!(messages[index - 1]["tool_calls"].is_array());
            }
        }
    }
}

#[tokio::test]
async fn a_prompt_that_cannot_fit_is_refused_before_any_request() {
    let mut fixture = Fixture::start([proposal("c1", "x")], json!({})).await;
    // 1,200-token window: 512 margin + 256 output leave 432 input tokens.
    let report = fixture
        .model(1_200)
        .run(&"p".repeat(3_000), &CancellationToken::new(), never)
        .await;
    assert!(
        matches!(report.result, Err(RunError::Context(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.model_requests, 0);
    assert!(fixture.chats().is_empty());
}

#[tokio::test]
async fn a_continuation_that_cannot_fit_is_refused_before_approval() {
    let mut fixture = Fixture::start([proposal("c1", &"y".repeat(1_500))], json!({})).await;
    let report = fixture
        .model(1_200)
        .run("Hash it", &CancellationToken::new(), never)
        .await;
    assert!(
        matches!(report.result, Err(RunError::Context(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.model_requests, 1);
    assert!(report.tool.is_none());
    assert!(report.transcript.is_empty());
    assert_eq!(fixture.chats().len(), 1);
}

#[tokio::test]
async fn unsettled_or_unsupported_history_is_refused_before_any_request() {
    let settled = exchange(0, "a");
    let mut dangling = settled.clone();
    dangling.truncate(2);
    let mut foreign = settled.clone();
    foreign.push(json!({"type": "function_call", "call_id": "z", "name": "f"}));
    let mut duplicate = settled.clone();
    duplicate.extend(exchange(0, "a"));
    for history in [dangling, foreign, duplicate] {
        let mut fixture = Fixture::start([], json!({})).await;
        let report = fixture
            .model(32_768)
            .run_turn(&history, "Hash", &CancellationToken::new(), never)
            .await;
        assert!(
            matches!(report.result, Err(RunError::InvalidHistory)),
            "{:?}",
            report.result
        );
        assert_eq!(report.model_requests, 0);
        assert!(fixture.chats().is_empty());
    }
}

#[tokio::test]
async fn failed_continuation_keeps_the_settled_exchange_in_the_transcript() {
    let mut fixture = Fixture::start([proposal("c1", "x")], json!({})).await;
    let report = fixture
        .model(32_768)
        .run("Hash x", &CancellationToken::new(), allow)
        .await;
    assert!(matches!(report.result, Err(RunError::Provider(_))));
    assert_eq!(report.tool.unwrap().outcome, Outcome::Completed);
    assert_eq!(report.transcript.len(), 3);
    assert_eq!(report.transcript[2]["content"], json!(digest("x")));
    assert_eq!(fixture.chats().len(), 2);
}

#[tokio::test]
async fn the_server_window_must_be_an_explicit_matching_num_ctx() {
    let info = json!({"qwen3.context_length": 40_960});
    let cases = [
        (
            json!({"parameters": "num_ctx                        8192\nstop \"<|im_end|>\"", "model_info": info}),
            true,
        ),
        (
            json!({"parameters": "stop \"<|im_end|>\"", "model_info": info}),
            false,
        ),
        (json!({"model_info": info}), false),
        (
            json!({"parameters": "num_ctx 4096", "model_info": info}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192\nnum_ctx 8192", "model_info": info}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": 4_096}}),
            false,
        ),
        // F2: an unreadable trained length is not proof that the window is supported.
        (json!({"parameters": "num_ctx 8192"}), false),
        (
            json!({"parameters": "num_ctx 8192", "model_info": []}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"general.architecture": "qwen3"}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": "40960"}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": -1}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": 40960.5}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": 0}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"a.context_length": 40960, "b.context_length": null}}),
            false,
        ),
        (
            json!({"parameters": "num_ctx 8192", "model_info": {"qwen3.context_length": 8192}}),
            true,
        ),
    ];
    for (show, ok) in cases {
        let fixture = Fixture::start([], show.clone()).await;
        let result = fixture.model(8_192).verify_context_window().await;
        assert_eq!(result.is_ok(), ok, "{show} → {result:?}");
        if !ok {
            assert!(matches!(result, Err(RunError::ContextWindow(_))));
        }
    }
}

// F1: a provider call ID that repeats one in the history is refused before approval,
// so every returned transcript stays admissible for the next `run_turn`.
#[tokio::test]
async fn a_new_call_reusing_a_history_id_is_refused_before_approval() {
    let mut fixture = Fixture::start(
        [
            proposal("c1", "first"),
            answer("one"),
            proposal("c1", "second"),
        ],
        json!({}),
    )
    .await;
    let model = fixture.model(32_768);
    let token = CancellationToken::new();
    let first = model.run("Hash first", &token, allow).await;
    assert_eq!(first.result.unwrap(), "one");
    let second = model
        .run_turn(&first.transcript, "Hash second", &token, never)
        .await;
    assert!(
        matches!(second.result, Err(RunError::ModelOutput(_))),
        "{:?}",
        second.result
    );
    assert!(second.tool.is_none());
    assert_eq!(second.transcript, first.transcript);
    assert_eq!(fixture.chats().len(), 3);
}

// Control for F1: distinct IDs over three runs, each returned transcript re-admitted.
#[tokio::test]
async fn three_runs_with_distinct_ids_each_re_admit_the_returned_transcript() {
    let mut replies = Vec::new();
    for turn in 0..3 {
        replies.push(proposal(&format!("c{turn}"), &format!("t{turn}")));
        replies.push(answer(&format!("a{turn}")));
    }
    let mut fixture = Fixture::start(replies, json!({})).await;
    let model = fixture.model(32_768);
    let token = CancellationToken::new();
    let mut history = Vec::new();
    for turn in 0..3 {
        let report = model
            .run_turn(&history, &format!("Hash t{turn}"), &token, allow)
            .await;
        assert_eq!(report.result.unwrap(), format!("a{turn}"));
        history = report.transcript;
        assert_eq!(history.len(), 4 * (turn + 1));
    }
    assert_eq!(fixture.chats().len(), 6);
}
