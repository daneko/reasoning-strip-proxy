//! reasoning-strip-proxy — a tiny OpenAI-compatible passthrough proxy.
//!
//! It forwards requests to an upstream OpenAI-compatible server and removes the
//! `choices[].message.reasoning_content` / `choices[].delta.reasoning_content`
//! (and `reasoning`) fields from the response before returning it to the client.
//!
//! Why: providers such as LM Studio correctly separate a model's chain-of-thought
//! into a non-standard `reasoning_content` field, keeping `content` clean. But some
//! OpenAI clients pick that field up and surface it in their visible output, leaking
//! the reasoning. Because `content` already has no `<think>` tags in that case,
//! tag-stripping does not help — dropping the field is the reliable fix.
//!
//! Handles streaming (SSE) and non-streaming responses, and tool-call rounds.
//! `[DONE]` and SSE event boundaries are passed through untouched.
//!
//! Configuration (environment variables):
//!   RSP_UPSTREAM   upstream base URL (default http://127.0.0.1:1234).
//!                  If the proxy runs on the same host as the LLM server, keep localhost.
//!   RSP_LISTEN     listen address (default 0.0.0.0:1235) so other LAN clients can reach it.
//!
//! Auth is passed through: the client's `Authorization` header is forwarded verbatim;
//! the proxy holds no API key of its own.

use std::time::Duration;

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::Response,
    routing::any,
    Router,
};
use bytes::Bytes;
use futures_util::StreamExt;

#[derive(Clone)]
struct Ctx {
    upstream: String,
    client: reqwest::Client,
}

const STRIP_KEYS: [&str; 2] = ["reasoning_content", "reasoning"];

#[tokio::main]
async fn main() {
    let upstream =
        std::env::var("RSP_UPSTREAM").unwrap_or_else(|_| "http://127.0.0.1:1234".to_string());
    let listen = std::env::var("RSP_LISTEN").unwrap_or_else(|_| "0.0.0.0:1235".to_string());

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .expect("build reqwest client");

    let ctx = Ctx {
        upstream: upstream.trim_end_matches('/').to_string(),
        client,
    };

    let app = Router::new().fallback(any(proxy)).with_state(ctx.clone());

    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| panic!("bind {listen}: {e}"));
    eprintln!(
        "[reasoning-strip-proxy] listening on {listen} -> {}",
        ctx.upstream
    );
    axum::serve(listener, app).await.unwrap();
}

/// Forward any method/path to the upstream and drop reasoning fields from the response.
async fn proxy(
    State(ctx): State<Ctx>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, (StatusCode, String)> {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    let target = format!("{}{}", ctx.upstream, path_and_query);

    let mut req = ctx.client.request(method, &target).body(body.to_vec());
    // Forward only the headers we need (skip hop-by-hop and Host).
    for name in ["authorization", "content-type", "accept"] {
        if let Some(v) = headers.get(name) {
            req = req.header(name, v);
        }
    }

    let upstream_resp = req
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("upstream error: {e}")))?;

    let status = upstream_resp.status();
    let ctype = upstream_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let mut resp = Response::builder().status(status);

    if ctype.contains("text/event-stream") {
        // SSE: buffer by line and scrub each `data:` line as it streams.
        let upstream_stream = upstream_resp.bytes_stream();
        let scrubbed = async_stream::stream! {
            let mut buf: Vec<u8> = Vec::new();
            futures_util::pin_mut!(upstream_stream);
            while let Some(item) = upstream_stream.next().await {
                match item {
                    Ok(chunk) => {
                        buf.extend_from_slice(&chunk);
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=pos).collect();
                            yield Ok::<Bytes, std::io::Error>(Bytes::from(scrub_sse_line(&line)));
                        }
                    }
                    Err(e) => {
                        yield Err(std::io::Error::new(std::io::ErrorKind::Other, e));
                        return;
                    }
                }
            }
            if !buf.is_empty() {
                yield Ok(Bytes::from(scrub_sse_line(&buf)));
            }
        };
        resp = resp.header("content-type", HeaderValue::from_static("text/event-stream"));
        resp = resp.header("cache-control", HeaderValue::from_static("no-cache"));
        Ok(resp.body(Body::from_stream(scrubbed)).unwrap())
    } else {
        // Non-streaming: read the whole body and scrub.
        let raw = upstream_resp
            .bytes()
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, format!("read body: {e}")))?;
        let out = scrub_json_body(&raw);
        if !ctype.is_empty() {
            if let Ok(hv) = HeaderValue::from_str(&ctype) {
                resp = resp.header("content-type", hv);
            }
        }
        Ok(resp.body(Body::from(out)).unwrap())
    }
}

/// Remove reasoning keys from a `message` / `delta` object.
fn scrub_obj(v: &mut serde_json::Value) {
    if let Some(obj) = v.as_object_mut() {
        for k in STRIP_KEYS {
            obj.remove(k);
        }
    }
}

/// Remove reasoning keys from `choices[].message` and `choices[].delta`.
fn scrub_choices(root: &mut serde_json::Value) {
    if let Some(choices) = root.get_mut("choices").and_then(|c| c.as_array_mut()) {
        for ch in choices {
            if let Some(m) = ch.get_mut("message") {
                scrub_obj(m);
            }
            if let Some(d) = ch.get_mut("delta") {
                scrub_obj(d);
            }
        }
    }
}

/// Scrub a non-streaming JSON body. Returns the input unchanged if it does not parse.
fn scrub_json_body(raw: &[u8]) -> Vec<u8> {
    match serde_json::from_slice::<serde_json::Value>(raw) {
        Ok(mut v) => {
            scrub_choices(&mut v);
            serde_json::to_vec(&v).unwrap_or_else(|_| raw.to_vec())
        }
        Err(_) => raw.to_vec(),
    }
}

/// Scrub one SSE line (newline included). Non-`data:` lines, `[DONE]`, and
/// unparseable payloads are returned unchanged.
fn scrub_sse_line(line: &[u8]) -> Vec<u8> {
    let s = match std::str::from_utf8(line) {
        Ok(s) => s,
        Err(_) => return line.to_vec(),
    };
    let trimmed = s.trim_start();
    if !trimmed.starts_with("data:") {
        return line.to_vec();
    }
    let payload = trimmed["data:".len()..].trim();
    if payload.is_empty() || payload == "[DONE]" {
        return line.to_vec();
    }
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(mut v) => {
            scrub_choices(&mut v);
            match serde_json::to_string(&v) {
                Ok(j) => format!("data: {j}\n").into_bytes(),
                Err(_) => line.to_vec(),
            }
        }
        Err(_) => line.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_message_reasoning_content() {
        let raw = br#"{"choices":[{"message":{"role":"assistant","content":"42","reasoning_content":"secret"}}]}"#;
        let out = scrub_json_body(raw);
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let msg = &v["choices"][0]["message"];
        assert_eq!(msg["content"], "42");
        assert!(msg.get("reasoning_content").is_none());
    }

    #[test]
    fn strips_sse_delta_reasoning_content() {
        let line = b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n";
        let out = scrub_sse_line(line);
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains("reasoning_content"));
        assert!(s.starts_with("data: "));
        assert!(s.ends_with('\n'));
    }

    #[test]
    fn passthrough_done_and_blank() {
        assert_eq!(scrub_sse_line(b"data: [DONE]\n"), b"data: [DONE]\n");
        assert_eq!(scrub_sse_line(b"\n"), b"\n");
    }

    #[test]
    fn passthrough_non_json_data() {
        let line = b"data: not-json\n";
        assert_eq!(scrub_sse_line(line), line);
    }

    #[test]
    fn keeps_content_when_reasoning_absent() {
        let line = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n";
        let out = String::from_utf8(scrub_sse_line(line)).unwrap();
        assert!(out.contains("\"content\":\"hi\""));
    }

    #[test]
    fn keeps_tool_calls() {
        let raw = br#"{"choices":[{"message":{"role":"assistant","content":"","reasoning_content":"x","tool_calls":[{"id":"1"}]}}]}"#;
        let out = scrub_json_body(raw);
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let msg = &v["choices"][0]["message"];
        assert!(msg.get("reasoning_content").is_none());
        assert_eq!(msg["tool_calls"][0]["id"], "1");
    }
}
