//! The quest parser: turns what the user typed or said into something Workmate can do.
//!
//! These rules work with no AI key and no network. Anything they don't recognise becomes
//! [`Command::Ask`] and goes to the agent.

use crate::meeting::MeetingAction;
use crate::pomodoro::{DEFAULT_BREAK_MIN, DEFAULT_FOCUS_MIN};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Focus { minutes: u32, topic: String },
    Break { minutes: u32 },
    StopTimer,
    Note(String),
    Sticky(String),
    Todo(String),
    /// Mark the open todo best matching this text as done.
    Done(String),
    Search(String),
    Today,
    Yesterday,
    Todos,
    Help,
    /// Stop whatever the agent is doing.
    Cancel,
    /// Start the agent process again, after it stopped or to pick up a change.
    RestartAgent,
    /// Show the agent's model (`None`) or switch to one by id or by part of a saved name.
    Model(Option<String>),
    /// Show (`None`) or set the summary model; `Some("")` means the chat model, `Some("off")` none.
    Summarizer(Option<String>),
    /// Show (`None`) or set the decisions model; `Some("")` turns it off.
    Decider(Option<String>),
    /// Turn session-only auto-approval on or off.
    Yolo(bool),
    /// List, install or remove Agent Skills for the agent.
    Skill(SkillAction),
    /// List previous conversations.
    Sessions,
    /// Start a fresh conversation.
    NewSession,
    /// Start a conversation that lives on the server this device is linked to.
    NewServerSession,
    /// List the work the agents finished lately, newest first.
    Worklog,
    /// Continue a previous conversation by number, id or title.
    OpenSession(String),
    /// Listen to a call and write down what is said, stop, or say how it is going.
    Meeting(MeetingAction),
    /// Manage spaces: list, create, enter, leave, brief, configure, archive or show one.
    Space(SpaceAction),
    /// Show or set spend caps: `budget`, `budget <space>`, `budget set daily|monthly <amount|off>`.
    Budget(BudgetAction),
    /// Background jobs: queue one in a space, list them, or stop one.
    Job(JobAction),
    /// Free-form request for the agent.
    Ask(String),
    Empty,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SpaceAction {
    List,
    New { name: String, purpose: String },
    /// Make a space active (and current). Several spaces can be active at once.
    Use(String),
    /// Leave one space, or every space when `None`.
    Off(Option<String>),
    Brief { name: String, text: String },
    /// Set one override on a space: `space set <name> <key> <value>`.
    Set { name: String, key: String, value: String },
    Archive(String),
    Show(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobAction {
    /// List jobs, optionally only one space's.
    List(Option<String>),
    /// Queue a task to run in the background in a space.
    Start { space: String, goal: String },
    /// Stop a job by id prefix.
    Stop(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BudgetAction {
    /// Every space and the hub, with spend and caps.
    List,
    /// One space by name or handle, or the hub.
    Show(String),
    /// Set (or clear, with `None`) the global daily or monthly cap in USD.
    Set { monthly: bool, amount: Option<f64> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SkillAction {
    List,
    Add(String),
    Remove(String),
}

/// Splits `input` into a lowercase first word and the rest, treating `:` after the word as a space.
fn head_tail(input: &str) -> (String, &str) {
    let input = input.trim();
    let end = input.find(|c: char| c.is_whitespace() || c == ':').unwrap_or(input.len());
    let tail = input[end..].trim_start_matches(|c: char| c.is_whitespace() || c == ':');
    (input[..end].to_lowercase(), tail.trim())
}

/// Reads a leading duration such as `25`, `25m`, `25 min` or `1h`; returns minutes and the rest.
fn leading_minutes(text: &str) -> (Option<u32>, &str) {
    let text = text.trim_start();
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return (None, text);
    }
    let Ok(n) = text[..digits].parse::<u32>() else { return (None, text) };
    let rest = text[digits..].trim_start();
    for (unit, scale) in [("minutes", 1), ("minute", 1), ("mins", 1), ("min", 1), ("hours", 60), ("hour", 60), ("hrs", 60), ("hr", 60), ("h", 60), ("m", 1)] {
        if let Some(after) = rest.strip_prefix(unit) {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                return (Some(n.saturating_mul(scale)), after.trim_start());
            }
        }
    }
    // A bare number counts only when it stands alone as a word.
    if text[digits..].is_empty() || text[digits..].starts_with(char::is_whitespace) {
        (Some(n), rest)
    } else {
        (None, text)
    }
}

fn strip_word<'a>(text: &'a str, words: &[&str]) -> &'a str {
    let (head, tail) = head_tail(text);
    if words.contains(&head.as_str()) { tail } else { text.trim() }
}

pub fn parse(input: &str) -> Command {
    let input = input.trim();
    if input.is_empty() {
        return Command::Empty;
    }
    let lower = input.to_lowercase();
    match lower.trim_end_matches(['.', '!', '?']) {
        "today" | "what did i do today" | "summary" | "summarise today" | "summarize today" => return Command::Today,
        "yesterday" | "what did i do yesterday" => return Command::Yesterday,
        "todos" | "todo" | "tasks" | "what's open" | "whats open" => return Command::Todos,
        "help" | "commands" | "what can you do" => return Command::Help,
        "stop" | "stop timer" | "cancel timer" | "end pomodoro" | "stop pomodoro" => return Command::StopTimer,
        "cancel" | "abort" | "never mind" | "nevermind" => return Command::Cancel,
        "restart agent" | "restart the agent" | "start agent" | "start the agent" => return Command::RestartAgent,
        "yolo" | "yolo on" | "auto approve" | "auto-approve" | "auto approve on" | "auto-approve on" => return Command::Yolo(true),
        "yolo off" | "auto approve off" | "auto-approve off" => return Command::Yolo(false),
        "break" | "take a break" => return Command::Break { minutes: DEFAULT_BREAK_MIN },
        "sessions" | "session" | "session list" | "history" | "previous sessions" => return Command::Sessions,
        "new session" | "new chat" | "new conversation" => return Command::NewSession,
        "new server session" | "server session" | "new session on server" | "new session on the server" => return Command::NewServerSession,
        "worklog" | "work log" | "log" | "what did you get done" | "what have you done" => return Command::Worklog,
        "meeting" | "join meeting" | "join the meeting" | "join my meeting" | "start meeting" | "start the meeting" | "listen in" | "take notes" | "take meeting notes" => {
            return Command::Meeting(MeetingAction::Start(String::new()));
        }
        "meetings" | "upcoming meetings" | "next meeting" | "agenda" | "calendar" => return Command::Meeting(MeetingAction::Upcoming),
        "stop meeting" | "stop the meeting" | "end meeting" | "end the meeting" | "leave meeting" | "leave the meeting" | "stop listening" => return Command::Meeting(MeetingAction::Stop),
        _ => {}
    }
    let (head, tail) = head_tail(input);
    match head.as_str() {
        "pomodoro" | "pomo" | "focus" | "timer" => {
            let tail = strip_word(tail, &["start", "for"]);
            let (minutes, rest) = leading_minutes(tail);
            let topic = strip_word(rest, &["on", "for"]);
            // "focus" with words but no number is more likely a sentence for the agent.
            if head == "focus" && minutes.is_none() && !topic.is_empty() && !tail.to_lowercase().starts_with("on ") {
                return Command::Ask(input.to_owned());
            }
            Command::Focus { minutes: minutes.unwrap_or(DEFAULT_FOCUS_MIN), topic: topic.to_owned() }
        }
        "start" if matches!(head_tail(tail).0.as_str(), "pomodoro" | "pomo" | "focus" | "timer") => parse(tail),
        "break" => match leading_minutes(strip_word(tail, &["for"])) {
            (Some(minutes), "") => Command::Break { minutes },
            _ => Command::Ask(input.to_owned()),
        },
        "note" | "n" | "jot" if !tail.is_empty() => Command::Note(tail.to_owned()),
        "sticky" | "stick" | "pin" if !tail.is_empty() => Command::Sticky(tail.to_owned()),
        "todo" | "task" | "t" if !tail.is_empty() => Command::Todo(tail.to_owned()),
        "done" | "finished" | "complete" if !tail.is_empty() => Command::Done(tail.to_owned()),
        "find" | "search" | "recall" | "lookup" if !tail.is_empty() => Command::Search(tail.to_owned()),
        // One word only, so a question that happens to start with "model" still reaches the agent.
        "model" if tail.is_empty() => Command::Model(None),
        "model" if !tail.contains(char::is_whitespace) => Command::Model(Some(tail.to_owned())),
        "summarizer" | "summariser" if tail.is_empty() => Command::Summarizer(None),
        "summarizer" | "summariser" if matches!(tail.to_lowercase().as_str(), "default" | "chat" | "same") => Command::Summarizer(Some(String::new())),
        "summarizer" | "summariser" if matches!(tail.to_lowercase().as_str(), "off" | "none") => Command::Summarizer(Some("off".into())),
        "summarizer" | "summariser" if !tail.contains(char::is_whitespace) => Command::Summarizer(Some(tail.to_owned())),
        "decider" if tail.is_empty() => Command::Decider(None),
        "decider" if matches!(tail.to_lowercase().as_str(), "off" | "none") => Command::Decider(Some(String::new())),
        "decider" if !tail.contains(char::is_whitespace) => Command::Decider(Some(tail.to_owned())),
        "skills" | "skill" if tail.is_empty() || tail.eq_ignore_ascii_case("list") => Command::Skill(SkillAction::List),
        "skill" | "skills" if matches!(head_tail(tail).0.as_str(), "add" | "install") && !head_tail(tail).1.is_empty() => Command::Skill(SkillAction::Add(head_tail(tail).1.to_owned())),
        "skill" | "skills" if matches!(head_tail(tail).0.as_str(), "remove" | "rm" | "uninstall" | "delete") && !head_tail(tail).1.is_empty() => Command::Skill(SkillAction::Remove(head_tail(tail).1.to_owned())),
        "spaces" | "space" => {
            let (sub, rest) = head_tail(tail);
            match sub.as_str() {
                "" | "list" | "ls" => Command::Space(SpaceAction::List),
                "new" | "create" if !rest.is_empty() => {
                    // Searched in `rest` itself: lowercasing can change byte lengths, so an offset
                    // found in a lowercased copy may not be a boundary here.
                    let split = rest.char_indices().map(|(at, _)| at).find(|&at| rest.as_bytes()[at..].len() >= 5 && rest.as_bytes()[at..at + 5].eq_ignore_ascii_case(b" for "));
                    let (name, purpose) = match split {
                        Some(at) => (rest[..at].trim().to_owned(), rest[at + 5..].trim().to_owned()),
                        None => match rest.split_once(':') {
                            Some((n, p)) => (n.trim().to_owned(), p.trim().to_owned()),
                            None => (rest.trim().to_owned(), String::new()),
                        },
                    };
                    Command::Space(SpaceAction::New { name, purpose })
                }
                "use" | "on" | "open" | "enter" | "switch" if !rest.is_empty() => Command::Space(SpaceAction::Use(rest.to_owned())),
                "off" | "leave" | "exit" | "close" => Command::Space(SpaceAction::Off(if rest.is_empty() { None } else { Some(rest.to_owned()) })),
                "brief" if !rest.is_empty() => {
                    let (name, text) = if let Some((n, t)) = rest.split_once(':') {
                        (n.trim().to_owned(), t.trim().to_owned())
                    } else {
                        let (n, t) = head_tail(rest);
                        (n, t.to_owned())
                    };
                    if text.is_empty() {
                        Command::Space(SpaceAction::Show(name))
                    } else {
                        Command::Space(SpaceAction::Brief { name, text })
                    }
                }
                "set" if !rest.is_empty() => {
                    let (name, after_name) = head_tail(rest);
                    let (key, value) = head_tail(after_name);
                    if name.is_empty() || key.is_empty() || value.is_empty() {
                        Command::Ask(input.to_owned())
                    } else {
                        Command::Space(SpaceAction::Set { name, key, value: value.to_owned() })
                    }
                }
                "archive" | "delete" if !rest.is_empty() => Command::Space(SpaceAction::Archive(rest.to_owned())),
                "show" | "info" if !rest.is_empty() => Command::Space(SpaceAction::Show(rest.to_owned())),
                // A bare name after "space" enters it; only one word, so "space is tight" reaches
                // the agent. A subcommand word missing its argument is not a name.
                _ if rest.is_empty() && !SPACE_SUBCOMMANDS.contains(&sub.as_str()) => Command::Space(SpaceAction::Use(tail.trim().to_owned())),
                _ => Command::Ask(input.to_owned()),
            }
        }
        "jobs" | "job" => {
            let (sub, rest) = head_tail(tail);
            match sub.as_str() {
                "" | "list" | "ls" => Command::Job(JobAction::List(None)),
                "stop" | "cancel" | "kill" if !rest.is_empty() => Command::Job(JobAction::Stop(rest.to_owned())),
                _ if sub == "stop" || sub == "cancel" || sub == "kill" => Command::Ask(input.to_owned()),
                _ => Command::Job(JobAction::List(Some(tail.to_owned()))),
            }
        }
        // `work in <space>: <task>` or `work <space>: <task>` queues a background job. A sentence
        // without that shape goes to the agent.
        "work" => {
            let rest = strip_word(tail, &["in"]);
            match rest.split_once(':') {
                Some((space, goal)) if !space.trim().is_empty() && !goal.trim().is_empty() => Command::Job(JobAction::Start { space: space.trim().to_owned(), goal: goal.trim().to_owned() }),
                _ => Command::Ask(input.to_owned()),
            }
        }
        // Only these forms, so a request that starts with "budget" or "spend" reaches the agent.
        "spend" if tail.is_empty() => Command::Budget(BudgetAction::List),
        "budget" | "budgets" => {
            let (sub, rest) = head_tail(tail);
            match sub.as_str() {
                "" | "list" | "status" if rest.is_empty() => Command::Budget(BudgetAction::List),
                "set" if !rest.is_empty() => {
                    let (period, amount) = head_tail(rest);
                    let monthly = match period.as_str() {
                        "daily" | "day" | "today" => false,
                        "monthly" | "month" => true,
                        _ => return Command::Ask(input.to_owned()),
                    };
                    let amount = if matches!(amount.to_lowercase().as_str(), "off" | "none" | "clear" | "inherit" | "unlimited") {
                        Some(None)
                    } else {
                        match amount.trim().trim_start_matches('$').parse::<f64>() {
                            Ok(v) if v >= 0.0 => Some(Some(v)),
                            _ => return Command::Ask(input.to_owned()),
                        }
                    };
                    Command::Budget(BudgetAction::Set { monthly, amount: amount.flatten() })
                }
                // One word is a space's handle (or "hub"); anything longer is a sentence.
                _ if rest.is_empty() && sub != "set" => Command::Budget(BudgetAction::Show(tail.to_owned())),
                _ => Command::Ask(input.to_owned()),
            }
        }
        "open" | "resume" | "continue" if matches!(head_tail(tail).0.as_str(), "session" | "conversation" | "chat") && !head_tail(tail).1.is_empty() => Command::OpenSession(head_tail(tail).1.to_owned()),
        "session" if !tail.is_empty() && !tail.contains(char::is_whitespace) => Command::OpenSession(tail.to_owned()),
        // Only these forms, so a question that starts with "meeting" still reaches the agent.
        "meeting" if matches!(tail.to_lowercase().as_str(), "stop" | "end" | "done" | "leave" | "off") => Command::Meeting(MeetingAction::Stop),
        "meeting" if tail.eq_ignore_ascii_case("status") => Command::Meeting(MeetingAction::Status),
        "meeting" if matches!(head_tail(tail).0.as_str(), "start" | "join") => Command::Meeting(MeetingAction::Start(head_tail(tail).1.to_owned())),
        _ => Command::Ask(input.to_owned()),
    }
}

/// Every word that is a `space` subcommand, so none is mistaken for a space's name.
const SPACE_SUBCOMMANDS: &[&str] = &["list", "ls", "new", "create", "use", "on", "open", "enter", "switch", "off", "leave", "exit", "close", "brief", "set", "archive", "delete", "show", "info"];

/// One built-in command as the quest bar offers it while the user types.
pub struct Suggestion {
    /// What is put in the input: a whole command, or its start, ending in a space, to finish.
    pub fill: &'static str,
    /// How it is shown, with what is still to type in angle brackets.
    pub shape: &'static str,
    pub what: &'static str,
}

pub const SUGGESTIONS: &[Suggestion] = &[
    Suggestion { fill: "note: ", shape: "note: <text>", what: "Save a note in the journal" },
    Suggestion { fill: "todo: ", shape: "todo: <text>", what: "Add a todo" },
    Suggestion { fill: "todos", shape: "todos", what: "List open todos" },
    Suggestion { fill: "done ", shape: "done <words>", what: "Tick off the todo that matches" },
    Suggestion { fill: "sticky: ", shape: "sticky: <text>", what: "Pin a note beside the pet" },
    Suggestion { fill: "find ", shape: "find <words>", what: "Search the journal" },
    Suggestion { fill: "today", shape: "today", what: "What you did today" },
    Suggestion { fill: "yesterday", shape: "yesterday", what: "What you did yesterday" },
    Suggestion { fill: "worklog", shape: "worklog", what: "What the agents finished lately" },
    Suggestion { fill: "pomodoro 25 on ", shape: "pomodoro 25 on <topic>", what: "Start a focus timer" },
    Suggestion { fill: "break 5", shape: "break 5", what: "Start a break" },
    Suggestion { fill: "stop", shape: "stop", what: "Stop the timer" },
    Suggestion { fill: "cancel", shape: "cancel", what: "Stop what the agent is doing" },
    Suggestion { fill: "meeting", shape: "meeting", what: "Listen to a call and take notes" },
    Suggestion { fill: "meeting stop", shape: "meeting stop", what: "Stop listening" },
    Suggestion { fill: "meetings", shape: "meetings", what: "What the calendar holds next" },
    Suggestion { fill: "model ", shape: "model <name>", what: "Show or switch the chat model" },
    Suggestion { fill: "spaces", shape: "spaces", what: "List spaces and which are active" },
    Suggestion { fill: "space new ", shape: "space new <name> [for <purpose>]", what: "Create a space" },
    Suggestion { fill: "space use ", shape: "space use <name>", what: "Enter a space (several can be active)" },
    Suggestion { fill: "space off ", shape: "space off <name>", what: "Leave a space" },
    Suggestion { fill: "budget", shape: "budget", what: "Spend and caps for every space" },
    Suggestion { fill: "budget set daily 5", shape: "budget set daily <amount|off>", what: "Set the global daily spend cap" },
    Suggestion { fill: "jobs", shape: "jobs", what: "Background jobs and how they are going" },
    Suggestion { fill: "work in dev: ", shape: "work in <space>: <task>", what: "Run a task in a space, in the background" },
    Suggestion { fill: "sessions", shape: "sessions", what: "List previous conversations" },
    Suggestion { fill: "new session", shape: "new session", what: "Start a fresh conversation" },
    Suggestion { fill: "new server session", shape: "new server session", what: "Start a conversation that runs on your server" },
    Suggestion { fill: "open session ", shape: "open session <number>", what: "Continue a previous conversation" },
    Suggestion { fill: "skills", shape: "skills", what: "List installed skills" },
    Suggestion { fill: "skill add ", shape: "skill add <folder|name|URL>", what: "Install a skill" },
    Suggestion { fill: "yolo", shape: "yolo", what: "Approve everything without asking, until restart" },
    Suggestion { fill: "yolo off", shape: "yolo off", what: "Ask before acting again" },
    Suggestion { fill: "restart agent", shape: "restart agent", what: "Start the agent process again" },
    Suggestion { fill: "help", shape: "help", what: "The whole command list" },
];

/// The commands that what has been typed so far could become: those that start with it, while
/// it is still one short word or the start of a command. Nothing once it reads as a sentence, or
/// once a command that takes text has been begun and is being filled in.
pub fn suggest(typed: &str) -> Vec<&'static Suggestion> {
    let typed = typed.trim_start().to_lowercase();
    // A slash asks for the list itself: every command, narrowed by what follows it.
    if let Some(rest) = typed.strip_prefix('/') {
        return if rest.contains('\n') { Vec::new() } else { SUGGESTIONS.iter().filter(|s| s.fill.starts_with(rest.trim_start())).collect() };
    }
    if typed.is_empty() || typed.len() > 24 || typed.contains('\n') {
        return Vec::new();
    }
    SUGGESTIONS.iter().filter(|s| s.fill.starts_with(&typed) && s.fill != typed).take(5).collect()
}

/// The cheat sheet shown for [`Command::Help`].
pub const HELP: &str = "pomodoro 25 on <topic> · break 5 · stop\n\
cancel (stop what I am doing; Esc does the same) · restart agent\n\
note: <text> · todo: <text> · done <text> · sticky: <text>\n\
find <words> · today · yesterday · todos\n\
worklog (what I and my workers finished lately; the console's Log tab shows it in full)\n\
yolo · yolo off (approve agent actions without asking, until restart)\n\
skills · skill add <folder|name|GitHub URL> · skill remove <name> (Agent Skills the agent loads when useful)\n\
work in <space>: <task> · jobs [space] · jobs stop <id> (background jobs run in their own space, in parallel)\n\
budget · budget <space> · budget set daily <amount|off> · budget set monthly <amount|off> (spend and caps per space and in the hub)\n\
spaces · space new <name> [for <purpose>] · space use <name> · space off [name] · space brief <name>: <text> · space set <name> <key> <value> · space archive <name> (spaces keep their own journal, persona and settings; several can be active at once)\n\
sessions · open session <number> · new session (previous conversations are saved)\n\
new server session (a conversation that runs on your server, when one is linked)\n\
meeting · meeting start <title> · meeting status · meeting stop · meetings (I listen to a call and write down what is said; meetings lists what the calendar holds next)\n\
model · model <name> (show or switch the chat model)\n\
decider · decider <name> · decider off (the decisions model that finds things on screen)\n\
summarizer · summarizer <name> · summarizer default · summarizer off (the model that sums up what I did)\n\
Anything else goes to the agent.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_follow_what_is_typed_and_every_one_parses_as_its_command() {
        assert!(suggest("").is_empty());
        assert_eq!(suggest("/").len(), SUGGESTIONS.len(), "a slash lists every command");
        assert_eq!(suggest("/no").iter().map(|s| s.fill).collect::<Vec<_>>(), vec!["note: "]);
        assert_eq!(suggest("no").iter().map(|s| s.fill).collect::<Vec<_>>(), vec!["note: "]);
        assert!(suggest("to").iter().any(|s| s.fill == "todos"));
        assert!(suggest("what is still open from this morning").is_empty());
        assert!(suggest("note: call Tariro").is_empty(), "nothing once the command is being filled in");
        for s in SUGGESTIONS {
            let typed = if s.fill.ends_with(' ') { format!("{}x", s.fill) } else { s.fill.to_owned() };
            assert!(!matches!(parse(&typed), Command::Ask(_) | Command::Empty), "{} is not a command", s.fill);
        }
        assert_eq!(parse("restart agent"), Command::RestartAgent);
    }

    #[test]
    fn meeting_forms() {
        assert_eq!(parse("meeting"), Command::Meeting(MeetingAction::Start(String::new())));
        assert_eq!(parse("Join the meeting."), Command::Meeting(MeetingAction::Start(String::new())));
        assert_eq!(parse("meeting start Design review"), Command::Meeting(MeetingAction::Start("Design review".into())));
        assert_eq!(parse("meeting stop"), Command::Meeting(MeetingAction::Stop));
        assert_eq!(parse("End the meeting"), Command::Meeting(MeetingAction::Stop));
        assert_eq!(parse("meeting status"), Command::Meeting(MeetingAction::Status));
        assert_eq!(parse("meetings"), Command::Meeting(MeetingAction::Upcoming));
        assert!(matches!(parse("meeting notes from Tuesday, where are they?"), Command::Ask(_)));
    }

    fn focus(minutes: u32, topic: &str) -> Command {
        Command::Focus { minutes, topic: topic.into() }
    }

    #[test]
    fn pomodoro_forms() {
        assert_eq!(parse("pomodoro"), focus(25, ""));
        assert_eq!(parse("pomodoro 25 on the auth bug"), focus(25, "the auth bug"));
        assert_eq!(parse("Pomo 50m"), focus(50, ""));
        assert_eq!(parse("start pomodoro for 15 min on email"), focus(15, "email"));
        assert_eq!(parse("focus 1h on writing"), focus(60, "writing"));
        assert_eq!(parse("focus on writing"), focus(25, "writing"));
        assert_eq!(parse("timer 10"), focus(10, ""));
        assert_eq!(parse("pomodoro 3d printer notes"), focus(25, "3d printer notes"));
    }

    #[test]
    fn capture_forms() {
        assert_eq!(parse("note: API key rotates Friday"), Command::Note("API key rotates Friday".into()));
        assert_eq!(parse("note API key"), Command::Note("API key".into()));
        assert_eq!(parse("Sticky: call Sam at 3"), Command::Sticky("call Sam at 3".into()));
        assert_eq!(parse("todo: ship it"), Command::Todo("ship it".into()));
        assert_eq!(parse("done ship"), Command::Done("ship".into()));
        assert_eq!(parse("find api key"), Command::Search("api key".into()));
    }

    #[test]
    fn bare_words_and_recall() {
        assert_eq!(parse("  "), Command::Empty);
        assert_eq!(parse("Today?"), Command::Today);
        assert_eq!(parse("yesterday"), Command::Yesterday);
        assert_eq!(parse("todos"), Command::Todos);
        assert_eq!(parse("stop"), Command::StopTimer);
        assert_eq!(parse("cancel"), Command::Cancel);
        assert_eq!(parse("model"), Command::Model(None));
        assert_eq!(parse("decider"), Command::Decider(None));
        assert_eq!(parse("summarizer"), Command::Summarizer(None));
        assert_eq!(parse("Summariser default"), Command::Summarizer(Some(String::new())));
        assert_eq!(parse("summarizer off"), Command::Summarizer(Some("off".into())));
        assert_eq!(parse("summarizer openai/gpt-nano"), Command::Summarizer(Some("openai/gpt-nano".into())));
        assert_eq!(parse("decider jev"), Command::Decider(Some("jev".into())));
        assert_eq!(parse("Decider off"), Command::Decider(Some(String::new())));
        assert!(matches!(parse("decider models are odd, no?"), Command::Ask(_)));
        assert_eq!(parse("Model: jev"), Command::Model(Some("jev".into())));
        assert_eq!(parse("model the churn data for me"), Command::Ask("model the churn data for me".into()));
        assert_eq!(parse("yolo"), Command::Yolo(true));
        assert_eq!(parse("YOLO off"), Command::Yolo(false));
        assert_eq!(parse("skills"), Command::Skill(SkillAction::List));
        assert_eq!(parse("skill list"), Command::Skill(SkillAction::List));
        assert_eq!(parse("skill add ~/.agents/skills/hyperframes"), Command::Skill(SkillAction::Add("~/.agents/skills/hyperframes".into())));
        assert_eq!(parse("skill install code-review"), Command::Skill(SkillAction::Add("code-review".into())));
        assert_eq!(parse("skill remove code-review"), Command::Skill(SkillAction::Remove("code-review".into())));
        assert_eq!(parse("skill add https://github.com/badlogic/pi-skills"), Command::Skill(SkillAction::Add("https://github.com/badlogic/pi-skills".into())));
        assert_eq!(parse("sessions"), Command::Sessions);
        assert_eq!(parse("session list"), Command::Sessions);
        assert_eq!(parse("history"), Command::Sessions);
        assert_eq!(parse("new session"), Command::NewSession);
        assert_eq!(parse("new chat"), Command::NewSession);
        assert_eq!(parse("new server session"), Command::NewServerSession);
        assert_eq!(parse("New session on the server"), Command::NewServerSession);
        assert_eq!(parse("open session 2"), Command::OpenSession("2".into()));
        assert_eq!(parse("resume session abc-123"), Command::OpenSession("abc-123".into()));
        assert_eq!(parse("session abc-123"), Command::OpenSession("abc-123".into()));
        assert_eq!(parse("open session"), Command::Ask("open session".into()), "no query: ask the agent instead");
        assert_eq!(parse("yolo is a silly word"), Command::Ask("yolo is a silly word".into()));
        assert_eq!(parse("break"), Command::Break { minutes: 5 });
        assert_eq!(parse("break 10"), Command::Break { minutes: 10 });
        assert_eq!(parse("help"), Command::Help);
    }

    #[test]
    fn everything_else_goes_to_the_agent() {
        for text in ["what's the weather", "note", "break the build into steps", "focus groups are overrated", "noteworthy things today", "find"] {
            assert_eq!(parse(text), Command::Ask(text.into()), "{text}");
        }
    }
    #[test]
    fn space_commands_parse_but_sentences_about_space_reach_the_agent() {
        assert_eq!(parse("spaces"), Command::Space(SpaceAction::List));
        assert_eq!(parse("space list"), Command::Space(SpaceAction::List));
        assert_eq!(parse("space new Workmate Dev for the repo"), Command::Space(SpaceAction::New { name: "Workmate Dev".into(), purpose: "the repo".into() }));
        assert_eq!(parse("space new Life"), Command::Space(SpaceAction::New { name: "Life".into(), purpose: String::new() }));
        assert_eq!(parse("space use workmate-dev"), Command::Space(SpaceAction::Use("workmate-dev".into())));
        assert_eq!(parse("space dev"), Command::Space(SpaceAction::Use("dev".into())));
        assert_eq!(parse("space off dev"), Command::Space(SpaceAction::Off(Some("dev".into()))));
        assert_eq!(parse("space off"), Command::Space(SpaceAction::Off(None)));
        for leave in ["space exit", "space close", "space leave"] {
            assert_eq!(parse(leave), Command::Space(SpaceAction::Off(None)), "{leave}");
        }
        for bare in ["space new", "space use", "space create", "space switch", "space set", "space archive"] {
            assert_eq!(parse(bare), Command::Ask(bare.into()), "{bare}");
        }
        assert_eq!(parse("space is tight"), Command::Ask("space is tight".into()));
        // Lowercasing "İ" changes its byte length; the split must still land on " for ".
        assert_eq!(parse("space new İstanbul for trips"), Command::Space(SpaceAction::New { name: "İstanbul".into(), purpose: "trips".into() }));
        assert_eq!(parse("space new Ünïcödé FOR ẞtuff"), Command::Space(SpaceAction::New { name: "Ünïcödé".into(), purpose: "ẞtuff".into() }));
        assert_eq!(parse("space brief dev: keep tests green"), Command::Space(SpaceAction::Brief { name: "dev".into(), text: "keep tests green".into() }));
        assert_eq!(parse("space set dev budget 5"), Command::Space(SpaceAction::Set { name: "dev".into(), key: "budget".into(), value: "5".into() }));
        assert_eq!(parse("space set dev model claude-sonnet"), Command::Space(SpaceAction::Set { name: "dev".into(), key: "model".into(), value: "claude-sonnet".into() }));
        assert_eq!(parse("space archive dev"), Command::Space(SpaceAction::Archive("dev".into())));
        assert_eq!(parse("space info dev"), Command::Space(SpaceAction::Show("dev".into())));
        assert!(matches!(parse("space is tight this week"), Command::Ask(_)));
        assert!(matches!(parse("space new"), Command::Ask(_)));
        assert!(matches!(parse("space set dev"), Command::Ask(_)));
    }

    #[test]
    fn budget_commands_parse() {
        assert_eq!(parse("budget"), Command::Budget(BudgetAction::List));
        assert_eq!(parse("budgets"), Command::Budget(BudgetAction::List));
        assert_eq!(parse("budget workmate-dev"), Command::Budget(BudgetAction::Show("workmate-dev".into())));
        assert_eq!(parse("budget set daily 5"), Command::Budget(BudgetAction::Set { monthly: false, amount: Some(5.0) }));
        assert_eq!(parse("budget set monthly $80.50"), Command::Budget(BudgetAction::Set { monthly: true, amount: Some(80.5) }));
        assert_eq!(parse("budget set daily off"), Command::Budget(BudgetAction::Set { monthly: false, amount: None }));
        assert!(matches!(parse("budget set weekly 5"), Command::Ask(_)));
        assert!(matches!(parse("budget set daily lots"), Command::Ask(_)));
        assert_eq!(parse("spend"), Command::Budget(BudgetAction::List));
        for sentence in ["budget my time this week", "spend 20 minutes reviewing the auth PR", "budget set", "spend less"] {
            assert_eq!(parse(sentence), Command::Ask(sentence.into()), "{sentence}");
        }
    }

    #[test]
    fn background_job_commands_parse_but_plain_work_goes_to_the_agent() {
        assert_eq!(parse("jobs"), Command::Job(JobAction::List(None)));
        assert_eq!(parse("jobs workmate-dev"), Command::Job(JobAction::List(Some("workmate-dev".into()))));
        assert_eq!(parse("jobs stop 8932"), Command::Job(JobAction::Stop("8932".into())));
        assert_eq!(parse("work in workmate-dev: fix the failing test"), Command::Job(JobAction::Start { space: "workmate-dev".into(), goal: "fix the failing test".into() }));
        assert_eq!(parse("work Life: book the flights"), Command::Job(JobAction::Start { space: "Life".into(), goal: "book the flights".into() }));
        assert!(matches!(parse("work on the spaces PR"), Command::Ask(_)));
        assert!(matches!(parse("work in dev:"), Command::Ask(_)));
        assert!(matches!(parse("jobs stop"), Command::Ask(_)));
        assert!(matches!(parse("jobs kill"), Command::Ask(_)));
    }

}

