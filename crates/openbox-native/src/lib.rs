//! Native, in-process model and tool execution for a bounded Ollama run.
//!
//! Each run continues a canonical transcript (empty for a fresh conversation).
//! Every model request is planned against the provider context window with
//! `openbox_context::trim`, so the bytes sent always fit the declared window or
//! the run fails before dispatch; see `context` and `verify_context_window`.

use std::{future::Future, net::SocketAddr, time::Duration};

use genai::{
    Client, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{ChatOptions, ChatRequest, ChatResponse, ReasoningEffort, StopReason, Tool},
    resolver::{AuthData, Endpoint},
};
use openbox_context::{ContextBudget, ContextError, resolve_context_budget};
use openbox_execution::{
    Actor, ApprovalDecision, EffectReceipt, Execution, ExecutionError, InvocationId, Outcome,
    Permission, Policy, Source, State, sha256,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const MODEL_ACTOR: &str = "native-model";
const APPROVER: &str = "local-operator";
const MAX_PROMPT_BYTES: usize = 4 * 1024;
const MAX_OUTPUT_TOKENS: u32 = 256;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
// Wire budgets enforced while bytes are read (see `transport`). The response budget
// leaves room for the status line, headers and chunked framing around the body.
const MAX_RESPONSE_WIRE_BYTES: usize = MAX_RESPONSE_BYTES + 16 * 1024;
// Our own requests are bounded too. A continuation re-sends the prompt (escaped JSON
// can be up to 6x its UTF-8 size), the assistant tool call genai decoded from a response
// that already passed the response budget (re-serializing never grows it), and the
// tool result. 1 MiB covers all of that with room for headers; see the const assert.
const MAX_REQUEST_WIRE_BYTES: usize = 1024 * 1024;
const _: () =
    assert!(6 * MAX_PROMPT_BYTES + MAX_RESPONSE_WIRE_BYTES + 64 * 1024 <= MAX_REQUEST_WIRE_BYTES);
const OVERSIZED: &str = "Ollama response exceeds the byte limit";
const STALLED: &str = "Ollama response stalled";
// Canonical history the caller hands in is bounded like everything else we send.
const MAX_HISTORY_BYTES: usize = 512 * 1024;
const _: () = assert!(
    MAX_HISTORY_BYTES + 6 * MAX_PROMPT_BYTES + MAX_RESPONSE_WIRE_BYTES + 64 * 1024
        <= 2 * MAX_REQUEST_WIRE_BYTES
);
// A SHA-256 hex digest is the only tool result this run produces.
const DIGEST_HEX_LEN: usize = 64;

pub mod archive_tool;
mod context;
mod transport;

pub use archive_tool::ArchiveRead;

// Bound the response retained by our protocol after genai decodes HTTP JSON.
struct ResponseBudget {
    remaining: usize,
}

impl std::io::Write for ResponseBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("provider response exceeds the byte limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One explicitly configured loopback Ollama service and model.
pub struct NativeModel {
    client: Client,
    http: reqwest::Client,
    endpoint: SocketAddr,
    model: String,
    budget: ContextBudget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub invocation_id: InvocationId,
    pub call_id: String,
    pub text: String,
}

#[derive(Debug)]
pub struct ToolRecord {
    pub approval: ApprovalRequest,
    pub outcome: Outcome,
    pub digest: Option<String>,
}

#[derive(Debug)]
pub struct ModelTurn {
    pub reported_model: Option<String>,
    pub stop_reason: Option<String>,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
    /// Our estimate for the planned view plus tool definitions (Unchain P0 rule).
    pub estimated_input_tokens: u64,
    /// Set when older history was archived to fit the window.
    pub archive_id: Option<String>,
}

#[derive(Debug)]
pub struct RunReport {
    /// Attempted model rounds. A cancelled request may have reached the provider.
    pub model_requests: u8,
    pub turns: Vec<ModelTurn>,
    pub tool: Option<ToolRecord>,
    /// `context_archive_read` lookups in call order, including refusals (H18).
    pub archive_reads: Vec<ArchiveRead>,
    /// Canonical transcript: the input history plus every message this run
    /// settled (prompt, tool call and result, final answer). A failed request adds
    /// nothing for itself, so the caller can continue from what is certain.
    pub transcript: Vec<Value>,
    pub result: Result<String, RunError>,
}

#[derive(Default)]
struct Evidence {
    model_requests: u8,
    turns: Vec<ModelTurn>,
    tool: Option<ToolRecord>,
    archive_reads: Vec<ArchiveRead>,
    transcript: Vec<Value>,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("expected a loopback Ollama endpoint and a local model name")]
    InvalidTarget,
    #[error("could not configure the HTTP client")]
    HttpClient(#[from] reqwest::Error),
    #[error("prompt must contain 1 to {MAX_PROMPT_BYTES} UTF-8 bytes")]
    InvalidPrompt,
    #[error("history is not a supported canonical transcript")]
    InvalidHistory,
    #[error("context does not fit the model window: {0}")]
    Context(#[from] ContextError),
    #[error("model context window could not be verified: {0}")]
    ContextWindow(&'static str),
    #[error("could not open the bounded model connection")]
    Transport(#[source] std::io::Error),
    #[error("model request failed")]
    Provider(#[source] Box<genai::Error>),
    #[error("unsupported model output: {0}")]
    ModelOutput(&'static str),
    #[error("tool execution rejected: {0:?}")]
    Tool(ExecutionError),
    #[error("tool approval denied")]
    Denied,
    #[error("run cancelled")]
    Cancelled,
}

impl NativeModel {
    /// `window_tokens` is the provider context window (Ollama `num_ctx`) every
    /// request is planned against. genai 0.7.6 cannot send `num_ctx`, so a caller
    /// talking to a real server must confirm it with `verify_context_window`.
    pub fn ollama(
        endpoint: SocketAddr,
        model: impl Into<String>,
        window_tokens: u32,
    ) -> Result<Self, RunError> {
        let model = model.into();
        let budget =
            resolve_context_budget(window_tokens, Some(i64::from(MAX_OUTPUT_TOKENS)), None)
                .map_err(|_| RunError::ContextWindow("window too small for the output reserve"))?;
        if !endpoint.ip().is_loopback()
            || endpoint.port() == 0
            || model.is_empty()
            || model.contains("::")
            || !model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._:/".contains(&c))
        {
            return Err(RunError::InvalidTarget);
        }

        let http = reqwest::Client::builder()
            .no_proxy()
            // genai enables reqwest's gzip feature. Automatic decoding would let a small
            // compressed body inflate past the wire budget before genai reads it all.
            // Disable every decoder so the bytes genai reads are the bytes we counted.
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            // Each exchange gets its own relay connection; never reuse one.
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(90))
            .build()?;
        let client = Client::builder()
            .with_reqwest(http.clone())
            .with_adapter_kind(AdapterKind::Ollama)
            .append_provider_config(
                AdapterKind::Ollama,
                Endpoint::from_owned(format!("http://{endpoint}/")),
            )
            .with_chat_options(
                ChatOptions::default()
                    .with_max_tokens(MAX_OUTPUT_TOKENS)
                    .with_temperature(0.0)
                    .with_reasoning_effort(ReasoningEffort::Zero)
                    .with_capture_raw_body(true),
            )
            .build()
            .map_err(|error| RunError::Provider(Box::new(error)))?;
        Ok(Self {
            client,
            http,
            endpoint,
            model,
            budget,
        })
    }

    pub fn context_budget(&self) -> ContextBudget {
        self.budget
    }

    /// Confirms that the server will use exactly the declared window for this model.
    /// Ollama silently drops the oldest tokens past `num_ctx`, and its server-wide
    /// default is not observable, so only an explicit Modelfile `num_ctx` that equals
    /// the declared window (and does not exceed the model's trained length) passes.
    pub async fn verify_context_window(&self) -> Result<(), RunError> {
        const MAX_SHOW_BYTES: usize = 1024 * 1024;
        let relay = transport::Relay::start(
            self.endpoint,
            transport::Limits {
                request: 4 * 1024,
                response: MAX_SHOW_BYTES,
            },
        )
        .await
        .map_err(RunError::Transport)?;
        let response = self
            .http
            .post(format!("http://{}/api/show", relay.addr()))
            .json(&json!({"model": self.model}))
            .send()
            .await
            .map_err(|_| RunError::ContextWindow("model metadata request failed"))?;
        if !response.status().is_success() {
            return Err(RunError::ContextWindow("model metadata request failed"));
        }
        let body = response.bytes().await;
        if relay.response_exceeded() {
            return Err(RunError::ContextWindow(
                "model metadata exceeds the byte limit",
            ));
        }
        let show: Value = body
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or(RunError::ContextWindow("model metadata is not JSON"))?;
        check_window(&show, self.budget.context_window_tokens)
    }

    /// The trusted caller supplies an approval handler for this specific proposed invocation.
    /// Provider input can propose a Tool, but cannot resolve that handler.
    pub async fn run<F, Approval>(
        &self,
        prompt: &str,
        cancel: &CancellationToken,
        approve: F,
    ) -> RunReport
    where
        F: FnOnce(ApprovalRequest) -> Approval,
        Approval: Future<Output = ApprovalDecision>,
    {
        self.run_turn(&[], prompt, cancel, approve).await
    }

    /// Continues `history`, a transcript returned by an earlier run.
    pub async fn run_turn<F, Approval>(
        &self,
        history: &[Value],
        prompt: &str,
        cancel: &CancellationToken,
        approve: F,
    ) -> RunReport
    where
        F: FnOnce(ApprovalRequest) -> Approval,
        Approval: Future<Output = ApprovalDecision>,
    {
        let mut evidence = Evidence {
            transcript: history.to_vec(),
            ..Evidence::default()
        };
        let result = self.complete(prompt, cancel, approve, &mut evidence).await;
        RunReport {
            model_requests: evidence.model_requests,
            turns: evidence.turns,
            tool: evidence.tool,
            archive_reads: evidence.archive_reads,
            transcript: evidence.transcript,
            result,
        }
    }

    /// Plans one request from the transcript. Nothing is sent if it cannot fit.
    /// `reader` says whether this request offers `context_archive_read`.
    /// When it does not, the archive marker's `read_tool` becomes null so the
    /// view never points the model at a Tool it was not given. The estimate
    /// keeps the original (longer) marker, so it stays an upper bound.
    fn plan(
        &self,
        transcript: &[Value],
        tool_overhead: u64,
        reader: bool,
    ) -> Result<(Vec<genai::chat::ChatMessage>, u64, Option<String>), RunError> {
        let view = openbox_context::trim(
            transcript,
            context::input_budget(&self.budget),
            tool_overhead,
        )?;
        let shown: Vec<std::borrow::Cow<'_, Value>> = if reader {
            view.messages().to_vec()
        } else {
            view.messages()
                .iter()
                .map(context::without_reader)
                .collect()
        };
        let messages = context::to_chat(&shown).ok_or(RunError::InvalidHistory)?;
        Ok((
            messages,
            view.estimate().total_tokens + tool_overhead,
            view.archive().map(|archive| archive.id().to_owned()),
        ))
    }

    async fn complete<F, Approval>(
        &self,
        prompt: &str,
        cancel: &CancellationToken,
        approve: F,
        evidence: &mut Evidence,
    ) -> Result<String, RunError>
    where
        F: FnOnce(ApprovalRequest) -> Approval,
        Approval: Future<Output = ApprovalDecision>,
    {
        if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return Err(RunError::InvalidPrompt);
        }
        if !admissible(&evidence.transcript) {
            return Err(RunError::InvalidHistory);
        }
        let mut transcript = evidence.transcript.clone();
        transcript.push(context::user(prompt));

        let sha_definition = sha256_definition();
        let sha_overhead = context::tool_overhead(std::slice::from_ref(&sha_definition))?;
        let tool = Tool::new(sha256::NAME)
            .with_description(SHA256_DESCRIPTION)
            .with_schema(sha_definition["function"]["parameters"].clone());

        // One execution core for the whole run. Archive reads are granted per
        // snapshot (H18); the SHA-256 effect keeps its approval gate below.
        let run_scope = format!("native-run-{}", next_run_scope());
        let mut execution = Execution::new(Policy::default());
        let mut issued: Vec<String> = Vec::new();
        let proposal = loop {
            // Plan without the archive Tool first. Only when Trim archives
            // history is `context_archive_read` offered, and the view is then
            // re-planned with that Tool's definition in the budget.
            let (mut messages, mut estimate, mut archive) =
                self.plan(&transcript, sha_overhead, false)?;
            let mut snapshot = None;
            let mut tools = vec![tool.clone()];
            if archive.is_some() {
                let both = context::tool_overhead(&[
                    sha_definition.clone(),
                    archive_tool::definition(&"0".repeat(64)),
                ])?;
                let sha_only = (messages, estimate, archive);
                (messages, estimate, archive) = self.plan(&transcript, both, true)?;
                // Offer the reader only while one more worst-case read
                // exchange (ending in a refusal) and the SHA-256 reserve
                // still fit. Otherwise the run moves on with `sha256_text`.
                let mut worst = transcript.clone();
                worst.extend(context::read_reserve());
                worst.extend(context::effect_reserve());
                let offer = self.plan(&worst, both, true).is_ok();
                if !offer {
                    (messages, estimate, archive) = sha_only;
                }
                if let Some(id) = archive.as_ref().filter(|_| offer) {
                    tools.push(
                        Tool::new(archive_tool::NAME)
                            .with_description(archive_tool::DESCRIPTION)
                            .with_schema(archive_tool::schema(id)),
                    );
                    snapshot = Some(archive_tool::Snapshot {
                        archive_id: id.clone(),
                        transcript: transcript.clone(),
                        input_budget: context::input_budget(&self.budget),
                        overhead: both,
                    });
                    if !issued.contains(id) {
                        issued.push(id.clone());
                    }
                }
            }
            archive_tool::grant(
                &mut execution,
                MODEL_ACTOR,
                snapshot
                    .as_ref()
                    .map(|s: &archive_tool::Snapshot| s.archive_id.as_str()),
            );
            let response = self
                .request(
                    ChatRequest::new(messages).with_tools(tools),
                    (estimate, archive),
                    cancel,
                    evidence,
                )
                .await?;
            let calls = response.tool_calls();
            let [call] = calls.as_slice() else {
                return Err(RunError::ModelOutput("expected one tool proposal"));
            };
            if call.fn_name != archive_tool::NAME {
                break response;
            }
            if call.call_id.is_empty() || call.call_id.len() > 256 {
                return Err(RunError::ModelOutput("unexpected tool or call identity"));
            }
            let proposal = [
                context::assistant(response.first_text().unwrap_or_default(), &calls),
                context::tool_result(&call.call_id, &archive_tool::longest_refusal(&call.call_id)),
            ];
            if !openbox_context::cost_within(&proposal, &context::read_reserve())? {
                return Err(RunError::ModelOutput("archive read proposal too large"));
            }
            if snapshot.is_none() {
                // Not offered: there is no archive for this view.
                return Err(RunError::ModelOutput("unexpected tool or call identity"));
            }
            if evidence.archive_reads.len() >= archive_tool::MAX_READS_PER_RUN {
                return Err(RunError::ModelOutput("too many archive reads"));
            }
            transcript.push(context::assistant(
                response.first_text().unwrap_or_default(),
                &calls,
            ));
            if !context::settled(
                &[
                    transcript.as_slice(),
                    &[context::tool_result(&call.call_id, "")],
                ]
                .concat(),
            ) {
                return Err(RunError::ModelOutput(
                    "tool call identity repeats an earlier call",
                ));
            }
            // The returned transcript must stay admissible for the next
            // `run_turn` (e.g. text that starts like an archive marker would
            // make every later turn fail), so check before writing it.
            if !admissible(&[transcript.as_slice(), &proposal[1..]].concat()) {
                return Err(RunError::ModelOutput(
                    "archive read proposal would make the transcript unusable",
                ));
            }
            // A page is only returned if the next request, plus room for the
            // required SHA-256 exchange, still fits the window. Otherwise the
            // model gets a paired `page_too_large` refusal it can act on.
            let overhead = snapshot.as_ref().map_or(sha_overhead, |s| s.overhead);
            let fits = |content: &str| {
                let mut trial = transcript.clone();
                trial.push(context::tool_result(&call.call_id, content));
                let usable = admissible(&trial);
                trial.extend(context::effect_reserve());
                usable && self.plan(&trial, overhead, true).is_ok()
            };
            let lookup = archive_tool::lookup(
                &mut execution,
                MODEL_ACTOR,
                &run_scope,
                &call.call_id,
                &call.fn_arguments,
                snapshot.as_ref(),
                &issued,
                cancel,
                fits,
            );
            settle_read(evidence, &mut transcript, &call.call_id, lookup)?;
        };
        let calls = proposal.tool_calls();
        let [call] = calls.as_slice() else {
            return Err(RunError::ModelOutput("expected one tool proposal"));
        };
        if call.fn_name != sha256::NAME || call.call_id.is_empty() || call.call_id.len() > 256 {
            return Err(RunError::ModelOutput("unexpected tool or call identity"));
        }
        transcript.push(context::assistant(
            proposal.first_text().unwrap_or_default(),
            &calls,
        ));
        // The continuation must fit before anyone approves an effect whose result
        // could then not be returned to the model. The digest length is fixed.
        transcript.push(context::tool_result(
            &call.call_id,
            &"0".repeat(DIGEST_HEX_LEN),
        ));
        // The returned transcript must stay admissible for the next `run_turn`, so the
        // new exchange is checked against the whole history now, not after execution.
        // A provider call ID that repeats an earlier one is refused rather than renamed.
        if !context::settled(&transcript) {
            return Err(RunError::ModelOutput(
                "tool call identity repeats an earlier call",
            ));
        }
        self.plan(&transcript, 0, false)?;
        transcript.pop();

        // The SHA-256 grant replaces any archive grant: no archive is readable
        // once the run moves to the effect.
        execution.replace_policy(
            Policy::default()
                .with_grant(
                    Actor::Caller(MODEL_ACTOR.into()),
                    sha256::NAME,
                    sha256::RESOURCE,
                    Permission::Ask,
                )
                .with_approver(APPROVER),
        );
        let invocation_id = sha256::submit(
            &mut execution,
            Source::Callable {
                actor: MODEL_ACTOR.into(),
                scope: run_scope.clone(),
                call_id: call.call_id.clone(),
            },
            &call.fn_arguments.to_string(),
            true,
        )
        .map_err(RunError::Tool)?;
        let text = call.fn_arguments["text"]
            .as_str()
            .ok_or(RunError::Tool(ExecutionError::InvalidInput))?;
        let approval = ApprovalRequest {
            invocation_id,
            call_id: call.call_id.clone(),
            text: text.into(),
        };

        let decision = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            decision = async { approve(approval.clone()).await } => Some(decision),
        };
        if decision.is_none() || cancel.is_cancelled() {
            execution.cancel(invocation_id).map_err(RunError::Tool)?;
            evidence.tool = Some(ToolRecord {
                approval,
                outcome: Outcome::Cancelled,
                digest: None,
            });
            return Err(RunError::Cancelled);
        }
        let decision = decision.ok_or(RunError::Cancelled)?;
        execution
            .respond(invocation_id, APPROVER, decision)
            .map_err(RunError::Tool)?;
        if decision == ApprovalDecision::Deny {
            evidence.tool = Some(ToolRecord {
                approval,
                outcome: Outcome::Denied,
                digest: None,
            });
            return Err(RunError::Denied);
        }

        sha256::dispatch(&mut execution, invocation_id).map_err(RunError::Tool)?;
        let invocation = execution
            .get(invocation_id)
            .ok_or(RunError::Tool(ExecutionError::NotFound))?;
        let (State::Settled(Outcome::Completed), Some(EffectReceipt::Applied(digest))) =
            (invocation.state(), invocation.receipt())
        else {
            return Err(RunError::Tool(ExecutionError::InvalidState));
        };
        let digest = std::str::from_utf8(digest)
            .map_err(|_| RunError::Tool(ExecutionError::InvalidState))?;
        evidence.tool = Some(ToolRecord {
            approval,
            outcome: Outcome::Completed,
            digest: Some(digest.into()),
        });
        transcript.push(context::tool_result(&call.call_id, digest));
        // The exchange is settled: keep it even if the continuation fails.
        evidence.transcript = transcript.clone();

        let (messages, estimate, archive) = self.plan(&transcript, 0, false)?;
        let follow_up = self
            .request(
                ChatRequest::new(messages),
                (estimate, archive),
                cancel,
                evidence,
            )
            .await?;
        if !follow_up.tool_calls().is_empty()
            || !matches!(follow_up.stop_reason, Some(StopReason::Completed(_)))
        {
            return Err(RunError::ModelOutput(
                "expected final text without more tools",
            ));
        }
        let answer = follow_up
            .into_first_text()
            .filter(|text| !text.trim().is_empty())
            .ok_or(RunError::ModelOutput("empty final answer"))?;
        transcript.push(context::assistant(&answer, &[]));
        evidence.transcript = transcript;
        Ok(answer)
    }

    async fn request(
        &self,
        request: ChatRequest,
        (estimated_input_tokens, archive_id): (u64, Option<String>),
        cancel: &CancellationToken,
        evidence: &mut Evidence,
    ) -> Result<ChatResponse, RunError> {
        if cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let relay = transport::Relay::start(
            self.endpoint,
            transport::Limits {
                request: MAX_REQUEST_WIRE_BYTES,
                response: MAX_RESPONSE_WIRE_BYTES,
            },
        )
        .await
        .map_err(RunError::Transport)?;
        let target = ServiceTarget {
            endpoint: Endpoint::from_owned(format!("http://{}/", relay.addr())),
            auth: AuthData::None,
            model: ModelIden::new(AdapterKind::Ollama, self.model.as_str()),
        };
        evidence.model_requests += 1;
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RunError::Cancelled),
            response = self.client.exec_chat(target, request, None) => match response {
                // A close-delimited body cut at the limit can still parse; the relay
                // records the cut before genai can see the connection end.
                Ok(_) | Err(_) if relay.response_exceeded() => {
                    return Err(RunError::ModelOutput(OVERSIZED));
                }
                Ok(_) | Err(_) if relay.response_stalled() => {
                    return Err(RunError::ModelOutput(STALLED));
                }
                Ok(response) => response,
                Err(error) => return Err(RunError::Provider(Box::new(error))),
            },
        };
        drop(relay);
        let raw = response
            .captured_raw_body
            .as_ref()
            .ok_or(RunError::ModelOutput("missing Ollama response body"))?;
        if serde_json::to_writer(
            ResponseBudget {
                remaining: MAX_RESPONSE_BYTES,
            },
            raw,
        )
        .is_err()
        {
            return Err(RunError::ModelOutput(OVERSIZED));
        }
        let reported_model = raw.get("model").and_then(Value::as_str);
        evidence.turns.push(ModelTurn {
            reported_model: reported_model.map(str::to_owned),
            stop_reason: response
                .stop_reason
                .as_ref()
                .map(|reason| reason.raw().into()),
            input_tokens: response.usage.prompt_tokens,
            output_tokens: response.usage.completion_tokens,
            estimated_input_tokens,
            archive_id,
        });

        if raw.get("done").and_then(Value::as_bool) != Some(true)
            || reported_model != Some(self.model.as_str())
            || raw.pointer("/message/role").and_then(Value::as_str) != Some("assistant")
            || !matches!(
                response.stop_reason,
                Some(StopReason::Completed(_) | StopReason::ToolCall(_))
            )
            || response
                .reasoning_content
                .as_ref()
                .is_some_and(|s| !s.is_empty())
            || raw
                .pointer("/message/tool_calls")
                .is_some_and(|calls| !calls.is_array() && !calls.is_null())
        {
            return Err(RunError::ModelOutput(
                "incomplete, incompatible, or mismatched Ollama turn",
            ));
        }
        Ok(response)
    }
}

/// See `NativeModel::verify_context_window`.
fn check_window(show: &Value, window: u32) -> Result<(), RunError> {
    let declared = show
        .get("parameters")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some("num_ctx")).then(|| fields.next()?.parse::<u64>().ok())?
        })
        .collect::<Vec<_>>();
    let [num_ctx] = declared.as_slice() else {
        return Err(RunError::ContextWindow(
            "the model has no single explicit num_ctx parameter",
        ));
    };
    if *num_ctx != u64::from(window) {
        return Err(RunError::ContextWindow(
            "the model num_ctx differs from the declared window",
        ));
    }
    // The trained length must be readable: unknown is not proof the window is supported.
    let lengths = show
        .get("model_info")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.ends_with(".context_length"))
        .map(|(_, value)| value.as_u64().filter(|length| *length > 0))
        .collect::<Option<Vec<_>>>()
        .ok_or(RunError::ContextWindow(
            "the model context length is not a positive integer",
        ))?;
    let trained = lengths.into_iter().min().ok_or(RunError::ContextWindow(
        "the model context length is missing",
    ))?;
    if u64::from(window) > trained {
        return Err(RunError::ContextWindow(
            "the declared window exceeds the model context length",
        ));
    }
    Ok(())
}

const SHA256_DESCRIPTION: &str = "Return the lowercase SHA-256 digest of UTF-8 text.";

/// The `sha256_text` definition every run offers, as counted in the budget.
pub fn sha256_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": sha256::NAME,
            "description": SHA256_DESCRIPTION,
            "parameters": {
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
                "additionalProperties": false
            },
        },
    })
}

/// Whether `history` would be accepted as the input of the next `run_turn`:
/// bounded size, every call settled once, and a canonical source that `trim`
/// accepts (no projected marker, valid tool links).
fn admissible(history: &[Value]) -> bool {
    serde_json::to_vec(history).is_ok_and(|bytes| bytes.len() <= MAX_HISTORY_BYTES)
        && context::settled(history)
        && openbox_context::trim(history, u64::MAX, 0).is_ok()
}

/// Records one lookup and, unless it was cancelled, pairs its result with the
/// call in the transcript. A cancelled lookup is recorded but its late result
/// never reaches the transcript.
fn settle_read(
    evidence: &mut Evidence,
    transcript: &mut Vec<Value>,
    call_id: &str,
    lookup: archive_tool::Lookup,
) -> Result<(), RunError> {
    match lookup {
        archive_tool::Lookup::Cancelled(record) => {
            evidence.archive_reads.push(record);
            Err(RunError::Cancelled)
        }
        archive_tool::Lookup::Result { content, record } => {
            evidence.archive_reads.push(record);
            transcript.push(context::tool_result(call_id, &content));
            // The read exchange is settled; keep it if a later step fails.
            evidence.transcript = transcript.clone();
            Ok(())
        }
    }
}

/// The scope string names the run's call namespace inside its own
/// `Execution`. Isolation between runs comes from each run creating a new
/// `Execution`, not from this counter.
fn next_run_scope() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod settle_tests {
    use super::*;
    use openbox_execution::Outcome;

    fn record(outcome: Outcome) -> ArchiveRead {
        ArchiveRead {
            call_id: "r".into(),
            requested_archive_id: None,
            source_id: None,
            outcome,
            error: None,
            source_sha256: None,
            offset: None,
            next_offset: None,
        }
    }

    #[test]
    fn a_cancelled_lookup_is_recorded_but_never_paired() {
        let mut evidence = Evidence {
            transcript: vec![json!({"role": "user", "content": "x"})],
            ..Evidence::default()
        };
        let mut transcript = vec![
            json!({"role": "user", "content": "x"}),
            json!({"role": "assistant", "content": "", "tool_calls": []}),
        ];
        let result = settle_read(
            &mut evidence,
            &mut transcript,
            "r",
            archive_tool::Lookup::Cancelled(record(Outcome::Cancelled)),
        );
        assert!(matches!(result, Err(RunError::Cancelled)));
        assert_eq!(evidence.archive_reads, [record(Outcome::Cancelled)]);
        assert_eq!(
            evidence.transcript,
            [json!({"role": "user", "content": "x"})]
        );
        assert_eq!(transcript.len(), 2);
    }

    #[test]
    fn a_settled_lookup_is_recorded_and_paired() {
        let mut evidence = Evidence::default();
        let mut transcript = Vec::new();
        settle_read(
            &mut evidence,
            &mut transcript,
            "r",
            archive_tool::Lookup::Result {
                content: "{}".into(),
                record: record(Outcome::Completed),
            },
        )
        .unwrap();
        assert_eq!(evidence.archive_reads, [record(Outcome::Completed)]);
        assert_eq!(transcript, [context::tool_result("r", "{}")]);
        assert_eq!(evidence.transcript, transcript);
    }
}
