//! Small D-Bus helpers shared by the media and system backends: reading
//! loosely typed values, uncached proxies, and "something changed" streams
//! that trigger a re-read.

use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use zbus::wire::Variant;
use zbus::{Connection, MessageStream, Proxy};

/// A proxy that always asks the service (no property cache), for backends
/// that re-read everything when they see a change.
pub async fn proxy<'a>(conn: &Connection, dest: &'a str, path: &'a str, iface: &'a str) -> zbus::Result<Proxy<'a>> {
    zbus::proxy::Builder::new(conn)
        .destination(dest)
        .path(path)
        .interface(iface)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// Every signal sent under `path_namespace` (property changes, objects
/// added or removed …).
pub async fn signals_under(conn: &Connection, path_namespace: &str) -> zbus::Result<MessageStream> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path_namespace(path_namespace)
        .build()?;
    MessageStream::for_match_rule(rule, conn, None).await
}

/// Waits for a signal, then lets a burst settle. False once the stream ends.
pub async fn next_change(stream: &mut MessageStream) -> bool {
    if stream.next().await.is_none() {
        return false;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    while let Some(Some(_)) = stream.next().now_or_never() {}
    true
}

/// Variants inside `a{sv}` arrive wrapped; look through the wrapping.
pub fn inner<'a>(v: &'a Variant<'a>) -> &'a Variant<'a> {
    match v {
        Variant::Variant(b) => inner(b),
        _ => v,
    }
}

pub fn str_of(v: &Variant<'_>) -> Option<String> {
    match inner(v) {
        Variant::Str(s) => Some(s.to_string()),
        Variant::ObjectPath(p) => Some(p.as_str().to_owned()),
        _ => None,
    }
}

pub fn list_of(v: &Variant<'_>) -> Vec<String> {
    match inner(v) {
        Variant::Array(a) => a.inner().iter().filter_map(str_of).collect(),
        other => str_of(other).into_iter().collect(),
    }
}

pub fn i64_of(v: &Variant<'_>) -> Option<i64> {
    match inner(v) {
        Variant::I64(x) => Some(*x),
        Variant::U64(x) => Some(*x as i64),
        Variant::I32(x) => Some(*x as i64),
        Variant::U32(x) => Some(*x as i64),
        Variant::I16(x) => Some(*x as i64),
        Variant::U16(x) => Some(*x as i64),
        Variant::U8(x) => Some(*x as i64),
        Variant::F64(x) => Some(*x as i64),
        _ => None,
    }
}

pub fn f64_of(v: &Variant<'_>) -> Option<f64> {
    match inner(v) {
        Variant::F64(x) => Some(*x),
        other => i64_of(other).map(|x| x as f64),
    }
}

pub fn bool_of(v: &Variant<'_>) -> Option<bool> {
    match inner(v) {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

/// An `ay` (e.g. a Wi-Fi SSID).
pub fn bytes_of(v: &Variant<'_>) -> Option<Vec<u8>> {
    match inner(v) {
        Variant::Array(a) => a
            .inner()
            .iter()
            .map(|x| match inner(x) {
                Variant::U8(b) => Some(*b),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}
