//! Voice conversations over the Gemini Live API (plan.md 4.5): a WebSocket
//! carrying mic audio up and spoken answers down, with transcripts of both
//! sides for captions.
//!
//! Measured 18 Dec 2026 with `gemini-4-live`: session ready in ~1.5 s, first
//! audio ~0.5 s after a question.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::audio::{self, Levels, MIC_RATE};
use crate::tools::{self, Tools};

const URL: &str =
    "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
/// End the session after this long with nobody speaking (saves quota).
const IDLE: Duration = Duration::from_secs(60);
/// After the AI stops talking, keep the mic shut this long (room echo).
const HALF_DUPLEX_TAIL: Duration = Duration::from_millis(450);

#[derive(Clone, Debug)]
pub struct Setup {
    pub model: String,
    pub voice: String,
    pub language: String,
    pub system: String,
    /// Mic off while the AI speaks (no echo cancellation).
    pub half_duplex: bool,
    /// Functions the AI may call while talking.
    pub tools: Option<Tools>,
    /// A voice sample: send this as a typed turn, play the answer, end.
    /// The mic stays unused.
    pub sample: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Listening,
    Speaking,
}

#[derive(Debug)]
pub enum Event {
    /// Audio is running; levels for the orb.
    Started(Arc<Levels>),
    State(State),
    /// More of what the user said.
    Heard(String),
    /// More of what the AI is saying.
    Said(String),
    /// The AI finished its answer.
    TurnDone,
    /// A function ran (a note for the chat).
    Tool(tools::Done),
    /// The user talked over the AI; its answer was cut short.
    Interrupted,
    /// The session is over: `None` when stopped or idle, else why it failed.
    Ended(Option<String>),
}

#[derive(Debug)]
pub enum Command {
    Stop,
    /// Stop the current answer (the user tapped the orb).
    Hush,
}

/// Starts a voice session. Events arrive on `events` until `Ended`.
pub fn start(key: String, setup: Setup, events: async_channel::Sender<Event>) -> mpsc::UnboundedSender<Command> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    crate::runtime::handle().spawn(async move {
        let end = run(&key, &setup, &events, cmd_rx).await;
        let _ = events.send(Event::Ended(end.err())).await;
    });
    cmd_tx
}

/// Why a connection ended.
enum Leave {
    /// Done: stopped, idle, or the UI went away.
    Quit,
    /// The server is about to close: reconnect and resume.
    Reconnect,
}

async fn run(
    key: &str,
    setup: &Setup,
    events: &async_channel::Sender<Event>,
    mut cmds: mpsc::UnboundedReceiver<Command>,
) -> Result<(), String> {
    let _ = events.send(Event::State(State::Connecting)).await;

    let (mic_tx, mut mic_rx) = mpsc::channel::<Vec<i16>>(32);
    let audio = tokio::task::spawn_blocking(move || audio::start(mic_tx))
        .await
        .map_err(|e| e.to_string())??;
    let _ = events.send(Event::Started(audio.levels.clone())).await;

    let mut resume: Option<String> = None;
    let mut last_activity = Instant::now();
    loop {
        match session(key, setup, events, &mut cmds, &mut mic_rx, &audio, &mut resume, &mut last_activity).await? {
            Leave::Quit => return Ok(()),
            Leave::Reconnect => {
                let _ = events.send(Event::State(State::Connecting)).await;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn session(
    key: &str,
    setup: &Setup,
    events: &async_channel::Sender<Event>,
    cmds: &mut mpsc::UnboundedReceiver<Command>,
    mic_rx: &mut mpsc::Receiver<Vec<i16>>,
    audio: &audio::Audio,
    resume: &mut Option<String>,
    last_activity: &mut Instant,
) -> Result<Leave, String> {
    let mut req = URL.into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert("x-goog-api-key", key.parse().map_err(|_| "bad API key characters".to_string())?);
    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(req))
        .await
        .map_err(|_| "can't reach Gemini (timed out)".to_string())?
        .map_err(|e| format!("can't reach Gemini: {e}"))?;

    ws.send(Message::text(setup_message(setup, resume.as_deref()).to_string()))
        .await
        .map_err(|e| e.to_string())?;

    let speaker = &audio.speaker;
    let mut state = State::Connecting;
    let mut ready = false;
    // Drop the rest of an answer the user hushed.
    let mut hushed = false;
    let mut quiet_since: Option<Instant> = None;
    // A sample's answer has all arrived; end once it has played.
    let mut sample_done = false;
    let mut tick = tokio::time::interval(Duration::from_millis(100));

    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                None | Some(Command::Stop) => {
                    speaker.flush();
                    let _ = ws.close(None).await;
                    return Ok(Leave::Quit);
                }
                Some(Command::Hush) => {
                    speaker.flush();
                    hushed = true;
                }
            },
            chunk = mic_rx.recv() => {
                let Some(chunk) = chunk else { return Ok(Leave::Quit) };
                if ready && setup.sample.is_none() {
                    let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
                    let msg = json!({"realtimeInput": {"audio": {
                        "data": B64.encode(&bytes),
                        "mimeType": format!("audio/pcm;rate={MIC_RATE}"),
                    }}});
                    ws.send(Message::text(msg.to_string())).await.map_err(|e| format!("connection lost: {e}"))?;
                }
            },
            msg = ws.next() => {
                let text = match msg {
                    None => return Err("Gemini closed the connection".into()),
                    Some(Err(e)) => return Err(format!("connection lost: {e}")),
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Binary(b))) => String::from_utf8_lossy(&b).into_owned(),
                    Some(Ok(Message::Close(frame))) => {
                        return Err(close_reason(frame.as_ref().map(|f| f.reason.as_str()).unwrap_or("")));
                    }
                    Some(Ok(_)) => continue,
                };
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                for m in parse(&v) {
                    match m {
                        Msg::Ready => {
                            if let Some(line) = &setup.sample {
                                let msg = json!({"clientContent": {
                                    "turns": [{"role": "user", "parts": [{"text": line}]}],
                                    "turnComplete": true,
                                }});
                                ws.send(Message::text(msg.to_string())).await.map_err(|e| format!("connection lost: {e}"))?;
                            }
                            ready = true;
                            *last_activity = Instant::now();
                            state = State::Listening;
                            let _ = events.send(Event::State(state)).await;
                        }
                        Msg::Audio(pcm) => {
                            *last_activity = Instant::now();
                            if !hushed {
                                speaker.push(&pcm);
                            }
                        }
                        Msg::Heard(t) => {
                            *last_activity = Instant::now();
                            hushed = false;
                            let _ = events.send(Event::Heard(t)).await;
                        }
                        Msg::Said(t) => {
                            if !hushed {
                                let _ = events.send(Event::Said(t)).await;
                            }
                        }
                        Msg::Interrupted => {
                            speaker.flush();
                            hushed = false;
                            let _ = events.send(Event::Interrupted).await;
                        }
                        Msg::TurnDone => {
                            if setup.sample.is_some() {
                                sample_done = true;
                            }
                            hushed = false;
                            *last_activity = Instant::now();
                            let _ = events.send(Event::TurnDone).await;
                        }
                        Msg::ToolCall(calls) => {
                            *last_activity = Instant::now();
                            let Some(tools) = &setup.tools else { continue };
                            let mut responses = Vec::new();
                            for call in calls {
                                let name = call["name"].as_str().unwrap_or_default();
                                let (response, done) = tools.call(name, &call["args"]).await;
                                let _ = events.send(Event::Tool(done)).await;
                                responses.push(json!({"id": call["id"], "name": name, "response": response}));
                            }
                            // A confirmation can take a while: that wasn't idling.
                            *last_activity = Instant::now();
                            let msg = json!({"toolResponse": {"functionResponses": responses}});
                            ws.send(Message::text(msg.to_string())).await.map_err(|e| format!("connection lost: {e}"))?;
                        }
                        Msg::Resume(h) => *resume = Some(h),
                        Msg::GoAway => return Ok(Leave::Reconnect),
                        Msg::Error(e) => return Err(e),
                    }
                }
            },
            _ = tick.tick() => {
                let busy = speaker.busy();
                if busy {
                    *last_activity = Instant::now();
                }
                if sample_done && !busy {
                    let _ = ws.close(None).await;
                    return Ok(Leave::Quit);
                }
                // Half duplex: mic shut while the AI talks, plus a short tail.
                if setup.half_duplex {
                    let now = Instant::now();
                    if busy {
                        quiet_since = None;
                    } else if quiet_since.is_none() {
                        quiet_since = Some(now);
                    }
                    let open = quiet_since.is_some_and(|t| now - t >= HALF_DUPLEX_TAIL);
                    audio.mic_muted.store(!open, Ordering::Relaxed);
                }
                let s = if busy { State::Speaking } else if ready { State::Listening } else { State::Connecting };
                if s != state {
                    state = s;
                    let _ = events.send(Event::State(s)).await;
                }
                if ready && last_activity.elapsed() >= IDLE {
                    let _ = ws.close(None).await;
                    return Ok(Leave::Quit);
                }
            },
        }
    }
}

fn setup_message(s: &Setup, resume: Option<&str>) -> Value {
    let mut resumption = json!({});
    if let Some(h) = resume {
        resumption["handle"] = json!(h);
    }
    let mut v = json!({"setup": {
        "model": format!("models/{}", s.model),
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": s.voice}},
                "languageCode": s.language,
            },
        },
        "systemInstruction": {"parts": [{"text": s.system}]},
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
        "sessionResumption": resumption,
        "contextWindowCompression": {"slidingWindow": {}},
    }});
    if s.tools.is_some() {
        v["setup"]["tools"] = json!([{"functionDeclarations": tools::declarations()}]);
    }
    v
}

#[derive(Debug, PartialEq)]
enum Msg {
    Ready,
    Audio(Vec<i16>),
    Heard(String),
    Said(String),
    Interrupted,
    TurnDone,
    /// Functions to run: `{id, name, args}` each.
    ToolCall(Vec<Value>),
    Resume(String),
    GoAway,
    Error(String),
}

/// One server message can carry several things (audio + transcript + done).
fn parse(v: &Value) -> Vec<Msg> {
    let mut out = Vec::new();
    if v.get("setupComplete").is_some() {
        out.push(Msg::Ready);
    }
    if let Some(sc) = v.get("serverContent") {
        if sc["interrupted"].as_bool() == Some(true) {
            out.push(Msg::Interrupted);
        }
        if let Some(t) = sc["inputTranscription"]["text"].as_str().filter(|t| !t.is_empty()) {
            out.push(Msg::Heard(t.to_owned()));
        }
        for p in sc["modelTurn"]["parts"].as_array().into_iter().flatten() {
            if let Some(d) = p["inlineData"]["data"].as_str()
                && let Ok(bytes) = B64.decode(d)
            {
                let pcm = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
                out.push(Msg::Audio(pcm));
            }
        }
        if let Some(t) = sc["outputTranscription"]["text"].as_str().filter(|t| !t.is_empty()) {
            out.push(Msg::Said(t.to_owned()));
        }
        if sc["turnComplete"].as_bool() == Some(true) {
            out.push(Msg::TurnDone);
        }
    }
    if let Some(calls) = v["toolCall"]["functionCalls"].as_array().filter(|c| !c.is_empty()) {
        out.push(Msg::ToolCall(calls.clone()));
    }
    if let Some(u) = v.get("sessionResumptionUpdate")
        && u["resumable"].as_bool() != Some(false)
        && let Some(h) = u["newHandle"].as_str().filter(|h| !h.is_empty())
    {
        out.push(Msg::Resume(h.to_owned()));
    }
    if v.get("goAway").is_some() {
        out.push(Msg::GoAway);
    }
    if let Some(e) = v.get("error") {
        out.push(Msg::Error(e["message"].as_str().unwrap_or("Gemini error").to_owned()));
    }
    out
}

/// Turns a close frame's reason into something readable.
fn close_reason(reason: &str) -> String {
    let r = reason.trim();
    if r.is_empty() {
        "Gemini ended the voice session".into()
    } else if r.contains("API key") {
        format!("The API key was rejected: {r}")
    } else {
        r.chars().take(200).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_messages() {
        assert_eq!(parse(&json!({"setupComplete": {}})), vec![Msg::Ready]);
        let audio = B64.encode([1u8, 0, 0xff, 0xff]);
        let v = json!({"serverContent": {
            "modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": audio}}]},
            "outputTranscription": {"text": "Hi"},
        }});
        assert_eq!(parse(&v), vec![Msg::Audio(vec![1, -1]), Msg::Said("Hi".into())]);
        let v = json!({"serverContent": {"interrupted": true}});
        assert_eq!(parse(&v), vec![Msg::Interrupted]);
        let v = json!({"serverContent": {"inputTranscription": {"text": " what's"}, "turnComplete": true}});
        assert_eq!(parse(&v), vec![Msg::Heard(" what's".into()), Msg::TurnDone]);
        let v = json!({"sessionResumptionUpdate": {"newHandle": "abc", "resumable": true}});
        assert_eq!(parse(&v), vec![Msg::Resume("abc".into())]);
        assert_eq!(parse(&json!({"sessionResumptionUpdate": {"resumable": false}})), vec![]);
        assert_eq!(parse(&json!({"goAway": {"timeLeft": "10s"}})), vec![Msg::GoAway]);
        let v = json!({"toolCall": {"functionCalls": [{"id": "c1", "name": "set_volume", "args": {"percent": 30}}]}});
        assert!(matches!(&parse(&v)[..], [Msg::ToolCall(c)] if c[0]["id"] == "c1"));
    }

    /// A Live session asked by text to change the volume calls the function
    /// (opt-in: needs the key and network; `cargo test live_voice_tool --
    /// -- --ignored --nocapture`). The tools are fake: no real changes.
    #[test]
    #[ignore]
    fn live_voice_tool() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let key = crate::secrets::get_api_key().await.unwrap().expect("no API key");
            let (sys, mut sys_rx) = mpsc::unbounded_channel();
            let (media, _m) = mpsc::unbounded_channel();
            let (ws_tx, _w) = mpsc::unbounded_channel();
            let tools = Tools::new(sys, media, ws_tx);
            let setup = Setup {
                model: crate::config::GeminiConfig::default().live_model,
                voice: "Aoede".into(),
                language: "en-US".into(),
                system: "You control the user's computer with the functions given. Act, then confirm briefly.".into(),
                half_duplex: true,
                tools: Some(tools.clone()),
                sample: None,
            };
            let mut req = URL.into_client_request().unwrap();
            req.headers_mut().insert("x-goog-api-key", key.parse().unwrap());
            let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
            ws.send(Message::text(setup_message(&setup, None).to_string())).await.unwrap();
            let t0 = Instant::now();
            let mut said = String::new();
            let mut called = false;
            while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(20), ws.next()).await {
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                    Message::Close(f) => panic!("closed: {f:?}"),
                    _ => continue,
                };
                for m in parse(&serde_json::from_str(&text).unwrap()) {
                    match m {
                        Msg::Ready => {
                            let ask = json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": "Turn the volume down to 30 percent."}]}], "turnComplete": true}});
                            ws.send(Message::text(ask.to_string())).await.unwrap();
                        }
                        Msg::ToolCall(calls) => {
                            let mut responses = Vec::new();
                            for c in calls {
                                let name = c["name"].as_str().unwrap_or_default();
                                let (response, done) = tools.call(name, &c["args"]).await;
                                println!("  tool after {:.1} s: {name} {} -> {}", t0.elapsed().as_secs_f32(), c["args"], done.note);
                                called = true;
                                responses.push(json!({"id": c["id"], "name": name, "response": response}));
                            }
                            ws.send(Message::text(json!({"toolResponse": {"functionResponses": responses}}).to_string())).await.unwrap();
                        }
                        Msg::Said(t) => said.push_str(&t),
                        // The spoken confirmation follows the function's turn.
                        Msg::TurnDone if called && !said.trim().is_empty() => {
                            println!("  said: {} ({:.1} s)", said.trim(), t0.elapsed().as_secs_f32());
                            assert!(matches!(sys_rx.try_recv(), Ok(crate::system::Command::SetVolume(30))));
                            return;
                        }
                        Msg::Error(e) => panic!("{e}"),
                        _ => {}
                    }
                }
            }
            panic!("no tool call; said {said:?}");
        });
    }

    /// A voice sample: a typed line comes back as audio, then the turn
    /// ends (opt-in: needs the key and network; plays nothing).
    #[test]
    #[ignore]
    fn live_voice_sample() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let key = crate::secrets::get_api_key().await.unwrap().expect("no API key");
            let accent = crate::gemini::voices::accent("british");
            let setup = Setup {
                model: crate::config::GeminiConfig::default().live_model,
                voice: "Kore".into(),
                language: accent.language.into(),
                system: format!("You read short lines aloud, exactly as given. {}", accent.instruction),
                half_duplex: true,
                tools: None,
                sample: Some(crate::gemini::voices::sample_line("Kore", accent)),
            };
            let mut req = URL.into_client_request().unwrap();
            req.headers_mut().insert("x-goog-api-key", key.parse().unwrap());
            let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
            ws.send(Message::text(setup_message(&setup, None).to_string())).await.unwrap();
            let t0 = Instant::now();
            let (mut samples, mut said, mut done) = (0usize, String::new(), false);
            while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(20), ws.next()).await {
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                    Message::Close(f) => panic!("closed: {f:?}"),
                    _ => continue,
                };
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                for m in parse(&v) {
                    match m {
                        Msg::Ready => {
                            let line = setup.sample.clone().unwrap();
                            let msg = json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": line}]}], "turnComplete": true}});
                            ws.send(Message::text(msg.to_string())).await.unwrap();
                        }
                        Msg::Audio(pcm) => samples += pcm.len(),
                        Msg::Said(t) => said.push_str(&t),
                        Msg::TurnDone => done = true,
                        Msg::Error(e) => panic!("error: {e}"),
                        _ => {}
                    }
                }
                if done {
                    break;
                }
            }
            println!("audio {:.1}s, said {said:?}, in {:?}", samples as f64 / 24000.0, t0.elapsed());
            assert!(done && samples > 24000, "no spoken sample");
        });
    }

    #[test]
    fn setup_carries_voice_and_resume() {
        let s = Setup {
            model: "gemini-4-live".into(),
            voice: "Puck".into(),
            language: "en-US".into(),
            system: "sys".into(),
            half_duplex: true,
            tools: None,
            sample: None,
        };
        let v = setup_message(&s, Some("h1"));
        assert_eq!(v["setup"]["model"], "models/gemini-4-live");
        assert_eq!(v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Puck");
        assert_eq!(v["setup"]["sessionResumption"]["handle"], "h1");
        assert!(setup_message(&s, None)["setup"]["sessionResumption"].get("handle").is_none());
        assert!(setup_message(&s, None)["setup"].get("tools").is_none());
    }
}
