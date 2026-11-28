//! The API client against a scripted HTTP server on a random local port: no network needed.

use std::sync::{Arc, Mutex};

use secrecy::SecretString;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};

/// What the server saw: the request head, lower-cased, and the JSON body.
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Serves `(status, body)` replies in order, one per connection.
async fn serve(replies: Vec<(u16, String)>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for (status, body) in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, request) = read_request(&mut socket).await;
            log.lock().unwrap().push((
                head,
                serde_json::from_slice(&request).unwrap_or(Value::Null),
            ));
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
    });
    (url, seen)
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        data.extend_from_slice(&buf[..n]);
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map_or(0, |v| v.trim().parse().unwrap());
            while data.len() < end + 4 + length {
                let n = socket.read(&mut buf).await.unwrap();
                data.extend_from_slice(&buf[..n]);
            }
            return (head, data[end + 4..end + 4 + length].to_vec());
        }
    }
}

fn client(url: &str) -> ApiModel {
    ApiModel::new(ApiSettings {
        url: url.to_owned(),
        model: "test-model".into(),
        context_tokens: 8192,
        key: Some(SecretString::from("secret-key")),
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
