//! Native, in-process model and tool execution for a bounded Ollama run.

use std::{future::Future, net::SocketAddr, time::Duration};

use genai::{
    Client, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        ChatOptions, ChatRequest, ChatResponse, ReasoningEffort, StopReason, Tool, ToolResponse,
    },
    resolver::{AuthData, Endpoint},
};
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

mod transport;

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
    endpoint: SocketAddr,
    model: String,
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
}

#[derive(Debug)]
pub struct RunReport {
    /// Attempted model rounds. A cancelled request may have reached the provider.
    pub model_requests: u8,
    pub turns: Vec<ModelTurn>,
    pub tool: Option<ToolRecord>,
    pub result: Result<String, RunError>,
}

#[derive(Default)]
struct Evidence {
    model_requests: u8,
    turns: Vec<ModelTurn>,
    tool: Option<ToolRecord>,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("expected a loopback Ollama endpoint and a local model name")]
    InvalidTarget,
    #[error("could not configure the HTTP client")]
    HttpClient(#[from] reqwest::Error),
    #[error("prompt must contain 1 to {MAX_PROMPT_BYTES} UTF-8 bytes")]
    InvalidPrompt,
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
    pub fn ollama(endpoint: SocketAddr, model: impl Into<String>) -> Result<Self, RunError> {
        let model = model.into();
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
            .with_reqwest(http)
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
            endpoint,
            model,
        })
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
        let mut evidence = Evidence::default();
        let result = self.complete(prompt, cancel, approve, &mut evidence).await;
        RunReport {
            model_requests: evidence.model_requests,
            turns: evidence.turns,
            tool: evidence.tool,
            result,
        }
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
        let request = ChatRequest::from_user(prompt);
        let tool = Tool::new(sha256::NAME)
            .with_description("Return the lowercase SHA-256 digest of UTF-8 text.")
            .with_schema(json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
                "additionalProperties": false
            }));
        let proposal = self
            .request(request.clone().with_tools([tool]), cancel, evidence)
            .await?;
        let calls = proposal.tool_calls();
        let [call] = calls.as_slice() else {
            return Err(RunError::ModelOutput("expected one tool proposal"));
        };
        if call.fn_name != sha256::NAME || call.call_id.is_empty() || call.call_id.len() > 256 {
            return Err(RunError::ModelOutput("unexpected tool or call identity"));
        }

        let mut execution = Execution::new(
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
                scope: "first-model-turn".into(),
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
        let tool_reply = ToolResponse::from_tool_call(call, digest);
        evidence.tool = Some(ToolRecord {
            approval,
            outcome: Outcome::Completed,
            digest: Some(digest.into()),
        });

        let assistant = proposal
            .into_assistant_message_for_tool_use()
            .ok_or(RunError::ModelOutput("missing assistant tool message"))?;
        let follow_up = self
            .request(
                request.append_message(assistant).append_message(tool_reply),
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
        follow_up
            .into_first_text()
            .filter(|text| !text.trim().is_empty())
            .ok_or(RunError::ModelOutput("empty final answer"))
    }

    async fn request(
        &self,
        request: ChatRequest,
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
                Ok(_) if relay.response_exceeded() => {
                    return Err(RunError::ModelOutput(OVERSIZED));
                }
                Ok(response) => response,
                Err(_) if relay.response_exceeded() => {
                    return Err(RunError::ModelOutput(OVERSIZED));
                }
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
