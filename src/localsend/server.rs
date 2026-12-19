//! The receiving side: an HTTPS server for `register`, `info`,
//! `prepare-upload`, `upload` and `cancel`.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming as Body};
use hyper::{Method, Request as HttpRequest, Response, StatusCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::identity::Identity;
use super::{Device, Event, Incoming, Info, Request, Session, Shared, random_hex, safe_relative, unique_path};

/// Biggest JSON body taken (prepare-upload with many files).
const MAX_JSON: usize = 4 * 1024 * 1024;

type Res = Response<Full<Bytes>>;

pub async fn start(shared: Arc<Shared>, id: &Identity) -> Result<(), String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(id.cert.clone())],
            rustls::pki_types::PrivateKeyDer::Pkcs8(id.key.clone().into()),
        )
        .map_err(|e| e.to_string())?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let port = shared.settings.port;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("port {port} is taken ({e}); is the LocalSend app running on this computer?"))?;
    tokio::spawn(async move {
        loop {
            let Ok((tcp, peer)) = listener.accept().await else { continue };
            let (acceptor, shared) = (acceptor.clone(), shared.clone());
            tokio::spawn(async move {
                let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await else { return };
                let ip = peer.ip().to_canonical();
                let svc = hyper::service::service_fn(move |req| {
                    let shared = shared.clone();
                    async move { Ok::<_, Infallible>(handle(&shared, ip, req).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tls), svc).await;
            });
        }
    });
    Ok(())
}

fn status(code: StatusCode) -> Res {
    let mut r = Response::new(Full::new(Bytes::new()));
    *r.status_mut() = code;
    r
}

fn json(v: &impl serde::Serialize) -> Res {
    let body = serde_json::to_vec(v).unwrap_or_default();
    let mut r = Response::new(Full::new(Bytes::from(body)));
    r.headers_mut().insert(hyper::header::CONTENT_TYPE, hyper::header::HeaderValue::from_static("application/json"));
    r
}

fn query(req: &HttpRequest<Body>) -> HashMap<String, String> {
    req.uri()
        .query()
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), percent_decode(v)))
        .collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(x) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn read_json<T: serde::de::DeserializeOwned>(req: HttpRequest<Body>) -> Option<T> {
    let body = Limited::new(req.into_body(), MAX_JSON).collect().await.ok()?.to_bytes();
    serde_json::from_slice(&body).ok()
}

async fn handle(shared: &Arc<Shared>, ip: IpAddr, req: HttpRequest<Body>) -> Res {
    let path = req.uri().path().to_owned();
    let path = path.trim_start_matches("/api/localsend/v2/").trim_start_matches("/api/localsend/v1/");
    match (req.method().clone(), path) {
        (Method::POST, "register") => {
            if let Some(info) = read_json::<Info>(req).await {
                shared.saw(Device::from_info(&info, ip));
            }
            json(&shared.me)
        }
        (Method::GET, "info") => json(&shared.me),
        (Method::POST, "prepare-upload") => prepare_upload(shared, ip, req).await,
        (Method::POST, "upload") => upload(shared, ip, req).await,
        (Method::POST, "cancel") => {
            let q = query(&req);
            let mut s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
            if s.as_ref().is_some_and(|x| x.from.ip == ip && q.get("sessionId").is_none_or(|id| *id == x.id)) {
                let from = s.take().map(|x| x.from.alias).unwrap_or_default();
                drop(s);
                shared.emit(Event::Failed { peer: from, sending: false, why: "the sender cancelled".into() });
            }
            status(StatusCode::OK)
        }
        _ => status(StatusCode::NOT_FOUND),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prepare {
    info: Info,
    files: HashMap<String, FileInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileInfo {
    id: String,
    file_name: String,
    size: u64,
    #[serde(default)]
    file_type: String,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    preview: Option<String>,
}

async fn prepare_upload(shared: &Arc<Shared>, ip: IpAddr, req: HttpRequest<Body>) -> Res {
    if shared.settings.folder.as_os_str().is_empty() {
        return status(StatusCode::FORBIDDEN);
    }
    let Some(p) = read_json::<Prepare>(req).await else { return status(StatusCode::BAD_REQUEST) };
    if p.files.is_empty() {
        return status(StatusCode::BAD_REQUEST);
    }
    let from = Device::from_info(&p.info, ip);
    shared.saw(from.clone());
    {
        let s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
        if s.is_some() {
            return status(StatusCode::CONFLICT);
        }
    }
    // A single text file with its text in the preview is a message.
    let text = (p.files.len() == 1)
        .then(|| p.files.values().next())
        .flatten()
        .filter(|f| f.file_type.starts_with("text/"))
        .and_then(|f| f.preview.clone());
    let mut files: Vec<(String, u64)> = p.files.values().map(|f| (f.file_name.clone(), f.size)).collect();
    files.sort();
    let req = Request { id: shared.id(), from: from.clone(), files, text: text.clone() };
    if !shared.ask(req).await {
        return status(StatusCode::FORBIDDEN);
    }
    if let Some(text) = text {
        shared.emit(Event::Text { from: from.alias, text });
        return status(StatusCode::NO_CONTENT);
    }
    let mut s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
    if s.is_some() {
        return status(StatusCode::CONFLICT); // another one started while we asked
    }
    let mut map = HashMap::new();
    let mut tokens = HashMap::new();
    for (key, f) in p.files {
        let token = random_hex(16);
        tokens.insert(key.clone(), token.clone());
        map.insert(key, Incoming { name: f.file_name, size: f.size, token, sha256: f.sha256.filter(|h| !h.is_empty()), done: false, busy: false });
        let _ = f.id;
    }
    let total = map.values().map(|f| f.size).sum();
    let id = random_hex(16);
    *s = Some(Session { id: id.clone(), from, files: map, total, received: 0, saved: Vec::new() });
    drop(s);
    json(&serde_json::json!({"sessionId": id, "files": tokens}))
}

async fn upload(shared: &Arc<Shared>, ip: IpAddr, req: HttpRequest<Body>) -> Res {
    let q = query(&req);
    let (Some(sid), Some(fid), Some(token)) = (q.get("sessionId"), q.get("fileId"), q.get("token")) else {
        return status(StatusCode::BAD_REQUEST);
    };
    // Check the session and claim the file.
    let (name, size, sha, from) = {
        let mut s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sess) = s.as_mut().filter(|x| x.id == *sid) else { return status(StatusCode::CONFLICT) };
        if sess.from.ip != ip {
            return status(StatusCode::FORBIDDEN);
        }
        let from = sess.from.alias.clone();
        let Some(f) = sess.files.get_mut(fid).filter(|f| f.token == *token && !f.done && !f.busy) else {
            return status(StatusCode::FORBIDDEN);
        };
        f.busy = true;
        (f.name.clone(), f.size, f.sha256.clone(), from)
    };
    let folder = shared.settings.folder.clone();
    let rel = safe_relative(&name).unwrap_or_else(|| "received-file".into());
    let dest = unique_path(&folder, &rel);
    let part = dest.with_file_name(format!(".{}.part", dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let result = receive(shared, req.into_body(), &part, size, sha.as_deref()).await;
    let ok = match result {
        Ok(()) => tokio::fs::rename(&part, &dest).await.map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    let mut s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = s.as_mut().filter(|x| x.id == *sid) else {
        // Cancelled meanwhile.
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&dest);
        return status(StatusCode::CONFLICT);
    };
    match ok {
        Ok(()) => {
            if let Some(f) = sess.files.get_mut(fid) {
                f.done = true;
                f.busy = false;
            }
            // A file inside a folder: show the folder on the shelf.
            let top = match rel.components().count() {
                1 => dest.clone(),
                _ => rel.components().next().map(|c| folder.join(c)).unwrap_or(dest.clone()),
            };
            if !sess.saved.contains(&top) {
                sess.saved.push(top);
            }
            if sess.files.values().all(|f| f.done) {
                let sess = s.take().expect("session");
                drop(s);
                shared.emit(Event::Received { from: sess.from.alias, paths: sess.saved });
            }
            status(StatusCode::OK)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            s.take();
            drop(s);
            let code = if e == "checksum" { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::INTERNAL_SERVER_ERROR };
            shared.emit(Event::Failed { peer: from, sending: false, why: if e == "checksum" { "the file arrived damaged".into() } else { e } });
            status(code)
        }
    }
}

/// Streams the body into `part`, checking its size and checksum.
async fn receive(shared: &Arc<Shared>, mut body: Body, part: &std::path::Path, size: u64, sha: Option<&str>) -> Result<(), String> {
    if let Some(dir) = part.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| e.to_string())?;
    }
    let mut file = tokio::fs::File::create(part).await.map_err(|e| e.to_string())?;
    let mut hasher = sha.map(|_| Sha256::new());
    let mut got = 0u64;
    let mut last = Instant::now();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| format!("connection lost ({e})"))?;
        let Ok(data) = frame.into_data() else { continue };
        got += data.len() as u64;
        if got > size {
            return Err("the sender sent more than it said".into());
        }
        if let Some(h) = hasher.as_mut() {
            h.update(&data);
        }
        file.write_all(&data).await.map_err(|e| e.to_string())?;
        let progress = {
            let mut s = shared.session.lock().unwrap_or_else(|e| e.into_inner());
            s.as_mut().map(|x| {
                x.received += data.len() as u64;
                (x.from.alias.clone(), x.received, x.total)
            })
        };
        if let Some((peer, done, total)) = progress
            && last.elapsed() > Duration::from_millis(250)
        {
            last = Instant::now();
            shared.emit(Event::Progress { peer, sending: false, done, total });
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    if got != size {
        return Err("the transfer stopped early".into());
    }
    if let (Some(h), Some(want)) = (hasher, sha) {
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !hex.eq_ignore_ascii_case(want) {
            return Err("checksum".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::percent_decode;

    #[test]
    fn decodes_queries() {
        assert_eq!(percent_decode("a%20b+c"), "a b c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }
}
