//! Google Calendar (plan.md 4.8): the primary calendar's events, and
//! adding one (only after the user confirms in the notch).

use gtk::glib;
use serde_json::{Value, json};

use super::{Error, Google};

const API: &str = "https://www.googleapis.com/calendar/v3";
/// New events go to the main calendar.
const EVENTS: &str = "https://www.googleapis.com/calendar/v3/calendars/primary/events";

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    pub title: String,
    /// Unix seconds. All-day events run from local midnight to midnight.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub location: String,
    /// Google Meet (or other video) link.
    pub meet: Option<String>,
    /// The event in Google Calendar on the web.
    pub link: Option<String>,
}

impl Event {
    pub fn is_now(&self, now: i64) -> bool {
        self.start <= now && now < self.end
    }
}

/// Unix seconds of local midnight, `days` from today.
pub fn midnight(days: i32) -> i64 {
    let now = glib::DateTime::now_local().expect("local time");
    let d = glib::DateTime::from_local(now.year(), now.month(), now.day_of_month(), 0, 0, 0.0).expect("midnight");
    d.add_days(days).map_or(0, |d| d.to_unix())
}

fn rfc3339(unix: i64) -> String {
    glib::DateTime::from_unix_local(unix)
        .and_then(|d| d.format("%Y-%m-%dT%H:%M:%S%:z"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// What the tabs show: all of today (finished events greyed out) and
/// tomorrow.
pub async fn upcoming(g: &Google) -> Result<Vec<Event>, Error> {
    list(g, midnight(0), midnight(2), 50).await
}

/// The calendars ticked in Google Calendar (and the main one).
async fn calendars(g: &Google) -> Result<Vec<String>, Error> {
    let v = g.get(&format!("{API}/users/me/calendarList"), &[("minAccessRole", "reader")]).await?;
    let mut ids: Vec<String> = v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["primary"] == true || (c["selected"] == true && c["hidden"] != true))
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect();
    if ids.is_empty() {
        ids.push("primary".into());
    }
    Ok(ids)
}

/// Events overlapping `from`..`to` (unix seconds) on every shown
/// calendar, soonest first.
pub async fn list(g: &Google, from: i64, to: i64, max: u32) -> Result<Vec<Event>, Error> {
    let (from, to, max_s) = (rfc3339(from), rfc3339(to), max.to_string());
    let mut all: Vec<Event> = Vec::new();
    for id in calendars(g).await? {
        let mut url = reqwest::Url::parse(API).expect("calendar url");
        url.path_segments_mut().expect("base").extend(["calendars", id.as_str(), "events"]);
        let v = g
            .get(
                url.as_str(),
                &[
                    ("timeMin", from.as_str()),
                    ("timeMax", to.as_str()),
                    ("singleEvents", "true"),
                    ("orderBy", "startTime"),
                    ("maxResults", max_s.as_str()),
                ],
            )
            .await;
        match v {
            Ok(v) => all.extend(v["items"].as_array().into_iter().flatten().filter_map(parse)),
            // One unreadable calendar (a removed share …) doesn't hide the rest.
            Err(Error::Api(e)) if id != "primary" => eprintln!("[cosmic-notch] calendar skipped: {e}"),
            Err(e) => return Err(e),
        }
    }
    // An event you were invited to can show on two calendars.
    all.sort_by_key(|e| (e.start, e.end));
    all.dedup_by(|a, b| a.id == b.id && a.start == b.start);
    all.truncate(max as usize);
    Ok(all)
}

/// Adds an event. `start`/`end` in unix seconds.
pub async fn create(g: &Google, title: &str, start: i64, end: i64, location: &str) -> Result<Event, Error> {
    let mut body = json!({
        "summary": title,
        "start": {"dateTime": rfc3339(start)},
        "end": {"dateTime": rfc3339(end)},
    });
    if !location.is_empty() {
        body["location"] = json!(location);
    }
    let v = g.post(EVENTS, &body).await?;
    parse(&v).ok_or_else(|| Error::Api("Google didn't return the event".into()))
}

fn time_of(v: &Value) -> Option<(i64, bool)> {
    if let Some(dt) = v["dateTime"].as_str() {
        return glib::DateTime::from_iso8601(dt, None).ok().map(|d| (d.to_unix(), false));
    }
    let date = v["date"].as_str()?;
    let mut p = date.split('-').filter_map(|x| x.parse::<i32>().ok());
    let (y, m, d) = (p.next()?, p.next()?, p.next()?);
    glib::DateTime::from_local(y, m, d, 0, 0, 0.0).ok().map(|d| (d.to_unix(), true))
}

fn parse(v: &Value) -> Option<Event> {
    if v["status"] == "cancelled" {
        return None;
    }
    // Events the user declined don't count.
    let declined = v["attendees"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x["self"] == true && x["responseStatus"] == "declined"));
    if declined {
        return None;
    }
    let (start, all_day) = time_of(&v["start"])?;
    let (end, _) = time_of(&v["end"]).unwrap_or((start + 3600, all_day));
    let meet = v["hangoutLink"].as_str().map(str::to_owned).or_else(|| {
        v["conferenceData"]["entryPoints"]
            .as_array()?
            .iter()
            .find(|e| e["entryPointType"] == "video")
            .and_then(|e| e["uri"].as_str())
            .map(str::to_owned)
    });
    Some(Event {
        id: v["id"].as_str().unwrap_or_default().to_owned(),
        title: v["summary"].as_str().filter(|s| !s.is_empty()).unwrap_or("(No title)").to_owned(),
        start,
        end,
        all_day,
        location: v["location"].as_str().unwrap_or_default().to_owned(),
        meet,
        link: v["htmlLink"].as_str().map(str::to_owned),
    })
}

/// Parses the AI's "2026-12-19T15:00" (local time if no offset) to unix seconds.
pub fn parse_local(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(d) = glib::DateTime::from_iso8601(s, None) {
        return Some(d.to_unix());
    }
    let tz = glib::TimeZone::local();
    let with_secs = if s.len() == 16 { format!("{s}:00") } else { s.to_owned() };
    glib::DateTime::from_iso8601(&with_secs, Some(&tz)).ok().map(|d| d.to_unix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events() {
        let v = json!({
            "id": "e1", "summary": "Standup", "status": "confirmed",
            "start": {"dateTime": "2026-12-19T10:00:00+05:30"},
            "end": {"dateTime": "2026-12-19T10:15:00+05:30"},
            "hangoutLink": "https://meet.google.com/abc-defg-hij",
        });
        let e = parse(&v).unwrap();
        assert_eq!(e.title, "Standup");
        assert_eq!(e.end - e.start, 900);
        assert_eq!(e.meet.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert!(!e.all_day);
        let all = parse(&json!({"id": "e2", "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}})).unwrap();
        assert!(all.all_day);
        assert_eq!(all.title, "(No title)");
        assert_eq!(all.end - all.start, 86400);
        let declined = json!({"id": "e3", "start": {"date": "2026-12-25"}, "attendees": [{"self": true, "responseStatus": "declined"}]});
        assert!(parse(&declined).is_none());
    }

    #[test]
    fn parses_local_times() {
        let a = parse_local("2026-12-19T15:00").unwrap();
        let b = parse_local("2026-12-19T15:00:00").unwrap();
        assert_eq!(a, b);
        assert_eq!(parse_local("2026-12-19T15:00:00Z").unwrap(), 1_797_692_400);
        assert!(parse_local("tomorrow").is_none());
        assert_eq!(rfc3339(a).len(), 25);
    }
}
