use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);

struct RunningHost {
    child: Child,
    endpoint: SocketAddr,
    token: String,
    next_request: Cell<u64>,
}

impl RunningHost {
    fn start() -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_openbox-host"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start independently built Host");
        let mut host = Self {
            child,
            endpoint: "127.0.0.1:0".parse().unwrap(),
            token: String::new(),
            next_request: Cell::new(1),
        };

        let stdout = host.child.stdout.take().unwrap();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(result.map(|_| line));
        });
        let line = receiver
            .recv_timeout(TIMEOUT)
            .expect("Host bootstrap arrives within timeout")
            .expect("read Host bootstrap");
        let bootstrap: Value = serde_json::from_str(&line).expect("valid bootstrap record");
        host.endpoint = bootstrap["endpoint"]
            .as_str()
            .expect("Host endpoint string")
            .strip_prefix("http://")
            .expect("local HTTP endpoint")
            .parse()
            .expect("numeric loopback address");
        assert!(host.endpoint.ip().is_loopback());
        assert_ne!(host.endpoint.port(), 0);
        host.token = bootstrap["token"]
            .as_str()
            .filter(|value| !value.is_empty())
            .expect("nonempty launch credential")
            .to_owned();
        host
    }

    fn control(&self, command: Value) -> (u16, Value) {
        self.control_with_token(command, Some(self.token.as_str()))
    }

    fn control_with_token(&self, command: Value, token: Option<&str>) -> (u16, Value) {
        let sequence = self.next_request.get();
        self.next_request.set(sequence + 1);
        let request_id = format!("request-{sequence}");
        let body = json!({
            "version": {"major": 1, "minor": 0},
            "request_id": request_id,
            "command": command
        })
        .to_string();
        let (status, reply) = self
            .request("POST", "/v1/control", token, Some(&body))
            .json();
        if (200..300).contains(&status) {
            assert_eq!(
                reply["request_id"], request_id,
                "response carries original request identity"
            );
        }
        (status, reply)
    }

    fn accepted(&self, command: Value) -> Value {
        let (status, reply) = self.control(command);
        assert!((200..300).contains(&status), "{status}: {reply}");
        assert!(reply.get("result").is_some(), "missing result: {reply}");
        reply["result"].clone()
    }

    fn open_session(&self) -> Value {
        let hello = self.accepted(json!({"type": "negotiate"}));
        let session = self.accepted(json!({
            "type": "open_session",
            "epoch": hello["epoch"],
            "expected_revision": "1"
        }));
        assert_eq!(session["epoch"], hello["epoch"]);
        assert_eq!(session["revision"], "1");
        assert!(session["operations"].as_array().unwrap().is_empty());
        json!({
            "epoch": session["epoch"],
            "session_id": session["session_id"],
            "generation": session["generation"]
        })
    }

    fn operation(&self, scope: &Value, key: &str) -> Value {
        self.accepted(json!({"type": "operation", "scope": scope, "operation_key": key}))
    }

    fn wait_for_state(&self, scope: &Value, key: &str, state: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let operation = self.operation(scope, key);
            if operation["state"] == state {
                return operation;
            }
            assert!(
                Instant::now() < deadline,
                "expected {state}, observed {operation}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn events_request(&self, scope: &Value, after: &str) -> HttpResponse {
        let target = format!(
            "/v1/events?epoch={}&session_id={}&generation={}&after={after}",
            scope["epoch"].as_str().unwrap(),
            scope["session_id"].as_str().unwrap(),
            scope["generation"].as_str().unwrap(),
        );
        self.request("GET", &target, Some(&self.token), None)
    }

    fn subscribe(&self, scope: &Value, after: &str) -> HttpResponse {
        let response = self.events_request(scope, after);
        assert_eq!(response.status, 200);
        assert!(
            response
                .header("content-type")
                .is_some_and(|value| value.starts_with("text/event-stream"))
        );
        assert_eq!(response.header("transfer-encoding"), Some("chunked"));
        response
    }

    fn request(
        &self,
        method: &str,
        target: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> HttpResponse {
        let mut stream =
            TcpStream::connect_timeout(&self.endpoint, TIMEOUT).expect("connect to Host");
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.endpoint
        )
        .unwrap();
        if let Some(token) = token {
            write!(stream, "Authorization: Bearer {token}\r\n").unwrap();
        }
        if let Some(body) = body {
            write!(
                stream,
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        } else {
            write!(stream, "\r\n").unwrap();
        }

        let mut stream = BufReader::new(stream);
        let status = read_line(&mut stream)
            .split_whitespace()
            .nth(1)
            .expect("HTTP response status")
            .parse()
            .expect("numeric HTTP response status");
        let mut headers = Vec::new();
        loop {
            let line = read_line(&mut stream);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').expect("valid response header");
            headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        HttpResponse {
            status,
            headers,
            stream,
        }
    }
}

impl Drop for RunningHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    stream: BufReader<TcpStream>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    fn json(mut self) -> (u16, Value) {
        let mut body = Vec::new();
        self.stream
            .read_to_end(&mut body)
            .expect("read finite JSON response");
        assert!(!body.is_empty(), "status {} had no JSON body", self.status);
        let json = serde_json::from_slice(&body).expect("decode JSON response envelope");
        (self.status, json)
    }

    fn first_update(mut self, scope: &Value) -> Value {
        let mut frames = Vec::new();
        for _ in 0..16 {
            let length = read_line(&mut self.stream);
            let length = usize::from_str_radix(length.trim(), 16).expect("chunk size");
            assert!((1..=65_536).contains(&length), "unexpected SSE chunk size");

            let previous = frames.len();
            frames.resize(previous + length, 0);
            self.stream
                .read_exact(&mut frames[previous..])
                .expect("read SSE chunk");
            assert_eq!(read_line(&mut self.stream), "\r\n", "chunk delimiter");

            while let Some(end) = frames.windows(2).position(|bytes| bytes == b"\n\n") {
                let frame =
                    String::from_utf8(frames.drain(..end + 2).collect()).expect("UTF-8 SSE frame");
                if !frame.lines().any(|line| line == "event: update") {
                    continue;
                }
                let data = frame
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .expect("named event carries data");
                let id = frame
                    .lines()
                    .find_map(|line| line.strip_prefix("id: "))
                    .expect("named event carries id");
                let event: Value = serde_json::from_str(data).expect("valid event JSON");
                assert_eq!(event["cursor"], id);
                assert_eq!(event["epoch"], scope["epoch"]);
                assert_eq!(event["session_id"], scope["session_id"]);
                assert_eq!(event["generation"], scope["generation"]);
                return event;
            }
        }
        panic!("named update event never arrived");
    }
}

fn read_line(stream: &mut impl BufRead) -> String {
    let mut line = String::new();
    let bytes = stream.read_line(&mut line).expect("read wire line");
    assert_ne!(bytes, 0, "connection closed before wire line");
    line
}

fn assert_rejected(reply: (u16, Value)) {
    let (status, body) = reply;
    assert!((400..500).contains(&status), "{status}: {body}");
    assert!(
        body["error"]["code"].is_string(),
        "missing error code: {body}"
    );
    assert!(
        body["error"]["message"].is_string(),
        "missing error message: {body}"
    );
    assert!(body.get("result").is_none(), "rejection carried a result");
}

fn submit(scope: &Value, key: &str, text: &str) -> Value {
    json!({
        "type": "submit",
        "scope": scope,
        "operation_key": key,
        "expected_revision": "1",
        "text": text,
        "scenario": "single"
    })
}

fn decision(scope: &Value, operation: &Value, choice: &str) -> Value {
    let approval = &operation["approvals"][0];
    assert!(approval["id"].is_string());
    assert!(approval["tool_call_id"].is_string());
    assert!(approval["intent_revision"].is_string());
    json!({
        "type": "respond",
        "scope": scope,
        "operation_id": operation["id"],
        "approval_id": approval["id"],
        "intent_revision": approval["intent_revision"],
        "decision": choice
    })
}

#[test]
fn control_rejects_missing_credentials_and_unknown_fields() {
    let host = RunningHost::start();
    let unauthorized = host.control_with_token(json!({"type": "negotiate"}), None);
    assert_eq!(unauthorized.0, 401);
    assert_rejected(unauthorized);
    assert_rejected(host.control(json!({"type": "negotiate", "unknown": true})));
    let scope = host.open_session();
    assert!(scope["session_id"].is_string());
}

#[test]
fn accepted_submission_can_be_queried_after_its_response_is_lost() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let key = "lost-submit-response";
    let events = host.subscribe(&scope, "0");
    let body = json!({
        "version": {"major": 1, "minor": 0},
        "request_id": key,
        "command": submit(&scope, key, "one admitted request")
    });
    let mut stream = TcpStream::connect_timeout(&host.endpoint, TIMEOUT).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "POST /v1/control HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        host.endpoint,
        host.token,
        body.to_string().len(),
    )
    .unwrap();
    let accepted_event = events.first_update(&scope);
    assert_eq!(accepted_event["operation"]["key"], key);
    drop(stream);

    let pending = host.wait_for_state(&scope, key, "awaiting_approval");
    assert_eq!(pending["id"], accepted_event["operation"]["id"]);
    host.accepted(decision(&scope, &pending, "allow"));
    let completed = host.wait_for_state(&scope, key, "completed");
    assert_eq!(completed["id"], pending["id"]);
    assert_eq!(completed["effects"], 1);
    let snapshot = host.accepted(json!({"type": "snapshot", "scope": scope}));
    assert_eq!(snapshot["operations"], json!([completed]));
}

#[test]
fn completion_wins_when_stop_arrives_after_the_effect() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let key = "completion-wins";
    host.accepted(submit(&scope, key, "finish before cancellation"));
    let pending = host.wait_for_state(&scope, key, "awaiting_approval");
    host.accepted(decision(&scope, &pending, "allow"));
    let completed = host.wait_for_state(&scope, key, "completed");
    let snapshot = host.accepted(json!({"type": "snapshot", "scope": scope}));
    let late_stop = host.accepted(json!({
        "type": "cancel", "scope": scope, "operation_id": completed["id"]
    }));
    assert_eq!(late_stop, completed);
    assert_eq!(host.operation(&scope, key), completed);
    assert_eq!(completed["effects"], 1);
    let artifact = host.accepted(json!({
        "type": "artifact", "scope": scope, "artifact_id": completed["artifact_id"]
    }));
    assert_eq!(artifact["operation_id"], completed["id"]);
    assert_eq!(artifact["id"], completed["artifact_id"]);
    let after = host.accepted(json!({"type": "snapshot", "scope": scope}));
    assert_eq!(after["cursor"], snapshot["cursor"]);
}

#[test]
fn event_stream_rejects_missing_or_incorrect_credentials() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let started = host.accepted(submit(&scope, "private", "private stream"));
    let target = format!(
        "/v1/events?epoch={}&session_id={}&generation={}&after=0",
        scope["epoch"].as_str().unwrap(),
        scope["session_id"].as_str().unwrap(),
        scope["generation"].as_str().unwrap(),
    );
    for token in [None, Some("incorrect-token")] {
        let response = host.request("GET", &target, token, None);
        assert_eq!(response.status, 401);
        assert_ne!(response.header("content-type"), Some("text/event-stream"));
        assert_rejected(response.json());
    }
    assert_eq!(
        host.subscribe(&scope, "0").first_update(&scope)["operation"]["id"],
        started["id"]
    );
}

#[test]
fn approved_operation_remains_identical_when_submit_is_replayed() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let input = "修订 😀 证据";
    let started = host.accepted(submit(&scope, "approval", input));
    let pending = host.wait_for_state(&scope, "approval", "awaiting_approval");
    assert_eq!(pending["id"], started["id"]);
    assert_eq!(pending["key"], "approval");

    let allow = decision(&scope, &pending, "allow");
    let mut stale = allow.clone();
    stale["intent_revision"] = "9999".into();
    assert_rejected(host.control(stale));
    assert_eq!(
        host.operation(&scope, "approval")["state"],
        "awaiting_approval"
    );

    host.accepted(allow);
    let completed = host.wait_for_state(&scope, "approval", "completed");
    assert!(completed["output"].as_str().unwrap().contains(input));
    assert!(completed["artifact_id"].is_string(), "{completed}");
    assert_eq!(completed["approvals"][0]["decision"], "allow");
    assert_eq!(completed["effects"], 1);
    let receipt = host.accepted(json!({
        "type": "artifact",
        "scope": scope,
        "artifact_id": completed["artifact_id"]
    }));
    assert_eq!(receipt["id"], completed["artifact_id"]);
    assert_eq!(receipt["operation_id"], completed["id"]);
    assert!(
        receipt["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );

    let replay = host.accepted(submit(&scope, "approval", input));
    assert_eq!(replay, completed);
    assert_rejected(host.control(submit(&scope, "approval", "conflicting input")));
    assert_eq!(host.operation(&scope, "approval"), completed);
}

#[test]
fn sse_reconnect_and_stop_follow_the_original_operation() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let started = host.accepted(submit(&scope, "stoppable", "stop this input"));
    let pending = host.wait_for_state(&scope, "stoppable", "awaiting_approval");

    let first = host.subscribe(&scope, "0").first_update(&scope);
    let first_cursor = first["cursor"].as_str().unwrap();
    let second = host.subscribe(&scope, first_cursor).first_update(&scope);
    assert_ne!(second["cursor"], first["cursor"], "replayed prior cursor");
    assert_eq!(first["operation"]["id"], started["id"]);
    assert_eq!(second["operation"]["id"], started["id"]);

    let mut wrong_epoch = scope.clone();
    wrong_epoch["epoch"] = "wrong-epoch".into();
    assert_rejected(host.control(json!({"type":"snapshot", "scope":wrong_epoch})));

    let snapshot = host.accepted(json!({"type": "snapshot", "scope": scope}));
    let live = host.subscribe(&scope, snapshot["cursor"].as_str().unwrap());
    let stopped = host.accepted(json!({
        "type": "cancel",
        "scope": scope,
        "operation_id": started["id"]
    }));
    assert_eq!(stopped["state"], "cancel_requested");
    let stop_update = live.first_update(&scope);
    assert_eq!(stop_update["operation"]["id"], started["id"]);
    assert_eq!(stop_update["operation"]["state"], "cancel_requested");
    assert_rejected(host.control(decision(&scope, &pending, "allow")));

    let cancelled = host.wait_for_state(&scope, "stoppable", "cancelled");
    assert_eq!(cancelled["id"], started["id"]);
    assert!(cancelled["artifact_id"].is_null());
    assert_eq!(cancelled["effects"], 0);
    assert_eq!(
        host.accepted(submit(&scope, "stoppable", "stop this input")),
        cancelled
    );
}

#[test]
fn eight_sse_subscribers_leave_capacity_to_stop_an_operation() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let started = host.accepted(submit(&scope, "stoppable", "stop under SSE load"));
    host.wait_for_state(&scope, "stoppable", "awaiting_approval");
    let snapshot = host.accepted(json!({"type": "snapshot", "scope": scope}));
    let cursor = snapshot["cursor"].as_str().unwrap();

    let streams: Vec<HttpResponse> = (0..8).map(|_| host.subscribe(&scope, cursor)).collect();
    let overflow = host.events_request(&scope, cursor).json();
    assert_eq!(overflow.0, 429);
    assert_eq!(overflow.1["error"]["code"], "ResourceExhausted");
    assert_rejected(overflow);

    host.accepted(json!({
        "type": "cancel",
        "scope": scope,
        "operation_id": started["id"]
    }));
    let final_state = host.wait_for_state(&scope, "stoppable", "cancelled");
    assert_eq!(final_state["id"], started["id"]);
    assert_eq!(final_state["effects"], 0);
    drop(streams);
}

#[test]
fn restarted_host_rejects_recovery_against_the_old_epoch() {
    let original = RunningHost::start();
    let old_scope = original.open_session();
    original.accepted(submit(
        &old_scope,
        "original",
        "retain this operation identity",
    ));
    drop(original);

    let restarted = RunningHost::start();
    let new_scope = restarted.open_session();
    assert_ne!(new_scope["epoch"], old_scope["epoch"]);
    let history = restarted.control(json!({
        "type": "operation",
        "scope": old_scope,
        "operation_key": "original"
    }));
    assert_eq!(history.1["error"]["code"], "ResumeUnavailable");
    assert_rejected(history);
    let replay = restarted.events_request(&old_scope, "0").json();
    assert_eq!(replay.1["error"]["code"], "ResumeUnavailable");
    assert_rejected(replay);
    let snapshot = restarted.accepted(json!({"type": "snapshot", "scope": new_scope}));
    assert!(snapshot["operations"].as_array().unwrap().is_empty());
}

fn slow_subscription(host: &RunningHost, scope: &Value, after: &str) -> BufReader<TcpStream> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let mut stream = runtime.block_on(async {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        tokio::time::timeout(TIMEOUT, socket.connect(host.endpoint))
            .await
            .expect("connect the slow subscriber before the deadline")
            .unwrap()
            .into_std()
            .unwrap()
    });
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "GET /v1/events?epoch={}&session_id={}&generation={}&after={after} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        scope["epoch"].as_str().unwrap(),
        scope["session_id"].as_str().unwrap(),
        scope["generation"].as_str().unwrap(),
        host.endpoint,
        host.token
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    assert_eq!(
        read_line(&mut reader).split_whitespace().nth(1),
        Some("200")
    );
    let mut event_stream = false;
    loop {
        let line = read_line(&mut reader);
        if line == "\r\n" {
            break;
        }
        event_stream |= line
            .to_ascii_lowercase()
            .starts_with("content-type: text/event-stream");
    }
    assert!(event_stream);
    reader
}

#[test]
fn unread_large_output_does_not_block_stop_and_rotated_events_require_snapshot() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let initial = host.accepted(json!({"type": "snapshot", "scope": scope}));
    let previous_cursor = initial["cursor"].as_str().unwrap();
    // Hold a subscriber with a small receive buffer open without draining event frames.
    let slow = slow_subscription(&host, &scope, previous_cursor);

    let large_input = "x".repeat(4096);
    let oversized = "x".repeat(4097);
    assert_rejected(host.control(submit(&scope, "over-limit", &oversized)));
    let stop_run = host.accepted(submit(&scope, "to-stop", &large_input));
    let allow_run = host.accepted(submit(&scope, "to-allow", &large_input));
    for index in 0..24 {
        host.accepted(submit(&scope, &format!("flood-{index}"), &large_input));
    }
    let last = host.wait_for_state(&scope, "flood-23", "awaiting_approval");
    assert!(last["output"].as_str().unwrap().contains(&large_input));
    let pending_stop = host.operation(&scope, "to-stop");
    assert_eq!(pending_stop["state"], "awaiting_approval");

    let stopped = host.accepted(json!({
        "type": "cancel", "scope": scope, "operation_id": stop_run["id"]
    }));
    assert_eq!(stopped["state"], "cancel_requested");
    assert_rejected(host.control(decision(&scope, &pending_stop, "allow")));
    let cancelled = host.wait_for_state(&scope, "to-stop", "cancelled");
    assert_eq!(cancelled["id"], stop_run["id"]);
    assert_eq!(cancelled["effects"], 0);
    assert!(cancelled["artifact_id"].is_null());

    let replay = host.events_request(&scope, previous_cursor).json();
    assert_eq!(replay.0, 409);
    assert_eq!(replay.1["error"]["code"], "CursorGap");
    let snapshot = host.accepted(json!({"type": "snapshot", "scope": scope}));
    let original_runs = snapshot["operations"].as_array().unwrap();
    assert_eq!(original_runs.len(), 26);
    assert!(original_runs.contains(&cancelled));
    let approval = host.operation(&scope, "to-allow");
    assert_eq!(approval["id"], allow_run["id"]);
    assert!(original_runs.contains(&approval));

    let attached = host.subscribe(&scope, snapshot["cursor"].as_str().unwrap());
    host.accepted(decision(&scope, &approval, "allow"));
    let next = attached.first_update(&scope);
    let snapshot_cursor = snapshot["cursor"].as_str().unwrap().parse::<u64>().unwrap();
    assert_eq!(next["cursor"], (snapshot_cursor + 1).to_string());
    assert_eq!(next["operation"]["id"], allow_run["id"]);
    assert_eq!(next["operation"]["approvals"][0]["decision"], "allow");
    let completed = host.wait_for_state(&scope, "to-allow", "completed");
    assert_eq!(completed["effects"], 1);
    let receipt = host.accepted(json!({
        "type": "artifact", "scope": scope, "artifact_id": completed["artifact_id"]
    }));
    assert_eq!(receipt["operation_id"], allow_run["id"]);
    assert_eq!(
        host.accepted(submit(&scope, "to-allow", &large_input)),
        completed
    );
    drop(slow);
}

#[test]
fn switching_fixture_binding_preserves_the_old_scope_approval_and_receipt() {
    let host = RunningHost::start();
    let before = host.accepted(json!({"type": "negotiate"}));
    assert_eq!(before["binding"]["bundle_id"], "c1-fixture-v1");
    assert_eq!(before["binding"]["revision"], "1");
    let old_scope = host.open_session();
    let old = host.accepted(submit(&old_scope, "shared-key", "existing run A"));
    let approval = host.wait_for_state(&old_scope, "shared-key", "awaiting_approval");
    assert_eq!(old["bundle_id"], "c1-fixture-v1");
    assert_eq!(approval["id"], old["id"]);

    let choose = |revision: &str, bundle: &str| {
        json!({
            "type": "select_fixture_binding", "epoch": old_scope["epoch"],
            "expected_revision": revision, "bundle_id": bundle
        })
    };
    let changed = host.accepted(choose("1", "c1-fixture-v2"));
    assert_eq!(changed["bundle_id"], "c1-fixture-v2");
    assert_eq!(changed["revision"], "2");
    assert_eq!(host.accepted(choose("2", "c1-fixture-v2")), changed);
    let stale = host.control(choose("1", "c1-fixture-v1"));
    assert_eq!(stale.1["error"]["code"], "Conflict");
    assert_rejected(stale);
    assert_rejected(host.control(choose("2", "unconfigured")));

    let new_snapshot = host.accepted(json!({
        "type": "open_session", "epoch": old_scope["epoch"], "expected_revision": "2"
    }));
    assert_eq!(new_snapshot["bundle_id"], "c1-fixture-v2");
    assert_eq!(new_snapshot["revision"], "2");
    assert_eq!(new_snapshot["cursor"], "0");
    assert!(new_snapshot["operations"].as_array().unwrap().is_empty());
    let new_scope = json!({
        "epoch": new_snapshot["epoch"], "session_id": new_snapshot["session_id"],
        "generation": new_snapshot["generation"]
    });
    assert_ne!(new_scope, old_scope);
    let mut fresh = submit(&new_scope, "shared-key", "new run B");
    assert_rejected(host.control(fresh.clone()));
    fresh["expected_revision"] = "2".into();
    let new = host.accepted(fresh);
    assert_eq!(new["bundle_id"], "c1-fixture-v2");
    assert_ne!(new["id"], old["id"]);
    assert_rejected(host.control(decision(&new_scope, &approval, "allow")));
    assert_rejected(host.control(json!({
        "type": "cancel", "scope": new_scope, "operation_id": old["id"]
    })));

    let old_replay = host.subscribe(&old_scope, "0").first_update(&old_scope);
    let new_replay = host.subscribe(&new_scope, "0").first_update(&new_scope);
    assert_eq!(old_replay["operation"]["bundle_id"], "c1-fixture-v1");
    assert_eq!(new_replay["operation"]["bundle_id"], "c1-fixture-v2");
    assert_eq!(host.operation(&old_scope, "shared-key"), approval);
    host.accepted(decision(&old_scope, &approval, "allow"));
    let complete = host.wait_for_state(&old_scope, "shared-key", "completed");
    assert_eq!(complete["bundle_id"], "c1-fixture-v1");
    assert_eq!(complete["effects"], 1);
    let receipt = json!({
        "type": "artifact", "scope": old_scope, "artifact_id": complete["artifact_id"]
    });
    assert_eq!(host.accepted(receipt.clone())["operation_id"], old["id"]);
    let mut foreign_receipt = receipt;
    foreign_receipt["scope"] = new_scope.clone();
    assert_rejected(host.control(foreign_receipt));
    assert_ne!(
        host.operation(&new_scope, "shared-key")["state"],
        "completed"
    );
    let old_again = host.accepted(submit(&old_scope, "old-revision", "continue in A"));
    assert_eq!(old_again["bundle_id"], "c1-fixture-v1");
}

#[test]
fn question_and_approval_are_distinct_over_http_and_sse() {
    let host = RunningHost::start();
    let scope = host.open_session();
    let mut command = submit(&scope, "question-wire", "choose");
    command["scenario"] = json!("question_then_approval");
    let started = host.accepted(command.clone());
    let waiting = host.wait_for_state(&scope, "question-wire", "awaiting_input");
    assert_eq!(waiting["effects"], 0);
    let question = &waiting["question"];
    let answer = json!({"type":"answer_question", "scope":scope, "operation_id":started["id"], "question_id":question["id"], "intent_revision":question["intent_revision"], "choice_id":"details"});
    let mut cross_scope = answer.clone();
    cross_scope["scope"]["epoch"] = json!("other");
    assert_rejected(host.control(cross_scope));
    let mut bad = answer.clone();
    bad["choice_id"] = json!("unknown");
    assert_rejected(host.control(bad));
    let mut wrong_revision = answer.clone();
    wrong_revision["intent_revision"] = json!("stale");
    assert_rejected(host.control(wrong_revision));
    assert_rejected(host.control(json!({"type":"respond","scope":scope,"operation_id":started["id"],"approval_id":question["id"],"intent_revision":question["intent_revision"],"decision":"allow"})));
    let snapshot = host.accepted(json!({"type":"snapshot", "scope":scope}));
    let live = host.subscribe(&scope, snapshot["cursor"].as_str().unwrap());
    let answered = host.accepted(answer.clone());
    let update = live.first_update(&scope);
    assert_eq!(update["operation"]["question"]["answer"], "details");
    assert_eq!(answered["effects"], 0);
    let replay = host.accepted(answer.clone());
    assert_eq!(replay["id"], answered["id"]);
    assert_eq!(replay["question"]["answer"], "details");
    let mut changed = answer.clone();
    changed["choice_id"] = json!("summary");
    assert_rejected(host.control(changed));
    let approval = host.wait_for_state(&scope, "question-wire", "awaiting_approval");
    let mut wrong_kind = answer.clone();
    wrong_kind["question_id"] = approval["approvals"][0]["id"].clone();
    assert_rejected(host.control(wrong_kind));
    host.accepted(decision(&scope, &approval, "allow"));
    let completed = host.wait_for_state(&scope, "question-wire", "completed");
    assert_eq!(completed["effects"], 1);
    assert_eq!(host.accepted(command), completed);

    let mut other = submit(&scope, "question-stop", "stop");
    other["scenario"] = json!("question_then_approval");
    let stopped = host.accepted(other.clone());
    let pending = host.wait_for_state(&scope, "question-stop", "awaiting_input");
    let late = json!({"type":"answer_question", "scope":scope, "operation_id":stopped["id"], "question_id":pending["question"]["id"], "intent_revision":pending["question"]["intent_revision"], "choice_id":"summary"});
    host.accepted(json!({"type":"cancel", "scope":scope, "operation_id":stopped["id"]}));
    assert_rejected(host.control(late));
    let cancelled = host.wait_for_state(&scope, "question-stop", "cancelled");
    assert_eq!(cancelled["effects"], 0);
    assert_eq!(host.accepted(other), cancelled);
}

#[test]
fn offline_acp_routes_require_explicit_opt_in() {
    let host = RunningHost::start();
    for path in [
        "/v1/offline/start",
        "/v1/offline/poll",
        "/v1/offline/respond",
    ] {
        let (status, _) = host
            .request("POST", path, Some(&host.token), Some("{}"))
            .json();
        assert_eq!(status, 404, "{path} must be unavailable by default");
        let (status, _) = host.request("POST", path, None, Some("{}")).json();
        assert_eq!(status, 401, "{path} must retain Host authentication");
    }
}
#[cfg(target_os = "macos")]
#[test]
fn offline_network_guard_requires_loopback_and_external_denial() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    for (profile, expected) in [
        (
            "(version 1) (allow default) (deny network*) (allow network-outbound (remote ip \"localhost:*\"))",
            true,
        ),
        ("(version 1) (allow default) (deny network*)", false),
        ("(version 1) (allow default)", false),
    ] {
        let status = std::process::Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                profile,
                env!("CARGO_BIN_EXE_openbox-host"),
                "--offline-network-guard",
                &port,
            ])
            .status()
            .unwrap();
        assert_eq!(status.success(), expected);
    }
}
