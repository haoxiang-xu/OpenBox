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
        self.model_with(8_192)
    }

    fn model_with(&self, window: u32) -> NativeModel {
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
    // One Cancelled record if the lookup saw it, none if the response wait
    // did; the lookup branch itself is pinned by `settle_tests` in lib.rs.
    assert!(report.archive_reads.len() <= 1);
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

/// A long archived message (the code word plus `filler`) and enough later
/// turns to push it out of the view.
fn long_history(filler: &str) -> Vec<Value> {
    let mut history = vec![
        json!({"role": "user", "content": format!("Remember this code word: {CODE_WORD}. {filler}")}),
        json!({"role": "assistant", "content": "Noted."}),
    ];
    for turn in 0..12 {
        history
            .push(json!({"role": "user", "content": format!("turn {turn} {}", "x".repeat(4_000))}));
        history.push(json!({"role": "assistant", "content": format!("ok {turn}")}));
    }
    history
}

/// A scripted model that reads archived message 0 while the reader is offered
/// and it has reads left, starting at `limit` and dividing it by `shrink`
/// after each `page_too_large`; then it hashes the code word and answers with
/// the digest it is given.
/// `pad` fills every read proposal up to the raw caps: 512 bytes of assistant
/// text and a 256-byte call ID (the acceptance pass 3 probe).
fn fill(prefix: &str, pad: char, bytes: usize) -> String {
    let mut out = prefix.to_owned();
    while out.len() + pad.len_utf8() <= bytes {
        out.push(pad);
    }
    out
}

fn adaptive_padded(max_reads: usize, limit: u64, shrink: u64, pad: Option<char>) -> Vec<Script> {
    (0..max_reads + 2)
        .map(|_| -> Script {
            Box::new(move |request| {
                let messages = request["messages"].as_array().unwrap();
                let last = messages.last().unwrap();
                if last["role"] == "tool" && last["content"].as_str().unwrap().len() == 64 {
                    return answer(&format!("BOX-{}", last["content"].as_str().unwrap()));
                }
                let pages: Vec<Value> = messages
                    .iter()
                    .filter(|m| m["role"] == "tool")
                    .map(|m| serde_json::from_str(m["content"].as_str().unwrap()).unwrap())
                    .collect();
                let refusals = pages.iter().filter(|p| p["error"] == "page_too_large").count() as u32;
                if offered(request).contains(&"context_archive_read".to_owned()) && pages.len() < max_reads {
                    let meta = marker(request).unwrap();
                    let id = format!("read-{}-", pages.len());
                    let mut reply = call(
                        &pad.map_or(id.clone(), |c| fill(&id, c, 256)),
                        "context_archive_read",
                        json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0,
                               "limit": (limit / shrink.pow(refusals)).max(1)}),
                    );
                    if let Some(c) = pad {
                        reply["message"]["content"] = json!(fill("", c, 512));
                    }
                    return reply;
                }
                call("hash-1", "sha256_text", json!({"text": CODE_WORD}))
            })
        })
        .collect()
}

async fn adaptive_run(
    window: u32,
    filler: &str,
    max_reads: usize,
    shrink: u64,
) -> openbox_native::RunReport {
    padded_run(window, filler, max_reads, shrink, None).await
}

async fn padded_run(
    window: u32,
    filler: &str,
    max_reads: usize,
    shrink: u64,
    pad: Option<char>,
) -> openbox_native::RunReport {
    let mut fixture = Fixture::start(adaptive_padded(max_reads, 4_096, shrink, pad)).await;
    let report = fixture
        .model_with(window)
        .run_turn(
            &long_history(filler),
            "Hash the code word.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    let budget = u64::from(
        fixture
            .model_with(window)
            .context_budget()
            .available_input_tokens,
    );
    assert!(
        report
            .turns
            .iter()
            .all(|t| t.estimated_input_tokens <= budget)
    );
    // The marker names the reader only when the reader is offered.
    for chat in fixture.chats() {
        if let Some(meta) = marker(&chat) {
            let offered = offered(&chat).contains(&"context_archive_read".to_owned());
            let expected = if offered {
                json!("context_archive_read")
            } else {
                Value::Null
            };
            assert_eq!(meta["read_tool"], expected, "window {window}");
        }
    }
    report
}

#[tokio::test]
async fn m1_reads_that_would_overflow_the_window_are_refused_not_fatal() {
    let expected = format!("BOX-{}", digest(CODE_WORD));
    let ascii = "z".repeat(3_900);
    let han = "记".repeat(3_900);
    for (window, filler, shrink) in [
        (8_192u32, &ascii, 4u64),
        (4_096, &ascii, 4),
        // Acceptance pass 2 inputs (M1b), halving after each refusal.
        (3_629, &ascii, 2),
        (3_666, &ascii, 2),
        (3_111, &han, 2),
        (4_406, &han, 2),
    ] {
        let report = adaptive_run(window, filler, 4, shrink).await;
        assert_eq!(
            report.result.as_deref().ok(),
            Some(expected.as_str()),
            "window {window}: {:?} {:?}",
            report.result,
            report.archive_reads
        );
        let errors: Vec<_> = report.archive_reads.iter().map(|r| r.error).collect();
        assert!(
            errors
                .iter()
                .all(|e| matches!(e, None | Some("page_too_large"))),
            "window {window}: {errors:?}"
        );
    }
    // The refusal path itself is exercised: at 3000 a full page is refused
    // and the smaller retry completes the task.
    let report = adaptive_run(3_000, &ascii, 4, 2).await;
    assert_eq!(report.result.as_deref().ok(), Some(expected.as_str()));
    assert!(
        report
            .archive_reads
            .iter()
            .any(|r| r.error == Some("page_too_large"))
    );
    assert!(report.archive_reads.iter().any(|r| r.error.is_none()));
}

/// Acceptance pass 2 sweep: three kinds of archived content, windows from
/// 3000 to 9993 in steps of 37, one or four reads. No read sequence may push
/// the run past its window. About a minute; run with `--ignored`, as the
/// `archive-mutation` CI job does.
#[tokio::test]
#[ignore = "slow sweep; run explicitly"]
async fn m1b_no_read_sequence_exceeds_the_window() {
    let expected = format!("BOX-{}", digest(CODE_WORD));
    let fillers = ["z".repeat(3_900), "记".repeat(3_900), "\u{1}".repeat(3_900)];
    for filler in &fillers {
        for window in (3_000u32..10_000).step_by(37) {
            for reads in [1, 4] {
                let report = adaptive_run(window, filler, reads, 2).await;
                assert_eq!(
                    report.result.as_deref().ok(),
                    Some(expected.as_str()),
                    "window {window} reads {reads}: {:?} {:?}",
                    report.result,
                    report.archive_reads
                );
            }
        }
    }
}

#[tokio::test]
async fn m2_the_reader_definition_is_counted_in_the_budget() {
    let mut fixture = Fixture::start(vec![
        read_first_message(),
        hash_word_from_evidence(),
        final_from_digest(),
    ])
    .await;
    let model = fixture.model();
    let history = history();
    let prompt = "Hash the code word from my first message.";
    let report = model
        .run_turn(&history, prompt, &CancellationToken::new(), allow)
        .await;
    report.result.unwrap();
    let mut transcript = history.clone();
    transcript.push(json!({"role": "user", "content": prompt}));
    let chats = fixture.chats();
    let archive_id = marker(&chats[0]).unwrap()["archive_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let both = openbox_context::estimate_context_tokens(&[json!({"tools": [
        openbox_native::sha256_definition(),
        openbox_native::archive_tool::definition(&archive_id),
    ]})])
    .unwrap()
    .total_tokens;
    let budget = u64::from(model.context_budget().available_input_tokens);
    let view = openbox_context::trim(&transcript, budget, both).unwrap();
    assert_eq!(view.archive().unwrap().id(), archive_id);
    assert_eq!(
        report.turns[0].estimated_input_tokens,
        view.estimate().total_tokens + both
    );
    assert_eq!(offered(&chats[0]), ["sha256_text", "context_archive_read"]);
}

#[tokio::test]
async fn m4_a_superseded_archive_in_the_same_run_is_expired() {
    let first_id = Arc::new(Mutex::new(String::new()));
    let keep = Arc::clone(&first_id);
    let read: Script = Box::new(move |request| {
        let meta = marker(request).unwrap();
        *keep.lock().unwrap() = meta["archive_id"].as_str().unwrap().to_owned();
        call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 4096}),
        )
    });
    let old = Arc::clone(&first_id);
    let stale: Script = Box::new(move |request| {
        let meta = marker(request).unwrap();
        let old = old.lock().unwrap().clone();
        assert_ne!(
            meta["archive_id"],
            old.as_str(),
            "the read must move the view to a new archive"
        );
        call(
            "read-2",
            "context_archive_read",
            json!({"archive_id": old, "source_id": source_id(&meta, 0), "offset": 0, "limit": 64}),
        )
    });
    let hash: Script = Box::new(|request| {
        assert_eq!(last_tool_content(request)["error"], "archive_expired");
        call("hash-1", "sha256_text", json!({"text": CODE_WORD}))
    });
    let mut fixture = Fixture::start(vec![read, stale, hash, final_from_digest()]).await;
    let report = fixture
        .model_with(6_144)
        .run_turn(
            &long_history(&"z".repeat(3_000)),
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert_eq!(report.result.unwrap(), format!("BOX-{}", digest(CODE_WORD)));
    let errors: Vec<_> = report.archive_reads.iter().map(|r| r.error).collect();
    assert_eq!(errors, [None, Some("archive_expired")]);
    assert_eq!(fixture.chats().len(), 4);
}

#[tokio::test]
async fn a_read_call_id_over_256_bytes_is_refused() {
    let long: Script = Box::new(|request| {
        let meta = marker(request).unwrap();
        call(
            &"r".repeat(257),
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 8}),
        )
    });
    let mut fixture = Fixture::start(vec![long]).await;
    let history = history();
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
        Err(RunError::ModelOutput("unexpected tool or call identity"))
    ));
    assert!(report.archive_reads.is_empty());
    assert_eq!(report.transcript, history);
    assert_eq!(fixture.chats().len(), 1);
}

#[tokio::test]
async fn an_oversized_read_proposal_is_refused_before_lookup() {
    let big: Script = Box::new(|request| {
        let meta = marker(request).unwrap();
        call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": "s".repeat(2_000), "offset": 0, "limit": 8}),
        )
    });
    let mut fixture = Fixture::start(vec![big]).await;
    let history = history();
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
        Err(RunError::ModelOutput("archive read proposal too large"))
    ));
    assert!(report.archive_reads.is_empty());
    assert_eq!(report.transcript, history);
    assert_eq!(fixture.chats().len(), 1);
}

/// Acceptance pass 3 (M1c): read proposals filled to the raw caps with plain,
/// quote, control and multi-byte characters. A proposal is either accepted and
/// the run completes, or (only when its escaped size exceeds the reserve) the
/// run fails before the proposal enters the transcript. No run may end in a
/// budget error. About two minutes; run with `--ignored`.
#[tokio::test]
#[ignore = "slow sweep; run explicitly"]
async fn m1c_escaped_read_proposals_never_exceed_the_window() {
    let expected = format!("BOX-{}", digest(CODE_WORD));
    let fillers = ["z".repeat(3_900), "\u{1}".repeat(3_900)];
    for filler in &fillers {
        for pad in ['a', '"', '\u{1}', '记'] {
            for window in (3_000u32..10_000).step_by(37) {
                let report = padded_run(window, filler, 4, 2, Some(pad)).await;
                match &report.result {
                    Ok(answer) => assert_eq!(answer, &expected),
                    Err(RunError::ModelOutput("archive read proposal too large")) if pad != 'a' => {
                        assert!(report.transcript.len() <= long_history(filler).len() + 1 + 2 * 4);
                    }
                    other => panic!(
                        "window {window} pad {pad:?}: {other:?} {:?}",
                        report.archive_reads
                    ),
                }
            }
        }
    }
}

#[tokio::test]
async fn m1c_escaped_proposals_are_measured_like_the_budget() {
    // A quote-filled proposal at the raw caps escapes to more than the
    // reserve and is refused before lookup; the same size in plain text runs.
    let history = long_history(&"z".repeat(3_900));
    for (pad, ok) in [('a', true), ('"', false), ('\u{1}', false)] {
        let mut fixture = Fixture::start(adaptive_padded(1, 4_096, 2, Some(pad))).await;
        let report = fixture
            .model()
            .run_turn(
                &history,
                "Hash the code word.",
                &CancellationToken::new(),
                allow,
            )
            .await;
        if ok {
            assert_eq!(report.result.unwrap(), format!("BOX-{}", digest(CODE_WORD)));
        } else {
            assert!(
                matches!(
                    report.result,
                    Err(RunError::ModelOutput("archive read proposal too large"))
                ),
                "{pad:?}: {:?}",
                report.result
            );
            assert!(report.archive_reads.is_empty());
            assert_eq!(report.transcript, history);
            assert_eq!(fixture.chats().len(), 1);
        }
    }
}

#[tokio::test]
async fn m5_a_read_proposal_that_would_poison_the_transcript_is_refused() {
    let poison: Script = Box::new(|request| {
        let meta = marker(request).unwrap();
        let mut reply = call(
            "read-1",
            "context_archive_read",
            json!({"archive_id": meta["archive_id"], "source_id": source_id(&meta, 0), "offset": 0, "limit": 8}),
        );
        reply["message"]["content"] = json!(format!("{MARKER} looking it up"));
        reply
    });
    let mut fixture = Fixture::start(vec![poison]).await;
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
    assert!(matches!(
        report.result,
        Err(RunError::ModelOutput(
            "archive read proposal would make the transcript unusable"
        ))
    ));
    assert!(report.archive_reads.is_empty());
    assert_eq!(report.transcript, history);
    assert_eq!(fixture.chats().len(), 1);

    // The returned transcript still continues: the next turn is admitted and
    // reaches the model.
    let mut next = Fixture::start(vec![
        read_first_message(),
        hash_word_from_evidence(),
        final_from_digest(),
    ])
    .await;
    let report = next
        .model()
        .run_turn(
            &report.transcript,
            "Hash the code word from my first message.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert_eq!(report.result.unwrap(), format!("BOX-{}", digest(CODE_WORD)));
    assert_eq!(next.chats().len(), 3);
}

#[tokio::test]
async fn every_returned_transcript_with_reads_is_admitted_by_the_next_turn() {
    let mut first = Fixture::start(vec![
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
    report.result.unwrap();
    assert_eq!(first.chats().len(), 3);
    let second = Fixture::start(vec![
        Box::new(|_: &Value| call("h2", "sha256_text", json!({"text": "x"}))) as Script,
        Box::new(|_: &Value| answer("ok")),
    ])
    .await;
    let again = second
        .model()
        .run_turn(
            &report.transcript,
            "Hash x.",
            &CancellationToken::new(),
            allow,
        )
        .await;
    assert_eq!(again.result.unwrap(), "ok");
}
