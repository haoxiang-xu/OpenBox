use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{
    ServiceExt, handler::server::wrapper::Parameters, model::CallToolResult, schemars, tool,
    tool_router, transport::stdio,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(not(feature = "qa-host-sha256"))]
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Semaphore;

const FIXTURE: &str = "27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726";

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    request_id: String,
    fixture_digest: String,
    input_base64: String,
}

#[cfg(any(not(feature = "qa-host-sha256"), test))]
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    status: String,
    scope: String,
    request_id: String,
    fixture: String,
    fixture_revision: u64,
    fixture_digest: String,
    input_bytes: u64,
    algorithm: String,
    digest: String,
}

#[derive(Clone)]
#[cfg_attr(feature = "qa-host-sha256", allow(dead_code))]
struct Server {
    vfkit: PathBuf,
    iso: PathBuf,
    script: PathBuf,
    python: PathBuf,
    gate: Arc<Semaphore>,
}

fn invoke(server: &Server, request: &Request, bytes_len: usize) -> Result<Value, ()> {
    #[cfg(feature = "qa-host-sha256")]
    {
        use sha2::{Digest, Sha256};
        let _ = server;
        let bytes = STANDARD.decode(&request.input_base64).map_err(|_| ())?;
        if bytes.len() != bytes_len || bytes_len > 4096 {
            return Err(());
        }
        Ok(
            json!({"status":"completed","scope":"passive_callable_fixture_only",
            "request_id":request.request_id,"fixture":"sha256_bytes","fixture_revision":1,
            "fixture_digest":FIXTURE,"input_bytes":bytes_len,"algorithm":"sha256",
            "digest":format!("{:x}", Sha256::digest(&bytes)), "execution_backend":"qa_host_in_memory"}),
        )
    }
    #[cfg(not(feature = "qa-host-sha256"))]
    {
        let payload = serde_json::to_vec(request).map_err(|_| ())?;
        let mut child = Command::new(&server.python)
            .args(["-E", "-S", "-B"])
            .arg(&server.script)
            .arg("--vfkit")
            .arg(&server.vfkit)
            .arg("--iso")
            .arg(&server.iso)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
        if child.stdin.take().ok_or(())?.write_all(&payload).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(());
        }
        let output = child.stdout.take().ok_or(())?;
        let reader = thread::spawn(move || {
            let mut data = Vec::new();
            let result = output.take(8193).read_to_end(&mut data);
            (result, data)
        });
        let deadline = Instant::now() + Duration::from_secs(40);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => {
                    unsafe {
                        libc::kill(child.id() as i32, libc::SIGTERM);
                    }
                    let grace = Instant::now() + Duration::from_secs(6);
                    while Instant::now() < grace {
                        if let Ok(Some(_)) = child.try_wait() {
                            let _ = reader.join();
                            return Err(());
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Err(());
                }
            }
        };
        let (read, output) = reader.join().map_err(|_| ())?;
        if !status.success() || read.is_err() || output.len() > 8192 {
            return Err(());
        }
        parse_receipt(&output, request, bytes_len)
    }
}

#[cfg(any(not(feature = "qa-host-sha256"), test))]
fn parse_receipt(output: &[u8], request: &Request, bytes_len: usize) -> Result<Value, ()> {
    if output.len() > 8192 {
        return Err(());
    }
    let result: Receipt = serde_json::from_slice(output).map_err(|_| ())?;
    if result.status != "completed"
        || result.scope != "passive_callable_fixture_only"
        || result.request_id != request.request_id
        || result.fixture_digest != FIXTURE
        || result.fixture != "sha256_bytes"
        || result.fixture_revision != 1
        || result.algorithm != "sha256"
        || result.input_bytes != bytes_len as u64
        || result.digest.len() != 64
        || !result
            .digest
            .bytes()
            .all(|x| x.is_ascii_digit() || (b'a'..=b'f').contains(&x))
    {
        return Err(());
    }
    serde_json::to_value(result).map_err(|_| ())
}

// The installed QA fixture uses only files shipped beside the executable and
// the application's bundled Python. A partially staged installation must fail
// rather than quietly falling back to the developer checkout or system Python.
fn fixture_paths(executable: &Path) -> Result<(PathBuf, PathBuf), &'static str> {
    let parent = executable.parent().ok_or("missing executable directory")?;
    let installed = parent.file_name().is_some_and(|name| name == "fixtures")
        && parent
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "openbox-acp");
    if installed {
        for file in [
            "sha256_callable.py",
            "readonly_block.py",
            "callable_contract.py",
            "lab.py",
        ] {
            if !parent.join(file).is_file() {
                return Err("missing installed fixture file");
            }
        }
        let python = parent.join("../../mcp_runtime/python/bin/python3");
        if !python.is_file() {
            return Err("missing bundled Python");
        }
        return Ok((parent.join("sha256_callable.py"), python));
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("missing fixture")?
        .join("sha256_callable.py");
    Ok((script, PathBuf::from("/usr/bin/python3")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_layout_requires_each_fixture_and_bundled_python() {
        let root = std::env::temp_dir().join(format!("openbox-mcp-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fixtures = root.join("Resources/openbox-acp/fixtures");
        let python = root.join("Resources/mcp_runtime/python/bin/python3");
        std::fs::create_dir_all(&fixtures).unwrap();
        let executable = fixtures.join("mcp");
        for file in [
            "sha256_callable.py",
            "readonly_block.py",
            "callable_contract.py",
            "lab.py",
        ] {
            assert!(fixture_paths(&executable).is_err());
            std::fs::write(fixtures.join(file), b"fixture").unwrap();
        }
        assert!(fixture_paths(&executable).is_err());
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"python").unwrap();
        let (script, actual_python) = fixture_paths(&executable).unwrap();
        assert_eq!(script, fixtures.join("sha256_callable.py"));
        assert_eq!(
            std::fs::canonicalize(actual_python).unwrap(),
            std::fs::canonicalize(python).unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn standalone_layout_preserves_development_paths() {
        let (script, python) =
            fixture_paths(Path::new("/tmp/target/debug/openbox-mcp-fixture")).unwrap();
        assert_eq!(
            script,
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("sha256_callable.py")
        );
        assert_eq!(python, PathBuf::from("/usr/bin/python3"));
    }

    #[test]
    fn receipt_rejects_duplicate_missing_extra_and_wrong_identity() {
        let request = Request {
            request_id: "id".into(),
            fixture_digest: FIXTURE.into(),
            input_base64: "".into(),
        };
        let good = format!(
            r#"{{"status":"completed","scope":"passive_callable_fixture_only","request_id":"id","fixture":"sha256_bytes","fixture_revision":1,"fixture_digest":"{FIXTURE}","input_bytes":0,"algorithm":"sha256","digest":"{}"}}"#,
            "a".repeat(64)
        );
        assert!(parse_receipt(good.as_bytes(), &request, 0).is_ok());
        for bad in [
            good.replace(
                "\"request_id\":\"id\"",
                "\"request_id\":\"id\",\"request_id\":\"id\"",
            ),
            good.replace("\"request_id\":\"id\",", ""),
            good.replace("\"request_id\":\"id\"", "\"request_id\":\"id\",\"extra\":1"),
            good.replace("\"request_id\":\"id\"", "\"request_id\":\"wrong\""),
            " ".repeat(8193),
        ] {
            assert!(parse_receipt(bad.as_bytes(), &request, 0).is_err());
        }
    }

    #[cfg(feature = "qa-host-sha256")]
    #[test]
    fn qa_callable_computes_bounded_input_without_vm() {
        let server = Server {
            vfkit: "/missing".into(),
            iso: "/missing".into(),
            script: "/missing".into(),
            python: "/missing".into(),
            gate: Arc::new(Semaphore::new(1)),
        };
        let request = Request {
            request_id: "id".into(),
            fixture_digest: FIXTURE.into(),
            input_base64: "YWJj".into(),
        };
        let result = invoke(&server, &request, 3).unwrap();
        assert_eq!(
            result["digest"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(invoke(&server, &request, 4).is_err());
    }
}

#[tool_router(server_handler)]
impl Server {
    #[tool(description = "Compute SHA-256 using the fixed offline Box fixture")]
    async fn sha256_bytes(&self, Parameters(request): Parameters<Request>) -> CallToolResult {
        if request.fixture_digest != FIXTURE
            || request.request_id.is_empty()
            || request.request_id.len() > 64
            || !request
                .request_id
                .bytes()
                .all(|x| x.is_ascii_alphanumeric() || x == b'_' || x == b'-')
            || request.input_base64.len() > 5464
        {
            return CallToolResult::structured_error(json!({"status":"invalid_request"}));
        }
        let Ok(bytes) = STANDARD.decode(&request.input_base64) else {
            return CallToolResult::structured_error(json!({"status":"invalid_request"}));
        };
        if bytes.len() > 4096 {
            return CallToolResult::structured_error(json!({"status":"invalid_request"}));
        }
        let Ok(permit) = self.gate.clone().try_acquire_owned() else {
            return CallToolResult::structured_error(json!({"status":"busy"}));
        };
        let server = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            invoke(&server, &request, bytes.len())
        })
        .await;
        match result {
            Ok(Ok(value)) => CallToolResult::structured(value),
            _ => CallToolResult::structured_error(json!({"status":"unavailable_or_unknown"})),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("expected absolute vfkit and ISO paths".into());
    }
    let vfkit = PathBuf::from(&args[0]);
    let iso = PathBuf::from(&args[1]);
    if !vfkit.is_absolute() || !iso.is_absolute() {
        return Err("absolute paths required".into());
    }
    let (script, python) = fixture_paths(&std::env::current_exe()?)?;
    let server = Server {
        vfkit,
        iso,
        script,
        python,
        gate: Arc::new(Semaphore::new(1)),
    };
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}
