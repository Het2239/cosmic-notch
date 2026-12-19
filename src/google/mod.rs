//! Google Calendar and Gmail (plan.md 2.4, 2.5, 4.7–4.9).
//!
//! `Google` is the signed-in account: it keeps the OAuth client and
//! refresh token (from the keyring) and a fresh access token, and makes
//! authorised requests. `start` polls the calendar and the inbox for the
//! notch's tabs and peeks.

pub mod auth;
pub mod calendar;
pub mod drive;
pub mod gmail;
pub mod tasks;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Mutex;

use crate::{runtime, secrets};

/// `[google] drive`: set from the config, read by sign-in and the AI tools.
static DRIVE: AtomicBool = AtomicBool::new(false);

pub fn set_drive_enabled(on: bool) {
    DRIVE.store(on, Ordering::Relaxed);
}

pub fn drive_enabled() -> bool {
    DRIVE.load(Ordering::Relaxed)
}

const CLIENT_KIND: &str = "google-oauth-client";
const REFRESH_KIND: &str = "google-refresh-token";

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// No OAuth client yet: see plan.md 7.3.
    NotSetUp,
    /// Signed out, or the sign-in expired.
    SignedOut(String),
    Api(String),
    /// No connection (network still coming up, VPN reconnecting …).
    Offline(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotSetUp => f.write_str("Google isn't set up yet"),
            Error::SignedOut(m) if m.is_empty() => f.write_str("not signed in to Google"),
            Error::SignedOut(m) => write!(f, "not signed in to Google ({m})"),
            Error::Api(m) => f.write_str(m),
            Error::Offline(m) => write!(f, "can't reach Google ({m})"),
        }
    }
}

#[derive(Default)]
struct Account {
    loaded: bool,
    client: Option<auth::Client>,
    refresh: Option<String>,
    access: Option<(String, Instant)>,
}

/// The Google account; cheap to clone, usable from any task.
#[derive(Clone, Default)]
pub struct Google(Arc<Mutex<Account>>);

impl Google {
    /// Reads the client and refresh token from the keyring (once, or
    /// again with `force`, e.g. after `cosmic-notch google-login`).
    async fn load(&self, force: bool) {
        let mut a = self.0.lock().await;
        if a.loaded && !force {
            return;
        }
        a.client = secrets::get_secret(CLIENT_KIND).await.ok().flatten().and_then(|j| auth::Client::from_json(&j).ok());
        a.refresh = secrets::get_secret(REFRESH_KIND).await.ok().flatten();
        a.loaded = true;
    }

    pub async fn has_client(&self) -> bool {
        self.load(false).await;
        self.0.lock().await.client.is_some()
    }

    /// Runs the browser sign-in. `client_json` replaces the stored client.
    pub async fn sign_in(&self, client_json: Option<&str>) -> Result<(), String> {
        self.load(false).await;
        let client = match client_json {
            Some(j) => auth::Client::from_json(j)?,
            None => self.0.lock().await.client.clone().ok_or("choose the Google client file first")?,
        };
        let tokens = auth::sign_in(&client, |url| crate::ui::launch(&["xdg-open", url])).await?;
        let refresh = tokens.refresh.clone().ok_or("no refresh token")?;
        secrets::set_secret(CLIENT_KIND, "cosmic-notch: Google OAuth client", &client.to_json()).await?;
        secrets::set_secret(REFRESH_KIND, "cosmic-notch: Google sign-in", &refresh).await?;
        let mut a = self.0.lock().await;
        a.client = Some(client);
        a.refresh = Some(refresh);
        a.access = Some((tokens.access, tokens.expires));
        a.loaded = true;
        Ok(())
    }

    /// Forgets the sign-in (the client stays, for signing in again).
    pub async fn sign_out(&self) {
        let _ = secrets::delete_secret(REFRESH_KIND).await;
        let mut a = self.0.lock().await;
        a.refresh = None;
        a.access = None;
    }

    /// A valid access token, refreshing it when needed.
    pub(crate) async fn token(&self) -> Result<String, Error> {
        self.load(false).await;
        let mut a = self.0.lock().await;
        if let Some((t, until)) = &a.access
            && Instant::now() < *until
        {
            return Ok(t.clone());
        }
        let client = a.client.clone().ok_or(Error::NotSetUp)?;
        let refresh = a.refresh.clone().ok_or_else(|| Error::SignedOut(String::new()))?;
        match auth::refresh(&client, &refresh).await {
            Ok(t) => {
                if let Some(r) = &t.refresh {
                    let _ = secrets::set_secret(REFRESH_KIND, "cosmic-notch: Google sign-in", r).await;
                    a.refresh = Some(r.clone());
                }
                a.access = Some((t.access.clone(), t.expires));
                Ok(t.access)
            }
            Err(auth::AuthError::Expired(m)) => {
                a.refresh = None;
                a.access = None;
                drop(a);
                let _ = secrets::delete_secret(REFRESH_KIND).await;
                Err(Error::SignedOut(m))
            }
            Err(auth::AuthError::Other(m)) => Err(Error::Api(m)),
        }
    }

    pub async fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Value, Error> {
        self.send(|token| runtime::http().get(url).query(query).bearer_auth(token)).await
    }

    pub async fn post(&self, url: &str, body: &Value) -> Result<Value, Error> {
        self.send(|token| runtime::http().post(url).json(body).bearer_auth(token)).await
    }

    pub async fn patch(&self, url: &str, body: &Value) -> Result<Value, Error> {
        self.send(|token| runtime::http().patch(url).json(body).bearer_auth(token)).await
    }

    #[cfg(test)]
    pub async fn send_delete(&self, url: &str) -> Result<Value, Error> {
        self.send(|token| runtime::http().delete(url).bearer_auth(token)).await
    }

    /// Sends with a token; on 401 refreshes once and tries again.
    async fn send(&self, build: impl Fn(&str) -> reqwest::RequestBuilder) -> Result<Value, Error> {
        for attempt in 0..2 {
            let token = self.token().await?;
            let resp = build(&token).send().await.map_err(|e| Error::Offline(root_cause(&e)))?;
            let status = resp.status();
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            if status.is_success() {
                return Ok(v);
            }
            if status.as_u16() == 401 && attempt == 0 {
                self.0.lock().await.access = None;
                continue;
            }
            let msg = v["error"]["message"].as_str().unwrap_or("request failed").to_owned();
            return Err(match status.as_u16() {
                // A scope missing (signed in before it was added) or the API off.
                403 if msg.contains("has not been used") || msg.contains("is disabled") => {
                    Error::Api(format!("turn on this API in Google Cloud: {msg}"))
                }
                403 if msg.contains("insufficient") => Error::SignedOut("sign in again to grant access".into()),
                code => Error::Api(format!("Google {code}: {msg}")),
            });
        }
        Err(Error::Api("Google refused the sign-in".into()))
    }
}

/// The innermost error ("dns error: …", "connection refused"), which says
/// more than reqwest's "error sending request".
fn root_cause(e: &dyn std::error::Error) -> String {
    let mut cur = e;
    while let Some(next) = cur.source() {
        cur = next;
    }
    cur.to_string()
}

/// First retry after a connection failure; doubles up to `OFFLINE_MAX`.
const OFFLINE_RETRY: Duration = Duration::from_secs(10);
const OFFLINE_MAX: Duration = Duration::from_secs(120);
/// Say so in the tabs only once Google has been unreachable this long.
const OFFLINE_SHOW: Duration = Duration::from_secs(60);

// ---- polling ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// No OAuth client stored yet.
    NotSetUp,
    SignedOut(String),
    SignedIn,
}

#[derive(Debug)]
pub enum Update {
    Account(Status),
    /// Events from now to the end of tomorrow.
    Calendar(Vec<calendar::Event>),
    Inbox(gmail::Inbox),
    /// Open tasks, or why they can't be read (the Tasks API is off …).
    Tasks(Result<Vec<tasks::Task>, String>),
    Error(String),
}

#[derive(Debug, Clone)]
pub enum Command {
    /// Fetch now (the tab opened, a peek is due …).
    Refresh,
    /// Sign in; with the client file's contents when one was chosen.
    SignIn(Option<String>),
    SignOut,
    /// Tick a task off: (list id, task id).
    CompleteTask(String, String),
}

/// Polls the calendar and inbox while signed in.
pub fn start(google: Google, calendar_every: Duration, mail_every: Duration) -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    runtime::handle().spawn(async move {
        let mut next_cal = Instant::now();
        let mut next_mail = Instant::now();
        let mut offline_since: Option<Instant> = None;
        let mut retry = OFFLINE_RETRY;
        let mut state: Option<Status> = None;
        loop {
            // Signed out: look again now and then (a sign-in from the
            // command line lands in the keyring).
            if !matches!(state, Some(Status::SignedIn)) {
                google.load(true).await;
                let now = {
                    let a = google.0.lock().await;
                    match (&a.client, &a.refresh) {
                        (None, _) => Status::NotSetUp,
                        (_, None) => Status::SignedOut(match &state {
                            Some(Status::SignedOut(m)) => m.clone(),
                            _ => String::new(),
                        }),
                        _ => Status::SignedIn,
                    }
                };
                if state.as_ref() != Some(&now) {
                    let _ = tx.send(Update::Account(now.clone())).await;
                    state = Some(now);
                }
            }
            if matches!(state, Some(Status::SignedIn)) {
                let now = Instant::now();
                let mut result = Ok(());
                if now >= next_cal {
                    next_cal = now + calendar_every;
                    match calendar::upcoming(&google).await {
                        Ok(evs) => {
                            let _ = tx.send(Update::Calendar(evs)).await;
                        }
                        Err(e) => result = Err(e),
                    }
                    if result.is_ok() {
                        match tasks::open(&google).await {
                            Ok(t) => {
                                let _ = tx.send(Update::Tasks(Ok(t))).await;
                            }
                            Err(Error::Api(m)) => {
                                // Tasks failing (API off) leaves the calendar alone.
                                let m = if m.starts_with("turn on this API") {
                                    "Turn on the Google Tasks API in Google Cloud (APIs & Services → Library) to see tasks here.".to_owned()
                                } else {
                                    m
                                };
                                let _ = tx.send(Update::Tasks(Err(m))).await;
                            }
                            Err(e) => result = Err(e),
                        }
                    }
                }
                if now >= next_mail && result.is_ok() {
                    next_mail = now + mail_every;
                    match gmail::inbox(&google, 5).await {
                        Ok(i) => {
                            let _ = tx.send(Update::Inbox(i)).await;
                        }
                        Err(e) => result = Err(e),
                    }
                }
                match result {
                    Err(Error::SignedOut(m)) => {
                        // Drop the sign-in (expired, or missing a permission a
                        // newer version needs), or it would be reloaded below.
                        google.sign_out().await;
                        let s = Status::SignedOut(m);
                        let _ = tx.send(Update::Account(s.clone())).await;
                        state = Some(s);
                    }
                    Err(Error::NotSetUp) => {
                        let _ = tx.send(Update::Account(Status::NotSetUp)).await;
                        state = Some(Status::NotSetUp);
                    }
                    Err(Error::Api(m)) => {
                        let _ = tx.send(Update::Error(m)).await;
                    }
                    Err(Error::Offline(m)) => {
                        // Try again soon instead of at the next poll.
                        let since = *offline_since.get_or_insert(now);
                        eprintln!("[cosmic-notch] Google unreachable ({m}); retrying in {} s", retry.as_secs());
                        next_cal = next_cal.min(now + retry);
                        next_mail = next_mail.min(now + retry);
                        retry = (retry * 2).min(OFFLINE_MAX);
                        if now.duration_since(since) >= OFFLINE_SHOW {
                            let _ = tx.send(Update::Error("Can't reach Google. Check the internet connection.".into())).await;
                        }
                    }
                    Ok(()) => {
                        offline_since = None;
                        retry = OFFLINE_RETRY;
                    }
                }
            }

            let wait = if matches!(state, Some(Status::SignedIn)) {
                next_cal.min(next_mail).saturating_duration_since(Instant::now()).max(Duration::from_secs(1))
            } else {
                Duration::from_secs(30)
            };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                cmd = cmds.recv() => match cmd {
                    None => return,
                    Some(Command::Refresh) => {
                        next_cal = Instant::now();
                        next_mail = Instant::now();
                    }
                    Some(Command::SignIn(json)) => {
                        match google.sign_in(json.as_deref()).await {
                            Ok(()) => {
                                state = None; // re-announce as signed in
                                next_cal = Instant::now();
                                next_mail = Instant::now();
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e)).await;
                            }
                        }
                    }
                    Some(Command::CompleteTask(list, id)) => {
                        if let Err(e) = tasks::complete(&google, &list, &id).await {
                            let _ = tx.send(Update::Error(format!("couldn't tick off the task: {e}"))).await;
                        }
                        next_cal = Instant::now(); // fetch the lists again
                    }
                    Some(Command::SignOut) => {
                        google.sign_out().await;
                        state = None;
                    }
                },
            }
        }
    });
    (rx, cmd_tx)
}

/// `cosmic-notch google-login --client <file>`: signs in from a terminal.
pub fn login_cli(client_file: Option<&str>) -> Result<(), String> {
    let json = match client_file {
        Some(p) => Some(std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?),
        None => None,
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let g = Google::default();
        if json.is_none() && !g.has_client().await {
            return Err("give the client file: cosmic-notch google-login --client client_secret.json".to_owned());
        }
        println!("Opening Google's sign-in page in your browser…");
        g.sign_in(json.as_deref()).await?;
        let who = gmail::address(&g).await.unwrap_or_default();
        println!("Signed in{}. The notch picks it up within 30 s.", if who.is_empty() { String::new() } else { format!(" as {who}") });
        Ok(())
    })
}

/// `cosmic-notch google-logout`.
pub fn logout_cli() -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(Google::default().sign_out());
    Ok(())
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Prints counts and errors only (no titles): `cargo test google_calendar_check -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn google_calendar_check() {
        let g = Google::default();
        match g.get("https://www.googleapis.com/calendar/v3/users/me/calendarList", &[]).await {
            Ok(v) => {
                for c in v["items"].as_array().into_iter().flatten() {
                    println!(
                        "calendar: primary={} role={} selected={} hidden={}",
                        c["primary"], c["accessRole"], c["selected"], c["hidden"]
                    );
                }
            }
            Err(e) => println!("calendarList error: {e}"),
        }
        let now = calendar::midnight(0);
        match calendar::list(&g, now, now + 14 * 86_400, 50).await {
            Ok(evs) => println!("primary events in next 14 days: {}", evs.len()),
            Err(e) => println!("events error: {e}"),
        }
        match calendar::upcoming(&g).await {
            Ok(evs) => println!("upcoming (tab range): {}", evs.len()),
            Err(e) => println!("upcoming error: {e}"),
        }
    }
}
