//! Gemini text chat over REST `streamGenerateContent` with server-sent
//! events (plan.md 4.4). Function calling arrives in phase 5.

use std::time::Duration;

use serde_json::{Value, json};

use crate::runtime;

const API: &str = "https://generativelanguage.googleapis.com/v1beta/models";
/// Longest wait for the response to start.
const FIRST_BYTE: Duration = Duration::from_secs(12);
/// Longest silence in the middle of an answer.
const STALL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Turn {
    User(String),
    Model(String),
}

#[derive(Clone, Debug)]
pub struct Request {
    pub model: String,
    pub system: String,
    pub history: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The key was rejected (400 API_KEY_INVALID, 401, 403).
    BadKey(String),
    /// Free-tier or quota limit (429). Seconds until a retry, if Google says.
    RateLimited { retry_after: Option<u64>, message: String },
    /// The model is overloaded (500/503/504) or didn't start answering in time.
    Busy(String),
    /// The answer was blocked (safety, recitation …).
    Blocked(String),
    Network(String),
    Api(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::BadKey(m) => write!(f, "The API key was rejected: {m}"),
            Error::RateLimited { retry_after: Some(s), .. } => write!(f, "Limit reached, retry in {s} s"),
            Error::RateLimited { .. } => write!(f, "Limit reached, try again shortly"),
            Error::Busy(m) => write!(f, "Gemini is busy right now: {m}"),
            Error::Blocked(r) => write!(f, "Gemini didn't answer ({r})"),
            Error::Network(m) => write!(f, "Can't reach Gemini: {m}"),
            Error::Api(m) => write!(f, "Gemini error: {m}"),
        }
    }
}

#[derive(Debug)]
pub enum Event {
    /// More answer text.
    Delta(String),
    Done,
    Failed(Error),
}

/// Streams one answer into `tx`. Ends with `Done` or `Failed`.
pub async fn stream(key: &str, req: &Request, tx: &async_channel::Sender<Event>) {
    match stream_inner(key, req, tx).await {
        Ok(()) => {
            let _ = tx.send(Event::Done).await;
        }
        Err(e) => {
            let _ = tx.send(Event::Failed(e)).await;
        }
    }
}

async fn stream_inner(key: &str, req: &Request, tx: &async_channel::Sender<Event>) -> Result<(), Error> {
    let url = format!("{API}/{}:streamGenerateContent?alt=sse", req.model);
    let send = runtime::http()
        .post(url)
        .header("x-goog-api-key", key)
        .json(&body(req))
        .timeout(Duration::from_secs(180))
        .send();
    // An overloaded model can sit silent for a minute before saying 503:
    // give up early so the fallback model can answer instead.
    let resp = tokio::time::timeout(FIRST_BYTE, send)
        .await
        .map_err(|_| Error::Busy(format!("no answer within {} s", FIRST_BYTE.as_secs())))?
        .map_err(|e| Error::Network(e.to_string()))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(http_error(status, &text));
    }

    let mut resp = resp;
    let mut buf = String::new();
    let mut got_text = false;
    loop {
        let chunk = tokio::time::timeout(STALL, resp.chunk())
            .await
            .map_err(|_| Error::Network("the answer stalled".into()))?
            .map_err(|e| Error::Network(e.to_string()))?;
        let Some(chunk) = chunk else { break };
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some((event, rest)) = split_event(&buf) {
            let event = event.to_owned();
            buf = rest.to_owned();
            for data in sse_data(&event) {
                match parse_chunk(data)? {
                    Chunk::Text(t) => {
                        got_text = true;
                        if tx.send(Event::Delta(t)).await.is_err() {
                            return Ok(()); // the UI stopped listening
                        }
                    }
                    Chunk::Blocked(r) if !got_text => return Err(Error::Blocked(r)),
                    Chunk::Blocked(_) | Chunk::Nothing => {}
                }
            }
        }
    }
    if !got_text {
        return Err(Error::Api("empty answer".into()));
    }
    Ok(())
}

fn body(req: &Request) -> Value {
    let contents: Vec<Value> = req
        .history
        .iter()
        .map(|t| match t {
            Turn::User(s) => json!({"role": "user", "parts": [{"text": s}]}),
            Turn::Model(s) => json!({"role": "model", "parts": [{"text": s}]}),
        })
        .collect();
    json!({
        "systemInstruction": {"parts": [{"text": req.system}]},
        "contents": contents,
    })
}

/// Splits off the first complete SSE event (ends with a blank line).
fn split_event(buf: &str) -> Option<(&str, &str)> {
    let lf = buf.find("\n\n").map(|i| (i, 2));
    let crlf = buf.find("\r\n\r\n").map(|i| (i, 4));
    let (i, n) = match (lf, crlf) {
        (Some(a), Some(b)) => if a.0 < b.0 { a } else { b },
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    Some((&buf[..i], &buf[i + n..]))
}

fn sse_data(event: &str) -> impl Iterator<Item = &str> {
    event
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
        .filter(|d| !d.is_empty())
}

enum Chunk {
    Text(String),
    Blocked(String),
    Nothing,
}

fn parse_chunk(data: &str) -> Result<Chunk, Error> {
    let v: Value = serde_json::from_str(data).map_err(|e| Error::Api(format!("bad response: {e}")))?;
    if let Some(err) = v.get("error") {
        return Err(Error::Api(err["message"].as_str().unwrap_or("unknown").to_owned()));
    }
    if let Some(reason) = v["promptFeedback"]["blockReason"].as_str() {
        return Ok(Chunk::Blocked(reason.to_lowercase()));
    }
    let cand = &v["candidates"][0];
    let text: String = cand["content"]["parts"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter(|p| !p["thought"].as_bool().unwrap_or(false)) // skip thinking summaries
                .filter_map(|p| p["text"].as_str())
                .collect()
        })
        .unwrap_or_default();
    if !text.is_empty() {
        return Ok(Chunk::Text(text));
    }
    match cand["finishReason"].as_str() {
        Some(r @ ("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII")) => {
            Ok(Chunk::Blocked(r.to_lowercase()))
        }
        _ => Ok(Chunk::Nothing),
    }
}

fn http_error(status: u16, body: &str) -> Error {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let message = v["error"]["message"].as_str().unwrap_or(body).chars().take(200).collect::<String>();
    let reason = v["error"]["details"]
        .as_array()
        .and_then(|d| d.iter().find_map(|x| x["reason"].as_str()))
        .unwrap_or("");
    match status {
        429 => Error::RateLimited { retry_after: retry_delay(&v), message },
        401 | 403 => Error::BadKey(message),
        500 | 503 | 504 => Error::Busy(message),
        400 if reason == "API_KEY_INVALID" || message.contains("API key") => Error::BadKey(message),
        _ => Error::Api(format!("HTTP {status}: {message}")),
    }
}

/// `RetryInfo.retryDelay` such as "37s" or "1.5s".
fn retry_delay(v: &Value) -> Option<u64> {
    v["error"]["details"].as_array()?.iter().find_map(|d| {
        let s = d["retryDelay"].as_str()?;
        s.trim_end_matches('s').parse::<f64>().ok().map(|x| x.ceil() as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sse_events() {
        let buf = "data: {\"a\":1}\n\ndata: {\"b\":2}\r\n\r\npartial";
        let (e1, rest) = split_event(buf).unwrap();
        assert_eq!(sse_data(e1).collect::<Vec<_>>(), vec!["{\"a\":1}"]);
        let (e2, rest) = split_event(rest).unwrap();
        assert_eq!(sse_data(e2).collect::<Vec<_>>(), vec!["{\"b\":2}"]);
        assert_eq!(rest, "partial");
        assert!(split_event(rest).is_none());
    }

    #[test]
    fn parses_text_chunks_and_skips_thoughts() {
        let c = parse_chunk(r#"{"candidates":[{"content":{"parts":[{"text":"plan","thought":true},{"text":"Hello"},{"text":" world"}],"role":"model"}}]}"#).unwrap();
        assert!(matches!(c, Chunk::Text(t) if t == "Hello world"));
    }

    #[test]
    fn detects_blocks() {
        let c = parse_chunk(r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#).unwrap();
        assert!(matches!(c, Chunk::Blocked(r) if r == "safety"));
        let c = parse_chunk(r#"{"candidates":[{"finishReason":"STOP"}]}"#).unwrap();
        assert!(matches!(c, Chunk::Nothing));
    }

    #[test]
    fn maps_http_errors() {
        let e = http_error(429, r#"{"error":{"code":429,"message":"Quota exceeded","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"36.2s"}]}}"#);
        assert_eq!(e, Error::RateLimited { retry_after: Some(37), message: "Quota exceeded".into() });
        let e = http_error(400, r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","details":[{"reason":"API_KEY_INVALID"}]}}"#);
        assert!(matches!(e, Error::BadKey(_)));
        let e = http_error(503, r#"{"error":{"code":503,"message":"This model is currently experiencing high demand.","status":"UNAVAILABLE"}}"#);
        assert_eq!(e, Error::Busy("This model is currently experiencing high demand.".into()));
        assert!(matches!(http_error(500, "oops"), Error::Busy(_)));
        assert!(matches!(http_error(404, "gone"), Error::Api(_)));
    }

    #[test]
    fn request_body_shape() {
        let b = body(&Request {
            model: "m".into(),
            system: "sys".into(),
            history: vec![Turn::User("hi".into()), Turn::Model("hello".into())],
        });
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(b["contents"][0]["parts"][0]["text"], "hi");
    }
}
