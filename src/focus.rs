//! The focus timer (Pomodoro, plan.md 11.2): work, short breaks and a
//! long break every few rounds. Pure state; the notch drives it once a
//! second and shows it.

/// From the AI's tools to the notch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Start(Option<u32>),
    Stop,
    PauseResume,
    Skip,
    /// A note was added to the quick log.
    LogChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Work,
    ShortBreak,
    LongBreak,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Work => "Focus",
            Phase::ShortBreak => "Short break",
            Phase::LongBreak => "Long break",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Minutes.
    pub work: u32,
    pub short_break: u32,
    pub long_break: u32,
    /// A long break after this many focus rounds.
    pub rounds: u32,
    /// Start the next focus round by itself after a break.
    pub auto_start_work: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { work: 25, short_break: 5, long_break: 15, rounds: 4, auto_start_work: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Stopped,
    /// `until` and `total` in seconds (unix / length).
    Running { phase: Phase, until: i64, total: i64 },
    Paused { phase: Phase, left: i64, total: i64 },
}

/// A phase ended (by time or skipped).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switch {
    pub finished: Phase,
    pub next: Phase,
    /// Seconds of the finished phase that were actually spent.
    pub spent: i64,
    /// The next phase waits for a click.
    pub waiting: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Focus {
    pub state: State,
    pub settings: Settings,
    /// Focus rounds finished since starting.
    pub rounds_done: u32,
}

/// What the notch shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub phase: Phase,
    pub left: i64,
    /// 0 → 1 as the phase runs.
    pub progress: f64,
    pub paused: bool,
}

impl Focus {
    pub fn new(settings: Settings) -> Self {
        Focus { state: State::Stopped, settings, rounds_done: 0 }
    }

    fn length(&self, phase: Phase) -> i64 {
        i64::from(match phase {
            Phase::Work => self.settings.work,
            Phase::ShortBreak => self.settings.short_break,
            Phase::LongBreak => self.settings.long_break,
        }.max(1))
            * 60
    }

    /// Starts a focus round (`minutes` overrides its length once).
    pub fn start(&mut self, now: i64, minutes: Option<u32>) {
        let total = minutes.map_or(self.length(Phase::Work), |m| i64::from(m.clamp(1, 600)) * 60);
        self.state = State::Running { phase: Phase::Work, until: now + total, total };
    }

    pub fn pause(&mut self, now: i64) {
        if let State::Running { phase, until, total } = self.state {
            self.state = State::Paused { phase, left: (until - now).max(1), total };
        }
    }

    pub fn resume(&mut self, now: i64) {
        if let State::Paused { phase, left, total } = self.state {
            self.state = State::Running { phase, until: now + left, total };
        }
    }

    pub fn stop(&mut self) {
        self.state = State::Stopped;
        self.rounds_done = 0;
    }

    /// Ends the current phase now.
    pub fn skip(&mut self, now: i64) -> Option<Switch> {
        match self.state {
            State::Running { phase, until, total } => Some(self.switch(now, phase, total - (until - now).max(0))),
            State::Paused { phase, left, total } => Some(self.switch(now, phase, total - left)),
            State::Stopped => None,
        }
    }

    /// Call every second; returns the switch when a phase runs out.
    pub fn tick(&mut self, now: i64) -> Option<Switch> {
        match self.state {
            State::Running { phase, until, total } if now >= until => Some(self.switch(now, phase, total)),
            _ => None,
        }
    }

    fn switch(&mut self, now: i64, finished: Phase, spent: i64) -> Switch {
        let next = match finished {
            Phase::Work => {
                self.rounds_done += 1;
                if self.rounds_done.is_multiple_of(self.settings.rounds.max(1)) { Phase::LongBreak } else { Phase::ShortBreak }
            }
            _ => Phase::Work,
        };
        let total = self.length(next);
        let waiting = next == Phase::Work && !self.settings.auto_start_work;
        self.state = if waiting {
            State::Paused { phase: next, left: total, total }
        } else {
            State::Running { phase: next, until: now + total, total }
        };
        Switch { finished, next, spent: spent.max(0), waiting }
    }

    pub fn display(&self, now: i64) -> Option<Display> {
        let (phase, left, total, paused) = match self.state {
            State::Stopped => return None,
            State::Running { phase, until, total } => (phase, (until - now).max(0), total, false),
            State::Paused { phase, left, total } => (phase, left, total, true),
        };
        Some(Display { phase, left, progress: 1.0 - left as f64 / total.max(1) as f64, paused })
    }
}

/// "24:05", or "1:04:05" past an hour.
pub fn mmss(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_and_breaks() {
        let mut f = Focus::new(Settings { work: 25, short_break: 5, long_break: 15, rounds: 2, auto_start_work: false });
        f.start(0, None);
        assert_eq!(f.display(60).unwrap().left, 24 * 60);
        assert_eq!(f.tick(100), None);
        let s = f.tick(1500).unwrap();
        assert_eq!((s.finished, s.next, s.spent, s.waiting), (Phase::Work, Phase::ShortBreak, 1500, false));
        // The break runs out; the next round waits for a click.
        let s = f.tick(1500 + 300).unwrap();
        assert!(s.waiting && s.next == Phase::Work);
        assert!(f.display(5000).unwrap().paused);
        f.resume(2000);
        // Second round done: a long break.
        assert_eq!(f.tick(2000 + 1500).unwrap().next, Phase::LongBreak);
    }

    #[test]
    fn pause_skip_and_custom_length() {
        let mut f = Focus::new(Settings::default());
        f.start(0, Some(50));
        f.pause(600);
        assert_eq!(f.display(9999).unwrap().left, 2400); // paused: time stands still
        f.resume(1000);
        assert_eq!(f.display(1000).unwrap().left, 2400);
        let s = f.skip(1100).unwrap();
        assert_eq!(s.spent, 700);
        f.stop();
        assert_eq!(f.display(0), None);
        assert_eq!(mmss(65), "1:05");
        assert_eq!(mmss(3725), "1:02:05");
    }
}
