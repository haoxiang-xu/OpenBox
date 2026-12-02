use crate::{
    NativeCodexReport,
    supported::{self, CODEX_SHA, LIMIT, PROFILE},
};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InitializeEnvelope {
    id: u64,
    result: InitializeResult,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InitializeResult {
    user_agent: String,
    codex_home: String,
    platform_family: String,
    platform_os: String,
}

fn parse_frame(bytes: &[u8], home: &Path) -> Result<NativeCodexReport, String> {
    let envelope: InitializeEnvelope =
        serde_json::from_slice(bytes).map_err(|_| "malformed or unexpected native response")?;
    if envelope.id != 1 {
        return Err("native response ID mismatch".into());
    }
    let result = envelope.result;
    if Path::new(&result.codex_home) != home {
        return Err("native codexHome mismatch".into());
    }
    if result.user_agent.is_empty()
        || result.platform_family != "unix"
        || result.platform_os != "macos"
    {
        return Err("invalid native identity or platform".into());
    }
    Ok(NativeCodexReport {
        user_agent: result.user_agent,
        platform_family: result.platform_family,
        platform_os: result.platform_os,
    })
}

pub(super) async fn initialize(artifacts: &Path) -> Result<NativeCodexReport, String> {
    if !artifacts.is_absolute() {
        return Err("artifact directory must be absolute".into());
    }
    let root = std::fs::canonicalize(artifacts).map_err(|e| e.to_string())?;
    let program = root.join("codex-v0.172.0/codex-aarch64-apple-darwin");
    supported::verify(&program, CODEX_SHA)?;
    supported::guard().await?;
    let temp = tempfile::Builder::new()
        .prefix("openbox-native-probe-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    for dir in [&home, &workspace] {
        std::fs::create_dir(dir).map_err(|e| e.to_string())?;
    }
    for dir in [
        home.join("codex"),
        home.join("config"),
        home.join("cache"),
        temp.path().join("tmp"),
    ] {
        std::fs::create_dir(dir).map_err(|e| e.to_string())?;
    }
    let codex_home = std::fs::canonicalize(home.join("codex")).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.args(["-p", PROFILE])
        .arg(&program)
        .arg("app-server")
        .env_clear()
        .env("HOME", &home)
        .env("CODEX_HOME", &codex_home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("TMPDIR", temp.path().join("tmp"))
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&workspace)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id().ok_or("missing pid")?;
    let mut input = child.stdin.take().ok_or("missing stdin")?;
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut stderr = child.stderr.take().ok_or("missing stderr")?;
    let stderr_task = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut (&mut stderr).take(LIMIT), &mut tokio::io::sink()).await;
    });
    let result = timeout(Duration::from_secs(15), async {
        input.write_all(b"{\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"openbox-offline-probe\",\"version\":\"0.0.1\"}}}\n").await.map_err(|e|e.to_string())?;
        input.flush().await.map_err(|e|e.to_string())?;
        let mut reader = BufReader::new(stdout.take(LIMIT + 1)); let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).await.map_err(|e|e.to_string())?;
        if line.len() as u64 > LIMIT || !line.ends_with(b"\n") { return Err("native frame too large or incomplete".into()); }
        let report = parse_frame(&line, &codex_home)?;
        input.write_all(b"{\"method\":\"initialized\"}\n").await.map_err(|e|e.to_string())?;
        input.flush().await.map_err(|e|e.to_string())?;
        Ok(report)
    }).await;
    let killed = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if killed != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(format!("group kill failed: {e}"));
        }
    }
    timeout(Duration::from_secs(3), child.wait())
        .await
        .map_err(|_| "child cleanup timeout")?
        .map_err(|e| e.to_string())?;
    supported::wait_group_gone(Duration::from_secs(3), || {
        if unsafe { libc::kill(-(pid as i32), 0) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    })
    .await?;
    stderr_task.abort();
    result.map_err(|_| "native initialize timeout".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_malformed_unmatched_and_native_errors() {
        let h = Path::new("/tmp/home");
        for bad in [
            "not json",
            r#"{"id":2,"result":{}}"#,
            r#"{"id":1,"error":{"code":-1}}"#,
            r#"{"id":1,"result":{}}"#,
        ] {
            assert!(parse_frame(bad.as_bytes(), h).is_err());
        }
        for bad in [
            r#"{"id":2,"id":1,"result":{"userAgent":"x","codexHome":"/tmp/home","platformFamily":"unix","platformOs":"macos"}}"#,
            r#"{"id":1,"result":{"userAgent":"x","userAgent":"y","codexHome":"/tmp/home","platformFamily":"unix","platformOs":"macos"}}"#,
            r#"{"id":1,"result":{"userAgent":"x","codexHome":"/tmp/home","platformFamily":"unix","platformOs":"macos"},"error":{"code":-1}}"#,
        ] {
            assert!(parse_frame(bad.as_bytes(), h).is_err());
        }
        let good=br#"{"id":1,"result":{"userAgent":"codex","codexHome":"/tmp/home","platformFamily":"unix","platformOs":"macos"}}"#;
        assert!(parse_frame(good, h).is_ok());
    }
}
