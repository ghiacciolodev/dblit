//! The API client against a scripted HTTP server on a random local port: no network needed.

use secrecy::SecretString;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::llm::test_server::serve;
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};

fn client(url: &str) -> ApiModel {
    ApiModel::new(ApiSettings {
        url: url.to_owned(),
        model: "test-model".into(),
        context_tokens: 8192,
        key: Some(SecretString::from("secret-key")),
        key_header: false,
    })
    .unwrap()
}

fn request(format: Option<Value>) -> GenerateRequest {
    GenerateRequest {
        messages: vec![Message::new(Role::User, "how many orders?")],
        format,
        max_output_tokens: 500,
        temperature: 0.0,
        seed: 7,
    }
}

fn events(chunks: &[Value]) -> String {
    let mut out = String::from(": keep-alive\n\n");
    for chunk in chunks {
        out.push_str("data: ");
        out.push_str(&chunk.to_string());
        out.push_str("\n\n");
    }
    out.push_str("data: [DONE]\n\n");
    out
}

async fn generate(model: &ApiModel, request: &GenerateRequest) -> Result<Generated, LlmError> {
    model
        .generate(request, &|_| {}, &CancellationToken::new())
        .await
}

#[tokio::test]
async fn streams_the_reply_with_the_key_and_the_schema() {
    let body = events(&[
        json!({"choices": [{"delta": {"reasoning": "thinking"}}]}),
        json!({"choices": [{"delta": {"content": "SELECT "}}]}),
        json!({"choices": [{"delta": {"content": "1"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 40, "completion_tokens": 12}}),
    ]);
    let (url, seen) = serve(vec![(200, body)]).await;
    let model = client(&url);

    let generated = generate(&model, &request(Some(json!({"type": "object"}))))
        .await
        .unwrap();

    assert_eq!(generated.text, "SELECT 1");
    assert_eq!(generated.prompt_tokens, 40);
    assert_eq!(generated.output_tokens, 12);
    let seen = seen.lock().unwrap();
    let (head, sent) = &seen[0];
    assert!(head.starts_with("post /v1/chat/completions"), "{head}");
    assert!(head.contains("authorization: bearer secret-key"), "{head}");
    assert_eq!(sent["model"], "test-model");
    assert_eq!(sent["response_format"]["type"], "json_schema");
    assert_eq!(sent["max_completion_tokens"], 500 + REASONING_ROOM);
}

#[tokio::test]
async fn a_refused_parameter_is_dropped_and_the_request_sent_again() {
    let refused = json!({"error": {"message": "response_format json_schema is not supported"}});
    let ok = events(&[json!({"choices": [{"delta": {"content": "{}"}, "finish_reason": "stop"}]})]);
    let (url, seen) = serve(vec![(400, refused.to_string()), (200, ok)]).await;

    let generated = generate(&client(&url), &request(Some(json!({}))))
        .await
        .unwrap();

    assert_eq!(generated.text, "{}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[1].1["response_format"]["type"], "json_object");
}

#[tokio::test]
async fn a_refused_key_is_reported_as_such() {
    let refused = json!({"error": {"message": "Invalid API Key"}});
    let (url, _) = serve(vec![(401, refused.to_string())]).await;

    let error = generate(&client(&url), &request(None)).await.unwrap_err();

    assert!(
        matches!(error, LlmError::KeyRefused(ref m) if m == "Invalid API Key"),
        "{error}"
    );
}

#[tokio::test]
async fn a_reply_cut_at_the_limit_is_an_error() {
    let body = events(&[
        json!({"choices": [{"delta": {"content": "SELECT"}, "finish_reason": "length"}]}),
    ]);
    let (url, _) = serve(vec![(200, body)]).await;

    let error = generate(&client(&url), &request(None)).await.unwrap_err();

    assert!(matches!(error, LlmError::OutputTruncated), "{error}");
}

#[tokio::test]
async fn a_rate_limit_is_waited_out() {
    let limited = json!({"error": {"message": "Rate limit reached. Please try again in 0.01s."}});
    let ok = events(&[
        json!({"choices": [{"delta": {"content": "SELECT 1"}, "finish_reason": "stop"}]}),
    ]);
    let (url, seen) = serve(vec![(429, limited.to_string()), (200, ok)]).await;

    let generated = generate(&client(&url), &request(None)).await.unwrap();

    assert_eq!(generated.text, "SELECT 1");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_refused_temperature_and_seed_are_dropped() {
    let temperature = json!({"error": {"message": "Unsupported value: 'temperature' does not support 0 with this model."}});
    let unknown_seed =
        json!({"error": {"message": "Invalid JSON payload received. Unknown name \"seed\""}});
    let ok = events(&[
        json!({"choices": [{"delta": {"content": "SELECT 1"}, "finish_reason": "stop"}]}),
    ]);
    let (url, seen) = serve(vec![
        (400, temperature.to_string()),
        (400, unknown_seed.to_string()),
        (200, ok),
    ])
    .await;

    generate(&client(&url), &request(None)).await.unwrap();

    let seen = seen.lock().unwrap();
    assert!(seen[1].1.get("temperature").is_none());
    assert!(seen[2].1.get("seed").is_none());
    assert_eq!(seen[2].1["model"], "test-model");
}

#[tokio::test]
async fn azure_gets_the_key_in_its_own_header() {
    let ok = events(&[json!({"choices": [{"delta": {"content": "x"}, "finish_reason": "stop"}]})]);
    let (url, seen) = serve(vec![(200, ok)]).await;
    let model = ApiModel::new(ApiSettings {
        key_header: true,
        ..client(&url).settings
    })
    .unwrap();

    generate(&model, &request(None)).await.unwrap();

    let head = &seen.lock().unwrap()[0].0;
    assert!(head.contains("api-key: secret-key"), "{head}");
    assert!(!head.contains("authorization"), "{head}");
}

#[tokio::test]
async fn lists_the_models_and_reports_a_refused_key() {
    let list = json!({"data": [{"id": "models/gemini-2.5-flash"}, {"id": "a-model"}]});
    let refused = json!({"error": {"message": "Invalid API Key"}});
    let (url, seen) = serve(vec![(200, list.to_string()), (401, refused.to_string())]).await;
    let model = client(&url);

    assert_eq!(
        model.list_models().await.unwrap(),
        ["a-model", "gemini-2.5-flash"]
    );
    let error = model.list_models().await.unwrap_err();
    assert!(matches!(error, LlmError::KeyRefused(_)), "{error}");
    let head = &seen.lock().unwrap()[0].0;
    assert!(head.starts_with("get /v1/models"), "{head}");
    assert!(head.contains("authorization: bearer secret-key"), "{head}");
}

#[test]
fn waits_are_read_from_the_message() {
    assert_eq!(
        wait_in_message("Please try again in 6.795s. Need more"),
        Some(6.795)
    );
    assert_eq!(wait_in_message("try again in 250ms"), Some(0.25));
    assert_eq!(wait_in_message("try again in 1m30s"), Some(60.0));
    assert_eq!(wait_in_message("slow down"), None);
}

#[test]
fn only_loopback_addresses_are_local() {
    assert!(client("http://localhost:1234/v1").is_local());
    assert!(!client("https://api.groq.com/openai/v1").is_local());
}
