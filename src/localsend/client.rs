//! The sending side: `prepare-upload` to the other device, then each
//! file's `upload`, with progress.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Device, Event, Item, Shared, random_hex};

/// How long the other side may take to accept.
const ACCEPT_WAIT: Duration = Duration::from_secs(120);

enum Source {
    File(PathBuf),
    Text(String),
}

struct Outgoing {
    id: String,
    name: String,
    size: u64,
    mime: String,
    source: Source,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prepared {
    session_id: String,
    files: HashMap<String, String>,
}

pub async fn send(shared: Arc<Shared>, to: Device, items: Vec<Item>) {
    let peer = to.alias.clone();
    match run(&shared, &to, items).await {
        Ok(files) => shared.emit(Event::Sent { to: peer, files }),
        Err(why) => shared.emit(Event::Failed { peer, sending: true, why }),
    }
}

async fn run(shared: &Arc<Shared>, to: &Device, items: Vec<Item>) -> Result<usize, String> {
    let files = collect(items)?;
    if files.is_empty() {
        return Err("nothing to send".into());
    }
    let mut map = serde_json::Map::new();
    for f in &files {
        let preview = match &f.source {
            Source::Text(t) => Value::String(t.clone()),
            Source::File(_) => Value::Null,
        };
        map.insert(
            f.id.clone(),
            json!({"id": f.id, "fileName": f.name, "size": f.size, "fileType": f.mime, "sha256": null, "preview": preview}),
        );
    }
    let body = json!({"info": shared.me, "files": map});
    let resp = shared
        .http
        .post(to.url("prepare-upload"))
        .timeout(ACCEPT_WAIT)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            if e.is_connect() || e.is_timeout() {
                shared.forget(&to.fingerprint);
                "couldn't reach it: is LocalSend open on it?".to_string()
            } else {
                e.to_string()
            }
        })?;
    let prepared = match resp.status().as_u16() {
        200 => resp.json::<Prepared>().await.map_err(|e| e.to_string())?,
        204 => return Ok(files.len()), // a text message: nothing more to send
        401 => return Err("it asks for a PIN (turn the PIN off in LocalSend's settings)".into()),
        403 => return Err("declined".into()),
        409 => return Err("it's busy with another transfer".into()),
        429 => return Err("too many requests: try again shortly".into()),
        s => return Err(format!("it answered {s}")),
    };

    let total: u64 = files.iter().map(|f| f.size).sum();
    let sent = Arc::new(AtomicU64::new(0));
    let mut count = 0;
    for f in &files {
        let Some(token) = prepared.files.get(&f.id) else { continue }; // it doesn't want this one
        let url = to.url("upload");
        let q = [("sessionId", prepared.session_id.as_str()), ("fileId", f.id.as_str()), ("token", token.as_str())];
        let body = match &f.source {
            Source::Text(t) => {
                sent.fetch_add(t.len() as u64, Ordering::Relaxed);
                reqwest::Body::from(t.clone())
            }
            Source::File(p) => {
                let file = tokio::fs::File::open(p).await.map_err(|e| format!("{}: {e}", f.name))?;
                let (shared2, sent2, peer) = (shared.clone(), sent.clone(), to.alias.clone());
                let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
                let stream = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024).inspect(move |chunk| {
                    if let Ok(c) = chunk {
                        let done = sent2.fetch_add(c.len() as u64, Ordering::Relaxed) + c.len() as u64;
                        let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
                        if l.elapsed() > Duration::from_millis(250) {
                            *l = Instant::now();
                            shared2.emit(Event::Progress { peer: peer.clone(), sending: true, done, total });
                        }
                    }
                });
                reqwest::Body::wrap_stream(stream)
            }
        };
        let r = shared
            .http
            .post(&url)
            .query(&q)
            .header(reqwest::header::CONTENT_LENGTH, f.size)
            .body(body)
            .send()
            .await;
        match r {
            Ok(r) if r.status().is_success() => count += 1,
            Ok(r) => {
                cancel(shared, to, &prepared.session_id).await;
                return Err(match r.status().as_u16() {
                    403 => "it stopped the transfer".into(),
                    s => format!("{} failed ({s})", f.name),
                });
            }
            Err(e) => {
                cancel(shared, to, &prepared.session_id).await;
                return Err(format!("{} failed: {e}", f.name));
            }
        }
    }
    Ok(count)
}

async fn cancel(shared: &Shared, to: &Device, session: &str) {
    let _ = shared.http.post(to.url("cancel")).query(&[("sessionId", session)]).timeout(Duration::from_secs(5)).send().await;
}

/// Files to send; folders become their files ("Folder/sub/a.txt").
fn collect(items: Vec<Item>) -> Result<Vec<Outgoing>, String> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Item::Text(t) => {
                let id = random_hex(8);
                out.push(Outgoing { name: format!("{id}.txt"), size: t.len() as u64, mime: "text/plain".into(), source: Source::Text(t), id });
            }
            Item::File(p) => {
                let base = p.parent().map(Path::to_path_buf).unwrap_or_default();
                walk(&p, &base, &mut out)?;
            }
        }
    }
    Ok(out)
}

fn walk(p: &Path, base: &Path, out: &mut Vec<Outgoing>) -> Result<(), String> {
    let meta = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if meta.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(p).map_err(|e| e.to_string())?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for e in entries {
            walk(&e, base, out)?;
        }
        return Ok(());
    }
    if !meta.is_file() {
        return Ok(()); // sockets and such
    }
    let name = p.strip_prefix(base).unwrap_or(p).to_string_lossy().into_owned();
    out.push(Outgoing { id: random_hex(8), name, size: meta.len(), mime: mime(p), source: Source::File(p.to_path_buf()) });
    Ok(())
}

fn mime(p: &Path) -> String {
    let (ct, _) = gtk::gio::content_type_guess(Some(p), None::<&[u8]>);
    gtk::gio::content_type_get_mime_type(&ct).map(|m| m.to_string()).unwrap_or_else(|| "application/octet-stream".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_keep_their_names() {
        let dir = std::env::temp_dir().join(format!("cn-ls-{}", random_hex(4)));
        std::fs::create_dir_all(dir.join("Trip/day1")).unwrap();
        std::fs::write(dir.join("Trip/day1/a.jpg"), "aa").unwrap();
        std::fs::write(dir.join("Trip/notes.txt"), "n").unwrap();
        let out = collect(vec![Item::File(dir.join("Trip")), Item::Text("hi".into())]).unwrap();
        let names: Vec<&str> = out.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(&names[..2], ["Trip/day1/a.jpg", "Trip/notes.txt"]);
        assert!(names[2].ends_with(".txt"));
        assert_eq!(out[0].mime, "image/jpeg");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
