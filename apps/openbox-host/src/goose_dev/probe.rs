//! Dev-only Host modes used by the S1 evidence (no Goose yet):
//!
//! - `--goose-dev-pin-env <python|rust> <environment_id> <env_dir> <out.json> [worker args...]`
//!   measures an installed environment, asks a live worker to `describe`, and
//!   writes the pinned `openbox.tool_environment.v1` record.
//! - `--goose-dev-tools-probe <config.json>` runs one binding generation:
//!   confirms the previous generation's children are gone, recovers the journal,
//!   verifies and starts the workers, starts the invocation core and gateway,
//!   prints a bootstrap line, and serves until SIGTERM or SIGINT.
//!
//! These modes start no model, provider or Goose process.

use super::env::ToolEnvironment;
use super::worker::kill_group;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn err<E: std::fmt::Display>(e: E) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

pub async fn pin_env(args: &[String]) -> std::io::Result<()> {
    let [language, environment_id, dir, out, extra @ ..] = args else {
        return Err(err(
            "usage: --goose-dev-pin-env <python|rust> <environment_id> <env_dir> <out.json> [worker args...]",
        ));
    };
    let dir = PathBuf::from(dir).canonicalize()?;
    let entry: Vec<String> = match language.as_str() {
        "python" => vec![
            dir.join("venv/bin/python").to_string_lossy().into_owned(),
            "-I".into(),
            "-m".into(),
            "openbox_py_worker".into(),
        ],
        "rust" => vec![
            dir.join("bin/openbox-rs-worker")
                .to_string_lossy()
                .into_owned(),
        ],
        _ => return Err(err("language must be python or rust")),
    };
    let scratch = tempfile::tempdir()?;
    let mut child = tokio::process::Command::new(&entry[0])
        .args(&entry[1..])
        .arg("--workspace-root")
        .arg(scratch.path())
        .args(extra)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONNOUSERSITE", "1")
        .current_dir(scratch.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    stdin
        .write_all(b"{\"schema\":\"openbox.worker.v1\",\"type\":\"describe\"}\n")
        .await?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("piped"))
        .read_line(&mut line)
        .await?;
    drop(stdin);
    let _ = child.wait().await;
    let describe: Value = serde_json::from_str(line.trim()).map_err(err)?;
    let tools = describe["tools"]
        .as_array()
        .cloned()
        .ok_or_else(|| err("no tools in describe_result"))?;
    let record = ToolEnvironment::pin(environment_id, language, &dir, &tools).map_err(err)?;
    let mut f = std::fs::File::create(out)?;
    serde_json::to_writer_pretty(&mut f, &record.to_json())?;
    f.write_all(b"\n")?;
    println!("{}", record.revision);
    Ok(())
}

/// `ps -o lstart= -p <pid>`; `None` when the process does not exist.
/// Like [`start_time`] but tells "no such process" (`Ok(None)`) apart from
/// "could not tell" (`Err`: `ps` did not run or answered oddly).
pub(crate) fn read_start_time(pid: u32) -> Result<Option<String>, ()> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env_clear()
        .output()
        .map_err(|_| ())?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if out.status.success() && !s.is_empty() {
        return Ok(Some(s));
    }
    // `ps` gave no start time. Only the kernel saying "no such process"
    // (kill(pid, 0) -> ESRCH) means the process is gone; anything else is a
    // failed probe.
    if pid_is_gone(pid) { Ok(None) } else { Err(()) }
}

/// `kill(pid, 0)` failed with ESRCH: no process has this pid.
pub(crate) fn pid_is_gone(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only probes.
    let r = unsafe { libc::kill(pid, 0) };
    r == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

pub(crate) fn start_time(pid: u32) -> Option<String> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env_clear()
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// PIDs whose process group is `pgid` (`ps -A -o pid=,pgid=`).
fn group_members(pgid: i64) -> Vec<u32> {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,pgid="])
        .env_clear()
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse::<u32>().ok()?;
            let g = it.next()?.parse::<i64>().ok()?;
            (g == pgid).then_some(pid)
        })
        .collect()
}

/// Next-start confirmation (goose-architecture.md section 6.10): each recorded
/// worker group of the previous generation is confirmed gone, or signalled and
/// confirmed gone, or recorded `unknown`. Never `killed` on assumption.
///
/// Tool children stay in their worker's group, so a dead worker can leave live
/// members behind. A group ID is not reused while the group has members, so
/// members found under a recorded group whose leader is dead belong to that
/// generation and are killed with the group.
pub(crate) fn confirm_previous_children(path: &Path) -> Vec<Value> {
    // Only a missing record means there were no previous children. Any other
    // read failure (permissions, I/O, invalid UTF-8) is unresolved.
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return vec![],
        Err(e) => {
            return vec![
                json!({"termination":"unknown","reason":format!("children record unreadable: {:?}", e.kind())}),
            ];
        }
    };
    let Ok(prev) = serde_json::from_str::<Vec<Value>>(&text) else {
        return vec![json!({"termination":"unknown","reason":"children record unreadable"})];
    };
    prev.into_iter()
        .map(|c| {
            let pid = c["pid"].as_u64().unwrap_or(0) as u32;
            let pgid = c["pgid"].as_i64().unwrap_or(0);
            let recorded = c["start_time"].as_str().unwrap_or_default().to_owned();
            let leader = start_time(pid);
            let (termination, members) = match leader {
                // The PID now belongs to another process, so the original group
                // had no members left when it was reused.
                Some(t) if t != recorded => ("confirmed_gone_pid_reused", vec![]),
                _ => {
                    let members = group_members(pgid);
                    if members.is_empty() {
                        ("confirmed_gone", members)
                    } else {
                        kill_group(pgid as i32);
                        std::thread::sleep(Duration::from_millis(300));
                        if group_members(pgid).is_empty() {
                            ("signalled_and_confirmed_gone", members)
                        } else {
                            ("unknown", members)
                        }
                    }
                }
            };
            json!({"previous": c, "termination": termination, "group_members_found": members})
        })
        .collect()
}

#[cfg(debug_assertions)]
pub use tools::tools_probe;

/// The S1 tools probe and its config: debug builds only.
#[cfg(debug_assertions)]
mod tools {
    use super::super::core::{Core, CoreConfig, Policy, Route, recover};
    use super::super::env::read_record;
    use super::super::gateway::Gateway;
    use super::super::worker::{Worker, WorkerSpec};
    use super::*;
    use serde::Deserialize;
    use std::collections::{HashMap, HashSet};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EnvConfig {
        record: PathBuf,
        dir: PathBuf,
        #[serde(default)]
        extra_args: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ProbeConfig {
        /// Host-owned dev profile root: journal, children record, worker homes, logs.
        profile_root: PathBuf,
        binding_id: String,
        binding_rev: String,
        caller_id: String,
        workspace_root: PathBuf,
        environments: Vec<EnvConfig>,
        policy_revision: String,
        needs_approval: Vec<String>,
        #[serde(default)]
        deny: Vec<String>,
        approval_ttl_ms: u64,
        cancel_grace_ms: u64,
        /// Start an unrelated long-lived child after the workers, to show it does not
        /// inherit a worker's stdin pipe (close-on-exec).
        #[serde(default)]
        sibling: bool,
    }

    /// S1 tools probe (`--goose-dev-tools-probe`): the gateway with its test
    /// control surface. Debug builds only; a release Host does not have it.
    pub async fn tools_probe(args: &[String]) -> std::io::Result<()> {
        let [config] = args else {
            return Err(err("usage: --goose-dev-tools-probe <config.json>"));
        };
        let cfg: ProbeConfig = serde_json::from_slice(&std::fs::read(config)?).map_err(err)?;
        std::fs::create_dir_all(&cfg.profile_root)?;
        let children_path = cfg.profile_root.join("children.json");
        let journal = cfg.profile_root.join("invocations.jsonl");
        let previous_children = confirm_previous_children(&children_path);
        let recovered = recover(&journal)?;
        let generation = std::fs::read_to_string(cfg.profile_root.join("generation"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
            + 1;
        std::fs::write(cfg.profile_root.join("generation"), generation.to_string())?;
        let mut routes = HashMap::new();
        let mut workers = vec![];
        let mut refusals = vec![];
        for e in &cfg.environments {
            let record = read_record(&e.record).map_err(err)?;
            let spec = WorkerSpec {
                record: record.clone(),
                dir: e.dir.clone(),
                workspace_roots: vec![cfg.workspace_root.clone()],
                home: cfg
                    .profile_root
                    .join("homes")
                    .join(format!("{}-g{generation}", record.environment_id)),
                stderr_log: cfg
                    .profile_root
                    .join(format!("{}.stderr.log", record.environment_id)),
                extra_args: e.extra_args.clone(),
            };
            match Worker::start(spec).await {
                Ok(w) => {
                    for d in w.describe["tools"].as_array().cloned().unwrap_or_default() {
                        let name = d["name"].as_str().unwrap_or_default().to_owned();
                        // One environment per tool name: the first environment that
                        // declares a name serves it; a later duplicate is refused.
                        if routes.contains_key(&name) {
                            refusals.push(json!({"environment_id": w.environment_id, "refused": format!("duplicate_tool:{name}")}));
                            continue;
                        }
                        routes.insert(
                            name,
                            Route {
                                worker: w.clone(),
                                descriptor: d,
                            },
                        );
                    }
                    workers.push(w);
                }
                Err(e) => refusals.push(
                    json!({"environment_id": record.environment_id, "refused": e.to_string()}),
                ),
            }
        }
        let children: Vec<Value> = workers
            .iter()
            .map(|w| {
                json!({"role":"worker","environment_id":w.environment_id,"pid":w.pid,"pgid":w.pid,
                       "start_time":start_time(w.pid),"generation":generation})
            })
            .collect();
        std::fs::write(&children_path, serde_json::to_vec_pretty(&children)?)?;
        let sibling = if cfg.sibling {
            Some(
                std::process::Command::new("/bin/sleep")
                    .arg("600")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?,
            )
        } else {
            None
        };
        let core = Core::new(
            CoreConfig {
                binding_id: cfg.binding_id.clone(),
                generation,
                binding_rev: cfg.binding_rev.clone(),
                approval_ttl: Duration::from_millis(cfg.approval_ttl_ms),
                cancel_grace: Duration::from_millis(cfg.cancel_grace_ms),
                journal,
            },
            Policy {
                revision: cfg.policy_revision.clone(),
                needs_approval: cfg.needs_approval.iter().cloned().collect::<HashSet<_>>(),
                deny: cfg.deny.iter().cloned().collect(),
            },
            routes,
        )?;
        let gateway = Gateway::start_with_test_control(
            core.clone(),
            &cfg.caller_id,
            Duration::from_secs(600),
            None,
        )
        .await?;
        let boot = json!({
            "schema": "openbox.goose_dev.tools_probe.v1",
            "host_pid": std::process::id(),
            "generation": generation,
            "gateway": gateway.declaration(),
            // The gateway credential is only inside `gateway` (what Goose gets); the
            // control credential is only here, for the parent process.
            "control": {"endpoint": gateway.control_endpoint, "token": gateway.control_token().unwrap_or_default()},
            "workers": workers.iter().map(|w| json!({"environment_id":w.environment_id,"env_rev":w.env_rev,"pid":w.pid,"describe":w.describe})).collect::<Vec<_>>(),
            "refusals": refusals,
            "previous_children": previous_children,
            "recovered_unknown": recovered.iter().map(|r| r.invocation_id.clone()).collect::<Vec<_>>(),
            "sibling_pid": sibling.as_ref().map(std::process::Child::id),
        });
        {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{boot}")?;
            out.flush()?;
        }
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        // Orderly stop: revoke the token, cancel open invocations, stop workers and
        // record each exit only after it was observed.
        gateway.revoke();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut exits = vec![];
        for w in &workers {
            let reaudit = if w.is_lost() {
                json!("worker_lost")
            } else {
                match w.reaudit().await {
                    Ok(()) => json!("pass"),
                    Err(e) => json!({"fail": e}),
                }
            };
            exits.push(json!({"environment_id": w.environment_id, "pid": w.pid,
                              "reaudit_at_stop": reaudit, "exit": w.stop().await}));
        }
        if let Some(mut s) = sibling {
            let _ = s.kill();
            let _ = s.wait();
        }
        std::fs::write(&children_path, b"[]")?;
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({"schema":"openbox.goose_dev.tools_probe.stop.v1","exits":exits,"records":core.records()})
        )?;
        out.flush()
    }
}
