//! A single-run, loopback Host for the native OpenBox terminal session.

use std::{
    env,
    error::Error,
    io::{self, Write},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State, rejection::JsonRejection},
    http::{HeaderName, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use openbox_execution::ApprovalDecision;
use openbox_native::{ApprovalRequest, NativeModel, RunError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncReadExt,
    net::TcpListener,
    sync::{oneshot, watch},
};
use tokio_stream::{StreamExt, wrappers::WatchStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Idle,
    Running,
    AwaitingApproval,
    SettlingApproval,
    CancelRequested,
    Completed,
    Denied,
    Cancelled,
    Failed,
}

#[derive(Clone, Serialize)]
struct ApprovalView {
    id: Uuid,
    call_id: String,
    text: String,
}

#[derive(Clone, Serialize)]
struct ResultView {
    answer: Option<String>,
    error: Option<String>,
    receipt: Option<ReceiptView>,
    model_requests: u8,
    turns: Vec<TurnView>,
}

#[derive(Clone, Serialize)]
struct ReceiptView {
    call_id: String,
    digest: String,
}

#[derive(Clone, Serialize)]
struct TurnView {
    input_tokens: Option<i32>,
    output_tokens: Option<i32>,
}

#[derive(Clone, Serialize)]
struct Snapshot {
    run_id: Uuid,
    revision: u8,
    model: String,
    phase: Phase,
    approval: Option<ApprovalView>,
    result: Option<ResultView>,
}

struct Operation {
    snapshot: Snapshot,
    decision: Option<oneshot::Sender<ApprovalDecision>>,
}

struct Host {
    model: NativeModel,
    authority: String,
    authorization: String,
    operation: Mutex<Operation>,
    updates: watch::Sender<Snapshot>,
    cancel: CancellationToken,
}

impl Host {
    fn publish(&self, operation: &mut Operation) {
        operation.snapshot.revision += 1;
        self.updates.send_replace(operation.snapshot.clone());
    }

    async fn run(self: Arc<Self>, prompt: String) {
        let report = self
            .model
            .run(&prompt, &self.cancel, |request| self.approval(request))
            .await;
        let (phase, answer, error) = match report.result {
            Ok(answer) => (Phase::Completed, Some(answer), None),
            Err(RunError::Denied) => (Phase::Denied, None, None),
            Err(RunError::Cancelled) => (Phase::Cancelled, None, None),
            Err(error) => (Phase::Failed, None, Some(error.to_string())),
        };
        let receipt = report.tool.and_then(|tool| {
            tool.digest.map(|digest| ReceiptView {
                call_id: tool.approval.call_id,
                digest,
            })
        });
        let turns = report
            .turns
            .into_iter()
            .map(|turn| TurnView {
                input_tokens: turn.input_tokens,
                output_tokens: turn.output_tokens,
            })
            .collect();
        let mut operation = self.operation.lock().expect("run state");
        operation.decision = None;
        operation.snapshot.approval = None;
        operation.snapshot.phase = phase;
        operation.snapshot.result = Some(ResultView {
            answer,
            error,
            receipt,
            model_requests: report.model_requests,
            turns,
        });
        self.publish(&mut operation);
    }

    async fn approval(&self, request: ApprovalRequest) -> ApprovalDecision {
        let receiver = {
            let mut operation = self.operation.lock().expect("run state");
            if operation.snapshot.phase != Phase::Running {
                return ApprovalDecision::Deny;
            }
            let (decision, receiver) = oneshot::channel();
            operation.decision = Some(decision);
            operation.snapshot.approval = Some(ApprovalView {
                id: Uuid::new_v4(),
                call_id: request.call_id,
                text: request.text,
            });
            operation.snapshot.phase = Phase::AwaitingApproval;
            self.publish(&mut operation);
            receiver
        };
        receiver.await.unwrap_or(ApprovalDecision::Deny)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Allow,
    Deny,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Start {
        run_id: Uuid,
        prompt: String,
    },
    Respond {
        run_id: Uuid,
        approval_id: Uuid,
        decision: Decision,
    },
    Cancel {
        run_id: Uuid,
    },
}

async fn control(
    State(host): State<Arc<Host>>,
    body: Result<Json<Command>, JsonRejection>,
) -> Result<StatusCode, (StatusCode, &'static str)> {
    let Json(command) = body.map_err(|error| (error.status(), "Invalid command"))?;
    let expected_run = match &command {
        Command::Start { run_id, .. }
        | Command::Respond { run_id, .. }
        | Command::Cancel { run_id } => run_id,
    };
    let mut operation = host.operation.lock().expect("run state");
    if &operation.snapshot.run_id != expected_run {
        return Err((StatusCode::NOT_FOUND, "Unknown run"));
    }
    let phase = operation.snapshot.phase;
    match command {
        Command::Start { prompt, .. } if phase == Phase::Idle => {
            operation.snapshot.phase = Phase::Running;
            tokio::spawn(Arc::clone(&host).run(prompt));
        }
        Command::Respond {
            approval_id,
            decision,
            ..
        } if phase == Phase::AwaitingApproval => {
            if !operation
                .snapshot
                .approval
                .as_ref()
                .is_some_and(|approval| approval.id == approval_id)
            {
                return Err((StatusCode::CONFLICT, "Approval is stale"));
            }
            let decision = match decision {
                Decision::Allow => ApprovalDecision::Allow,
                Decision::Deny => ApprovalDecision::Deny,
            };
            let sender = operation
                .decision
                .take()
                .ok_or((StatusCode::CONFLICT, "Approval is closed"))?;
            sender
                .send(decision)
                .map_err(|_| (StatusCode::CONFLICT, "Approval is closed"))?;
            operation.snapshot.approval = None;
            operation.snapshot.phase = Phase::SettlingApproval;
        }
        Command::Cancel { .. }
            if matches!(
                phase,
                Phase::Running | Phase::AwaitingApproval | Phase::SettlingApproval
            ) =>
        {
            host.cancel.cancel();
            operation.decision = None;
            operation.snapshot.approval = None;
            operation.snapshot.phase = Phase::CancelRequested;
        }
        _ => return Err((StatusCode::CONFLICT, "Command no longer applies to the run")),
    }
    host.publish(&mut operation);
    Ok(StatusCode::ACCEPTED)
}

async fn updates(State(host): State<Arc<Host>>) -> impl IntoResponse {
    let stream = WatchStream::new(host.updates.subscribe())
        .map(|snapshot| Event::default().event("snapshot").json_data(snapshot));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn authorize(State(host): State<Arc<Host>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let matches = |name: HeaderName, expected: &str| {
        let all = headers.get_all(name);
        let mut values = all.iter();
        values
            .next()
            .is_some_and(|value| bool::from(value.as_bytes().ct_eq(expected.as_bytes())))
            && values.next().is_none()
    };
    if headers.contains_key(header::ORIGIN)
        || !matches(header::HOST, &host.authority)
        || !matches(header::AUTHORIZATION, &host.authorization)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments = env::args().skip(1).collect::<Vec<_>>();
    let [endpoint, model, window] = arguments.as_slice() else {
        return Err(
            "usage: openbox-native-host <loopback-ollama-address> <model> <num_ctx>".into(),
        );
    };
    let native_model = NativeModel::ollama(endpoint.parse()?, model.clone(), window.parse()?)?;
    // Fail before bootstrap if the server would use a different window than we plan for.
    native_model.verify_context_window().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let authority = listener.local_addr()?.to_string();
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let snapshot = Snapshot {
        run_id: Uuid::new_v4(),
        revision: 0,
        model: model.clone(),
        phase: Phase::Idle,
        approval: None,
        result: None,
    };
    let host = Arc::new(Host {
        model: native_model,
        authorization: format!("Bearer {token}"),
        authority: authority.clone(),
        updates: watch::channel(snapshot.clone()).0,
        operation: Mutex::new(Operation {
            snapshot: snapshot.clone(),
            decision: None,
        }),
        cancel: CancellationToken::new(),
    });
    let router = Router::new()
        .route("/v1/control", post(control))
        .route("/v1/events", get(updates))
        .layer(DefaultBodyLimit::max(32 * 1024))
        .layer(middleware::from_fn_with_state(Arc::clone(&host), authorize))
        .with_state(Arc::clone(&host));

    println!(
        "{}",
        json!({
            "version": 1, "endpoint": format!("http://{authority}"), "token": token, "run_id": snapshot.run_id
        })
    );
    io::stdout().flush()?;
    // The parent owns this single-run Host. EOF also handles an unexpected parent exit.
    let mut stdin = tokio::io::stdin();
    let mut shutdown = [0];
    tokio::select! {
        result = axum::serve(listener, router) => result?,
        _ = stdin.read(&mut shutdown) => host.cancel.cancel(),
    }
    Ok(())
}
