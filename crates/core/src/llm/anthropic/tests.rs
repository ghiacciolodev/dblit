//! The Anthropic client against a scripted local server.

use secrecy::SecretString;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::llm::test_server::serve;
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};

fn client(url: &str, model: &str) -> AnthropicModel {
    AnthropicModel::new(AnthropicSettings {
        // The test server's URL ends in /v1, so the client asks for /v1/v1/messages: harmless.
        url: url.to_owned(),
        model: model.into(),
        context_tokens: 8192,
        key: Some(SecretString::from("secret-key")),
    })
    .unwrap()
}

fn request(format: Option<Value>) -> GenerateRequest {
    GenerateRequest {
        messages: vec![
            Message::new(Role::System, "You write SQL."),
            Message::new(Role::User, "how many orders?"),
        ],
        format,
        max_output_tokens: 500,
        temperature: 0.5,
        seed: 7,
    }
}

fn events(events: &[Value]) -> String {
    let mut out = String::new();
    for event in events {
        out.push_str("event: ");
        out.push_str(event["type"].as_str().unwrap_or("x"));
        out.push_str("\ndata: ");
        out.push_str(&event.to_string());
        out.push_str("\n\n");
    }
    out
}

fn reply(text: &str, stop: &str) -> String {
    events(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 42}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 9}}),
        json!({"type": "message_stop"}),
    ])
}

async fn generate(
    model: &AnthropicModel,
    request: &GenerateRequest,
) -> Result<Generated, LlmError> {
    model
        .generate(request, &|_| {}, &CancellationToken::new())
        .await
}

#[tokio::test]
async fn streams_the_text_with_the_current_api_version() {
    let (url, seen) = serve(vec![(200, reply("SELECT 1", "end_turn"))]).await;
    let model = client(&url, "claude-opus-5-5");

    let generated = generate(
        &model,
        &request(Some(json!({
            "type": "object",
            "properties": {"sql": {"type": "string", "maxLength": 10}},
            "required": ["sql"]
        }))),
    )
    .await
    .unwrap();

    assert_eq!(generated.text, "SELECT 1");
    assert_eq!(generated.prompt_tokens, 42);
    assert_eq!(generated.output_tokens, 9);
    let seen = seen.lock().unwrap();
    let (head, body) = &seen[0];
    assert!(head.starts_with("post /v1/v1/messages"), "{head}");
    assert!(head.contains("x-api-key: secret-key"), "{head}");
    assert!(head.contains("anthropic-version: 2026-10-21"), "{head}");
    assert!(
        head.contains("anthropic-beta: server-side-fallback-2026-07-01"),
        "{head}"
    );
    assert_eq!(body["system"], "You write SQL.");
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["fallbacks"], "default");
    // Removed in this API version: sending them is a 400.
    assert!(body.get("temperature").is_none());
    assert!(body.get("seed").is_none());
    let schema = &body["output_config"]["format"]["schema"];
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema["properties"]["sql"].get("maxLength").is_none());
}

#[tokio::test]
async fn lists_the_models_with_its_own_headers() {
    let list = json!({"data": [{"id": "claude-sonnet-5-5"}, {"id": "claude-opus-5-5"}], "has_more": false});
    let (url, seen) = serve(vec![(200, list.to_string())]).await;

    let ids = client(&url, "claude-opus-5-5").list_models().await.unwrap();

    assert_eq!(ids, ["claude-opus-5-5", "claude-sonnet-5-5"]);
    let head = &seen.lock().unwrap()[0].0;
    assert!(head.starts_with("get /v1/v1/models?limit=1000"), "{head}");
    assert!(head.contains("x-api-key: secret-key"), "{head}");
    assert!(head.contains("anthropic-version: 2026-10-21"), "{head}");
}

#[tokio::test]
async fn models_without_fallbacks_do_not_get_them() {
    let (url, seen) = serve(vec![(200, reply("SELECT 1", "end_turn"))]).await;

    generate(&client(&url, "claude-haiku-5-5"), &request(None))
        .await
        .unwrap();

    let seen = seen.lock().unwrap();
    assert!(!seen[0].0.contains("anthropic-beta"));
    assert!(seen[0].1.get("fallbacks").is_none());
}

#[tokio::test]
async fn a_refusal_and_a_cut_reply_are_errors() {
    let (url, _) = serve(vec![
        (200, reply("", "refusal")),
        (200, reply("SELECT", "max_tokens")),
    ])
    .await;
    let model = client(&url, "claude-opus-5-5");

    let refused = generate(&model, &request(None)).await.unwrap_err();
    let cut = generate(&model, &request(None)).await.unwrap_err();

    assert!(
        matches!(refused, LlmError::Server(ref m) if m.contains("declined")),
        "{refused}"
    );
    assert!(matches!(cut, LlmError::OutputTruncated), "{cut}");
}

#[tokio::test]
async fn overload_is_waited_out_and_a_bad_key_reported() {
    let overloaded = json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded, try again in 0.01s"}});
    let bad_key = json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}});
    let (url, _) = serve(vec![
        (529, overloaded.to_string()),
        (200, reply("SELECT 1", "end_turn")),
        (401, bad_key.to_string()),
    ])
    .await;
    let model = client(&url, "claude-opus-5-5");

    assert_eq!(
        generate(&model, &request(None)).await.unwrap().text,
        "SELECT 1"
    );
    let error = generate(&model, &request(None)).await.unwrap_err();
    assert!(matches!(error, LlmError::KeyRefused(_)), "{error}");
}
