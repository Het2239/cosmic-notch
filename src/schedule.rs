//! Reminders and the day's water count (plan.md 11.1), kept in
//! `~/.local/share/cosmic-notch/schedule.json` so they survive restarts.
//! Shared by the Home tab (GTK thread) and the AI's tools (tokio).

use std::sync::{Arc, Mutex};

use gtk::glib;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: u64,
    pub text: String,
    /// Unix seconds.
    pub due: i64,
    /// Comes back every this many minutes after it fires.
    #[serde(default)]
    pub repeat_min: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    next_id: u64,
    reminders: Vec<Reminder>,
    /// "2026-12-19" and the glasses drunk that day.
    water_day: String,
    water: u32,
    /// Focus rounds and focused seconds on `focus_day`.
    focus_day: String,
    focus_rounds: u32,
    focus_secs: i64,
}

struct Inner {
    state: Mutex<Saved>,
    changed: async_channel::Sender<()>,
}

/// Cheap to clone; safe from any thread.
#[derive(Clone)]
pub struct Store(Arc<Inner>);

fn path() -> std::path::PathBuf {
    glib::user_data_dir().join("cosmic-notch").join("schedule.json")
}

fn today() -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format("%F").ok()).map(|s| s.to_string()).unwrap_or_default()
}

pub fn now() -> i64 {
    glib::DateTime::now_local().map_or(0, |d| d.to_unix())
}

impl Store {
    /// Loads the saved state; the receiver hears about every change.
    pub fn load() -> (Store, async_channel::Receiver<()>) {
        let saved = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let (tx, rx) = async_channel::unbounded();
        (Store(Arc::new(Inner { state: Mutex::new(saved), changed: tx })), rx)
    }

    #[cfg(test)]
    pub fn in_memory() -> Store {
        let (tx, _) = async_channel::unbounded();
        Store(Arc::new(Inner { state: Mutex::default(), changed: tx }))
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Saved) -> T) -> T {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let out = f(&mut s);
        if !cfg!(test) {
            let p = path();
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, serde_json::to_vec_pretty(&*s).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
        drop(s);
        let _ = self.0.changed.try_send(());
        out
    }

    fn read<T>(&self, f: impl FnOnce(&Saved) -> T) -> T {
        f(&self.0.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn add(&self, text: &str, due: i64, repeat_min: Option<u32>) -> Reminder {
        self.edit(|s| {
            s.next_id += 1;
            let r = Reminder { id: s.next_id, text: text.trim().to_owned(), due, repeat_min: repeat_min.filter(|m| *m > 0) };
            s.reminders.push(r.clone());
            r
        })
    }

    pub fn cancel(&self, id: u64) -> Option<Reminder> {
        self.edit(|s| {
            let i = s.reminders.iter().position(|r| r.id == id)?;
            Some(s.reminders.remove(i))
        })
    }

    /// Soonest first.
    pub fn list(&self) -> Vec<Reminder> {
        let mut v = self.read(|s| s.reminders.clone());
        v.sort_by_key(|r| r.due);
        v
    }

    /// Reminders that are due: one-offs are removed, repeating ones move on.
    pub fn take_due(&self, now: i64) -> Vec<Reminder> {
        if !self.read(|s| s.reminders.iter().any(|r| r.due <= now)) {
            return Vec::new();
        }
        self.edit(|s| {
            let mut due = Vec::new();
            s.reminders.retain_mut(|r| {
                if r.due > now {
                    return true;
                }
                due.push(r.clone());
                match r.repeat_min {
                    Some(m) => {
                        // Skip missed repeats (the PC was asleep).
                        let step = i64::from(m) * 60;
                        r.due += step * ((now - r.due) / step + 1);
                        true
                    }
                    None => false,
                }
            });
            due
        })
    }

    /// Focus done today: (rounds, seconds).
    pub fn focus_today(&self) -> (u32, i64) {
        let day = today();
        self.read(|s| if s.focus_day == day { (s.focus_rounds, s.focus_secs) } else { (0, 0) })
    }

    /// Counts focused time; `round` when a whole round was finished.
    pub fn add_focus(&self, secs: i64, round: bool) {
        let day = today();
        self.edit(|s| {
            if s.focus_day != day {
                s.focus_day = day;
                s.focus_rounds = 0;
                s.focus_secs = 0;
            }
            s.focus_secs += secs.max(0);
            s.focus_rounds += u32::from(round);
        });
    }

    /// Glasses of water today.
    pub fn water(&self) -> u32 {
        let day = today();
        self.read(|s| if s.water_day == day { s.water } else { 0 })
    }

    /// Adds (or with a negative number, takes away) glasses; returns today's count.
    pub fn add_water(&self, delta: i32) -> u32 {
        let day = today();
        self.edit(|s| {
            if s.water_day != day {
                s.water_day = day;
                s.water = 0;
            }
            s.water = s.water.saturating_add_signed(delta);
            s.water
        })
    }
}

/// Splits "stretch in 20 min", "call mom at 6pm", "standup tomorrow 9:30"
/// into the text and the due time. `now` is local.
pub fn parse_when(input: &str, now: &glib::DateTime) -> Option<(String, i64)> {
    let s = input.trim();
    let lower = s.to_lowercase();
    // "… in 20 min"
    if let Some(i) = lower.rfind(" in ")
        && let Some(secs) = parse_duration(&lower[i + 4..])
    {
        return Some((s[..i].trim().to_owned(), now.to_unix() + secs));
    }
    // "… tomorrow [at] 9:30" / "… tomorrow"
    if let Some(i) = lower.rfind(" tomorrow") {
        let rest = lower[i + 9..].trim();
        let rest = rest.strip_prefix("at ").unwrap_or(rest).trim();
        let (h, m) = if rest.is_empty() { (9, 0) } else { parse_clock(rest)? };
        let t = now.add_days(1).ok()?;
        let due = glib::DateTime::from_local(t.year(), t.month(), t.day_of_month(), h, m, 0.0).ok()?.to_unix();
        return Some((s[..i].trim().to_owned(), due));
    }
    // "… at 6pm": today, or tomorrow if that time has passed
    if let Some(i) = lower.rfind(" at ")
        && let Some((h, m)) = parse_clock(lower[i + 4..].trim())
    {
        let mut due = glib::DateTime::from_local(now.year(), now.month(), now.day_of_month(), h, m, 0.0).ok()?.to_unix();
        if due <= now.to_unix() {
            due += 86_400;
        }
        return Some((s[..i].trim().to_owned(), due));
    }
    None
}

/// "20 min", "1h30m", "2 hours", "an hour", "half an hour" → seconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim().to_lowercase();
    if s == "half an hour" || s == "half hour" {
        return Some(1800);
    }
    // Split "1h30m" into "1 h 30 m".
    let mut spaced = String::new();
    let mut prev_digit = None;
    for c in s.chars() {
        let digit = c.is_ascii_digit() || c == '.';
        if prev_digit.is_some_and(|p| p != digit) && c != ' ' {
            spaced.push(' ');
        }
        spaced.push(c);
        prev_digit = if c == ' ' { None } else { Some(digit) };
    }
    let words: Vec<&str> = spaced.split_whitespace().filter(|w| *w != "and").collect();
    if words.is_empty() || !words.len().is_multiple_of(2) {
        return None;
    }
    let mut total = 0.0;
    for pair in words.chunks(2) {
        let n: f64 = match pair[0] {
            "a" | "an" | "one" => 1.0,
            x => x.parse().ok()?,
        };
        let unit = match pair[1].trim_end_matches(['.', ',']) {
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "d" | "day" | "days" => 86_400.0,
            _ => return None,
        };
        total += n * unit;
    }
    (total >= 1.0).then_some(total.round() as i64)
}

/// "6pm", "6:30 pm", "18:00", "18", "noon", "midnight" → (hour, minute).
pub fn parse_clock(s: &str) -> Option<(i32, i32)> {
    let s = s.trim().to_lowercase().replace('.', "");
    match s.as_str() {
        "noon" => return Some((12, 0)),
        "midnight" => return Some((0, 0)),
        _ => {}
    }
    let (num, half) = if let Some(n) = s.strip_suffix("am") {
        (n.trim(), Some(false))
    } else if let Some(n) = s.strip_suffix("pm") {
        (n.trim(), Some(true))
    } else {
        (s.as_str(), None)
    };
    let (h, m) = match num.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        None => (num.parse::<i32>().ok()?, 0),
    };
    if !(0..60).contains(&m) {
        return None;
    }
    let h = match half {
        Some(pm) if (1..=12).contains(&h) => (h % 12) + if pm { 12 } else { 0 },
        Some(_) => return None,
        None if (0..24).contains(&h) => h,
        None => return None,
    };
    Some((h, m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: i32, m: i32) -> glib::DateTime {
        glib::DateTime::from_local(2026, 12, 19, h, m, 0.0).unwrap()
    }

    #[test]
    fn parses_reminders() {
        let now = at(15, 0);
        let (t, due) = parse_when("Stretch in 20 min", &now).unwrap();
        assert_eq!((t.as_str(), due - now.to_unix()), ("Stretch", 1200));
        let (t, due) = parse_when("call mom at 6pm", &now).unwrap();
        assert_eq!((t.as_str(), due), ("call mom", at(18, 0).to_unix()));
        // A time that has passed means tomorrow.
        let (_, due) = parse_when("pills at 9:30 am", &now).unwrap();
        assert_eq!(due, at(9, 30).to_unix() + 86_400);
        let (t, due) = parse_when("Standup tomorrow 9:15", &now).unwrap();
        assert_eq!((t.as_str(), due), ("Standup", at(9, 15).to_unix() + 86_400));
        assert!(parse_when("just some text", &now).is_none());
        // "in" inside the text isn't a time.
        let (t, _) = parse_when("put things in the box in 1h30m", &now).unwrap();
        assert_eq!(t, "put things in the box");
    }

    #[test]
    fn durations_and_clocks() {
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("an hour"), Some(3600));
        assert_eq!(parse_duration("2 hours and 5 minutes"), Some(7500));
        assert_eq!(parse_duration("half an hour"), Some(1800));
        assert_eq!(parse_duration("the box"), None);
        assert_eq!(parse_clock("12am"), Some((0, 0)));
        assert_eq!(parse_clock("12:30 pm"), Some((12, 30)));
        assert_eq!(parse_clock("18"), Some((18, 0)));
        assert_eq!(parse_clock("25:00"), None);
        assert_eq!(parse_clock("13pm"), None);
    }

    #[test]
    fn reminders_fire_and_repeat() {
        let s = Store::in_memory();
        let a = s.add("once", 100, None);
        s.add("every 10 min", 100, Some(10));
        s.add("later", 10_000, None);
        assert!(s.take_due(50).is_empty());
        let due = s.take_due(1_000);
        assert_eq!(due.len(), 2);
        let left = s.list();
        assert_eq!(left.len(), 2);
        assert_eq!(left[0].due, 1_300); // 100 + 600·2: missed repeats skipped
        assert!(s.cancel(a.id).is_none());
        assert_eq!(s.add_water(1), 1);
        assert_eq!(s.add_water(-5), 0);
    }
}
