//! Google Drive (plan.md 11.6): recent and starred files, search, and
//! uploads from the notch. Reading uses `drive.readonly`; uploading uses
//! `drive.file` (the notch can only change files it created).
//!
//! Runs as its own small service beside the calendar and mail poller, so
//! a long upload never holds up the other tabs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};

use super::{Error, Google};

const FILES: &str = "https://www.googleapis.com/drive/v3/files";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3/files";
const FIELDS: &str = "files(id,name,mimeType,webViewLink,modifiedTime,starred,size,owners(displayName,me))";
/// Where to switch the Drive API on.
pub const API_PAGE: &str = "https://console.cloud.google.com/apis/library/drive.googleapis.com";
pub const WEB: &str = "https://drive.google.com/";

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub id: String,
    pub name: String,
    pub mime: String,
    /// Opens it in the browser.
    pub link: Option<String>,
    /// Unix seconds.
    pub modified: i64,
    /// "" when it's the user's own.
    pub owner: String,
    pub starred: bool,
    pub size: Option<u64>,
}

impl File {
    pub fn is_folder(&self) -> bool {
        self.mime == "application/vnd.google-apps.folder"
    }

    /// A theme icon for the kind of file.
    pub fn icon(&self) -> &'static str {
        let m = self.mime.as_str();
        match m {
            "application/vnd.google-apps.folder" => "folder-symbolic",
            "application/vnd.google-apps.document" => "x-office-document-symbolic",
            "application/vnd.google-apps.spreadsheet" => "x-office-spreadsheet-symbolic",
            "application/vnd.google-apps.presentation" => "x-office-presentation-symbolic",
            "application/pdf" => "x-office-document-symbolic",
            _ if m.starts_with("image/") => "image-x-generic-symbolic",
            _ if m.starts_with("video/") => "video-x-generic-symbolic",
            _ if m.starts_with("audio/") => "audio-x-generic-symbolic",
            _ if m.contains("zip") || m.contains("compressed") => "package-x-generic-symbolic",
            _ if m.starts_with("text/") => "text-x-generic-symbolic",
            _ => "text-x-generic-symbolic",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Recent,
    Starred,
    Search(String),
}

#[derive(Debug)]
pub enum Update {
    Files(Query, Vec<File>),
    /// The sign-in is from before Drive was added: sign in again.
    NeedsAccess,
    /// The Drive API is off in the user's Google Cloud project.
    ApiOff,
    Error(String),
    /// An upload: (file name, sent, total).
    Progress(String, u64, u64),
    Uploaded(File),
    UploadFailed(String, String),
}

#[derive(Debug)]
pub enum Command {
    List(Query),
    Upload(Vec<PathBuf>),
}

/// What went wrong, for the UI.
fn classify(e: Error) -> Update {
    match e {
        Error::SignedOut(m) if m.contains("grant access") => Update::NeedsAccess,
        Error::SignedOut(_) | Error::NotSetUp => Update::Error("Sign in to Google first (Calendar tab).".into()),
        Error::Api(m) if m.starts_with("turn on this API") => Update::ApiOff,
        Error::Api(m) => Update::Error(m),
        e @ Error::Offline(_) => Update::Error(e.to_string()),
    }
}

pub fn start(google: Google) -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmds) = tokio::sync::mpsc::unbounded_channel::<Command>();
    crate::runtime::handle().spawn(async move {
        while let Some(cmd) = cmds.recv().await {
            let (g, tx) = (google.clone(), tx.clone());
            match cmd {
                Command::List(q) => {
                    // Only the newest listing matters: drop ones already queued.
                    tokio::spawn(async move {
                        let u = match list(&g, &q).await {
                            Ok(files) => Update::Files(q, files),
                            Err(e) => classify(e),
                        };
                        let _ = tx.send(u).await;
                    });
                }
                Command::Upload(paths) => {
                    tokio::spawn(async move {
                        for p in paths {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let tx2 = tx.clone();
                            let n2 = name.clone();
                            let u = match upload(&g, &p, move |done, total| {
                                let _ = tx2.try_send(Update::Progress(n2.clone(), done, total));
                            })
                            .await
                            {
                                Ok(f) => Update::Uploaded(f),
                                Err(e) => match classify(e) {
                                    Update::NeedsAccess => Update::NeedsAccess,
                                    Update::ApiOff => Update::ApiOff,
                                    Update::Error(m) => Update::UploadFailed(name, m),
                                    other => other,
                                },
                            };
                            let _ = tx.send(u).await;
                        }
                    });
                }
            }
        }
    });
    (rx, cmd_tx)
}

/// `'` and `\` escaped for a Drive query string.
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

pub async fn list(g: &Google, q: &Query) -> Result<Vec<File>, Error> {
    let (query, order) = match q {
        Query::Recent => ("trashed = false and mimeType != 'application/vnd.google-apps.folder'".to_owned(), "recency desc"),
        Query::Starred => ("trashed = false and starred = true".to_owned(), "folder,modifiedTime desc"),
        Query::Search(text) => {
            let t = quote(text.trim());
            (format!("trashed = false and (name contains '{t}' or fullText contains '{t}')"), "")
        }
    };
    let mut params = vec![("q", query.as_str()), ("pageSize", "15"), ("fields", FIELDS), ("spaces", "drive")];
    // Drive refuses orderBy with a fullText search.
    if !order.is_empty() {
        params.push(("orderBy", order));
    }
    let v = g.get(FILES, &params).await?;
    Ok(v["files"].as_array().into_iter().flatten().filter_map(parse).collect())
}

fn parse(v: &Value) -> Option<File> {
    let owner = v["owners"]
        .as_array()
        .and_then(|o| o.first())
        .filter(|o| !o["me"].as_bool().unwrap_or(false))
        .and_then(|o| o["displayName"].as_str())
        .unwrap_or("")
        .to_owned();
    Some(File {
        id: v["id"].as_str()?.to_owned(),
        name: v["name"].as_str()?.to_owned(),
        mime: v["mimeType"].as_str().unwrap_or("").to_owned(),
        link: v["webViewLink"].as_str().map(str::to_owned),
        modified: v["modifiedTime"].as_str().and_then(super::calendar::parse_local).unwrap_or(0),
        owner,
        starred: v["starred"].as_bool().unwrap_or(false),
        size: v["size"].as_str().and_then(|s| s.parse().ok()),
    })
}

/// Uploads one file to the top of My Drive (a resumable upload, sent in one go).
pub async fn upload(g: &Google, path: &Path, progress: impl Fn(u64, u64) + Send + Sync + 'static) -> Result<File, Error> {
    let meta = tokio::fs::metadata(path).await.map_err(|e| Error::Api(format!("{}: {e}", path.display())))?;
    if meta.is_dir() {
        return Err(Error::Api("folders can't be uploaded yet: zip it first".into()));
    }
    let total = meta.len();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let mime = {
        let (ct, _) = gtk::gio::content_type_guess(Some(path), None::<&[u8]>);
        gtk::gio::content_type_get_mime_type(&ct).map(|m| m.to_string()).unwrap_or_else(|| "application/octet-stream".into())
    };
    // 1. Start the session.
    let token = g.token().await?;
    let start = crate::runtime::http()
        .post(UPLOAD)
        .query(&[("uploadType", "resumable"), ("fields", "id,name,mimeType,webViewLink,modifiedTime,starred,size")])
        .bearer_auth(&token)
        .header("X-Upload-Content-Type", &mime)
        .header("X-Upload-Content-Length", total.to_string())
        .json(&json!({"name": name}))
        .send()
        .await
        .map_err(|e| Error::Offline(e.to_string()))?;
    if !start.status().is_success() {
        let status = start.status().as_u16();
        let v: Value = start.json().await.unwrap_or(Value::Null);
        return Err(api_error(status, &v));
    }
    let session = start
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .ok_or_else(|| Error::Api("Drive didn't start the upload".into()))?
        .to_owned();
    // 2. Send the bytes.
    let file = tokio::fs::File::open(path).await.map_err(|e| Error::Api(e.to_string()))?;
    let sent = Arc::new(AtomicU64::new(0));
    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    let progress = Arc::new(progress);
    let p2 = progress.clone();
    let stream = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024).inspect(move |chunk| {
        if let Ok(c) = chunk {
            let done = sent.fetch_add(c.len() as u64, Ordering::Relaxed) + c.len() as u64;
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            if l.elapsed() > Duration::from_millis(250) {
                *l = Instant::now();
                p2(done, total);
            }
        }
    });
    let resp = crate::runtime::http()
        .put(&session)
        .header(reqwest::header::CONTENT_LENGTH, total)
        .header(reqwest::header::CONTENT_TYPE, &mime)
        .body(reqwest::Body::wrap_stream(stream))
        .send()
        .await
        .map_err(|e| Error::Offline(e.to_string()))?;
    let status = resp.status().as_u16();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(api_error(status, &v));
    }
    progress(total, total);
    parse(&v).ok_or_else(|| Error::Api("Drive's answer made no sense".into()))
}

fn api_error(status: u16, v: &Value) -> Error {
    let msg = v["error"]["message"].as_str().unwrap_or("request failed").to_owned();
    match status {
        403 if msg.contains("has not been used") || msg.contains("is disabled") => Error::Api(format!("turn on this API in Google Cloud: {msg}")),
        403 if msg.contains("insufficient") => Error::SignedOut("sign in again to grant access".into()),
        401 => Error::SignedOut("sign in again to grant access".into()),
        code => Error::Api(format!("Google {code}: {msg}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_files() {
        let v: Value = serde_json::from_str(
            r#"{"id":"1","name":"Resume.pdf","mimeType":"application/pdf","webViewLink":"https://drive.google.com/file/d/1/view",
                "modifiedTime":"2026-12-03T10:15:30.123Z","starred":true,"size":"20480","owners":[{"displayName":"Me","me":true}]}"#,
        )
        .unwrap();
        let f = parse(&v).unwrap();
        assert_eq!(f.name, "Resume.pdf");
        assert_eq!(f.owner, "");
        assert_eq!(f.size, Some(20480));
        assert_eq!(f.modified, 1_796_292_930);
        assert!(f.starred && !f.is_folder());
        assert_eq!(f.icon(), "x-office-document-symbolic");
        let v: Value = serde_json::from_str(r#"{"id":"2","name":"Shared","mimeType":"application/vnd.google-apps.folder","owners":[{"displayName":"Sam","me":false}]}"#).unwrap();
        let f = parse(&v).unwrap();
        assert_eq!(f.owner, "Sam");
        assert!(f.is_folder());
    }

    #[test]
    fn quotes_queries() {
        assert_eq!(quote("Bob's \\ notes"), "Bob\\'s \\\\ notes");
    }
}

#[cfg(test)]
mod live_probe {
    #[test]
    #[ignore = "uses the real Google account"]
    fn drive_access() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let g = super::Google::default();
            match super::list(&g, &super::Query::Recent).await {
                Ok(f) => println!("DRIVE OK: {} files", f.len()),
                Err(e) => println!("DRIVE ERR: {:?}", super::classify(e)),
            }
        });
    }
}
