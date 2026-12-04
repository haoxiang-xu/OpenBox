//! H18: an offline scripted model consumer reads trimmed evidence through the
//! real `context_archive_read` Tool in the native model/tool loop, consumes the
//! paired result and completes a task that needs that evidence.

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
const CODE_WORD: &str = "PELICAN-7";

/// A scripted model turn: computes the reply from the request it received.
type Script = Box<dyn Fn(&Value) -> Value + Send + Sync>;

struct FixtureState {
    chats: mpsc::UnboundedSender<Value>,
    script: Mutex<VecDeque<Script>>,
}

struct Fixture {
    endpoint: SocketAddr,
    chats: mpsc::UnboundedReceiver<Value>,
    server: JoinHandle<()>,
}

impl Fixture {
    async fn start(script: Vec<Script>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let (chats, received) = mpsc::unbounded_channel();
        let state = Arc::new(FixtureState {
            chats,
            script: Mutex::new(script.into_iter().collect()),
        });
        let router = Router::new()
            .route(
                "/api/chat",
                post(
                    |State(state): State<Arc<FixtureState>>, Json(body): Json<Value>| async move {
                        let next = state.script.lock().unwrap().pop_front();
                        let reply = next.map(|step| step(&body));
                        state.chats.send(body).unwrap();
                        match reply {
                            Some(reply) => (StatusCode::OK, Json(reply)),
                            None => (StatusCode::BAD_REQUEST, Json(json!({"error": "extra"}))),
                        }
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

    fn model(&self) -> NativeModel {
        NativeModel::ollama(self.endpoint, MODEL, 8_192).unwrap()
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

fn call(id: &str, name: &str, arguments: Value) -> Value {
    json!({
        "model": MODEL,
        "message": {"role": "assistant", "content": "", "tool_calls": [
            {"id": id, "function": {"name": name, "arguments": arguments}}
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

/// The archive marker metadata in a request, if the view was trimmed.
fn marker(request: &Value) -> Option<Value> {
    let first = request["messages"][0]["content"].as_str()?;
    let json = first.strip_prefix(MARKER)?.trim_start();
    serde_json::from_str(json).ok()
}

/// Source ID of archived message `index`, derived the way the marker documents.
fn source_id(meta: &Value, index: usize) -> String {
    let sha = meta["source_sha256"].as_str().unwrap();
    format!("message-{}-{index}", &sha[..16])
}

fn offered(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The last tool message the scripted model was given.
fn last_tool_content(request: &Value) -> Value {
    let message = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap();
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}

/// The code word sits in the first user message; twelve long turns follow, so
/// an 8,192-token window must archive it.
fn history() -> Vec<Value> {
    let mut history = vec![
        json!({"role": "user", "content": format!("Remember this code word: {CODE_WORD}.")}),
        json!({"role": "assistant", "content": "Noted."}),
    ];
    for turn in 0..12 {
        history
            .push(json!({"role": "user", "content": format!("turn {turn} {}", "x".repeat(4_000))}));
        history.push(json!({"role": "assistant", "content": format!("ok {turn}")}));
    }
    history
}

fn read_first_message() -> Script {
    Box::new(|request| {
        assert!(offered(request).contains(&"context_archive_read".to_owned()));
        let meta = marker(request).expect("trimmed view");
        assert_eq!(meta["read_tool"], "context_archive_read");
        // The evidence is not in the view the model sees.
        assert!(!request.to_string().contains(CODE_WORD));
        call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 4096}),
        )
    })
}

fn hash_word_from_evidence() -> Script {
    Box::new(|request| {
        let page = last_tool_content(request);
        assert_eq!(page["call_id"], "read-1");
        assert_eq!(page["schema"], "unchain.compression_read_page.v1");
        let text = page["text"].as_str().unwrap();
        let start = text
            .find("PELICAN")
            .expect("evidence carries the code word");
        let word: String = text[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        call("hash-1", "sha256_text", json!({"text": word}))
    })
}

fn final_from_digest() -> Script {
    Box::new(|request| {
        let messages = request["messages"].as_array().unwrap();
        let digest = messages.last().unwrap()["content"].as_str().unwrap();
        answer(&format!("BOX-{digest}"))
    })
}

#[tokio::test]
async fn scripted_model_completes_a_task_with_archived_evidence() {
    let mut fixture = Fixture::start(vec![
        read_first_message(),
        hash_word_from_evidence(),
        final_from_digest(),
    ])
    .await;
    let model = fixture.model();
    let history = history();
    let report = model
        .run_turn(
            &history,
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert_eq!(report.result.unwrap(), format!("BOX-{}", digest(CODE_WORD)));
    assert_eq!(report.archive_reads.len(), 1);
    let read = &report.archive_reads[0];
    assert_eq!(
        (read.call_id.as_str(), read.outcome, read.error),
        ("read-1", Outcome::Completed, None)
    );
    assert_eq!(
        report.tool.as_ref().unwrap().digest.as_deref(),
        Some(digest(CODE_WORD).as_str())
    );
    // The transcript keeps the read call and its paired result in order.
    let tail = &report.transcript[history.len()..];
    assert_eq!(tail[1]["tool_calls"][0]["id"], "read-1");
    assert_eq!(tail[2]["role"], "tool");
    assert_eq!(tail[2]["tool_call_id"], "read-1");
    assert_eq!(tail[3]["tool_calls"][0]["id"], "hash-1");
    assert_eq!(report.model_requests, 3);
    let chats = fixture.chats();
    // The final request has no tools; the hash request still offers the reader.
    assert!(chats[2]["tools"].is_null() || offered(&chats[2]).is_empty());
}

#[tokio::test]
async fn refusals_are_paired_results_and_the_model_can_correct() {
    let wrong_source: Script = Box::new(|request| {
        let meta = marker(request).unwrap();
        call(
            "bad-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": "message-0000000000000000-0", "offset": 0, "limit": 64}),
        )
    });
    let bad_page: Script = Box::new(|request| {
        assert_eq!(last_tool_content(request)["error"], "source_out_of_scope");
        let meta = marker(request).unwrap();
        call(
            "bad-2",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 999_999, "limit": 64}),
        )
    });
    let other_archive: Script = Box::new(|request| {
        assert_eq!(last_tool_content(request)["error"], "invalid_page");
        let meta = marker(request).unwrap();
        call(
            "bad-3",
            "context_archive_read",
            json!({"archive_id": "f".repeat(64), "source_id": source_id(&meta, 0), "offset": 0, "limit": 64}),
        )
    });
    let good: Script = Box::new(|request| {
        assert_eq!(last_tool_content(request)["error"], "archive_out_of_scope");
        let meta = marker(request).unwrap();
        call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 4096}),
        )
    });
    let mut fixture = Fixture::start(vec![
        wrong_source,
        bad_page,
        other_archive,
        good,
        hash_word_from_evidence(),
        final_from_digest(),
    ])
    .await;
    let report = fixture
        .model()
        .run_turn(
            &history(),
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert_eq!(report.result.unwrap(), format!("BOX-{}", digest(CODE_WORD)));
    let errors: Vec<_> = report.archive_reads.iter().map(|r| r.error).collect();
    assert_eq!(
        errors,
        [
            Some("source_out_of_scope"),
            Some("invalid_page"),
            Some("archive_out_of_scope"),
            None
        ]
    );
    assert_eq!(fixture.chats().len(), 6);
}

#[tokio::test]
async fn lookups_are_bounded_per_run() {
    let read: fn() -> Script = || {
        Box::new(|request| {
            let meta = marker(request).unwrap();
            let n = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .count();
            call(
                &format!("read-{n}"),
                "context_archive_read",
                json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 8}),
            )
        })
    };
    let mut fixture = Fixture::start((0..5).map(|_| read()).collect()).await;
    let report = fixture
        .model()
        .run_turn(
            &history(),
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput("too many archive reads"))
    ));
    assert_eq!(report.archive_reads.len(), 4);
    assert!(report.tool.is_none());
    // Every settled read stays paired in the returned transcript.
    let tools = report
        .transcript
        .iter()
        .filter(|m| m["role"] == "tool")
        .count();
    assert_eq!(tools, 4);
    assert_eq!(fixture.chats().len(), 5);
}

#[tokio::test]
async fn the_reader_is_not_offered_and_is_refused_without_an_archive() {
    let script: Script = Box::new(|request| {
        assert!(marker(request).is_none());
        assert_eq!(offered(request), ["sha256_text"]);
        call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": "a".repeat(64), "source_id": "message-aaaaaaaaaaaaaaaa-0", "offset": 0, "limit": 8}),
        )
    });
    let mut fixture = Fixture::start(vec![script]).await;
    let report = fixture
        .model()
        .run(
            "Hash the code word.",
            &CancellationToken::new(),
            |_| -> future::Ready<ApprovalDecision> { panic!("missing archive reached approval") },
        )
        .await;
    assert!(matches!(report.result, Err(RunError::ModelOutput(_))));
    assert!(report.archive_reads.is_empty());
    assert!(report.transcript.is_empty());
    assert_eq!(fixture.chats().len(), 1);
}

#[tokio::test]
async fn an_archive_from_an_earlier_run_is_out_of_scope() {
    // Run one: read the archive and finish.
    let first = Fixture::start(vec![
        read_first_message(),
        hash_word_from_evidence(),
        final_from_digest(),
    ])
    .await;
    let report = first
        .model()
        .run_turn(
            &history(),
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    let old_archive = report.archive_reads[0]
        .requested_archive_id
        .clone()
        .unwrap();
    // Run two continues that transcript, whose view archives a different prefix.
    let stale: Script = Box::new(move |request| {
        let meta = marker(request).unwrap();
        assert_ne!(
            meta["archive_id"],
            old_archive.as_str(),
            "fixture must produce a new archive"
        );
        call(
            "read-9",
            "context_archive_read",
            json!({"archive_id": old_archive, "source_id": source_id(&meta, 0), "offset": 0, "limit": 8}),
        )
    });
    let give_up: Script = Box::new(|request| {
        assert_eq!(last_tool_content(request)["error"], "archive_out_of_scope");
        answer("cannot")
    });
    let mut second = Fixture::start(vec![stale, give_up]).await;
    let mut long = report.transcript.clone();
    for turn in 8..12 {
        long.push(json!({"role": "user", "content": format!("turn {turn} {}", "y".repeat(3_000))}));
        long.push(json!({"role": "assistant", "content": format!("ok {turn}")}));
    }
    let report = second
        .model()
        .run_turn(&long, "Hash it again.", &CancellationToken::new(), allow)
        .await;
    assert_eq!(report.archive_reads[0].error, Some("archive_out_of_scope"));
    // A text answer instead of the one required proposal is still refused.
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput("expected one tool proposal"))
    ));
    assert_eq!(second.chats().len(), 2);
}

#[tokio::test]
async fn cancelling_after_a_read_proposal_records_no_late_result() {
    let token = CancellationToken::new();
    let cancel = token.clone();
    let read_then_cancel: Script = Box::new(move |request| {
        let reply = read_first_message()(request);
        cancel.cancel();
        reply
    });
    let mut fixture = Fixture::start(vec![read_then_cancel]).await;
    let history = history();
    let report = fixture
        .model()
        .run_turn(
            &history,
            "Hash the code word from my first message.",
            &token,
            allow,
        )
        .await;
    assert!(matches!(report.result, Err(RunError::Cancelled)));
    // Either the response wait or the lookup observed the cancel; in both
    // cases no unpaired read call or late result reaches the transcript.
    assert_eq!(report.transcript, history);
    assert!(
        report
            .archive_reads
            .iter()
            .all(|r| r.outcome == Outcome::Cancelled)
    );
    assert_eq!(fixture.chats().len(), 1);
}

#[tokio::test]
async fn a_read_reusing_a_history_call_id_is_refused_before_lookup() {
    let mut history = history();
    // A settled earlier exchange whose call ID the model then reuses.
    history.extend([
        json!({"role": "user", "content": "hash a"}),
        json!({"role": "assistant", "content": "", "tool_calls": [{
            "id": "old-1", "type": "function",
            "function": {"name": "sha256_text", "arguments": {"text": "a"}}
        }]}),
        json!({"role": "tool", "tool_call_id": "old-1", "content": digest("a")}),
        json!({"role": "assistant", "content": "done"}),
    ]);
    let reuse: Script = Box::new(|request| {
        let meta = marker(request).unwrap();
        call(
            "old-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 8}),
        )
    });
    let mut fixture = Fixture::start(vec![reuse]).await;
    let report = fixture
        .model()
        .run_turn(
            &history,
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "tool call identity repeats an earlier call"
        ))
    ));
    assert!(report.archive_reads.is_empty());
    assert_eq!(report.transcript, history);
    assert_eq!(fixture.chats().len(), 1);
}
