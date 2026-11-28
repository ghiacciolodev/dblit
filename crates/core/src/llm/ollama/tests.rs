//! The client against a scripted HTTP server on a random local port: no Ollama needed.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::llm::{GenerateRequest, LlmError, Message, Provider, Role};

/// One canned answer: status line and body, sent after the request has been read.
struct Reply {
    status: u16,
    body: String,
    /// Keep the connection open after the body, as a server still generating would.
    hang: bool,
}

impl Reply {
    fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            hang: false,
        }
    }

    fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            hang: false,
        }
    }
}

/// Serves `replies` in order, one per connection, and records each request body.
async fn serve(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for reply in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = read_request(&mut socket).await;
            log.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let head = format!(
                "HTTP/1.1 {} X\r\ncontent-type: application/x-ndjson\r\nconnection: close\r\n\r\n",
                reply.status
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(reply.body.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            if reply.hang {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        }
    });
    (url, seen)
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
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
            return data[end + 4..end + 4 + length].to_vec();
        }
        if n == 0 {
            return Vec::new();
        }
    }
}

fn client(url: &str) -> Ollama {
    Ollama::new(OllamaSettings {
        url: url.to_owned(),
        model: "qwen3:4b".into(),
        context_tokens: 8192,
        keep_alive_minutes: 10,
        use_gpu: false,
        threads: 3,
    })
    .unwrap()
}

fn request(text: &str) -> GenerateRequest {
    GenerateRequest {
        messages: vec![
            Message::new(Role::System, "write SQL"),
            Message::new(Role::User, text),
        ],
        format: Some(json!({ "type": "object" })),
        max_output_tokens: 512,
        temperature: 0.0,
        seed: 7,
    }
}

fn chat_lines(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str(
            &json!({ "message": { "role": "assistant", "content": part }, "done": false })
                .to_string(),
        );
        out.push('\n');
    }
    out.push_str(
        &json!({ "message": { "role": "assistant", "content": "" }, "done": true,
                 "done_reason": "stop", "prompt_eval_count": 120, "eval_count": 9 })
        .to_string(),
    );
    out.push('\n');
    out
}

#[tokio::test]
async fn streams_a_reply_and_sends_the_settings() {
    let (url, seen) = serve(vec![Reply::ok(chat_lines(&[
        "{\"sql\":",
        " \"SELECT 1\"}",
    ]))])
    .await;
    let progress = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&progress);
    let reply = client(&url)
        .generate(
            &request("hello"),
            &move |n| sink.lock().unwrap().push(n),
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(reply.text, "{\"sql\": \"SELECT 1\"}");
    assert_eq!(reply.prompt_tokens, 120);
    assert_eq!(reply.output_tokens, 9);
    assert_eq!(*progress.lock().unwrap(), vec![1, 2]);

    let body = &seen.lock().unwrap()[0];
    assert_eq!(body["model"], "qwen3:4b");
    assert_eq!(body["stream"], true);
    assert_eq!(body["think"], false);
    assert_eq!(body["keep_alive"], "10m");
    assert_eq!(body["format"], json!({ "type": "object" }));
    assert_eq!(body["options"]["num_ctx"], 8192);
    assert_eq!(body["options"]["num_predict"], 512);
    assert_eq!(body["options"]["num_gpu"], 0);
    assert_eq!(body["options"]["num_thread"], 3);
    assert_eq!(body["options"]["temperature"], 0.0);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "hello");
}

#[tokio::test]
async fn retries_without_the_thinking_flag_when_refused() {
    let (url, seen) = serve(vec![
        Reply::status(400, r#"{"error":"\"qwen2.5\" does not support thinking"}"#),
        Reply::ok(chat_lines(&["{}"])),
    ])
    .await;
    let reply = client(&url)
        .generate(&request("q"), &|_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(reply.text, "{}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["think"], false);
    assert!(seen[1].get("think").is_none());
}

#[tokio::test]
async fn missing_model_is_reported_by_name() {
    let (url, _) = serve(vec![Reply::status(
        404,
        r#"{"error":"model \"qwen3:4b\" not found, try pulling it first"}"#,
    )])
    .await;
    let error = client(&url)
        .generate(&request("q"), &|_| {}, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::ModelMissing(name) if name == "qwen3:4b"));
}

#[tokio::test]
async fn output_limit_is_an_error_not_a_reply() {
    let body = format!(
        "{}\n{}\n",
        json!({ "message": { "content": "{\"sql\": \"SELE" }, "done": false }),
        json!({ "message": { "content": "" }, "done": true, "done_reason": "length" })
    );
    let (url, _) = serve(vec![Reply::ok(body)]).await;
    let error = client(&url)
        .generate(&request("q"), &|_| {}, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::OutputTruncated));
}

#[tokio::test]
async fn error_line_in_the_stream_is_returned() {
    let body = format!("{}\n", json!({ "error": "out of memory" }));
    let (url, _) = serve(vec![Reply::ok(body)]).await;
    let error = client(&url)
        .generate(&request("q"), &|_| {}, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::Server(m) if m == "out of memory"));
}

#[tokio::test]
async fn a_prompt_that_does_not_fit_is_refused_before_sending() {
    let (url, seen) = serve(vec![]).await;
    let long = "x".repeat(30_000);
    let error = client(&url)
        .generate(&request(&long), &|_| {}, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::ContextTooLong { .. }));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancelling_stops_a_reply_in_progress() {
    let first = format!(
        "{}\n",
        json!({ "message": { "content": "{\"sql\":" }, "done": false })
    );
    let (url, _) = serve(vec![Reply {
        status: 200,
        body: first,
        hang: true,
    }])
    .await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let error = client(&url)
        .generate(&request("q"), &move |_| trigger.cancel(), &cancel)
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::Cancelled));
}

#[tokio::test]
async fn unreachable_server_says_so() {
    // Bind and drop to get a port nothing listens on.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let error = client(&url).version().await.unwrap_err();
    assert!(matches!(error, LlmError::Unreachable { .. }), "{error}");
}

#[tokio::test]
async fn lists_installed_models_largest_first() {
    let body = json!({ "models": [
        { "name": "qwen3:4b", "size": 2_500_000_000_u64,
          "details": { "parameter_size": "4.0B", "quantization_level": "Q4_K_M" } },
        { "name": "qwen3:8b", "size": 5_200_000_000_u64, "details": {} }
    ]})
    .to_string();
    let (url, _) = serve(vec![Reply::ok(body)]).await;
    let models = client(&url).models().await.unwrap();
    assert_eq!(models[0].name, "qwen3:8b");
    assert_eq!(models[1].parameter_size.as_deref(), Some("4.0B"));
    assert_eq!(models[1].quantization.as_deref(), Some("Q4_K_M"));
}

#[tokio::test]
async fn pull_reports_progress_until_success() {
    let body = [
        json!({ "status": "pulling manifest" }),
        json!({ "status": "downloading", "total": 100, "completed": 40 }),
        json!({ "status": "success" }),
    ]
    .iter()
    .map(|v| v.to_string() + "\n")
    .collect::<String>();
    let (url, seen) = serve(vec![Reply::ok(body)]).await;
    let steps = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&steps);
    client(&url)
        .pull(
            &move |p| sink.lock().unwrap().push(p),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let steps = steps.lock().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1].completed, Some(40));
    assert_eq!(seen.lock().unwrap()[0]["model"], "qwen3:4b");
}

#[test]
fn local_addresses_are_recognised() {
    let local = |url: &str| client(url).is_local();
    assert!(local("http://127.0.0.1:11434"));
    assert!(local("http://localhost:11434"));
    assert!(local("http://[::1]:11434"));
    assert!(!local("http://192.168.1.20:11434"));
    assert!(!local("http://ollama.example.com"));
}
