//! Lyrics from lrclib.net (plan.md 4.3), cached on disk.
//!
//! Privacy: only title, artist, album and length are sent, and only when
//! lyrics are switched on in the config.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::runtime;

const API: &str = "https://lrclib.net/api";
/// How long a "not found" answer is trusted before asking again.
const MISS_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    /// (start in ms, line), sorted by time. Empty if only plain lyrics exist.
    pub synced: Vec<(i64, String)>,
    pub plain: Option<String>,
}

impl Lyrics {
    /// Index of the line being sung at `ms`.
    pub fn line_at(&self, ms: i64) -> Option<usize> {
        match self.synced.partition_point(|(t, _)| *t <= ms) {
            0 => None,
            n => Some(n - 1),
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    synced_lyrics: Option<String>,
    #[serde(default)]
    instrumental: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind")]
enum Cached {
    Found(Record),
    Missing,
}

pub async fn fetch(title: &str, artist: &str, album: &str, secs: Option<f64>) -> Option<Lyrics> {
    if title.trim().is_empty() || artist.trim().is_empty() {
        return None; // not a song (or not enough to look it up)
    }
    let key = format!("{artist}|{title}|{album}|{}", secs.map_or(0, |s| s.round() as i64));
    let path = runtime::cache_dir("lyrics").join(format!("{}.json", runtime::fnv1a(&key)));

    if let Some(cached) = read_cache(&path).await {
        return match cached {
            Cached::Found(r) => to_lyrics(r),
            Cached::Missing => None,
        };
    }

    let record = match lookup(title, artist, album, secs).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[cosmic-notch] lyrics: {e}");
            return None; // network trouble: don't cache, try again next time
        }
    };
    let cached = match record {
        Some(r) => Cached::Found(r),
        None => Cached::Missing,
    };
    if let Some(dir) = path.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    if let Ok(json) = serde_json::to_vec(&cached) {
        let _ = tokio::fs::write(&path, json).await;
    }
    match cached {
        Cached::Found(r) => to_lyrics(r),
        Cached::Missing => None,
    }
}

async fn read_cache(path: &std::path::Path) -> Option<Cached> {
    let bytes = tokio::fs::read(path).await.ok()?;
    let cached: Cached = serde_json::from_slice(&bytes).ok()?;
    if let Cached::Missing = cached {
        let age = tokio::fs::metadata(path).await.ok()?.modified().ok()?;
        if SystemTime::now().duration_since(age).unwrap_or_default() > MISS_TTL {
            return None;
        }
    }
    Some(cached)
}

/// Exact match first (needs album and length), then a search.
async fn lookup(title: &str, artist: &str, album: &str, secs: Option<f64>) -> Result<Option<Record>, String> {
    let http = runtime::http();
    if let (false, Some(s)) = (album.is_empty(), secs) {
        let resp = http
            .get(format!("{API}/get"))
            .query(&[
                ("track_name", title),
                ("artist_name", artist),
                ("album_name", album),
                ("duration", &format!("{}", s.round() as i64)),
            ])
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().is_success() {
            return resp.json::<Record>().await.map(Some).map_err(|e| e.to_string());
        }
        if resp.status() != reqwest::StatusCode::NOT_FOUND {
            return Err(format!("lrclib get: HTTP {}", resp.status()));
        }
    }

    let resp = http
        .get(format!("{API}/search"))
        .query(&[("track_name", title), ("artist_name", artist)])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("lrclib search: HTTP {}", resp.status()));
    }
    let results: Vec<Record> = resp.json().await.map_err(|e| e.to_string())?;
    Ok(best_match(results, secs))
}

/// Closest length (within 3 s when we know ours); synced lyrics preferred.
fn best_match(results: Vec<Record>, secs: Option<f64>) -> Option<Record> {
    results
        .into_iter()
        .filter(|r| match (secs, r.duration) {
            (Some(a), Some(b)) => (a - b).abs() <= 3.0,
            _ => true,
        })
        .max_by_key(|r| {
            let diff = match (secs, r.duration) {
                (Some(a), Some(b)) => ((a - b).abs() * 10.0) as i64,
                _ => 0,
            };
            (r.synced_lyrics.is_some(), r.plain_lyrics.is_some(), -diff)
        })
}

fn to_lyrics(r: Record) -> Option<Lyrics> {
    if r.instrumental {
        return None;
    }
    let synced = r.synced_lyrics.as_deref().map(parse_lrc).unwrap_or_default();
    let plain = r.plain_lyrics.filter(|p| !p.trim().is_empty());
    if synced.is_empty() && plain.is_none() {
        return None;
    }
    Some(Lyrics { synced, plain })
}

/// Parses LRC: `[mm:ss.xx] text`, possibly several stamps per line.
/// Metadata tags such as `[ar:…]` are skipped.
pub fn parse_lrc(text: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            match parse_stamp(&stripped[..end]) {
                Some(ms) => stamps.push(ms),
                None => break,
            }
            rest = stripped[end + 1..].trim_start();
        }
        for ms in stamps {
            out.push((ms, rest.trim().to_owned()));
        }
    }
    out.sort_by_key(|(t, _)| *t);
    out
}

fn parse_stamp(s: &str) -> Option<i64> {
    let (m, sec) = s.split_once(':')?;
    let m: i64 = m.trim().parse().ok()?;
    let sec: f64 = sec.trim().parse().ok()?;
    if !(0.0..60.0).contains(&sec) {
        return None;
    }
    Some(m * 60_000 + (sec * 1000.0).round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc() {
        let l = parse_lrc("[ar:Someone]\n[00:12.50] First line\n[00:15.00][01:02.25]Chorus\n[00:20.00]\nnot a line");
        assert_eq!(
            l,
            vec![
                (12_500, "First line".into()),
                (15_000, "Chorus".into()),
                (20_000, "".into()),
                (62_250, "Chorus".into()),
            ]
        );
    }

    #[test]
    fn line_at_finds_current_line() {
        let ly = Lyrics { synced: parse_lrc("[00:01.00]a\n[00:05.00]b\n[00:09.00]c"), plain: None };
        assert_eq!(ly.line_at(500), None);
        assert_eq!(ly.line_at(1000), Some(0));
        assert_eq!(ly.line_at(8999), Some(1));
        assert_eq!(ly.line_at(60_000), Some(2));
    }

    #[test]
    fn best_match_prefers_synced_and_close_length() {
        let r = |d: f64, synced: bool| Record {
            duration: Some(d),
            plain_lyrics: Some("p".into()),
            synced_lyrics: synced.then(|| "[00:01.00]x".into()),
            instrumental: false,
        };
        let pick = best_match(vec![r(200.0, false), r(201.0, true), r(260.0, true)], Some(200.0)).unwrap();
        assert_eq!(pick.duration, Some(201.0));
        assert!(best_match(vec![r(260.0, true)], Some(200.0)).is_none());
    }
}
