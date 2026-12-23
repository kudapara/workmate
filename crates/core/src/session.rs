//! The pet's brain: one place that turns input (typed, spoken, timer ticks, agent events) into
//! state changes and a list of side effects for the app to carry out.
//!
//! Nothing here touches the screen, the speaker or the agent process directly, so the whole
//! behaviour is testable: feed events in, assert on the state and the returned [`Effect`]s.

use std::collections::VecDeque;

use serde_json::{Value, json};

use crate::approval::{self, Decision, Policy};
use crate::command::{self, Command};
use crate::journal::{self, Entry, Journal, Kind};
use crate::pi::PiEvent;
use crate::pomodoro::{self, Pomodoro};
use crate::settings::Settings;

/// Who a transcript line is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Pet,
    /// Workmate itself: errors, setup hints, policy refusals.
    System,
    /// Something the agent did on the machine.
    Tool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub role: Role,
    pub text: String,
    pub at: i64,
}

/// What the agent is doing right now.
#[derive(Clone, Debug, PartialEq)]
pub enum Activity {
    Idle,
    Thinking,
    /// Running a tool; the string says which.
    Working(String),
    /// Waiting for the user to approve a tool call.
    Asking,
}

/// How the pet should look. Derived from everything else by [`Session::mood`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mood {
    Calm,
    Focused,
    Thinking,
    Alert,
    Happy,
    Sleeping,
}

/// Whether the agent sidecar can take a prompt.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentStatus {
    /// Not running; the string tells the user why and what to do.
    Off(String),
    Ready,
}

/// A tool call waiting for the user's verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingGate {
    pub request_id: String,
    pub tool: String,
    pub input: Value,
    pub summary: String,
}

/// Something the app must do on the session's behalf.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Prompt(String),
    Abort,
    AnswerGate { request_id: String, allow: bool },
    Speak(String),
    Notify { title: String, body: String },
    SaveSettings,
}

const MAX_LINES: usize = 200;
const SLEEP_AFTER_MS: i64 = 10 * 60_000;
const HAPPY_FOR_MS: i64 = 6_000;

pub struct Session {
    pub journal: Journal,
    pub settings: Settings,
    pub policy: Policy,
    pub pomodoro: Pomodoro,
    pub transcript: Vec<Line>,
    /// Reply text that has streamed in so far for the message being written.
    pub streaming: String,
    pub activity: Activity,
    pub gates: VecDeque<PendingGate>,
    pub agent: AgentStatus,
    /// Local UTC offset in seconds, for "today" and clock display.
    pub utc_offset_secs: i64,
    last_input_at: i64,
    happy_until: i64,
}

fn squash(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Session {
    pub fn new(journal: Journal, settings: Settings, workspace: std::path::PathBuf, utc_offset_secs: i64, now_ms: i64) -> Session {
        let policy = Policy { always_allow: settings.always_allow.clone(), workspace, yolo: false };
        Session {
            journal,
            settings,
            policy,
            pomodoro: Pomodoro::default(),
            transcript: Vec::new(),
            streaming: String::new(),
            activity: Activity::Idle,
            gates: VecDeque::new(),
            agent: AgentStatus::Off("The agent has not started yet.".into()),
            utc_offset_secs,
            last_input_at: now_ms,
            happy_until: 0,
        }
    }

    fn say(&mut self, role: Role, text: impl Into<String>, now_ms: i64) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.transcript.push(Line { role, text, at: now_ms });
        if self.transcript.len() > MAX_LINES {
            let extra = self.transcript.len() - MAX_LINES;
            self.transcript.drain(..extra);
        }
    }

    fn log(&mut self, kind: Kind, body: &str, meta: Value, now_ms: i64) -> Option<Entry> {
        match self.journal.add(kind, body, meta, now_ms) {
            Ok(entry) => Some(entry),
            Err(e) => {
                self.say(Role::System, format!("Could not save to the journal: {e}"), now_ms);
                None
            }
        }
    }

    /// The most recent line the pet or Workmate said, for the speech bubble.
    pub fn last_reply(&self) -> Option<&Line> {
        self.transcript.iter().rev().find(|l| matches!(l.role, Role::Pet | Role::System))
    }

    pub fn is_busy(&self) -> bool {
        self.activity != Activity::Idle
    }

    pub fn mood(&self, now_ms: i64) -> Mood {
        if !self.gates.is_empty() {
            Mood::Alert
        } else if self.is_busy() {
            Mood::Thinking
        } else if now_ms < self.happy_until {
            Mood::Happy
        } else if matches!(self.pomodoro.phase, pomodoro::Phase::Focus { .. }) {
            Mood::Focused
        } else if now_ms - self.last_input_at > SLEEP_AFTER_MS {
            Mood::Sleeping
        } else {
            Mood::Calm
        }
    }

    /// A few words on what is happening, for the status line.
    pub fn status(&self, now_ms: i64) -> String {
        match (&self.activity, &self.pomodoro.phase) {
            (Activity::Asking, _) => "AWAITING APPROVAL".into(),
            (Activity::Working(what), _) => format!("RUNNING {}", what.to_uppercase()),
            (Activity::Thinking, _) => "THINKING".into(),
            (Activity::Idle, pomodoro::Phase::Focus { .. }) => format!("FOCUS {}", self.pomodoro.clock(now_ms)),
            (Activity::Idle, pomodoro::Phase::Break { .. }) => format!("BREAK {}", self.pomodoro.clock(now_ms)),
            (Activity::Idle, pomodoro::Phase::Idle) => match self.mood(now_ms) {
                Mood::Sleeping => "RESTING".into(),
                _ => "STANDING BY".into(),
            },
        }
    }

    fn day_range(&self, now_ms: i64, days_back: i64) -> (i64, i64) {
        let start = crate::day_start_ms(now_ms, self.utc_offset_secs) - days_back * 86_400_000;
        (start, start + 86_400_000)
    }

    fn list(&self, entries: &[Entry]) -> String {
        entries
            .iter()
            .map(|e| {
                let mark = match (e.kind, e.done) {
                    (Kind::Todo, true) => "[x] ",
                    (Kind::Todo, false) => "[ ] ",
                    _ => "",
                };
                format!("{} {}{}", crate::format_clock(e.created_at, self.utc_offset_secs), mark, e.body)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn recap(&mut self, label: &str, days_back: i64, now_ms: i64) {
        let (from, to) = self.day_range(now_ms, days_back);
        match self.journal.between(from, to) {
            Ok(entries) => {
                let kept: Vec<Entry> = entries.into_iter().filter(|e| !matches!(e.kind, Kind::Reply | Kind::Action)).collect();
                let mut text = format!("{label}: {}", journal::digest(&kept));
                if !kept.is_empty() {
                    let tail = &kept[kept.len().saturating_sub(12)..];
                    text = format!("{text}\n{}", self.list(tail));
                }
                self.say(Role::Pet, text, now_ms);
            }
            Err(e) => self.say(Role::System, e.to_string(), now_ms),
        }
    }

    /// Handles something the user typed or said.
    pub fn submit(&mut self, input: &str, now_ms: i64) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.last_input_at = now_ms;
        let parsed = command::parse(input);
        if parsed == Command::Empty {
            return effects;
        }
        self.say(Role::User, input.trim(), now_ms);
        match parsed {
            Command::Empty => {}
            Command::Focus { minutes, topic } => {
                self.pomodoro.start_focus(minutes, &topic, now_ms);
                let on = if topic.is_empty() { String::new() } else { format!(" on {topic}") };
                self.say(Role::Pet, format!("Focus engaged: {} min{on}. I'll keep watch.", minutes.clamp(1, 180)), now_ms);
            }
            Command::Break { minutes } => {
                effects.extend(self.stop_timer(now_ms, false));
                self.pomodoro.start_break(minutes, now_ms);
                self.say(Role::Pet, format!("Break for {} min. Step away from the screen.", minutes.clamp(1, 180)), now_ms);
            }
            Command::StopTimer => {
                if self.pomodoro.is_running() {
                    effects.extend(self.stop_timer(now_ms, true));
                } else {
                    self.say(Role::Pet, "No timer is running.", now_ms);
                }
            }
            Command::Note(text) => {
                if self.log(Kind::Note, &text, json!({}), now_ms).is_some() {
                    self.say(Role::Pet, "Noted.", now_ms);
                }
            }
            Command::Sticky(text) => {
                if self.log(Kind::Sticky, &text, json!({}), now_ms).is_some() {
                    self.say(Role::Pet, "Pinned.", now_ms);
                }
            }
            Command::Todo(text) => {
                if self.log(Kind::Todo, &text, json!({}), now_ms).is_some() {
                    self.say(Role::Pet, "Added to your todos.", now_ms);
                }
            }
            Command::Done(text) => {
                let needle = text.to_lowercase();
                let open = self.journal.of_kind(Kind::Todo, true, 200).unwrap_or_default();
                match open.iter().find(|e| e.body.to_lowercase().contains(&needle)) {
                    Some(todo) => {
                        self.journal.set_done(&todo.id, true, now_ms).ok();
                        self.happy_until = now_ms + HAPPY_FOR_MS;
                        self.say(Role::Pet, format!("Done: {}", todo.body), now_ms);
                    }
                    None => self.say(Role::Pet, format!("I found no open todo matching \"{text}\"."), now_ms),
                }
            }
            Command::Search(text) => match self.journal.search(&text, 8) {
                Ok(found) if found.is_empty() => self.say(Role::Pet, format!("Nothing in the journal matches \"{text}\"."), now_ms),
                Ok(found) => {
                    let lines = found
                        .iter()
                        .map(|e| format!("{} {}: {}", &crate::format_stamp(e.created_at, self.utc_offset_secs)[5..], e.kind.as_str(), e.body))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.say(Role::Pet, lines, now_ms);
                }
                Err(e) => self.say(Role::System, e.to_string(), now_ms),
            },
            Command::Today => self.recap("Today", 0, now_ms),
            Command::Yesterday => self.recap("Yesterday", 1, now_ms),
            Command::Todos => {
                let open = self.journal.of_kind(Kind::Todo, true, 20).unwrap_or_default();
                if open.is_empty() {
                    self.say(Role::Pet, "No open todos.", now_ms);
                } else {
                    let text = open.iter().rev().map(|e| format!("[ ] {}", e.body)).collect::<Vec<_>>().join("\n");
                    self.say(Role::Pet, text, now_ms);
                }
            }
            Command::Help => self.say(Role::Pet, command::HELP, now_ms),
            Command::Cancel => {
                if self.is_busy() {
                    effects.extend(self.deny_all_gates(now_ms));
                    effects.push(Effect::Abort);
                    self.say(Role::Pet, "Stopping.", now_ms);
                } else {
                    self.say(Role::Pet, "Nothing to cancel.", now_ms);
                }
            }
            Command::Yolo(on) => {
                if on == self.policy.yolo {
                    self.say(Role::Pet, if on { "Yolo mode is already on." } else { "Yolo mode is already off." }, now_ms);
                } else {
                    effects.extend(self.set_yolo(on, now_ms));
                }
            }
            Command::Ask(text) => match &self.agent {
                AgentStatus::Ready => {
                    self.log(Kind::Ask, &text, json!({}), now_ms);
                    if self.activity == Activity::Idle {
                        self.activity = Activity::Thinking;
                    }
                    effects.push(Effect::Prompt(text));
                }
                AgentStatus::Off(reason) => {
                    let reason = reason.clone();
                    self.say(Role::System, format!("{reason}\nBuilt-in commands still work: type \"help\"."), now_ms);
                }
            },
        }
        effects
    }

    fn stop_timer(&mut self, now_ms: i64, announce: bool) -> Vec<Effect> {
        if let Some(pomodoro::Event::FocusAbandoned { topic, minutes }) = self.pomodoro.stop(now_ms) {
            if minutes > 0 {
                self.log(Kind::Focus, &topic, json!({"minutes": minutes, "outcome": "stopped"}), now_ms);
            }
            if announce {
                self.say(Role::Pet, format!("Timer stopped after {minutes} min."), now_ms);
            }
        } else if announce {
            self.say(Role::Pet, "Timer stopped.", now_ms);
        }
        Vec::new()
    }

    fn deny_all_gates(&mut self, now_ms: i64) -> Vec<Effect> {
        let gates: Vec<PendingGate> = self.gates.drain(..).collect();
        gates
            .into_iter()
            .map(|gate| {
                self.log(Kind::Action, &gate.summary, json!({"tool": gate.tool, "verdict": "denied"}), now_ms);
                Effect::AnswerGate { request_id: gate.request_id, allow: false }
            })
            .collect()
    }

    /// Turns session-only auto-approval on or off. Not saved: it resets when Workmate restarts.
    /// Turning it on also approves whatever is waiting. Hard refusals still apply.
    pub fn set_yolo(&mut self, on: bool, now_ms: i64) -> Vec<Effect> {
        self.last_input_at = now_ms;
        self.policy.yolo = on;
        let mut effects = Vec::new();
        if on {
            let gates: Vec<PendingGate> = self.gates.drain(..).collect();
            for gate in gates {
                self.log(Kind::Action, &gate.summary, json!({"tool": gate.tool, "verdict": "approved (session auto)"}), now_ms);
                effects.push(Effect::AnswerGate { request_id: gate.request_id, allow: true });
            }
            if self.activity == Activity::Asking {
                self.activity = Activity::Thinking;
            }
            self.say(Role::Pet, "Yolo mode on for this session: approving everything without asking. Refused commands stay refused.", now_ms);
        } else {
            self.say(Role::Pet, "Yolo mode off: I'll ask again.", now_ms);
        }
        effects
    }

    /// The user answered the approval at the front of the queue. `always` also puts a shell
    /// command on the always-allow list.
    pub fn resolve_gate(&mut self, allow: bool, always: bool, now_ms: i64) -> Vec<Effect> {
        self.last_input_at = now_ms;
        let Some(gate) = self.gates.pop_front() else { return Vec::new() };
        let mut effects = Vec::new();
        if allow && always {
            if let Some(command) = gate.input.get("command").and_then(Value::as_str).map(squash).filter(|c| !c.is_empty()) {
                if !self.settings.always_allow.contains(&command) {
                    self.settings.always_allow.push(command);
                    self.policy.always_allow = self.settings.always_allow.clone();
                    effects.push(Effect::SaveSettings);
                }
            }
        }
        let verdict = if allow { "approved" } else { "denied" };
        self.log(Kind::Action, &gate.summary, json!({"tool": gate.tool, "verdict": verdict}), now_ms);
        if !allow {
            self.say(Role::System, format!("Declined: {}", gate.summary), now_ms);
        }
        effects.push(Effect::AnswerGate { request_id: gate.request_id, allow });
        if self.gates.is_empty() && self.activity == Activity::Asking {
            self.activity = Activity::Thinking;
        }
        effects
    }

    /// Handles one event from the agent.
    pub fn on_agent(&mut self, event: PiEvent, now_ms: i64) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            PiEvent::AgentStart => {
                self.activity = Activity::Thinking;
                self.streaming.clear();
            }
            PiEvent::TextDelta(delta) => self.streaming.push_str(&delta),
            PiEvent::MessageEnd { text, error } => {
                self.streaming.clear();
                let text = text.trim().to_owned();
                if !text.is_empty() {
                    self.log(Kind::Reply, &text, json!({}), now_ms);
                    self.say(Role::Pet, text.clone(), now_ms);
                    if self.settings.speak {
                        effects.push(Effect::Speak(text));
                    }
                }
                if let Some(error) = error {
                    self.say(Role::System, format!("The model request failed: {error}"), now_ms);
                }
            }
            PiEvent::ToolStart { tool, args, .. } => {
                if self.gates.is_empty() {
                    self.activity = Activity::Working(tool.clone());
                }
                if !tool.starts_with("mcp__workmate__") {
                    self.say(Role::Tool, approval::describe(&tool, &args), now_ms);
                }
            }
            PiEvent::ToolEnd { tool, is_error, output, .. } => {
                if self.gates.is_empty() {
                    self.activity = Activity::Thinking;
                }
                if is_error && !tool.starts_with("mcp__workmate__") {
                    let first = output.lines().next().unwrap_or("").trim();
                    let first: String = first.chars().take(140).collect();
                    self.say(Role::Tool, format!("{tool} did not complete{}", if first.is_empty() { String::new() } else { format!(": {first}") }), now_ms);
                }
            }
            PiEvent::Settled { .. } => {
                effects.extend(self.deny_all_gates(now_ms));
                self.activity = Activity::Idle;
                self.streaming.clear();
            }
            PiEvent::Gate { request_id, tool, input } => {
                let summary = approval::describe(&tool, &input);
                match self.policy.decide(&tool, &input) {
                    Decision::Allow => {
                        if self.policy.allowed_by_yolo(&tool, &input) {
                            // Nobody was asked, so the journal is the only record of what ran.
                            self.log(Kind::Action, &summary, json!({"tool": tool, "verdict": "approved (session auto)"}), now_ms);
                        }
                        effects.push(Effect::AnswerGate { request_id, allow: true });
                    }
                    Decision::Deny => {
                        self.log(Kind::Action, &summary, json!({"tool": tool, "verdict": "refused by policy"}), now_ms);
                        self.say(Role::System, format!("Refused by safety policy: {summary}"), now_ms);
                        effects.push(Effect::AnswerGate { request_id, allow: false });
                    }
                    Decision::Ask => {
                        effects.push(Effect::Notify { title: "Workmate needs your approval".into(), body: summary.clone() });
                        self.gates.push_back(PendingGate { request_id, tool, input, summary });
                        self.activity = Activity::Asking;
                    }
                }
            }
            PiEvent::Notify { message, .. } => self.say(Role::System, message, now_ms),
            PiEvent::CommandFailed { command, error } => {
                if command == "prompt" {
                    self.activity = Activity::Idle;
                }
                self.say(Role::System, format!("The agent rejected \"{command}\": {error}"), now_ms);
            }
            PiEvent::Diagnostic(_) => {}
            PiEvent::Exited(code) => {
                self.gates.clear();
                self.activity = Activity::Idle;
                self.streaming.clear();
                let code = code.map(|c| format!(" (exit code {c})")).unwrap_or_default();
                self.agent = AgentStatus::Off(format!("The agent process stopped{code}. Restart Workmate to bring it back."));
            }
        }
        effects
    }

    /// Advances timers and picks up requests left by the agent's MCP tools. Returns the effects
    /// and whether anything visible changed.
    pub fn tick(&mut self, now_ms: i64) -> (Vec<Effect>, bool) {
        let mut effects = Vec::new();
        let mut changed = false;
        match self.pomodoro.tick(now_ms) {
            Some(pomodoro::Event::FocusDone { topic, minutes }) => {
                self.log(Kind::Focus, &topic, json!({"minutes": minutes, "outcome": "completed"}), now_ms);
                self.happy_until = now_ms + HAPPY_FOR_MS;
                let what = if topic.is_empty() { String::new() } else { format!(" on {topic}") };
                let text = format!("Focus complete: {minutes} min{what}. Take a break.");
                self.say(Role::Pet, text.clone(), now_ms);
                effects.push(Effect::Notify { title: "Focus complete".into(), body: text.clone() });
                if self.settings.speak {
                    effects.push(Effect::Speak(text));
                }
                changed = true;
            }
            Some(pomodoro::Event::BreakDone) => {
                let text = "Break is over. Ready when you are.";
                self.say(Role::Pet, text, now_ms);
                effects.push(Effect::Notify { title: "Break over".into(), body: text.into() });
                changed = true;
            }
            _ => {}
        }
        for request in self.journal.take_requests().unwrap_or_default() {
            changed = true;
            match request.action.as_str() {
                "pomodoro_start" => {
                    let minutes = request.payload.get("minutes").and_then(Value::as_u64).unwrap_or(25) as u32;
                    let topic = request.payload.get("topic").and_then(Value::as_str).unwrap_or("");
                    self.pomodoro.start_focus(minutes, topic, now_ms);
                }
                "pomodoro_stop" => {
                    self.stop_timer(now_ms, false);
                }
                _ => {}
            }
        }
        (effects, changed)
    }

    /// Open sticky notes, oldest first.
    pub fn stickies(&self) -> Vec<Entry> {
        let mut notes = self.journal.of_kind(Kind::Sticky, true, 12).unwrap_or_default();
        notes.reverse();
        notes
    }

    /// Dismisses a sticky note.
    pub fn dismiss_sticky(&mut self, id: &str, now_ms: i64) {
        self.journal.set_done(id, true, now_ms).ok();
    }
}

/// What Workmate adds to the agent's system prompt.
pub fn persona(pet_name: &str, pet_animal: &str) -> String {
    format!(
        "You are {pet_name}, a {pet_animal} who lives on the user's desktop as their workmate. \
You are calm, capable and brief: your replies appear in a small heads-up panel and may be read aloud, \
so answer in one to three short sentences of plain text, with no markdown, headings or code fences \
unless the user asks for detail. \
You have the user's work journal through the workmate tools: search it before answering questions about \
what they did, noted or planned, and save things there when they ask you to remember something. \
You can also read files and run commands on this machine. Every action is checked by the user's \
approval policy; if one is declined, do not retry it or route around it. Say what you wanted to do and ask. \
Never claim you did something you did not do."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 20_000 * 86_400_000 + 9 * 3_600_000; // 09:00 UTC

    fn session() -> Session {
        let mut s = Session::new(Journal::in_memory().unwrap(), Settings::default(), "/data/ws".into(), 0, T0);
        s.agent = AgentStatus::Ready;
        s
    }

    fn last(s: &Session) -> &str {
        &s.transcript.last().unwrap().text
    }

    #[test]
    fn capture_and_recall_without_any_agent() {
        let mut s = session();
        s.agent = AgentStatus::Off("No key.".into());
        assert!(s.submit("note: API key rotates Friday", T0).is_empty());
        assert_eq!(last(&s), "Noted.");
        s.submit("todo: renew the key", T0 + 1);
        s.submit("find api key", T0 + 2);
        assert!(last(&s).ends_with("note: API key rotates Friday"), "{}", last(&s));
        s.submit("todos", T0 + 3);
        assert_eq!(last(&s), "[ ] renew the key");
        s.submit("done renew", T0 + 4);
        assert_eq!(last(&s), "Done: renew the key");
        assert_eq!(s.mood(T0 + 5), Mood::Happy);
        s.submit("todos", T0 + 6);
        assert_eq!(last(&s), "No open todos.");
        s.submit("today", T0 + 7);
        assert!(last(&s).starts_with("Today: 1 note(s) · 1 todo(s)\n09:00 API key rotates Friday\n09:00 [x] renew the key"), "{}", last(&s));
        s.submit("yesterday", T0 + 8);
        assert_eq!(last(&s), "Yesterday: Nothing logged yet.");
    }

    #[test]
    fn asking_without_an_agent_explains_instead_of_failing_silently() {
        let mut s = session();
        s.agent = AgentStatus::Off("Add an API key in Settings.".into());
        assert!(s.submit("summarise my week", T0).is_empty());
        assert!(last(&s).starts_with("Add an API key in Settings."));
        assert_eq!(s.activity, Activity::Idle);
    }

    #[test]
    fn a_question_goes_to_the_agent_and_the_reply_is_journaled_and_spoken() {
        let mut s = session();
        s.settings.speak = true;
        assert_eq!(s.submit("what is open from Monday?", T0), vec![Effect::Prompt("what is open from Monday?".into())]);
        assert_eq!(s.activity, Activity::Thinking);
        assert_eq!(s.mood(T0), Mood::Thinking);
        s.on_agent(PiEvent::AgentStart, T0);
        s.on_agent(PiEvent::TextDelta("Two ".into()), T0);
        s.on_agent(PiEvent::TextDelta("things.".into()), T0);
        assert_eq!(s.streaming, "Two things.");
        let effects = s.on_agent(PiEvent::MessageEnd { text: "Two things.\n".into(), error: None }, T0 + 5);
        assert_eq!(effects, vec![Effect::Speak("Two things.".into())]);
        assert_eq!(s.streaming, "");
        s.on_agent(PiEvent::Settled { aborted: false }, T0 + 6);
        assert_eq!(s.activity, Activity::Idle);
        let kinds: Vec<Kind> = s.journal.recent(5).unwrap().iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![Kind::Reply, Kind::Ask]);
    }

    #[test]
    fn safe_tool_calls_pass_and_risky_ones_wait_for_the_user() {
        let mut s = session();
        s.submit("tidy my downloads", T0);
        let read = PiEvent::Gate { request_id: "g1".into(), tool: "ls".into(), input: json!({"path": "."}) };
        assert_eq!(s.on_agent(read, T0), vec![Effect::AnswerGate { request_id: "g1".into(), allow: true }]);
        let risky = PiEvent::Gate { request_id: "g2".into(), tool: "bash".into(), input: json!({"command": "rm  old.zip"}) };
        let effects = s.on_agent(risky, T0);
        assert_eq!(effects, vec![Effect::Notify { title: "Workmate needs your approval".into(), body: "bash: rm  old.zip".into() }]);
        assert_eq!(s.activity, Activity::Asking);
        assert_eq!(s.mood(T0), Mood::Alert);
        assert_eq!(s.status(T0), "AWAITING APPROVAL");

        let effects = s.resolve_gate(true, true, T0 + 1);
        assert_eq!(effects, vec![Effect::SaveSettings, Effect::AnswerGate { request_id: "g2".into(), allow: true }]);
        assert!(s.settings.always_allow.contains(&"rm old.zip".to_owned()));
        assert_eq!(s.activity, Activity::Thinking);
        let again = PiEvent::Gate { request_id: "g3".into(), tool: "bash".into(), input: json!({"command": "rm old.zip"}) };
        assert_eq!(s.on_agent(again, T0 + 2), vec![Effect::AnswerGate { request_id: "g3".into(), allow: true }], "now on the allow list");
        let action = &s.journal.of_kind(Kind::Action, false, 1).unwrap()[0];
        assert_eq!(action.meta["verdict"], "approved");
    }

    #[test]
    fn yolo_mode_approves_this_session_only_and_clears_pending_gates() {
        let mut s = session();
        s.submit("do the thing", T0);
        s.on_agent(PiEvent::Gate { request_id: "g1".into(), tool: "bash".into(), input: json!({"command": "make deploy"}) }, T0);
        assert_eq!(s.gates.len(), 1);
        let effects = s.set_yolo(true, T0 + 1);
        assert_eq!(effects, vec![Effect::AnswerGate { request_id: "g1".into(), allow: true }]);
        assert!(s.gates.is_empty());
        assert_eq!(s.activity, Activity::Thinking);
        assert!(!s.settings.always_allow.contains(&"make deploy".to_owned()), "not added to the saved allow list");
        let next = PiEvent::Gate { request_id: "g2".into(), tool: "bash".into(), input: json!({"command": "rm old.zip"}) };
        assert_eq!(s.on_agent(next, T0 + 2), vec![Effect::AnswerGate { request_id: "g2".into(), allow: true }]);
        let logged = &s.journal.of_kind(Kind::Action, false, 1).unwrap()[0];
        assert_eq!((logged.body.as_str(), logged.meta["verdict"].as_str()), ("bash: rm old.zip", Some("approved (session auto)")), "unattended actions are on record");
        let before = s.journal.of_kind(Kind::Action, false, 50).unwrap().len();
        let free = PiEvent::Gate { request_id: "g2b".into(), tool: "bash".into(), input: json!({"command": "git status"}) };
        s.on_agent(free, T0 + 2);
        assert_eq!(s.journal.of_kind(Kind::Action, false, 50).unwrap().len(), before, "calls that never ask are not logged");
        s.submit("yolo off", T0 + 2);
        assert!(!s.policy.yolo);
        s.submit("yolo", T0 + 2);
        assert!(s.policy.yolo);
        let wipe = PiEvent::Gate { request_id: "g3".into(), tool: "bash".into(), input: json!({"command": "rm -rf /"}) };
        assert_eq!(s.on_agent(wipe, T0 + 3), vec![Effect::AnswerGate { request_id: "g3".into(), allow: false }], "hard refusals stay");
        assert_eq!(s.set_yolo(false, T0 + 4), vec![]);
        let after = PiEvent::Gate { request_id: "g4".into(), tool: "bash".into(), input: json!({"command": "rm old.zip"}) };
        assert_eq!(s.on_agent(after, T0 + 5).len(), 1);
        assert_eq!(s.gates.len(), 1, "asks again once yolo is off");
        assert_eq!(s.policy.yolo, false);
    }

    #[test]
    fn declining_blocks_the_call_and_policy_refusals_never_ask() {
        let mut s = session();
        s.submit("clean up", T0);
        s.on_agent(PiEvent::Gate { request_id: "g1".into(), tool: "write".into(), input: json!({"path": "/etc/hosts"}) }, T0);
        assert_eq!(s.resolve_gate(false, false, T0), vec![Effect::AnswerGate { request_id: "g1".into(), allow: false }]);
        assert_eq!(last(&s), "Declined: write: /etc/hosts");
        let wipe = PiEvent::Gate { request_id: "g2".into(), tool: "bash".into(), input: json!({"command": "rm -rf /"}) };
        assert_eq!(s.on_agent(wipe, T0), vec![Effect::AnswerGate { request_id: "g2".into(), allow: false }]);
        assert!(s.gates.is_empty());
        assert!(last(&s).starts_with("Refused by safety policy"));
        assert!(s.resolve_gate(true, false, T0).is_empty(), "nothing pending, nothing approved");
    }

    #[test]
    fn cancel_denies_pending_approvals_then_aborts() {
        let mut s = session();
        s.submit("do the thing", T0);
        s.on_agent(PiEvent::Gate { request_id: "g1".into(), tool: "bash".into(), input: json!({"command": "make deploy"}) }, T0);
        let effects = s.submit("cancel", T0 + 1);
        assert_eq!(effects, vec![Effect::AnswerGate { request_id: "g1".into(), allow: false }, Effect::Abort]);
        s.on_agent(PiEvent::Settled { aborted: true }, T0 + 2);
        assert_eq!(s.activity, Activity::Idle);
        s.submit("cancel", T0 + 3);
        assert_eq!(last(&s), "Nothing to cancel.");
    }

    #[test]
    fn a_focus_session_runs_completes_and_lands_in_the_journal() {
        let mut s = session();
        s.submit("pomodoro 25 on the auth bug", T0);
        assert_eq!(s.mood(T0), Mood::Focused);
        assert_eq!(s.status(T0 + 60_000), "FOCUS 24:00");
        assert_eq!(s.tick(T0 + 60_000), (vec![], false));
        let (effects, changed) = s.tick(T0 + 25 * 60_000);
        assert!(changed);
        assert_eq!(effects.len(), 1);
        assert!(matches!(&effects[0], Effect::Notify { title, .. } if title == "Focus complete"));
        let focus = &s.journal.of_kind(Kind::Focus, false, 1).unwrap()[0];
        assert_eq!((focus.body.as_str(), focus.meta["minutes"].as_i64()), ("the auth bug", Some(25)));
        assert_eq!(s.mood(T0 + 25 * 60_000 + 1), Mood::Happy);
    }

    #[test]
    fn stopping_early_logs_the_minutes_worked() {
        let mut s = session();
        s.submit("pomodoro", T0);
        s.submit("stop", T0 + 10 * 60_000);
        assert_eq!(last(&s), "Timer stopped after 10 min.");
        assert_eq!(s.journal.of_kind(Kind::Focus, false, 1).unwrap()[0].meta["outcome"], "stopped");
        s.submit("stop", T0 + 11 * 60_000);
        assert_eq!(last(&s), "No timer is running.");
    }

    #[test]
    fn the_agent_can_start_the_timer_through_the_journal_inbox() {
        let mut s = session();
        s.journal.push_request("pomodoro_start", json!({"minutes": 15, "topic": "review"}), T0).unwrap();
        let (_, changed) = s.tick(T0);
        assert!(changed);
        assert_eq!(s.status(T0), "FOCUS 15:00");
        s.journal.push_request("pomodoro_stop", json!({}), T0).unwrap();
        s.tick(T0 + 1);
        assert!(!s.pomodoro.is_running());
    }

    #[test]
    fn the_pet_sleeps_when_left_alone_and_wakes_on_input() {
        let mut s = session();
        assert_eq!(s.mood(T0 + 60_000), Mood::Calm);
        assert_eq!(s.mood(T0 + 11 * 60_000), Mood::Sleeping);
        assert_eq!(s.status(T0 + 11 * 60_000), "RESTING");
        s.submit("help", T0 + 11 * 60_000);
        assert_eq!(s.mood(T0 + 11 * 60_000 + 1), Mood::Calm);
    }

    #[test]
    fn stickies_show_until_dismissed_and_an_agent_exit_is_reported() {
        let mut s = session();
        s.submit("sticky: call Sam at 3", T0);
        s.submit("sticky: stand-up moved", T0 + 1);
        let notes = s.stickies();
        assert_eq!(notes.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(), ["call Sam at 3", "stand-up moved"]);
        s.dismiss_sticky(&notes[0].id, T0 + 2);
        assert_eq!(s.stickies().len(), 1);
        s.on_agent(PiEvent::Exited(Some(1)), T0 + 3);
        assert!(matches!(&s.agent, AgentStatus::Off(reason) if reason.contains("exit code 1")));
    }
}
