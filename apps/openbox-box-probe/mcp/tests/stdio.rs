use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::json;
use tokio::process::Command;

const FIXTURE: &str = "27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726";

#[cfg(feature = "qa-host-sha256")]
#[tokio::test]
async fn qa_host_callable_exercises_real_mcp_and_rejects_oversize()
-> Result<(), Box<dyn std::error::Error>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openbox-mcp-fixture"));
    command.args(["/missing/vfkit", "/missing/iso"]);
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    let args = json!({"request_id":"qa", "fixture_digest":FIXTURE, "input_base64":"YWJj"})
        .as_object()
        .unwrap()
        .clone();
    let result = client
        .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(args))
        .await?;
    assert_eq!(result.is_error, Some(false));
    let receipt = result.structured_content.unwrap();
    assert_eq!(receipt["execution_backend"], "qa_host_in_memory");
    assert_eq!(
        receipt["digest"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let args = json!({"request_id":"qa", "fixture_digest":FIXTURE, "input_base64":STANDARD.encode(vec![0;4097])}).as_object().unwrap().clone();
    assert_eq!(
        client
            .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(args))
            .await?
            .is_error,
        Some(true)
    );
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires explicitly supplied verified local vfkit and Alpine ISO"]
async fn actual_sdk_stdio_to_real_vm_callable() -> Result<(), Box<dyn std::error::Error>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openbox-mcp-fixture"));
    command
        .arg(std::env::var("OPENBOX_TEST_VFKIT")?)
        .arg(std::env::var("OPENBOX_TEST_ISO")?);
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    let tools = client.list_all_tools().await?;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "sha256_bytes");
    for (id, bytes, digest) in [
        (
            "empty",
            Vec::new(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "binary",
            vec![0, 255, 128, b'a', b'b', b'c'],
            "cd9452b895ac632d4183e52597b6307fb8895f1d04390f5ea77d29d5d26d7c3a",
        ),
        (
            "limit",
            (0u8..=255).cycle().take(4096).collect(),
            "c8f5d0341d54d951a71b136e6e2afcb14d11ed8489a7ae126a8fee0df6ecf193",
        ),
    ] {
        let args = json!({"request_id": id, "fixture_digest": FIXTURE, "input_base64": STANDARD.encode(&bytes)}).as_object().unwrap().clone();
        let result = client
            .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(args))
            .await?;
        assert_eq!(result.is_error, Some(false));
        let value = result.structured_content.expect("typed result");
        assert_eq!(value["request_id"], id);
        assert_eq!(value["digest"], digest);
        assert_eq!(value["input_bytes"], bytes.len());
        assert_eq!(value["fixture_digest"], FIXTURE);
    }
    let bad = json!({"request_id":"invalid/id", "fixture_digest": FIXTURE, "input_base64":""})
        .as_object()
        .unwrap()
        .clone();
    let result = client
        .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(bad))
        .await?;
    assert_eq!(result.is_error, Some(true));
    let big = json!({"request_id":"big", "fixture_digest": FIXTURE, "input_base64":STANDARD.encode(vec![1; 4097])}).as_object().unwrap().clone();
    assert_eq!(
        client
            .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(big))
            .await?
            .is_error,
        Some(true)
    );
    let extra =
        json!({"request_id":"ok", "fixture_digest": FIXTURE, "input_base64":"", "extra":true})
            .as_object()
            .unwrap()
            .clone();
    let result = client
        .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(extra))
        .await;
    assert!(result.is_err() || result.unwrap().is_error == Some(true));
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires explicitly supplied verified local vfkit"]
async fn unavailable_backend_does_not_return_success() -> Result<(), Box<dyn std::error::Error>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openbox-mcp-fixture"));
    command
        .arg(std::env::var("OPENBOX_TEST_VFKIT")?)
        .arg("/nonexistent-openbox-fixture.iso");
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    let args = json!({"request_id":"missing", "fixture_digest": FIXTURE, "input_base64":""})
        .as_object()
        .unwrap()
        .clone();
    let result = client
        .call_tool(CallToolRequestParams::new("sha256_bytes").with_arguments(args))
        .await?;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.structured_content.unwrap()["status"],
        "unavailable_or_unknown"
    );
    client.cancel().await?;
    Ok(())
}
