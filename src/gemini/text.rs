//! Gemini text chat over REST `streamGenerateContent` with server-sent
//! events (plan.md 4.4), with function calling (4.6): when the model asks
//! for functions, they run, their results go back, and the model answers
//! (or calls more), up to a few rounds.

use std::time::Duration;

use serde_json::{Value, json};

use crate::runtime;
use crate::tools::{self, Tools};

const API: &str = "https://generativelanguage.googleapis.com/v1beta/models";
/// Longest wait for the response to start.
const FIRST_BYTE: Duration = Duration::from_secs(12);
/// Longest silence in the middle of an answer.
const STALL: Duration = Duration::from_secs(30);
/// Function-call rounds in one answer, against loops.
const MAX_ROUNDS: usize = 5;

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
    /// Functions the model may call; `None` for plain chat.
    pub tools: Option<Tools>,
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
    /// A function ran (a note for the chat).
    Tool(tools::Done),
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
    let mut contents = history_contents(&req.history);
    let mut got_text = false;
    for round in 0..MAX_ROUNDS {
        // The last round may not call functions again.
        let tools = req.tools.as_ref().filter(|_| round + 1 < MAX_ROUNDS);
        let out = match round_once(key, req, &contents, tools.is_some(), tx).await? {
            Some(out) => out,
            None => return Ok(()), // the UI stopped listening
        };
        got_text |= out.got_text;
        let Some(tools) = tools.filter(|_| !out.calls.is_empty()) else { break };
        // The model's turn goes back verbatim (thought signatures included),
        // then one part per function result.
        contents.push(json!({"role": "model", "parts": out.parts}));
        let mut results = Vec::new();
        for call in &out.calls {
            let name = call["name"].as_str().unwrap_or_default();
            let (response, done) = tools.call(name, &call["args"]).await;
            if tx.send(Event::Tool(done)).await.is_err() {
                return Ok(());
            }
            let mut fr = json!({"name": name, "response": response});
            if let Some(id) = call.get("id") {
                fr["id"] = id.clone();
            }
            results.push(json!({"functionResponse": fr}));
        }
        contents.push(json!({"role": "user", "parts": results}));
    }
    if !got_text {
        return Err(Error::Api("empty answer".into()));
    }
    Ok(())
}

/// What one request streamed back.
struct Round {
    got_text: bool,
    /// The model's parts as sent, to echo back.
    parts: Vec<Value>,
    calls: Vec<Value>,
}

async fn round_once(
    key: &str,
    req: &Request,
    contents: &[Value],
    with_tools: bool,
    tx: &async_channel::Sender<Event>,
) -> Result<Option<Round>, Error> {
    let url = format!("{API}/{}:streamGenerateContent?alt=sse", req.model);
    let send = runtime::http()
        .post(url)
        .header("x-goog-api-key", key)
        .json(&body(&req.system, contents, with_tools))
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
    let mut round = Round { got_text: false, parts: Vec::new(), calls: Vec::new() };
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
                let c = parse_chunk(data)?;
                round.parts.extend(c.parts);
                round.calls.extend(c.calls);
                if let Some(t) = c.text {
                    round.got_text = true;
                    if tx.send(Event::Delta(t)).await.is_err() {
                        return Ok(None);
                    }
                }
                if let Some(r) = c.blocked
                    && !round.got_text
                    && round.calls.is_empty()
                {
                    return Err(Error::Blocked(r));
                }
            }
        }
    }
    Ok(Some(round))
}

fn history_contents(history: &[Turn]) -> Vec<Value> {
    history
        .iter()
        .map(|t| match t {
            Turn::User(s) => json!({"role": "user", "parts": [{"text": s}]}),
            Turn::Model(s) => json!({"role": "model", "parts": [{"text": s}]}),
        })
        .collect()
}

fn body(system: &str, contents: &[Value], with_tools: bool) -> Value {
    let mut b = json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents,
    });
    if with_tools {
        b["tools"] = json!([{"functionDeclarations": tools::declarations()}]);
    }
    b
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

/// One streamed piece of an answer.
#[derive(Default)]
struct Chunk {
    /// Visible answer text (thinking summaries left out).
    text: Option<String>,
    /// Function calls (`{name, args, id?}`).
    calls: Vec<Value>,
    /// All parts as sent.
    parts: Vec<Value>,
    blocked: Option<String>,
}

fn parse_chunk(data: &str) -> Result<Chunk, Error> {
    let v: Value = serde_json::from_str(data).map_err(|e| Error::Api(format!("bad response: {e}")))?;
    if let Some(err) = v.get("error") {
        return Err(Error::Api(err["message"].as_str().unwrap_or("unknown").to_owned()));
    }
    let mut c = Chunk::default();
    if let Some(reason) = v["promptFeedback"]["blockReason"].as_str() {
        c.blocked = Some(reason.to_lowercase());
        return Ok(c);
    }
    let cand = &v["candidates"][0];
    let parts = cand["content"]["parts"].as_array().cloned().unwrap_or_default();
    let text: String = parts
        .iter()
        .filter(|p| !p["thought"].as_bool().unwrap_or(false)) // skip thinking summaries
        .filter_map(|p| p["text"].as_str())
        .collect();
    if !text.is_empty() {
        c.text = Some(text);
    }
    c.calls = parts.iter().filter_map(|p| p.get("functionCall").cloned()).collect();
    c.parts = parts;
    if c.text.is_none()
        && let Some(r @ ("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII")) = cand["finishReason"].as_str()
    {
        c.blocked = Some(r.to_lowercase());
    }
    Ok(c)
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
        assert_eq!(c.text.as_deref(), Some("Hello world"));
        assert_eq!(c.parts.len(), 3);
    }

    #[test]
    fn detects_blocks() {
        let c = parse_chunk(r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#).unwrap();
        assert_eq!(c.blocked.as_deref(), Some("safety"));
        let c = parse_chunk(r#"{"candidates":[{"finishReason":"STOP"}]}"#).unwrap();
        assert!(c.text.is_none() && c.blocked.is_none() && c.calls.is_empty());
    }

    #[test]
    fn finds_function_calls() {
        let c = parse_chunk(r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"set_volume","args":{"percent":30}},"thoughtSignature":"sig"}],"role":"model"}}]}"#).unwrap();
        assert_eq!(c.calls.len(), 1);
        assert_eq!(c.calls[0]["name"], "set_volume");
        assert_eq!(c.parts[0]["thoughtSignature"], "sig");
        assert!(c.text.is_none());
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

    /// Asks the real API a question that needs a function (opt-in: needs
    /// the API key in the keyring and network; `cargo test live_tool_round
    /// -- --ignored --nocapture`). The tools are fake: no real changes.
    #[test]
    #[ignore]
    fn live_tool_round() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let key = crate::secrets::get_api_key().await.unwrap().expect("no API key in the keyring");
            let (sys, mut sys_rx) = tokio::sync::mpsc::unbounded_channel();
            let (media, _media_rx) = tokio::sync::mpsc::unbounded_channel();
            let (ws, _ws_rx) = tokio::sync::mpsc::unbounded_channel();
            let tools = Tools::new(sys, media, ws);
            tools.update_system(&crate::system::Update::Power(crate::system::power::State {
                battery: Some(crate::system::power::Battery { percent: 77.0, charging: false, full: false, secs_left: Some(5400) }),
                ..Default::default()
            }));
            let ctx = crate::gemini::Context { now: "Friday 18 December 2026, 22:40".into(), now_playing: None };
            for q in ["How much battery do I have left?", "Set the volume to 30 please"] {
                let req = Request {
                    model: "gemini-flash-lite-latest".into(),
                    system: crate::gemini::system_prompt(&ctx),
                    history: vec![Turn::User(q.into())],
                    tools: Some(tools.clone()),
                };
                let (tx, rx) = async_channel::unbounded();
                let t0 = std::time::Instant::now();
                stream(&key, &req, &tx).await;
                drop(tx);
                let mut text = String::new();
                while let Ok(ev) = rx.recv().await {
                    match ev {
                        Event::Delta(d) => text.push_str(&d),
                        Event::Tool(d) => println!("  tool: {} (ok={})", d.note, d.ok),
                        Event::Done => {}
                        Event::Failed(e) => panic!("{e}"),
                    }
                }
                println!("{q}\n  -> {} ({:.1} s)", text.trim(), t0.elapsed().as_secs_f32());
            }
            assert!(matches!(sys_rx.try_recv(), Ok(crate::system::Command::SetVolume(30))));
        });
    }

    #[test]
    fn request_body_shape() {
        let contents = history_contents(&[Turn::User("hi".into()), Turn::Model("hello".into())]);
        let b = body("sys", &contents, false);
        assert!(b.get("tools").is_none());
        assert!(body("sys", &contents, true)["tools"][0]["functionDeclarations"].is_array());
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(b["contents"][0]["parts"][0]["text"], "hi");
    }
}
