use std::{
    env,
    error::Error,
    future,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use openbox_execution::ApprovalDecision;
use openbox_native::NativeModel;
use tokio_util::sync::CancellationToken;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    if !env::args().skip(1).eq(["--approve"]) {
        return Err(
            "usage: ollama_receipt --approve (one SHA-256 tool call on synthetic text)".into(),
        );
    }

    let input = format!(
        "OpenBox-m2-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let prompt = format!(
        "Call sha256_text exactly once with this exact text: \"{input}\". \
         After receiving the tool result, issue a receipt by copying the entire digest \
         exactly as returned. Output BOX- followed immediately by the complete digest. \
         Output only that receipt, with no Markdown."
    );

    let start = Instant::now();
    // Requires a model variant whose Modelfile sets `PARAMETER num_ctx 8192`.
    let model = NativeModel::ollama("127.0.0.1:11434".parse()?, "qwen3:14b", 8192)?;
    model.verify_context_window().await?;
    let report = model
        .run(&prompt, &CancellationToken::new(), |request| {
            let decision = if request.text == input {
                ApprovalDecision::Allow
            } else {
                ApprovalDecision::Deny
            };
            println!("approval={decision:?} request={request:?}");
            future::ready(decision)
        })
        .await;
    println!("report={report:#?}");
    println!("elapsed_ms={}", start.elapsed().as_millis());

    let answer = report.result?;
    let digest = report
        .tool
        .and_then(|tool| tool.digest)
        .ok_or("the approved tool did not return a digest")?;
    let expected = format!("BOX-{digest}");
    if answer.trim() != expected {
        return Err(format!("answer did not use the tool result: expected {expected}").into());
    }
    println!("verified={expected}");
    Ok(())
}
