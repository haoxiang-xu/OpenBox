//! Session state for the local, deterministic C1 Host.

pub mod engine_routing;
#[cfg(unix)]
pub mod goose_dev;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

const MAX_OPERATIONS: usize = 32;
const MAX_TEXT_BYTES: usize = 4096;
const EVENT_LIMIT: usize = 64;
const MAX_SESSIONS: usize = 4;
const FIXTURE_A: &str = "c1-fixture-v1";
const FIXTURE_B: &str = "c1-fixture-v2";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    version: Version,
    pub request_id: String,
    command: Command,
}

impl Request {
    pub fn is_negotiate(&self) -> bool {
        matches!(self.command, Command::Negotiate {})
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    major: u16,
    minor: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub epoch: String,
    pub session_id: String,
    pub generation: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Negotiate {},
    SelectFixtureBinding {
        epoch: String,
        expected_revision: String,
        bundle_id: String,
    },
    OpenSession {
        epoch: String,
        expected_revision: String,
    },
    Snapshot {
        scope: Scope,
    },
    Submit {
        scope: Scope,
        operation_key: String,
        expected_revision: String,
        text: String,
        scenario: Scenario,
    },
    Operation {
        scope: Scope,
        operation_key: String,
    },
    Respond {
        scope: Scope,
        operation_id: String,
        approval_id: String,
        intent_revision: String,
        decision: Decision,
    },
    AnswerQuestion {
        scope: Scope,
        operation_id: String,
        question_id: String,
        intent_revision: String,
        choice_id: String,
    },
    Cancel {
        scope: Scope,
        operation_id: String,
    },
    Artifact {
        scope: Scope,
        artifact_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scenario {
    Single,
    Parallel,
    QuestionThenApproval,
}

impl Scenario {
    fn tools(&self) -> usize {
        match self {
            Self::Single | Self::QuestionThenApproval => 1,
            Self::Parallel => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Running,
    AwaitingApproval,
    AwaitingInput,
    CancelRequested,
    Completed,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
struct Approval {
    id: String,
    tool_call_id: String,
    intent_revision: String,
    decision: Option<Decision>,
}

#[derive(Debug, Clone, Serialize)]
struct Question {
    id: String,
    intent_revision: String,
    prompt: &'static str,
    choices: [QuestionChoice; 2],
    answer: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct QuestionChoice {
    id: &'static str,
    label: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct Operation {
    id: String,
    key: String,
    bundle_id: &'static str,
    state: State,
    output: String,
    approvals: Vec<Approval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<Question>,
    effects: usize,
    artifact_id: Option<String>,
}

struct RecordedOperation {
    operation: Operation,
    text: String,
    scenario: Scenario,
    question_answer_receipt: Option<Operation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    epoch: String,
    session_id: String,
    generation: String,
    pub cursor: String,
    revision: String,
    event_id: String,
    kind: &'static str,
    operation: Operation,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostError {
    pub code: &'static str,
    pub message: &'static str,
    #[serde(skip)]
    status: u16,
}

impl HostError {
    pub const fn new(code: &'static str, message: &'static str, status: u16) -> Self {
        Self {
            code,
            message,
            status,
        }
    }

    pub fn status(&self) -> u16 {
        self.status
    }
}

pub struct Host {
    epoch: String,
    selected_bundle: &'static str,
    selection_revision: u64,
    sessions: Vec<Session>,
}

struct Session {
    scope: Scope,
    bundle_id: &'static str,
    operations: Vec<RecordedOperation>,
    events: VecDeque<Event>,
    cursor: u64,
}

impl Host {
    pub fn new(epoch: String) -> Self {
        Self {
            epoch,
            selected_bundle: FIXTURE_A,
            selection_revision: 1,
            sessions: Vec::new(),
        }
    }

    pub fn execute(&mut self, request: Request) -> Result<Value, HostError> {
        check_identifier(&request.request_id)?;
        if request.version.major != 1 || request.version.minor != 0 {
            return Err(HostError::new(
                "Unsupported",
                "Expected protocol version 1.0.",
                422,
            ));
        }

        match request.command {
            Command::Negotiate {} => Ok(json!({
                "epoch": self.epoch, "version": {"major": 1, "minor": 0},
                "binding": self.binding(),
                "capabilities": ["snapshots", "events", "approvals", "questions", "stop", "artifacts", "fixture_binding_selection"],
                "limits": {"sessions": MAX_SESSIONS, "operations": MAX_OPERATIONS, "events": EVENT_LIMIT, "text_bytes": MAX_TEXT_BYTES}
            })),
            Command::SelectFixtureBinding {
                epoch,
                expected_revision,
                bundle_id,
            } => {
                self.check_epoch(&epoch)?;
                check_revision(&expected_revision, &self.selection_revision.to_string())?;
                self.select_fixture_binding(&bundle_id)
            }
            Command::OpenSession {
                epoch,
                expected_revision,
            } => {
                self.check_epoch(&epoch)?;
                check_revision(&expected_revision, &self.selection_revision.to_string())?;
                self.open_session()
            }
            Command::Snapshot { scope } => {
                Ok(self.sessions[self.session_index(&scope)?].snapshot())
            }
            Command::Submit {
                scope,
                operation_key,
                expected_revision,
                text,
                scenario,
            } => {
                let index = self.session_index(&scope)?;
                let session = &mut self.sessions[index];
                check_revision(&expected_revision, &session.scope.generation)?;
                session.submit(operation_key, text, scenario)
            }
            Command::Operation {
                scope,
                operation_key,
            } => {
                let session = &self.sessions[self.session_index(&scope)?];
                check_identifier(&operation_key)?;
                Ok(json!(
                    session
                        .by_key(&operation_key)
                        .ok_or_else(missing_operation)?
                        .operation
                ))
            }
            Command::Respond {
                scope,
                operation_id,
                approval_id,
                intent_revision,
                decision,
            } => {
                let index = self.session_index(&scope)?;
                self.sessions[index].respond(
                    &operation_id,
                    &approval_id,
                    &intent_revision,
                    decision,
                )
            }
            Command::AnswerQuestion {
                scope,
                operation_id,
                question_id,
                intent_revision,
                choice_id,
            } => {
                let index = self.session_index(&scope)?;
                self.sessions[index].answer_question(
                    &operation_id,
                    &question_id,
                    &intent_revision,
                    &choice_id,
                )
            }
            Command::Cancel {
                scope,
                operation_id,
            } => {
                let index = self.session_index(&scope)?;
                self.sessions[index].cancel(&operation_id)
            }
            Command::Artifact { scope, artifact_id } => {
                self.sessions[self.session_index(&scope)?].artifact(&artifact_id)
            }
        }
    }

    pub fn advance(&mut self) -> bool {
        let before = self.current_cursor();
        for session in &mut self.sessions {
            session.advance();
        }
        self.current_cursor() != before
    }

    // Each session's SSE cursor is local. The aggregate only wakes the transport.
    pub fn current_cursor(&self) -> u64 {
        self.sessions.iter().map(|session| session.cursor).sum()
    }

    pub fn events_after(&self, scope: &Scope, after: &str) -> Result<Vec<Event>, HostError> {
        self.sessions[self.session_index(scope)?].events_after(after)
    }

    fn binding(&self) -> Value {
        json!({
            "bundle_id": self.selected_bundle, "revision": self.selection_revision.to_string(),
            "kind": "deterministic", "os_isolation": false
        })
    }

    fn select_fixture_binding(&mut self, bundle_id: &str) -> Result<Value, HostError> {
        let bundle = match bundle_id {
            FIXTURE_A => FIXTURE_A,
            FIXTURE_B => FIXTURE_B,
            _ => {
                return Err(HostError::new(
                    "Unsupported",
                    "Unknown fixture binding.",
                    422,
                ));
            }
        };
        if self.selected_bundle != bundle {
            self.check_session_capacity()?;
            self.selected_bundle = bundle;
            self.selection_revision += 1;
        }
        Ok(self.binding())
    }

    fn open_session(&mut self) -> Result<Value, HostError> {
        let generation = self.selection_revision.to_string();
        if let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.scope.generation == generation)
        {
            return Ok(session.snapshot());
        }
        self.check_session_capacity()?;
        let new_session = Session {
            scope: Scope {
                epoch: self.epoch.clone(),
                session_id: format!("session-{generation}"),
                generation,
            },
            bundle_id: self.selected_bundle,
            operations: Vec::new(),
            events: VecDeque::with_capacity(EVENT_LIMIT),
            cursor: 0,
        };
        let snapshot = new_session.snapshot();
        self.sessions.push(new_session);
        Ok(snapshot)
    }

    fn check_session_capacity(&self) -> Result<(), HostError> {
        if self.sessions.len() == MAX_SESSIONS {
            return Err(HostError::new(
                "ResourceExhausted",
                "The Host session limit was reached.",
                429,
            ));
        }
        Ok(())
    }

    fn check_epoch(&self, epoch: &str) -> Result<(), HostError> {
        if epoch != self.epoch {
            return Err(HostError::new(
                "ResumeUnavailable",
                "The Host instance changed.",
                409,
            ));
        }
        Ok(())
    }

    fn session_index(&self, scope: &Scope) -> Result<usize, HostError> {
        self.check_epoch(&scope.epoch)?;
        let index = self
            .sessions
            .iter()
            .position(|session| session.scope.session_id == scope.session_id)
            .ok_or(HostError::new("NotFound", "Unknown session.", 404))?;
        if self.sessions[index].scope.generation != scope.generation {
            return Err(HostError::new(
                "ResumeUnavailable",
                "The session generation changed.",
                409,
            ));
        }
        Ok(index)
    }
}

impl Session {
    fn advance(&mut self) {
        for index in 0..self.operations.len() {
            if self.operations[index].tick() {
                self.publish(index);
            }
        }
    }

    fn events_after(&self, after: &str) -> Result<Vec<Event>, HostError> {
        let cursor = after
            .parse::<u64>()
            .ok()
            .filter(|cursor| cursor.to_string() == after && *cursor <= self.cursor)
            .ok_or(HostError::new(
                "InvalidRequest",
                "Invalid event cursor.",
                400,
            ))?;
        let oldest_supported = self.cursor.saturating_sub(self.events.len() as u64);
        if cursor < oldest_supported {
            return Err(HostError::new(
                "CursorGap",
                "Event history was rotated. Fetch a snapshot.",
                409,
            ));
        }
        Ok(self
            .events
            .iter()
            .skip((cursor - oldest_supported) as usize)
            .cloned()
            .collect())
    }

    fn snapshot(&self) -> Value {
        let operations: Vec<_> = self
            .operations
            .iter()
            .map(|entry| &entry.operation)
            .collect();
        json!({
            "epoch": self.scope.epoch, "session_id": self.scope.session_id, "generation": self.scope.generation,
            "revision": self.scope.generation, "cursor": self.cursor.to_string(),
            "bundle_id": self.bundle_id, "operations": operations
        })
    }

    fn submit(
        &mut self,
        key: String,
        text: String,
        scenario: Scenario,
    ) -> Result<Value, HostError> {
        check_identifier(&key)?;
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Err(HostError::new(
                "InvalidRequest",
                "Input is empty or exceeds the byte limit.",
                400,
            ));
        }
        if let Some(old) = self.by_key(&key) {
            if old.scenario != scenario || old.text != text {
                return Err(HostError::new(
                    "Conflict",
                    "The operation key is already bound to a different input.",
                    409,
                ));
            }
            return Ok(json!(old.operation));
        }
        let index = self.operations.len();
        if index == MAX_OPERATIONS {
            return Err(HostError::new(
                "ResourceExhausted",
                "The session operation limit was reached.",
                429,
            ));
        }
        self.operations.push(RecordedOperation {
            operation: Operation {
                id: format!("op-{}-{}", self.scope.generation, index + 1),
                key,
                bundle_id: self.bundle_id,
                state: State::Running,
                output: String::new(),
                approvals: Vec::new(),
                question: None,
                effects: 0,
                artifact_id: None,
            },
            text,
            scenario,
            question_answer_receipt: None,
        });
        self.publish(index);
        Ok(json!(self.operations[index].operation))
    }

    fn respond(
        &mut self,
        operation_id: &str,
        approval_id: &str,
        intent_revision: &str,
        decision: Decision,
    ) -> Result<Value, HostError> {
        let index = self.index_of(operation_id)?;
        let op = &mut self.operations[index].operation;
        let approval = op
            .approvals
            .iter_mut()
            .find(|approval| approval.id == approval_id)
            .ok_or(HostError::new(
                "NotFound",
                "Unknown approval for this operation.",
                404,
            ))?;
        if approval.intent_revision != intent_revision {
            return Err(HostError::new(
                "Conflict",
                "The approval intent revision changed.",
                409,
            ));
        }
        if let Some(prior) = approval.decision {
            if prior != decision {
                return Err(HostError::new(
                    "Conflict",
                    "The approval already has another decision.",
                    409,
                ));
            }
            return Ok(json!(op));
        }
        if op.state != State::AwaitingApproval {
            return Err(HostError::new(
                "Conflict",
                "The operation no longer accepts approvals.",
                409,
            ));
        }
        approval.decision = Some(decision);
        if op
            .approvals
            .iter()
            .all(|approval| approval.decision.is_some())
        {
            op.state = State::Running;
        }
        self.publish(index);
        Ok(json!(self.operations[index].operation))
    }

    fn answer_question(
        &mut self,
        operation_id: &str,
        question_id: &str,
        intent_revision: &str,
        choice_id: &str,
    ) -> Result<Value, HostError> {
        let index = self.index_of(operation_id)?;
        let op = &mut self.operations[index].operation;
        let question = op
            .question
            .as_mut()
            .filter(|question| question.id == question_id)
            .ok_or(HostError::new(
                "NotFound",
                "Unknown question for this operation.",
                404,
            ))?;
        if question.intent_revision != intent_revision {
            return Err(HostError::new(
                "Conflict",
                "The question intent revision changed.",
                409,
            ));
        }
        if !question.choices.iter().any(|choice| choice.id == choice_id) {
            return Err(HostError::new(
                "InvalidRequest",
                "Unknown question choice.",
                400,
            ));
        }
        if matches!(op.state, State::CancelRequested | State::Cancelled) {
            return Err(HostError::new(
                "Conflict",
                "The operation no longer accepts answers.",
                409,
            ));
        }
        if let Some(prior) = &question.answer {
            if prior != choice_id {
                return Err(HostError::new(
                    "Conflict",
                    "The question already has another answer.",
                    409,
                ));
            }
            return Ok(json!(
                self.operations[index]
                    .question_answer_receipt
                    .as_ref()
                    .expect("answered question has receipt")
            ));
        }
        if op.state != State::AwaitingInput {
            return Err(HostError::new(
                "Conflict",
                "The operation no longer accepts answers.",
                409,
            ));
        }
        question.answer = Some(choice_id.to_owned());
        op.state = State::Running;
        self.operations[index].question_answer_receipt =
            Some(self.operations[index].operation.clone());
        self.publish(index);
        Ok(json!(self.operations[index].operation))
    }

    fn cancel(&mut self, id: &str) -> Result<Value, HostError> {
        let index = self.index_of(id)?;
        let op = &mut self.operations[index].operation;
        if matches!(
            op.state,
            State::Running | State::AwaitingApproval | State::AwaitingInput
        ) {
            op.state = State::CancelRequested;
            self.publish(index);
        }
        Ok(json!(self.operations[index].operation))
    }

    fn artifact(&self, id: &str) -> Result<Value, HostError> {
        let op = self
            .operations
            .iter()
            .map(|entry| &entry.operation)
            .find(|op| op.artifact_id.as_deref() == Some(id))
            .ok_or(HostError::new("NotFound", "Unknown artifact.", 404))?;
        Ok(
            json!({ "id": id, "operation_id": op.id, "text": format!("Simulated fixture receipts: {}", op.effects) }),
        )
    }

    fn by_key(&self, key: &str) -> Option<&RecordedOperation> {
        self.operations
            .iter()
            .find(|entry| entry.operation.key == key)
    }

    fn index_of(&self, id: &str) -> Result<usize, HostError> {
        self.operations
            .iter()
            .position(|entry| entry.operation.id == id)
            .ok_or_else(missing_operation)
    }

    fn publish(&mut self, index: usize) {
        self.cursor += 1;
        if self.events.len() == EVENT_LIMIT {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            epoch: self.scope.epoch.clone(),
            session_id: self.scope.session_id.clone(),
            generation: self.scope.generation.clone(),
            cursor: self.cursor.to_string(),
            event_id: format!("{}-event-{}", self.scope.session_id, self.cursor),
            revision: self.scope.generation.clone(),
            kind: "operation_updated",
            operation: self.operations[index].operation.clone(),
        });
    }
}

impl RecordedOperation {
    fn tick(&mut self) -> bool {
        let op = &mut self.operation;
        match op.state {
            State::CancelRequested => {
                op.state = State::Cancelled;
                op.output.push_str("\nFixture cancelled.");
            }
            State::Running if op.output.is_empty() => {
                op.output = format!("Received: {}", self.text);
            }
            State::Running
                if self.scenario == Scenario::QuestionThenApproval && op.question.is_none() =>
            {
                op.question = Some(Question {
                    id: format!("{}-question-1", op.id),
                    intent_revision: "1".into(),
                    prompt: "Choose an output style.",
                    choices: [
                        QuestionChoice {
                            id: "summary",
                            label: "Summary",
                        },
                        QuestionChoice {
                            id: "details",
                            label: "Details",
                        },
                    ],
                    answer: None,
                });
                op.state = State::AwaitingInput;
            }
            State::Running if op.approvals.is_empty() => {
                op.approvals = (1..=self.scenario.tools())
                    .map(|number| Approval {
                        id: format!("{}-approval-{number}", op.id),
                        tool_call_id: format!("{}-tool-{number}", op.id),
                        intent_revision: "1".into(),
                        decision: None,
                    })
                    .collect();
                op.output.push_str("\nAwaiting fixture approval.");
                op.state = State::AwaitingApproval;
            }
            State::Running => {
                op.effects = op
                    .approvals
                    .iter()
                    .filter(|approval| approval.decision == Some(Decision::Allow))
                    .count();
                if op.effects > 0 {
                    op.artifact_id = Some(format!("{}-receipt", op.id));
                }
                op.state = if op.effects == op.approvals.len() {
                    State::Completed
                } else {
                    State::Denied
                };
                op.output.push_str("\nFixture settled.");
            }
            _ => return false,
        }
        true
    }
}

fn check_identifier(id: &str) -> Result<(), HostError> {
    if id.is_empty()
        || id.len() > 96
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(HostError::new(
            "InvalidRequest",
            "Invalid request or operation identifier.",
            400,
        ));
    }
    Ok(())
}

fn check_revision(expected: &str, effective: &str) -> Result<(), HostError> {
    if expected != effective {
        return Err(HostError::new(
            "Conflict",
            "The configuration revision changed.",
            409,
        ));
    }
    Ok(())
}

fn missing_operation() -> HostError {
    HostError::new("NotFound", "Unknown operation.", 404)
}

#[cfg(test)]
mod tests;
