//! Google sign-in for a desktop app (plan.md 4.7): OAuth 2.0 with PKCE and
//! a loopback redirect. The browser opens Google's consent page once;
//! Google sends the browser back to a one-shot listener on 127.0.0.1 with
//! a code, which is traded for tokens. The refresh token and the OAuth
//! client go into the keyring; access tokens live in memory only.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::runtime;

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Events on all calendars (read and add), which calendars there are
/// (read-only), tasks (read and tick off), and mail (read-only).
pub const SCOPES: &str = "https://www.googleapis.com/auth/calendar.events \
https://www.googleapis.com/auth/calendar.calendarlist.readonly \
https://www.googleapis.com/auth/tasks \
https://www.googleapis.com/auth/gmail.readonly";
/// Drive, when it's turned on: read everything; create files, for uploads.
pub const DRIVE_SCOPES: &str = "https://www.googleapis.com/auth/drive.readonly \
https://www.googleapis.com/auth/drive.file";

/// What to ask for at sign-in.
pub fn scopes() -> String {
    if super::drive_enabled() { format!("{SCOPES} {DRIVE_SCOPES}") } else { SCOPES.to_owned() }
}
/// How long to wait for the user in the browser.
const SIGN_IN_WAIT: Duration = Duration::from_secs(300);

/// The OAuth client from Google Cloud ("Desktop app" credentials).
#[derive(Clone, Debug, PartialEq)]
pub struct Client {
    pub id: String,
    pub secret: String,
}

impl Client {
    /// Reads the JSON Google offers for download (`{"installed": {…}}`).
    pub fn from_json(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not a Google client file: {e}"))?;
        let c = if v.get("installed").is_some() {
            &v["installed"]
        } else if v.get("web").is_some() {
            return Err("this is a \"Web application\" client; create a \"Desktop app\" one".into());
        } else {
            &v
        };
        let id = c["client_id"].as_str().ok_or("no client_id in the file")?.to_owned();
        let secret = c["client_secret"].as_str().unwrap_or_default().to_owned();
        Ok(Client { id, secret })
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({"installed": {"client_id": self.id, "client_secret": self.secret}}).to_string()
    }
}

#[derive(Debug)]
pub struct Tokens {
    pub access: String,
    pub expires: Instant,
    /// Only on first sign-in (and when Google rotates it).
    pub refresh: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum AuthError {
    /// The refresh token no longer works (revoked, expired): sign in again.
    Expired(String),
    Other(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Expired(m) => write!(f, "Google sign-in expired ({m})"),
            AuthError::Other(m) => f.write_str(m),
        }
    }
}

fn random(n: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf))
        .map_err(|e| format!("random: {e}"))?;
    Ok(buf)
}

/// The whole browser flow. `open` shows the consent page (xdg-open).
pub async fn sign_in(client: &Client, open: impl Fn(&str)) -> Result<Tokens, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("can't listen: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let verifier = B64URL.encode(random(32)?);
    let challenge = B64URL.encode(Sha256::digest(verifier.as_bytes()));
    let state = B64URL.encode(random(16)?);
    let scopes = scopes();
    let url = reqwest::Url::parse_with_params(
        AUTH_URL,
        &[
            ("client_id", client.id.as_str()),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", &scopes),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("access_type", "offline"),
            // Always hands out a refresh token, even on a second sign-in.
            ("prompt", "consent"),
        ],
    )
    .map_err(|e| e.to_string())?;
    open(url.as_str());

    let code = tokio::time::timeout(SIGN_IN_WAIT, wait_for_code(&listener, &state))
        .await
        .map_err(|_| "sign-in timed out (5 minutes)".to_string())??;

    let resp = runtime::http()
        .post(TOKEN_URL)
        .form(&[
            ("code", code.as_str()),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
            ("redirect_uri", &redirect),
            ("grant_type", "authorization_code"),
            ("code_verifier", &verifier),
        ])
        .send()
        .await
        .map_err(|e| format!("can't reach Google: {e}"))?;
    let v = token_response(resp).await.map_err(|e| e.to_string())?;
    if v["refresh_token"].as_str().is_none() {
        return Err("Google sent no refresh token; try again".into());
    }
    Ok(tokens(&v))
}

/// A fresh access token from the refresh token.
pub async fn refresh(client: &Client, refresh_token: &str) -> Result<Tokens, AuthError> {
    let resp = runtime::http()
        .post(TOKEN_URL)
        .form(&[
            ("client_id", client.id.as_str()),
            ("client_secret", &client.secret),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await
        .map_err(|e| AuthError::Other(format!("can't reach Google: {e}")))?;
    Ok(tokens(&token_response(resp).await?))
}

fn tokens(v: &Value) -> Tokens {
    let secs = v["expires_in"].as_u64().unwrap_or(3600);
    Tokens {
        access: v["access_token"].as_str().unwrap_or_default().to_owned(),
        // A minute early, so a token never expires in the middle of a call.
        expires: Instant::now() + Duration::from_secs(secs.saturating_sub(60)),
        refresh: v["refresh_token"].as_str().map(str::to_owned),
    }
}

async fn token_response(resp: reqwest::Response) -> Result<Value, AuthError> {
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    if status.is_success() && v["access_token"].is_string() {
        return Ok(v);
    }
    let err = v["error"].as_str().unwrap_or("unknown");
    let desc = v["error_description"].as_str().unwrap_or(err).to_owned();
    match err {
        "invalid_grant" => Err(AuthError::Expired(desc)),
        "invalid_client" | "unauthorized_client" => Err(AuthError::Other(format!("the OAuth client was rejected: {desc}"))),
        _ => Err(AuthError::Other(format!("Google sign-in failed: {desc}"))),
    }
}

/// Serves the redirect: answers the browser and returns the code.
async fn wait_for_code(listener: &tokio::net::TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 8192];
        let n = tokio::time::timeout(Duration::from_secs(10), sock.read(&mut buf)).await.unwrap_or(Ok(0)).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let Some(target) = req.lines().next().and_then(|l| l.split_whitespace().nth(1)) else { continue };
        let Ok(url) = reqwest::Url::parse(&format!("http://127.0.0.1{target}")) else { continue };
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        // Browsers also ask for /favicon.ico and such: ignore them.
        if !q.contains_key("code") && !q.contains_key("error") {
            let _ = reply(&mut sock, 404, "").await;
            continue;
        }
        let result = match (q.get("error"), q.get("code"), q.get("state")) {
            (Some(e), _, _) => Err(if e == "access_denied" { "sign-in was cancelled".to_owned() } else { format!("Google said: {e}") }),
            (_, Some(_), s) if s.map(String::as_str) != Some(state) => Err("sign-in answer didn't match (state)".to_owned()),
            (_, Some(code), _) => Ok(code.clone()),
            _ => Err("no code in Google's answer".to_owned()),
        };
        let page = match &result {
            Ok(_) => "<h2>Signed in to cosmic-notch.</h2><p>You can close this tab.</p>".to_owned(),
            Err(e) => format!("<h2>Sign-in failed</h2><p>{}</p>", html_escape(e)),
        };
        let _ = reply(&mut sock, 200, &page).await;
        return result;
    }
}

async fn reply(sock: &mut tokio::net::TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>cosmic-notch</title>\
         <body style=\"font-family:sans-serif;background:#111;color:#eee;text-align:center;padding-top:15vh\">{body}</body>"
    );
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        if status == 200 { "OK" } else { "Not Found" },
        page.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(page.as_bytes()).await?;
    sock.shutdown().await
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_client_files() {
        let c = Client::from_json(r#"{"installed":{"client_id":"abc.apps.googleusercontent.com","client_secret":"s3","redirect_uris":["http://localhost"]}}"#).unwrap();
        assert_eq!(c, Client { id: "abc.apps.googleusercontent.com".into(), secret: "s3".into() });
        assert_eq!(Client::from_json(&c.to_json()).unwrap(), c);
        assert!(Client::from_json(r#"{"web":{"client_id":"x"}}"#).unwrap_err().contains("Desktop app"));
        assert!(Client::from_json("nope").is_err());
    }

    #[test]
    fn pkce_challenge_is_s256() {
        // RFC 7636 appendix B.
        let challenge = B64URL.encode(Sha256::digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[tokio::test]
    async fn loopback_returns_the_code() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { wait_for_code(&listener, "st").await });
        // A favicon request first, then the real redirect.
        for path in ["/favicon.ico", "/?state=st&code=4%2Fabc&scope=x"] {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
        }
        assert_eq!(server.await.unwrap(), Ok("4/abc".into()));
    }
}
