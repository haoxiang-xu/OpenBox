use serde_json::Value;

pub(crate) fn official_auth_result(value: &Value) -> Option<Result<(), &'static str>> {
    match value.get("state").and_then(Value::as_str).unwrap_or("") {
        "authenticated" => Some(Ok(())),
        "unauthenticated" => Some(Err("OPENBOX_AUTH_REQUIRED")),
        _ => None,
    }
}
pub(crate) async fn wait_for_official_auth<F, Fut>(
    mut read: F,
    deadline: std::time::Duration,
    interval: std::time::Duration,
) -> Result<(), &'static str>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let check = async {
        loop {
            if let Ok(value) = read().await
                && let Some(result) = official_auth_result(&value)
            {
                return result;
            }
            tokio::time::sleep(interval).await;
        }
    };
    tokio::time::timeout(deadline, check)
        .await
        .unwrap_or(Err("OPENBOX_AUTH_STATUS_UNAVAILABLE"))
}
