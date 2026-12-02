use openbox_engine_probe::{OfflineEngine, initialize_native_codex_offline, initialize_offline};
use std::{future::Future, path::Path};

struct Signals {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}
impl Signals {
    fn install() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                term: signal(SignalKind::terminate())?,
                interrupt: signal(SignalKind::interrupt())?,
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }
    async fn wait(&mut self) {
        #[cfg(unix)]
        tokio::select! { _ = self.term.recv() => {}, _ = self.interrupt.recv() => {} }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

async fn finish_on_interrupt<T>(
    probe: impl Future<Output = Result<T, String>>,
    signal: impl Future<Output = ()>,
) -> Result<T, String> {
    tokio::pin!(probe);
    tokio::pin!(signal);
    tokio::select! { biased; _ = &mut signal => return Err("interrupted before probe start".into()), _ = std::future::ready(()) => {} }
    tokio::select! {
        biased;
        _ = &mut signal => match probe.await {
            Ok(_) => Err("interrupted after probe cleanup".into()),
            Err(error) => Err(format!("interrupted; probe cleanup or execution failed: {error}")),
        },
        result = &mut probe => {
            tokio::select! { biased; _ = &mut signal => match result {
                Ok(_) => Err("interrupted after probe cleanup".into()),
                Err(error) => Err(format!("interrupted; probe cleanup or execution failed: {error}")),
            }, _ = std::future::ready(()) => result }
        },
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let valid = matches!(args.get(1).map(String::as_str), Some("codex") if args.len()==4)
        || matches!(args.get(1).map(String::as_str), Some("claude" | "codex-native") if args.len()==3);
    if !valid {
        eprintln!(
            "usage: openbox-engine-probe codex <absolute-artifact-directory> <absolute-node-path> | claude <absolute-artifact-directory> | codex-native <absolute-artifact-directory>"
        );
        std::process::exit(2);
    }
    let mut signals = match Signals::install() {
        Ok(signals) => signals,
        Err(_) => {
            eprintln!(
                "{}",
                serde_json::json!({"status":"failed","error":"signal handler unavailable"})
            );
            std::process::exit(1);
        }
    };
    let probe = async {
        if args[1] == "codex-native" {
            let report = initialize_native_codex_offline(Path::new(&args[2])).await?;
            Ok(
                serde_json::json!({"status":"initialized_offline", "engine":"codex-native", "user_agent":report.user_agent, "platform_family":report.platform_family, "platform_os":report.platform_os, "limitations":["initialize only", "no product support claim"]}),
            )
        } else {
            let engine = if args[1] == "codex" {
                OfflineEngine::Codex
            } else {
                OfflineEngine::Claude
            };
            Ok(
                initialize_offline(engine, Path::new(&args[2]), args.get(3).map(Path::new))
                    .await?
                    .into_json(),
            )
        }
    };
    match finish_on_interrupt(probe, signals.wait()).await {
        Ok(report) => println!("{report}"),
        Err(error) => {
            eprintln!("{}", serde_json::json!({"status":"failed", "error":error}));
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn interruption_waits_for_cleanup_and_reports_failure() {
        let (sent, received) = tokio::sync::oneshot::channel();
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, release) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            finish_on_interrupt(
                async {
                    let _ = started.send(());
                    let _ = release.await;
                    Ok::<_, String>(())
                },
                async {
                    let _ = received.await;
                },
            )
            .await
        });
        running.await.unwrap();
        sent.send(()).unwrap();
        tokio::task::yield_now().await;
        assert!(!worker.is_finished());
        finish.send(()).unwrap();
        assert_eq!(
            worker.await.unwrap().unwrap_err(),
            "interrupted after probe cleanup"
        );
    }
    #[tokio::test]
    async fn interruption_keeps_cleanup_error() {
        let (sent, received) = tokio::sync::oneshot::channel();
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, release) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            finish_on_interrupt(
                async {
                    let _ = started.send(());
                    let _ = release.await;
                    Err::<(), _>("cleanup failed".to_string())
                },
                async {
                    let _ = received.await;
                },
            )
            .await
        });
        running.await.unwrap();
        sent.send(()).unwrap();
        tokio::task::yield_now().await;
        finish.send(()).unwrap();
        assert!(
            worker
                .await
                .unwrap()
                .unwrap_err()
                .contains("cleanup failed")
        );
    }
}
