//! The focus timer as a pure state machine: the caller supplies the clock.

/// What the timer is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Focus { topic: String, started_at: i64, ends_at: i64 },
    Break { started_at: i64, ends_at: i64 },
}

/// Something that happened on a [`Pomodoro::tick`] or [`Pomodoro::stop`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A focus session ran to its end.
    FocusDone { topic: String, minutes: u32 },
    /// A focus session was stopped early after `minutes` whole minutes.
    FocusAbandoned { topic: String, minutes: u32 },
    BreakDone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pomodoro {
    pub phase: Phase,
    /// Focus sessions completed since the app started.
    pub completed: u32,
}

impl Default for Pomodoro {
    fn default() -> Self {
        Pomodoro { phase: Phase::Idle, completed: 0 }
    }
}

pub const DEFAULT_FOCUS_MIN: u32 = 25;
pub const DEFAULT_BREAK_MIN: u32 = 5;
const MAX_MIN: u32 = 180;

fn span_ms(minutes: u32) -> i64 {
    i64::from(minutes.clamp(1, MAX_MIN)) * 60_000
}

impl Pomodoro {
    /// Starts a focus session, replacing whatever was running.
    pub fn start_focus(&mut self, minutes: u32, topic: &str, now_ms: i64) {
        self.phase = Phase::Focus { topic: topic.trim().to_owned(), started_at: now_ms, ends_at: now_ms + span_ms(minutes) };
    }

    /// Starts a break, replacing whatever was running.
    pub fn start_break(&mut self, minutes: u32, now_ms: i64) {
        self.phase = Phase::Break { started_at: now_ms, ends_at: now_ms + span_ms(minutes) };
    }

    /// Stops the timer. A focus session stopped early reports how long it ran.
    pub fn stop(&mut self, now_ms: i64) -> Option<Event> {
        let event = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Focus { topic, started_at, .. } => {
                Some(Event::FocusAbandoned { topic, minutes: ((now_ms - started_at).max(0) / 60_000) as u32 })
            }
            _ => None,
        };
        event
    }

    /// Advances the clock. Returns the event if a phase just ended.
    pub fn tick(&mut self, now_ms: i64) -> Option<Event> {
        match &self.phase {
            Phase::Focus { topic, started_at, ends_at } if now_ms >= *ends_at => {
                let event = Event::FocusDone { topic: topic.clone(), minutes: ((ends_at - started_at) / 60_000) as u32 };
                self.phase = Phase::Idle;
                self.completed += 1;
                Some(event)
            }
            Phase::Break { ends_at, .. } if now_ms >= *ends_at => {
                self.phase = Phase::Idle;
                Some(Event::BreakDone)
            }
            _ => None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// Whole seconds left in the current phase, `0` when idle.
    pub fn remaining_secs(&self, now_ms: i64) -> i64 {
        match &self.phase {
            Phase::Focus { ends_at, .. } | Phase::Break { ends_at, .. } => ((ends_at - now_ms).max(0) + 999) / 1000,
            Phase::Idle => 0,
        }
    }

    /// How far through the current phase we are, `0.0..=1.0`.
    pub fn progress(&self, now_ms: i64) -> f32 {
        match &self.phase {
            Phase::Focus { started_at, ends_at, .. } | Phase::Break { started_at, ends_at } => {
                let total = (ends_at - started_at).max(1) as f32;
                ((now_ms - started_at) as f32 / total).clamp(0.0, 1.0)
            }
            Phase::Idle => 0.0,
        }
    }

    /// `MM:SS` left, or an empty string when idle.
    pub fn clock(&self, now_ms: i64) -> String {
        if !self.is_running() {
            return String::new();
        }
        let secs = self.remaining_secs(now_ms);
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_focus_session_counts_down_and_completes_once() {
        let mut p = Pomodoro::default();
        p.start_focus(25, " auth bug ", 0);
        assert_eq!(p.clock(0), "25:00");
        assert_eq!(p.clock(1), "25:00", "rounds up so the display never shows a second early");
        assert_eq!(p.clock(60_000), "24:00");
        assert_eq!(p.tick(25 * 60_000 - 1), None);
        assert_eq!(p.tick(25 * 60_000), Some(Event::FocusDone { topic: "auth bug".into(), minutes: 25 }));
        assert_eq!(p.tick(25 * 60_000 + 1), None);
        assert_eq!(p.completed, 1);
        assert!(!p.is_running());
    }

    #[test]
    fn stopping_early_reports_whole_minutes_worked() {
        let mut p = Pomodoro::default();
        p.start_focus(25, "x", 1_000);
        assert_eq!(p.stop(1_000 + 7 * 60_000 + 59_000), Some(Event::FocusAbandoned { topic: "x".into(), minutes: 7 }));
        assert_eq!(p.completed, 0);
        assert_eq!(p.stop(0), None);
    }

    #[test]
    fn breaks_end_quietly_and_minutes_are_clamped() {
        let mut p = Pomodoro::default();
        p.start_break(0, 0);
        assert_eq!(p.remaining_secs(0), 60, "zero minutes becomes one");
        assert_eq!(p.tick(60_000), Some(Event::BreakDone));
        p.start_focus(10_000, "", 0);
        assert_eq!(p.remaining_secs(0), 180 * 60);
        assert!((p.progress(90 * 60_000) - 0.5).abs() < 1e-6);
    }
}
