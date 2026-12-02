use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineEngine {
    Codex,
    Claude,
}

#[derive(Debug, Clone)]
pub struct OfflineProbeReport {
    pub protocol_version: u16,
    pub adapter_name: String,
    pub adapter_version: String,
    raw: serde_json::Value,
}

impl OfflineProbeReport {
    pub fn into_json(self) -> serde_json::Value {
        self.raw
    }
}

pub async fn initialize_offline(
    engine: OfflineEngine,
    artifacts: &Path,
    codex_node: Option<&Path>,
) -> Result<OfflineProbeReport, String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let name = match engine {
            OfflineEngine::Codex => "codex",
            OfflineEngine::Claude => "claude",
        };
        let raw = supported::probe(name, artifacts, codex_node).await?;
        let protocol_version = raw["initialize"]["protocolVersion"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or("missing protocol version")?;
        let adapter_name = raw["initialize"]["agentInfo"]["name"]
            .as_str()
            .ok_or("missing adapter name")?
            .to_owned();
        let adapter_version = raw["initialize"]["agentInfo"]["version"]
            .as_str()
            .ok_or("missing adapter version")?
            .to_owned();
        Ok(OfflineProbeReport {
            protocol_version,
            adapter_name,
            adapter_version,
            raw,
        })
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        let _ = (engine, artifacts, codex_node);
        Err("unsupported platform".into())
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod supported {
    use agent_client_protocol::{
        ByteStreams, Client, schema::ProtocolVersion, v1::schema::InitializeRequest,
    };
    use sha2::{Digest, Sha256};
    use std::{path::Path, time::Duration};
    use tokio::{io::AsyncReadExt, process::Command, time::timeout};
    use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

    const NODE_SHA: &str = "ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a";
    pub(super) const CODEX_SHA: &str =
        "f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6";
    const ACP_SHA: &str = "df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827";
    const CLAUDE_SHA: &str = "4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7";
    const CLAUDE_ACP_SHA: &str = "bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9";
    pub(super) const PROFILE: &str = "(version 1) (allow default) (deny network*)";
    pub(super) const LIMIT: u64 = 1_048_576;

    pub(super) fn verify(path: &Path, expected: &str) -> Result<String, String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !metadata.file_type().is_file() {
            return Err("not a regular file".into());
        }
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        std::io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
        let actual = format!("{:x}", hash.finalize());
        if actual != expected {
            return Err(format!("digest mismatch: {}", path.display()));
        }
        Ok(actual)
    }

    fn guard_output_ok(s: &str) -> bool {
        s.trim() == "1 1 1 1"
    }

    pub(super) async fn guard() -> Result<(), String> {
        let script = r#"import socket,subprocess,sys
x=[socket.socket(socket.AF_INET,socket.SOCK_STREAM).connect_ex(('127.0.0.1',9)),socket.socket(socket.AF_INET6,socket.SOCK_STREAM).connect_ex(('::1',9)),socket.socket(socket.AF_INET,socket.SOCK_DGRAM).connect_ex(('192.0.2.1',53))]
p=subprocess.run([sys.executable,'-c',"import socket; print(socket.socket().connect_ex(('127.0.0.1',9)))"],capture_output=True,text=True,timeout=2)
print(*x,p.stdout.strip() if p.returncode==0 else 'failed')"#;
        let output = timeout(
            Duration::from_secs(5),
            Command::new("/usr/bin/sandbox-exec")
                .args(["-p", PROFILE, "/usr/bin/python3", "-c", script])
                .env_clear()
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| "sandbox guard timeout".to_string())?
        .map_err(|e| e.to_string())?;
        if !output.status.success() || !guard_output_ok(&String::from_utf8_lossy(&output.stdout)) {
            return Err("network isolation guard failed".into());
        }
        Ok(())
    }

    pub(super) async fn wait_group_gone<F>(duration: Duration, mut check: F) -> Result<(), String>
    where
        F: FnMut() -> std::io::Result<()>,
    {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let last = match check() {
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(()),
                Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
                    format!("EPERM (errno {})", libc::EPERM)
                }
                Err(error) => return Err(format!("group check failed: {error}")),
                Ok(()) => "group still exists (kill returned 0)".to_string(),
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "group check deadline exceeded; last observation: {last}"
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(super) async fn probe(
        engine: &str,
        root: &Path,
        node: Option<&Path>,
    ) -> Result<serde_json::Value, String> {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("unsupported platform".into());
        }
        if !root.is_absolute() {
            return Err("artifact directory must be absolute".into());
        }
        let root = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
        let (program, args, files) = match engine {
            "codex" => {
                let node = node.ok_or("codex requires an absolute Node path")?;
                if !node.is_absolute() {
                    return Err("Node path must be absolute".into());
                }
                let node = std::fs::canonicalize(node)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .into_owned();
                let a = root.join("codex-acp-v2.12.1/dist/index.js");
                let c = root.join("codex-v0.172.0/codex-aarch64-apple-darwin");
                (
                    node.clone(),
                    vec![a.to_string_lossy().into_owned()],
                    vec![
                        (node.clone(), NODE_SHA),
                        (a.to_string_lossy().into_owned(), ACP_SHA),
                        (c.to_string_lossy().into_owned(), CODEX_SHA),
                    ],
                )
            }
            "claude" => {
                if node.is_some() {
                    return Err("claude does not accept a Node path".into());
                }
                let a = root.join("claude-v0.113.0/claude-agent-acp");
                let c = root.join("claude-v0.113.0/claude");
                (
                    a.to_string_lossy().into_owned(),
                    vec![],
                    vec![
                        (a.to_string_lossy().into_owned(), CLAUDE_ACP_SHA),
                        (c.to_string_lossy().into_owned(), CLAUDE_SHA),
                    ],
                )
            }
            _ => return Err("expected codex or claude".into()),
        };
        let mut identities = Vec::new();
        for (path, digest) in &files {
            identities
                .push(serde_json::json!({"path":path,"sha256":verify(Path::new(path),digest)?}));
        }
        guard().await?;
        let temp = tempfile::Builder::new()
            .prefix("openbox-probe-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let home = temp.path().join("home");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&home).map_err(|e| e.to_string())?;
        std::fs::create_dir(&workspace).map_err(|e| e.to_string())?;
        for path in [
            home.join("codex"),
            home.join("config"),
            home.join("cache"),
            temp.path().join("tmp"),
        ] {
            std::fs::create_dir(path).map_err(|e| e.to_string())?;
        }
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.args(["-p", PROFILE, &program])
            .args(&args)
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", temp.path().join("tmp"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("CODEX_HOME", home.join("codex"))
            .env("PATH", "/usr/bin:/bin")
            .env("DISABLE_UPDATES", "1")
            .current_dir(&workspace)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if engine == "codex" {
            cmd.env("CODEX_PATH", &files[2].0);
        }
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let pid = child.id().ok_or("missing pid")?;
        let stdin = child.stdin.take().ok_or("missing stdin")?;
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let mut stderr = child.stderr.take().ok_or("missing stderr")?;
        let stderr_task = tokio::spawn(async move {
            let mut sink = tokio::io::sink();
            let _ = tokio::io::copy(&mut (&mut stderr).take(LIMIT), &mut sink).await;
        });
        let transport = ByteStreams::new(stdin.compat_write(), stdout.take(LIMIT).compat());
        let result = timeout(
            Duration::from_secs(15),
            Client
                .v1()
                .name("openbox-offline-probe")
                .connect_with(transport, async |cx| {
                    let response = cx
                        .send_request(InitializeRequest::new(ProtocolVersion::V1))
                        .block_task()
                        .await?;
                    Ok(serde_json::to_value(response).unwrap_or(serde_json::Value::Null))
                }),
        )
        .await;
        // A successful wait only reaps the leader; verify the process group is gone too.
        let killed = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        if killed != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(format!("group kill failed: {error}"));
            }
        }
        let cleaned = timeout(Duration::from_secs(3), child.wait())
            .await
            .map_err(|_| "child cleanup timeout".to_string())?
            .map_err(|e| e.to_string())?;
        wait_group_gone(Duration::from_secs(3), || {
            if unsafe { libc::kill(-(pid as i32), 0) } == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        })
        .await?;
        stderr_task.abort();
        let response = result
            .map_err(|_| "initialize timeout".to_string())?
            .map_err(|e| e.to_string())?;
        let expected = match engine {
            "codex" => ("@agentclientprotocol/codex-acp", "2.12.1"),
            "claude" => ("@agentclientprotocol/claude-agent-acp", "0.113.0"),
            _ => unreachable!(),
        };
        if response["protocolVersion"] != 1
            || response["agentInfo"]["name"] != expected.0
            || response["agentInfo"]["version"] != expected.1
        {
            return Err("unexpected negotiated protocol or agent identity".into());
        }
        Ok(
            serde_json::json!({"status":"initialized_offline","engine":engine,"sdk":"agent-client-protocol 5.6.1 / ACP v1","verified_files":identities,"invoked_program":program,"network_guard":"passed","initialize":response,"cleanup_wait_status":cleaned.to_string(),"process_group_gone":true,"limitations":["initialize only","auth methods advertised only","no product support claim","child executable launch not established"]}),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn rejects_wrong_digest_missing_and_directory() {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("file");
            std::fs::write(&p, b"wrong").unwrap();
            assert!(verify(&p, ACP_SHA).is_err());
            assert!(verify(&d.path().join("missing"), ACP_SHA).is_err());
            assert!(verify(d.path(), ACP_SHA).is_err());
        }
        #[tokio::test]
        async fn group_eperm_is_never_proof_of_cleanup() {
            let mut checks = 0;
            let result = wait_group_gone(Duration::from_secs(1), || {
                checks += 1;
                Err(std::io::Error::from_raw_os_error(if checks == 1 {
                    libc::EPERM
                } else {
                    libc::ESRCH
                }))
            })
            .await;
            assert!(result.is_ok());
            assert_eq!(checks, 2);
            let error = wait_group_gone(Duration::from_millis(60), || {
                Err(std::io::Error::from_raw_os_error(libc::EPERM))
            })
            .await
            .unwrap_err();
            assert!(error.contains("EPERM"));
            assert!(error.contains("deadline"));
        }
        #[test]
        fn sandbox_guard_must_require_all_denials() {
            assert!(guard_output_ok("1 1 1 1"));
            assert!(!guard_output_ok("1 1 1 0"));
            assert!(!guard_output_ok("garbage"));
        }
    }
}

#[cfg(test)]
mod public_api_tests {
    use super::*;
    #[test]
    fn initialization_future_is_send() {
        fn assert_send<T: Send>(_: T) {}
        assert_send(initialize_offline(
            OfflineEngine::Claude,
            Path::new("/tmp"),
            None,
        ));
    }
}

#[derive(Debug, Clone)]
pub struct NativeCodexReport {
    pub user_agent: String,
    pub platform_family: String,
    pub platform_os: String,
}

pub async fn initialize_native_codex_offline(
    artifacts: &Path,
) -> Result<NativeCodexReport, String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        native::initialize(artifacts).await
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        let _ = artifacts;
        Err("unsupported platform".into())
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod native;
