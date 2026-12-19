//! Gmail, read-only (plan.md 4.9): the unread count, the latest unread
//! messages, and one message's text for a summary. Nothing is ever sent,
//! changed or deleted (the scope doesn't allow it).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE as B64URL;
use serde_json::Value;

use super::{Error, Google};

const API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
/// Longest message text handed to the AI.
const BODY_MAX: usize = 6000;

#[derive(Debug, Clone, PartialEq)]
pub struct Mail {
    pub id: String,
    pub thread_id: String,
    /// "Ana García" (or the address when there's no name).
    pub from: String,
    pub from_addr: String,
    pub subject: String,
    pub snippet: String,
    /// Unix seconds.
    pub time: i64,
}

impl Mail {
    /// Opens it in Gmail on the web.
    pub fn url(&self) -> String {
        format!("https://mail.google.com/mail/u/0/#inbox/{}", self.thread_id)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inbox {
    /// Unread messages in the inbox.
    pub unread: u32,
    /// The newest unread ones.
    pub latest: Vec<Mail>,
}

pub async fn inbox(g: &Google, n: u32) -> Result<Inbox, Error> {
    let label = g.get(&format!("{API}/labels/INBOX"), &[]).await?;
    let unread = label["messagesUnread"].as_u64().unwrap_or(0) as u32;
    let max = n.to_string();
    let list = g.get(&format!("{API}/messages"), &[("q", "is:unread in:inbox"), ("maxResults", max.as_str())]).await?;
    let mut latest = Vec::new();
    for m in list["messages"].as_array().into_iter().flatten() {
        let Some(id) = m["id"].as_str() else { continue };
        let v = g
            .get(
                &format!("{API}/messages/{id}"),
                &[("format", "metadata"), ("metadataHeaders", "From"), ("metadataHeaders", "Subject")],
            )
            .await?;
        latest.push(parse_meta(&v));
    }
    Ok(Inbox { unread, latest })
}

/// The account's address.
pub async fn address(g: &Google) -> Result<String, Error> {
    let v = g.get(&format!("{API}/profile"), &[]).await?;
    Ok(v["emailAddress"].as_str().unwrap_or_default().to_owned())
}

/// One message: headers and plain text (HTML stripped when that's all there is).
pub async fn read(g: &Google, id: &str) -> Result<(Mail, String), Error> {
    let v = g.get(&format!("{API}/messages/{id}"), &[("format", "full")]).await?;
    let mail = parse_meta(&v);
    let mut text = find_body(&v["payload"], "text/plain").unwrap_or_default();
    if text.trim().is_empty() {
        text = find_body(&v["payload"], "text/html").map(|h| strip_html(&h)).unwrap_or_default();
    }
    if text.trim().is_empty() {
        text = mail.snippet.clone();
    }
    let text: String = text.chars().take(BODY_MAX).collect();
    Ok((mail, text))
}

fn header<'a>(v: &'a Value, name: &str) -> &'a str {
    v["payload"]["headers"]
        .as_array()
        .and_then(|h| h.iter().find(|x| x["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))))
        .and_then(|x| x["value"].as_str())
        .unwrap_or("")
}

fn parse_meta(v: &Value) -> Mail {
    let (from, from_addr) = split_from(header(v, "From"));
    Mail {
        id: v["id"].as_str().unwrap_or_default().to_owned(),
        thread_id: v["threadId"].as_str().or(v["id"].as_str()).unwrap_or_default().to_owned(),
        from,
        from_addr,
        subject: match header(v, "Subject").trim() {
            "" => "(No subject)".to_owned(),
            s => s.to_owned(),
        },
        snippet: decode_entities(v["snippet"].as_str().unwrap_or("")),
        time: v["internalDate"].as_str().and_then(|s| s.parse::<i64>().ok()).map_or(0, |ms| ms / 1000),
    }
}

/// `"Ana García" <ana@x.com>` → ("Ana García", "ana@x.com").
fn split_from(from: &str) -> (String, String) {
    match (from.rfind('<'), from.rfind('>')) {
        (Some(a), Some(b)) if a < b => {
            let addr = from[a + 1..b].trim().to_owned();
            let name = from[..a].trim().trim_matches('"').trim().to_owned();
            (if name.is_empty() { addr.clone() } else { name }, addr)
        }
        _ => (from.trim().to_owned(), from.trim().to_owned()),
    }
}

fn find_body(part: &Value, mime: &str) -> Option<String> {
    if part["mimeType"] == mime
        && let Some(data) = part["body"]["data"].as_str()
    {
        let bytes = B64URL.decode(data.trim_end_matches('=')).or_else(|_| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(data.trim_end_matches('='))
        });
        return bytes.ok().map(|b| String::from_utf8_lossy(&b).into_owned());
    }
    part["parts"].as_array()?.iter().find_map(|p| find_body(p, mime))
}

fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let lower = html.to_lowercase();
    let mut skip_until: Option<&str> = None;
    let mut i = 0;
    let bytes: Vec<char> = html.chars().collect();
    let lower_chars: Vec<char> = lower.chars().collect();
    while i < bytes.len() {
        if let Some(end) = skip_until {
            let rest: String = lower_chars[i..].iter().take(end.len()).collect();
            if rest == end {
                skip_until = None;
                i += end.len();
            } else {
                i += 1;
            }
            continue;
        }
        let c = bytes[i];
        if c == '<' {
            let rest: String = lower_chars[i..].iter().take(7).collect();
            if rest.starts_with("<style") {
                skip_until = Some("</style>");
            } else if rest.starts_with("<script") {
                skip_until = Some("</script>");
            } else if rest.starts_with("<br") || rest.starts_with("<p") || rest.starts_with("<div") || rest.starts_with("</p") {
                out.push('\n');
            }
            in_tag = true;
        } else if c == '>' && in_tag {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
        i += 1;
    }
    let text = decode_entities(&out);
    // Squeeze runs of blank lines and spaces.
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn decode_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn senders() {
        assert_eq!(split_from("\"Ana García\" <ana@x.com>"), ("Ana García".into(), "ana@x.com".into()));
        assert_eq!(split_from("<b@y.org>"), ("b@y.org".into(), "b@y.org".into()));
        assert_eq!(split_from("c@z.net"), ("c@z.net".into(), "c@z.net".into()));
    }

    #[test]
    fn reads_metadata_and_bodies() {
        let v = json!({
            "id": "m1", "threadId": "t1", "snippet": "Hi &amp; welcome", "internalDate": "1797778800000",
            "payload": {"mimeType": "multipart/alternative", "headers": [
                {"name": "From", "value": "Bank <no-reply@bank.com>"}, {"name": "subject", "value": "Statement"}],
                "parts": [
                    {"mimeType": "text/html", "body": {"data": B64URL.encode("<p>Hello</p><style>x{}</style><b>there</b>")}},
                    {"mimeType": "text/plain", "body": {"data": B64URL.encode("Hello there")}}
                ]}
        });
        let m = parse_meta(&v);
        assert_eq!((m.from.as_str(), m.subject.as_str(), m.snippet.as_str()), ("Bank", "Statement", "Hi & welcome"));
        assert_eq!(m.time, 1_797_778_800);
        assert_eq!(m.url(), "https://mail.google.com/mail/u/0/#inbox/t1");
        assert_eq!(find_body(&v["payload"], "text/plain").as_deref(), Some("Hello there"));
        let html = find_body(&v["payload"], "text/html").unwrap();
        assert_eq!(strip_html(&html), "Hello\nthere");
    }
}
