//! What you see: the companion overlay (pet, quest bar, stickies) and the console window
//! (conversation, journal, setup). Both are views of the same [`Hub`] session.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Arc;

use rune::{Color, Cx, Drag, El, Key, KeyEvent, Phase, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};
use workmate_core::journal::{Entry, Kind};
use workmate_core::roam::{Gait, Roam, Wish};
use workmate_core::progress::Step;
use workmate_core::session::{AgentStatus, Line, Mood, PendingGate, Role, Session};
use workmate_core::worklog::{self, Nature, Outcome, Section};
use workmate_core::{command, format_clock, now_ms, pomodoro, settings};

use crate::hub::{self, Hub};
use crate::pet::sprite;
use crate::sprite::Pose;
use crate::theme::{self, button, dim, ink, label, panel, rule};
use crate::totems;

/// How long the pet's last words stay in the speech bubble while the quest bar is closed, at
/// minimum. Longer messages stay longer: see [`bubble_ms`].
pub const BUBBLE_MS: i64 = 9_000;

/// How long a particular line stays in the speech bubble: 9 seconds plus 50 ms per character,
/// up to 2 minutes, so a long reply can be read and scrolled before it fades.
pub fn bubble_ms(l: &Line) -> i64 {
    (BUBBLE_MS + l.text.chars().count() as i64 * 50).min(120_000)
}
/// Screen points per art pixel.
const SPRITE_SCALE: f32 = 3.0;
/// The pet's box on screen.
pub const PET_BOX: [f32; 2] = [crate::sprite::W as f32 * SPRITE_SCALE, crate::sprite::H as f32 * SPRITE_SCALE];
/// Default width of the column of panels that follows the pet, and the range it can be resized to.
const PANEL_W: f32 = 400.0;
const PANEL_MIN_W: f32 = 320.0;
const PANEL_MAX_W: f32 = 960.0;
/// Default height of the quest bar's scrolling conversation, and its range.
const TRANSCRIPT_H: f32 = 300.0;
const TRANSCRIPT_MIN_H: f32 = 120.0;
const TRANSCRIPT_MAX_H: f32 = 720.0;
pub const CONSOLE_SIZE: (f32, f32) = (900.0, 720.0);
/// The smallest the console window can be resized to.
pub const CONSOLE_MIN_SIZE: (f32, f32) = (760.0, 520.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Every pet in every pose, for checking the art.
    Sheet,
    /// The always-on-top overlay in the corner of the screen.
    Companion,
    /// The ordinary window.
    Console,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    /// The conversation.
    Link,
    /// The work log: what the agents finished, newest first.
    Log,
    Journal,
    Spaces,
    Agents,
    Sessions,
    Skills,
    Setup,
}

/// Which journal entries the Journal tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    All,
    Notes,
    Todos,
    Stickies,
    Focus,
    /// Questions, answers and what the agent did.
    Agent,
}

impl Shelf {
    fn holds(self, kind: Kind) -> bool {
        match self {
            Shelf::All => true,
            Shelf::Notes => kind == Kind::Note,
            Shelf::Todos => kind == Kind::Todo,
            Shelf::Stickies => kind == Kind::Sticky,
            Shelf::Focus => kind == Kind::Focus,
            Shelf::Agent => matches!(kind, Kind::Ask | Kind::Reply | Kind::Action | Kind::Work),
        }
    }
}

/// The key of the work line for the turn still running, in [`Ui::expanded`].
const LIVE_WORK: i64 = -1;
/// How long the speech bubble stays after the pointer leaves it.
const BUBBLE_GRACE_MS: i64 = 4_000;

pub struct Ui {
    pub hub: Arc<Hub>,
    pub surface: Surface,
    pub tab: Tab,
    /// Whether the quest bar beside the pet is open.
    pub open: bool,
    pub input: TextEdit,
    pub key_input: TextEdit,
    pub model_input: TextEdit,
    pub decider_input: TextEdit,
    pub summary_input: TextEdit,
    pub skill_input: TextEdit,
    /// Spaces tab: new-space name, the selected space and its editor fields.
    pub space_input: TextEdit,
    pub space_selected: Option<String>,
    pub space_brief: TextEdit,
    pub space_pet_name: TextEdit,
    pub space_color: TextEdit,
    pub space_greeting: TextEdit,
    pub space_budget_daily: TextEdit,
    pub space_budget_monthly: TextEdit,
    pub space_model: TextEdit,
    pub space_key: TextEdit,
    /// Global budget caps in the Spaces tab.
    pub budget_daily_input: TextEdit,
    pub budget_monthly_input: TextEdit,
    /// Setup: a key stored under a name for spaces to use.
    pub named_key_name: TextEdit,
    pub named_key_secret: TextEdit,
    /// What is being looked for in the Journal and Sessions tabs.
    pub journal_input: TextEdit,
    pub session_input: TextEdit,
    /// Setup: the server's address as typed, the code it gave for this device, and what came
    /// of the last try.
    pub server_input: TextEdit,
    pub invite_input: TextEdit,
    pub server_said: String,
    pub shelf: Shelf,
    /// Which work the Log tab shows: all of it, or one kind.
    pub log_shelf: Option<Nature>,
    /// When the work log had last been looked at as the Log tab was opened: what ended after
    /// this is under "Since you last looked" for as long as the tab stays open.
    pub log_seen: i64,
    /// Entries of the work log opened to show the turns that went into them, by thread id; and
    /// the turns among those opened to show their steps and the reply, by id.
    pub open_threads: HashSet<String>,
    pub open_work: HashSet<String>,
    /// Work lines opened to show their steps, by the line's time ([`LIVE_WORK`] for the turn running).
    pub expanded: HashSet<i64>,
    /// Finished workers whose conversation is shown in the Agents tab.
    pub open_agents: HashSet<String>,
    /// Whether the approval card shows its less usual answers.
    pub gate_more: bool,
    /// Whether the saved models are offered under the input.
    pub model_menu: bool,
    /// The earlier request brought back with the Up key: which one, counted from the newest, and its words.
    recalled: Option<(usize, String)>,
    /// The pointer is on the speech bubble, so it stays; and until when it stays after that.
    bubble_held: bool,
    bubble_grace: i64,
    /// Feedback from the last Setup or skill action.
    pub setup_note: String,
    /// What was wrong with the last global cap typed on the Spaces tab, if anything.
    pub budget_note: String,
    /// The same for the summary and decisions models, which sit in their own section.
    pub models_note: String,
    pub skills_note: String,
    /// Bumped by the hub to request a redraw.
    pub rev: u64,
    /// Where the pet is on the desktop and what it is doing.
    pub roam: Roam,
    /// The overlay's size, noted by the view for the roaming step.
    pub bounds: Cell<[f32; 2]>,
    /// Width of the quest bar (and long-text bubble) in points; dragged wider or narrower.
    pub panel_w: f32,
    /// Height of the quest bar's scrolling conversation in points; dragged taller or shorter.
    pub transcript_h: f32,
    /// Where the pet was when the pointer went down on it.
    grab_from: [f32; 2],
    /// Whether this press has turned into a drag.
    dragging: bool,
    /// Panel width and transcript height when a resize drag started.
    resize_from: [f32; 2],
}

impl Ui {
    pub fn new(hub: Arc<Hub>, surface: Surface) -> Ui {
        let model = hub.session().settings.model.clone();
        let decider = hub.session().settings.decision_model.clone();
        let summary = hub.session().settings.summary_model.clone();
        let (daily_budget, monthly_budget) = {
            let s = hub.session();
            (s.settings.daily_budget_usd, s.settings.monthly_budget_usd)
        };
        let server = shown_address(&hub.session().settings.sync_server);
        let [panel_w, transcript_h] = hub.session().settings.panel_size.unwrap_or([PANEL_W, TRANSCRIPT_H]);
        let (panel_w, transcript_h) = (panel_w.clamp(PANEL_MIN_W, PANEL_MAX_W), transcript_h.clamp(TRANSCRIPT_MIN_H, TRANSCRIPT_MAX_H));
        Ui {
            hub,
            surface,
            tab: Tab::Link,
            open: false,
            input: TextEdit::new(""),
            key_input: TextEdit::new(""),
            model_input: TextEdit::new(model),
            decider_input: TextEdit::new(decider),
            summary_input: TextEdit::new(summary),
            skill_input: TextEdit::new(""),
            space_input: TextEdit::new(""),
            space_selected: None,
            space_brief: TextEdit::new(""),
            space_pet_name: TextEdit::new(""),
            space_color: TextEdit::new(""),
            space_greeting: TextEdit::new(""),
            space_budget_daily: TextEdit::new(""),
            space_budget_monthly: TextEdit::new(""),
            space_model: TextEdit::new(""),
            space_key: TextEdit::new(""),
            budget_daily_input: TextEdit::new(daily_budget.map(|v| format!("{v}")).unwrap_or_default()),
            budget_monthly_input: TextEdit::new(monthly_budget.map(|v| format!("{v}")).unwrap_or_default()),
            named_key_name: TextEdit::new(""),
            named_key_secret: TextEdit::new(""),
            journal_input: TextEdit::new(""),
            session_input: TextEdit::new(""),
            server_input: TextEdit::new(server),
            invite_input: TextEdit::new(""),
            server_said: String::new(),
            shelf: Shelf::All,
            log_shelf: None,
            log_seen: 0,
            open_threads: HashSet::new(),
            open_work: HashSet::new(),
            expanded: HashSet::new(),
            open_agents: HashSet::new(),
            gate_more: false,
            model_menu: false,
            recalled: None,
            bubble_held: false,
            bubble_grace: 0,
            setup_note: String::new(),
            budget_note: String::new(),
            models_note: String::new(),
            skills_note: String::new(),
            rev: 0,
            roam: Roam::new(now_ms() as u64),
            bounds: Cell::new([0.0; 2]),
            panel_w,
            transcript_h,
            grab_from: [0.0; 2],
            dragging: false,
            resize_from: [panel_w, transcript_h],
        }
    }

    /// Advances the pet's wandering. Returns whether the overlay needs redrawing.
    pub fn step(&mut self, now: i64) -> bool {
        let bounds = self.bounds.get();
        if bounds[0] <= 0.0 {
            return false;
        }
        if self.open {
            // The bubble is gone while the quest bar is open, and with it any pointer resting on it.
            (self.bubble_held, self.bubble_grace) = (false, 0);
        }
        let (wish, saved) = {
            let s = self.hub.session();
            let mood = s.mood(now);
            let speaking = s.last_reply().is_some_and(|l| self.bubble_shows(l, now));
            // It keeps still whenever it has the user's attention or is working for them.
            let may_walk = s.settings.roam && !self.open && !speaking && matches!(mood, Mood::Calm | Mood::Happy);
            (Wish { may_walk, sleepy: mood == Mood::Sleeping && !self.open }, s.settings.pet_at)
        };
        self.roam.settle(bounds, PET_BOX, saved, now);
        self.roam.step(now, bounds, PET_BOX, wish)
    }
}

impl Ui {
    /// Whether the pet's last words are still in the speech bubble: for their time, and for as
    /// long as the pointer rests on them, so a long reply does not vanish while it is being read.
    fn bubble_shows(&self, l: &Line, now: i64) -> bool {
        now - l.at < bubble_ms(l) || self.bubble_held || now < self.bubble_grace
    }

    /// Fills the input with `words`, ready to finish or send.
    fn fill_input(&mut self, words: &str, tx: &mut Tx) {
        self.input = TextEdit::new(words);
        self.recalled = None;
        tx.focus("input", false);
    }
}

/// Press the pet to open the quest bar; drag it to carry it somewhere else.
fn drag_pet(ui: &mut Ui, drag: &mut Drag, _: &mut Tx) {
    let now = now_ms();
    let bounds = ui.bounds.get();
    match drag.phase {
        Phase::Down => {
            ui.grab_from = [ui.roam.x, ui.roam.y];
            ui.dragging = false;
        }
        Phase::Move => {
            if !ui.dragging && drag.dx.hypot(drag.dy) > 4.0 {
                ui.dragging = true;
                ui.roam.grab(now);
            }
            if ui.dragging {
                ui.roam.drag_to([ui.grab_from[0] + drag.dx, ui.grab_from[1] + drag.dy], bounds, PET_BOX);
            }
        }
        Phase::Up => {
            if ui.dragging {
                ui.dragging = false;
                ui.roam.release(now);
                let at = ui.roam.fraction(bounds, PET_BOX);
                ui.hub.update_settings(|s| s.pet_at = Some(at));
            } else {
                ui.hub.toggle_companion();
            }
        }
    }
}

/// Drags the quest bar's corner handle: the panel gets wider or narrower and its conversation
/// viewport taller or shorter, within what fits on screen.
fn resize_panel(ui: &mut Ui, drag: &mut Drag, _: &mut Tx) {
    let [screen_w, screen_h] = ui.bounds.get();
    match drag.phase {
        Phase::Down => {
            ui.resize_from = [ui.panel_w, ui.transcript_h];
        }
        Phase::Move => {
            let max_w = PANEL_MAX_W.min((screen_w - 16.0).max(PANEL_MIN_W));
            let max_h = TRANSCRIPT_MAX_H.min((screen_h - 260.0).max(TRANSCRIPT_MIN_H));
            ui.panel_w = (ui.resize_from[0] + drag.dx).clamp(PANEL_MIN_W, max_w);
            ui.transcript_h = (ui.resize_from[1] + drag.dy).clamp(TRANSCRIPT_MIN_H, max_h);
        }
        Phase::Up => {
            // Kept, like the pet's place, for the next launch.
            let size = [ui.panel_w, ui.transcript_h];
            ui.hub.update_settings(move |s| s.panel_size = Some(size));
        }
    }
}

pub fn init_console() -> Ui {
    Ui::new(hub::hub(), Surface::Console)
}

fn send(ui: &mut Ui, tx: &mut Tx) {
    let words = std::mem::take(&mut ui.input.text);
    ui.input.clear();
    ui.recalled = None;
    ui.model_menu = false;
    if !words.trim().is_empty() {
        ui.hub.submit(&words);
    }
    tx.focus("input", false);
}

/// Text as it was written, selectable, wrapping in whatever width is left.
fn words(body: &str, style: rune::tok::TextStyle, color: Color) -> El {
    text(body.to_owned()).font(style).color(color).wrap().selectable(true).grow(1.0).shrink()
}

/// A block of code or a command, on a darker ground.
fn code_box(code: String) -> El {
    el().w_full().padding(8.0).radius(2.0).fill(theme::c(0x000000).alpha(0.45)).child(text(code).font(theme::CODE).color(ink()).wrap().wrap_anywhere().selectable(true).grow(1.0).shrink())
}

/// A reply with the commonest Markdown drawn rather than shown as marks: headings, bullets and
/// fenced code. The persona asks for plain text, but notes and detailed answers come with these.
/// A reply without them is one text, so it selects and copies as one.
fn rich(source: &str, color: Color) -> El {
    let bullet = |l: &str| l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).or_else(|| l.strip_prefix("• ")).map(str::to_owned);
    let marked = source.contains("```") || source.contains("**") || source.lines().any(|l| l.trim_start().starts_with('#') || bullet(l.trim_start()).is_some());
    if !marked {
        return words(source, theme::BODY, color);
    }
    let unmark = |l: &str| l.replace("**", "").replace("__", "").replace('`', "");
    fn flush(blocks: El, para: &mut String, color: Color) -> El {
        if para.is_empty() { blocks } else { blocks.child(words(&std::mem::take(para), theme::BODY, color)) }
    }
    let mut blocks = col().gap(6.0).grow(1.0).shrink().min_w(0.0);
    let mut para = String::new();
    let mut code: Option<String> = None;
    for raw in source.lines() {
        if raw.trim_start().starts_with("```") {
            blocks = match code.take() {
                Some(body) => blocks.child(code_box(body)),
                None => {
                    code = Some(String::new());
                    flush(blocks, &mut para, color)
                }
            };
            continue;
        }
        if let Some(body) = code.as_mut() {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(raw);
            continue;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            blocks = flush(blocks, &mut para, color);
        } else if trimmed.starts_with('#') {
            blocks = flush(blocks, &mut para, color).child(words(&unmark(trimmed.trim_start_matches('#').trim()), theme::STRONG, color));
        } else if let Some(item) = bullet(trimmed) {
            blocks = flush(blocks, &mut para, color).child(row().w_full().gap(8.0).items_start().child(text("•").font(theme::BODY).color(dim())).child(words(&unmark(&item), theme::BODY, color)));
        } else {
            if !para.is_empty() {
                para.push('\n');
            }
            para.push_str(&unmark(trimmed));
        }
    }
    if let Some(body) = code {
        blocks = blocks.child(code_box(body));
    }
    flush(blocks, &mut para, color)
}

/// One transcript line: a role mark in the gutter, then the words. Never clamped: a long
/// reply is shown in full and the surrounding viewport scrolls. Who is speaking has a fixed
/// colour; only the pet's mark takes the mood's, so a reply never turns red because an approval
/// is waiting.
fn line(l: &Line, tint: Color) -> El {
    let amber = theme::c(theme::AMBER);
    let (mark, mark_color, body) = match l.role {
        Role::User => ("›", dim(), words(&l.text, theme::BODY, theme::quiet())),
        Role::Pet => ("◆", tint, rich(&l.text, ink())),
        Role::System => ("!", amber, words(&l.text, theme::BODY, amber)),
        Role::Tool => ("⌁", dim(), words(&l.text, theme::CODE, dim())),
    };
    row().w_full().gap(8.0).items_start().child(text(mark).font(theme::CODE).color(mark_color).w(12.0)).child(body)
}

/// The line that stands for a turn's work: what was done in a sentence and in counts, and, when
/// pressed, every command, file and click behind it, with the ones that failed marked.
fn work_line(summary: &str, steps: &[Step], key: i64, open: bool) -> El {
    let head = row()
        .key(format!("work-{key}"))
        .role("button")
        .label(if open { "Hide the steps" } else { "Show the steps" })
        .focusable(true)
        .w_full()
        .gap(8.0)
        .items_start()
        .radius(2.0)
        .hover_fill(dim().alpha(0.08))
        .child(text(if open { "▾" } else { "▸" }).font(theme::CODE).color(dim()).w(12.0))
        .child(text(summary.to_owned()).font(theme::CODE).color(dim()).wrap().grow(1.0).shrink())
        .on_press(move |ui: &mut Ui| {
            if !ui.expanded.remove(&key) {
                ui.expanded.insert(key);
            }
        });
    if !open {
        return head;
    }
    col().w_full().gap(5.0).child(head).child(steps_list(steps).pl(20.0))
}

/// Every step of a piece of work, numbered, with the ones that failed in red and why.
fn steps_list(steps: &[Step]) -> El {
    let red = theme::c(theme::RED);
    let mut list = col().w_full().gap(3.0);
    for (i, step) in steps.iter().enumerate() {
        list = list.child(words(&format!("{}. {}", i + 1, step.what), theme::CODE, if step.failed.is_some() { red } else { theme::quiet() }));
        if let Some(why) = &step.failed {
            list = list.child(el().w_full().pl(18.0).child(words(&format!("failed: {why}"), theme::CODE, red.alpha(0.85))));
        }
    }
    list
}

/// A few things to try, shown until the user has said something.
fn starters(tint: Color) -> El {
    let fill = |key: &'static str, caption: &'static str, words: &'static str| button(key, caption, tint).on_press(move |ui: &mut Ui, tx: &mut Tx| ui.fill_input(words, tx));
    let run = |key: &'static str, caption: &'static str, words: &'static str| button(key, caption, tint).on_press(move |ui: &mut Ui| ui.hub.submit(words));
    col().w_full().pt(6.0).gap(8.0).child(label("Try one", dim())).child(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .child(fill("try-note", "note: ...", "note: "))
            .child(fill("try-todo", "todo: ...", "todo: "))
            .child(fill("try-focus", "pomodoro 25 on ...", "pomodoro 25 on "))
            .child(run("try-today", "today", "today"))
            .child(run("try-help", "help", "help")),
    )
}

fn transcript_lines(ui: &Ui, s: &Session, tint: Color, keep: usize) -> El {
    let live = s.progress.live_line();
    let keep = keep.saturating_sub(usize::from(live.is_some()));
    let lines = &s.transcript[s.transcript.len().saturating_sub(keep)..];
    let mut list = col().w_full().gap(7.0).children(lines.iter().map(|l| {
        if l.role == Role::Tool && !l.steps.is_empty() { work_line(&l.text, &l.steps, l.at, ui.expanded.contains(&l.at)) } else { line(l, tint) }
    }));
    if let Some(text) = live {
        // All of the current turn's tool calls collapse into this one periodically refreshed line.
        // Above the counts, the summary model's latest sentence on the work so far, once there is one.
        let text = match s.progress.live_note() {
            Some(note) => format!("{note}\n{text}"),
            None => text.to_owned(),
        };
        list = list.child(work_line(&text, s.progress.steps(), LIVE_WORK, ui.expanded.contains(&LIVE_WORK)));
    }
    // Sent to the conversation's home device and not yet in the conversation.
    for (_, sent, _) in &s.remote_sent {
        list = list.child(line(&Line::new(Role::User, sent.clone(), 0), tint));
    }
    if !s.streaming.is_empty() {
        let partial = Line::new(Role::Pet, format!("{}▍", s.streaming), 0);
        list = list.child(line(&partial, tint));
    }
    if !s.is_busy() && !s.transcript.iter().any(|l| l.role == Role::User) {
        list = list.child(starters(tint));
    }
    list
}

/// The whole conversation in a scrolling viewport that follows the newest line. Scrolling up
/// stays where the user put it until they scroll back to the bottom; the window itself resizes.
fn transcript(ui: &Ui, s: &Session, tint: Color) -> El {
    col().key("transcript").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::stick_bottom()).child(transcript_lines(ui, s, tint, 200))
}

/// The offer to listen to a meeting that was noticed or is on the calendar, and its answers.
fn meeting_offer_card(offer: &workmate_core::meeting::Offer) -> El {
    use workmate_core::meeting::MeetingAction;
    let green = theme::c(theme::GREEN);
    let mut actions = row().gap(8.0).flex_wrap();
    if offer.url.is_some() {
        actions = actions.child(button("meeting-join", "Join and take notes", green).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Accept { join: true })));
    }
    actions = actions
        .child(button("meeting-accept", "Take notes", green).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Accept { join: false })))
        .child(button("meeting-decline", "Not this one", dim()).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Decline)));
    col()
        .key("meeting-offer")
        .w_full()
        .padding(12.0)
        .gap(9.0)
        .radius(2.0)
        .fill(green.alpha(0.08))
        .border(1.0, green.alpha(0.7))
        .child(label("MEETING", green))
        .child(text(format!("{} Shall I listen in and write down what is said?", offer.why)).font(theme::BODY).color(ink()).wrap())
        .child(actions)
}

/// The approval card: what the agent wants to run, and the answers. The two that are nearly
/// always wanted, allow once and deny, are the buttons; the ones that widen what runs unasked
/// are behind "More". `agent_id` is `None` for the main agent and `Some(id)` for a delegated
/// worker agent; `next` is what waits behind this one.
fn gate_card(ui: &Ui, who: &str, agent_id: Option<String>, gate: &PendingGate, next: Option<&str>, waiting: usize) -> El {
    let red = theme::c(theme::RED);
    let shell = matches!(gate.tool.as_str(), "bash" | "powershell");
    let detail = gate
        .input
        .get("command")
        .or_else(|| gate.input.get("path"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| gate.input.to_string());
    let tag = agent_id.as_deref().map(|id| format!("-{id}")).unwrap_or_default();
    let main = agent_id.is_none();
    let id_allow = agent_id.clone();
    let id_always = agent_id.clone();
    let id_deny = agent_id.clone();
    let more = ui.gate_more;
    let actions = row()
        .gap(8.0)
        .flex_wrap()
        .child(button(format!("gate-allow{tag}"), "Allow once", theme::c(theme::GREEN)).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_allow.as_deref(), true, false)))
        .child(button(format!("gate-deny{tag}"), "Deny", red).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_deny.as_deref(), false, false)));
    let heading = match (main, waiting > 1) {
        (true, true) => format!("{who} needs your OK · {} more waiting", waiting - 1),
        (true, false) => format!("{who} needs your OK"),
        (false, _) => "A worker needs your OK".to_owned(),
    };
    let asks = if shell {
        "Wants to run this command:".to_owned()
    } else if gate.input.get("path").is_some() {
        format!("Wants to {} this file:", gate.tool)
    } else {
        format!("Wants to use {}:", gate.tool.replace("mcp__", "").replace("__", " ").replace('_', " "))
    };
    let mut card = col()
        .key(format!("gate{tag}"))
        .w_full()
        .padding(12.0)
        .gap(9.0)
        .radius(2.0)
        .fill(red.alpha(0.08))
        .border(1.0, red.alpha(0.7))
        .child(label(heading, red))
        .child(text(asks).font(theme::BODY).color(ink()))
        .child(code_box(detail));
    // The wider answers exist only for a command or the main agent; without them there is no "More".
    let actions = if shell || main {
        actions.child(button(format!("gate-more{tag}"), if more { "Less" } else { "More" }, dim()).on_press(|ui: &mut Ui| ui.gate_more = !ui.gate_more))
    } else {
        actions
    };
    card = card.child(actions);
    if more && shell {
        card = card.child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(button(format!("gate-always{tag}"), "Always allow this", theme::c(theme::CYAN)).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_always.as_deref(), true, true)))
                .child(text("This exact command runs unasked from now on. Undo it in Setup.").font(theme::BODY).color(dim()).wrap().grow(1.0).shrink()),
        );
    }
    if more && main {
        card = card.child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(button("gate-yolo", "Stop asking", theme::c(theme::AMBER)).on_press(|ui: &mut Ui| ui.hub.set_yolo(true)))
                .child(text("Approves this and everything after it, until Workmate restarts.").font(theme::BODY).color(dim()).wrap().grow(1.0).shrink()),
        );
    }
    if let Some(next) = next {
        card = card.child(text(format!("Next: {next}")).font(theme::CODE).color(dim()).truncate());
    }
    if !main {
        card = card.child(text("This worker is paused until you answer.").font(theme::BODY).color(dim()).wrap());
    }
    card
}

/// The approvals waiting on the user: the main agent's first, then each worker's, so a worker's
/// is never hidden behind the main conversation.
fn gate_cards(ui: &Ui, s: &Session, who: &str, most_workers: usize) -> Vec<El> {
    let mut cards = Vec::new();
    if let Some(gate) = s.gates.front() {
        cards.push(gate_card(ui, who, None, gate, s.gates.get(1).map(|g| g.summary.as_str()), s.gates.len()));
    }
    for agent in ui.hub.agent_snapshots().into_iter().filter(|a| !a.finished && a.gate.is_some()).take(most_workers) {
        if let Some(gate) = agent.gate {
            let task = if agent.role.trim().is_empty() { agent.goal.clone() } else { format!("{} · {}", agent.role, agent.goal) };
            cards.push(label(format!("Worker: {task}"), theme::c(theme::AMBER)));
            cards.push(gate_card(ui, who, Some(agent.id), &gate, None, 1));
        }
    }
    cards
}

/// The requests the user has made in this conversation, newest first, without repeats in a row.
fn asked(s: &Session) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for l in s.transcript.iter().rev().filter(|l| l.role == Role::User) {
        if all.last() != Some(&l.text) {
            all.push(l.text.clone());
        }
    }
    all
}

/// Esc, wherever it is pressed: it answers what is most pressing. An approval is declined, work
/// under way is stopped, and only then does it put the quest bar away.
fn escape(ui: &mut Ui) -> bool {
    if ui.model_menu {
        ui.model_menu = false;
        return true;
    }
    let (asking, busy) = {
        let s = ui.hub.session();
        (!s.gates.is_empty(), s.is_busy())
    };
    if asking {
        ui.hub.resolve_gate_for(None, false, false);
    } else if busy {
        ui.hub.cancel();
    } else if ui.surface == Surface::Companion && ui.open {
        ui.hub.toggle_companion();
    } else {
        return false;
    }
    true
}

/// Keys the input takes before they are typed: Up and Down walk back through earlier requests,
/// Tab takes the first suggestion, Cmd+Enter allows what is waiting, Esc stops.
fn input_key(ui: &mut Ui, event: &KeyEvent, _: &mut Tx) -> bool {
    let browsing = ui.recalled.as_ref().is_some_and(|(_, words)| *words == ui.input.text);
    match event.key {
        Key::Up if ui.input.text.is_empty() || browsing => {
            let history = asked(&ui.hub.session());
            let at = if browsing { ui.recalled.as_ref().map_or(0, |(at, _)| at + 1) } else { 0 };
            if let Some(words) = history.get(at) {
                ui.input = TextEdit::new(words.clone());
                ui.recalled = Some((at, words.clone()));
            }
            true
        }
        Key::Down if browsing => {
            let history = asked(&ui.hub.session());
            match ui.recalled.as_ref().and_then(|(at, _)| at.checked_sub(1)) {
                Some(at) if at < history.len() => {
                    ui.input = TextEdit::new(history[at].clone());
                    ui.recalled = Some((at, history[at].clone()));
                }
                _ => {
                    ui.input = TextEdit::new("");
                    ui.recalled = None;
                }
            }
            true
        }
        Key::Tab if !event.mods.shift => match command::suggest(&ui.input.text).first() {
            Some(first) => {
                ui.input = TextEdit::new(first.fill);
                true
            }
            None => false,
        },
        Key::Enter if event.mods.cmd && !ui.hub.session().gates.is_empty() => {
            ui.hub.resolve_gate_for(None, true, false);
            true
        }
        Key::Escape => escape(ui),
        _ => false,
    }
}

fn input_row(ui: &Ui, s: &Session, tint: Color) -> El {
    let hint = if !s.gates.is_empty() {
        "Or say what to do instead..."
    } else if !s.is_busy() {
        "Give me a quest..."
    } else if s.settings.queue_while_busy {
        "Working. Type what comes next."
    } else {
        "Working. Type to steer."
    };
    let mut field = row()
        .w_full()
        .min_h(36.0)
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .items_center()
        .radius(2.0)
        .fill(theme::c(0x000000).alpha(0.35))
        .border(1.0, tint.alpha(0.45))
        .child(text("›").font(theme::CLOCK).color(tint))
        .child(
            // Several lines when there are several: Shift+Enter starts one, and a pasted error keeps its shape.
            text_input(&ui.input, theme::BODY)
                .key("input")
                .label("Quest")
                .color(ink())
                .placeholder(hint, dim())
                .grow(1.0)
                .shrink()
                .max_h(120.0)
                .on_edit(|ui: &mut Ui| &mut ui.input)
                .on_input_key(input_key)
                .on_submit(send),
        );
    if s.is_busy() {
        field = field.child(button("stop", "Stop", theme::c(theme::RED)).on_press(|ui: &mut Ui| ui.hub.cancel()));
    }
    field
}

/// Why the agent is not there, and the two things that bring it back.
fn agent_banner(reason: &str) -> El {
    let amber = theme::c(theme::AMBER);
    col()
        .key("agent-off")
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(2.0)
        .fill(amber.alpha(0.07))
        .border(1.0, amber.alpha(0.55))
        .child(text(reason.to_owned()).font(theme::BODY).color(ink()).wrap())
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(button("agent-setup", "Open Setup", amber).on_press(|ui: &mut Ui| ui.hub.open_setup()))
                .child(button("agent-restart", "Restart agent", amber).on_press(|ui: &mut Ui| ui.hub.start_agent())),
        )
        .child(text("Notes, todos, the timer and the journal work without it.").font(theme::BODY).color(dim()).wrap())
}

/// Everything around the input: why the agent is off, what is queued, the commands the typing
/// so far could become, the saved models, the input itself and a line of keys.
fn composer(ui: &Ui, s: &Session, tint: Color) -> El {
    let mut all = col().w_full().gap(8.0);
    // A conversation whose agent runs on another device does not need this one's.
    if let (AgentStatus::Off(reason), None) = (&s.agent, s.remote_home()) {
        all = all.child(agent_banner(reason));
    }
    for (i, queued) in s.queue.iter().enumerate() {
        all = all.child(
            row()
                .key(format!("queued-{i}"))
                .w_full()
                .gap(8.0)
                .items_center()
                .child(label("Queued", dim()))
                .child(text(queued.clone()).font(theme::BODY).color(theme::quiet()).truncate().grow(1.0).shrink())
                .child(button(format!("queued-send-{i}"), "Send now", tint).on_press(move |ui: &mut Ui| ui.hub.send_queued(i)))
                .child(button(format!("queued-drop-{i}"), "Remove", dim()).on_press(move |ui: &mut Ui| ui.hub.remove_queued(i))),
        );
    }
    let offered = command::suggest(&ui.input.text);
    if !offered.is_empty() {
        let mut list = col().key("suggestions").w_full().gap(1.0);
        for (i, offer) in offered.into_iter().enumerate() {
            let fill = offer.fill;
            list = list.child(
                row()
                    .key(format!("suggest-{i}"))
                    .role("button")
                    .label(format!("{}: {}", offer.shape, offer.what))
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .gap(10.0)
                    .items_center()
                    .radius(2.0)
                    .fill(if i == 0 { tint.alpha(0.08) } else { tint.alpha(0.0) })
                    .hover_fill(tint.alpha(0.14))
                    .child(text(offer.shape).font(theme::CODE).color(ink()))
                    .child(text(offer.what).font(theme::BODY).color(dim()).truncate().grow(1.0).shrink())
                    .child(label(if i == 0 { "Tab" } else { "" }, dim()))
                    .on_press(move |ui: &mut Ui, tx: &mut Tx| ui.fill_input(fill, tx)),
            );
        }
        all = all.child(list);
    }
    if ui.model_menu {
        let current = s.settings.model.clone();
        let mut models = row().key("model-menu").w_full().gap(8.0).flex_wrap();
        if s.settings.models.is_empty() {
            models = models.child(text("No saved models yet. Type \"model <id>\" to switch, or add one in Setup.").font(theme::BODY).color(dim()).wrap().grow(1.0).shrink());
        }
        for (i, model) in s.settings.models.iter().enumerate() {
            let id = model.clone();
            models = models.child(button(format!("pick-model-{i}"), model, if *model == current { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| {
                ui.model_menu = false;
                // Typed, so it is refused in the same words when work is under way.
                ui.hub.submit(&format!("model {id}"));
            }));
        }
        all = all.child(models);
    }
    let keys = if !s.gates.is_empty() {
        "Cmd+Enter allow · Esc deny"
    } else if s.is_busy() {
        if s.settings.queue_while_busy { "Enter queue · Esc stop" } else { "Enter steer · Esc stop" }
    } else if ui.surface == Surface::Companion {
        "Enter send · Up earlier · Esc hide"
    } else {
        "Enter send · Shift+Enter new line · Up earlier"
    };
    let model = if s.settings.model.trim().is_empty() { "default model".to_owned() } else { s.settings.model.rsplit('/').next().unwrap_or_default().to_owned() };
    let chip = el()
        .key("model-chip")
        .role("button")
        .label(format!("Chat model: {model}. Press to switch."))
        .focusable(true)
        .px(6.0)
        .py(2.0)
        .radius(2.0)
        .hover_fill(tint.alpha(0.14))
        .child(label(format!("{model} {}", if ui.model_menu { "▾" } else { "▸" }), dim()))
        .on_press(|ui: &mut Ui| ui.model_menu = !ui.model_menu);
    all.child(input_row(ui, s, tint)).child(row().w_full().gap(8.0).items_center().child(label(keys, dim().alpha(0.7)).truncate().grow(1.0).shrink()).child(chip))
}

fn header(name: &str, status: &str, tint: Color, extra: El) -> El {
    row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(el().size(7.0, 7.0).radius(4.0).fill(tint).shadow(0.0, 8.0, tint).sequence(rune::Sequence::new(&crate::pet::PULSE).repeating().fps(12.0)))
        .child(text(name.to_uppercase()).font(theme::TITLE).color(tint))
        .child(text(status.to_owned()).font(theme::READOUT).color(dim()).truncate().grow(1.0).shrink())
        .child(extra)
}

/// The persona in force right now (the current space's overrides on the global pet): totem id,
/// pet name and optional custom accent colour.
fn persona_of(s: &Session) -> (String, String, Option<Color>) {
    let resolved = s.resolved();
    // In the hub the pet answers to its totem's own name.
    let name = resolved.pet_name_or(totems::totem(&resolved.totem).name).to_owned();
    let color = resolved.color.as_deref().and_then(theme::parse_hex);
    (resolved.totem, name, color)
}

/// The quest bar: header, a scrollable conversation, any approval, and the input line.
/// `available` is the height of the space on this side of the pet.
fn quest_bar(ui: &Ui, s: &Session, now: i64, available: f32) -> El {
    let mood = s.mood(now);
    let (_, pet_name, custom) = persona_of(s);
    let tint = theme::accent_for(mood, custom);
    let console = button("open-console", "Console", tint).on_press(|ui: &mut Ui| ui.hub.open_console());
    // Leave room for the header, the input and whatever stands above it just now (an approval, the
    // queue, suggestions, the agent's absence); the conversation scrolls inside what is left.
    let cards = gate_cards(ui, s, &pet_name, 2);
    let above_input = cards.len() as f32 * 150.0
        + if s.meeting_offer.is_some() { 130.0 } else { 0.0 }
        + if s.agent == AgentStatus::Ready { 0.0 } else { 140.0 }
        + s.queue.len() as f32 * 36.0
        + command::suggest(&ui.input.text).len() as f32 * 28.0
        + if ui.model_menu { 44.0 } else { 0.0 }
        + (ui.input.text.lines().count().clamp(1, 5) - 1) as f32 * 20.0;
    let transcript_h = ui.transcript_h.clamp(TRANSCRIPT_MIN_H, TRANSCRIPT_MAX_H.min((available - 200.0 - above_input).max(TRANSCRIPT_MIN_H)));
    let conversation = col()
        .key("quest-transcript")
        .w_full()
        .h(transcript_h)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .child(transcript_lines(ui, s, tint, usize::MAX));
    let resize = row()
        .w_full()
        .hit()
        .gap(8.0)
        .items_center()
        .justify_end()
        .pt(2.0)
        .child(text("◢ drag to resize").font(theme::LABEL).color(dim().alpha(0.85)))
        .on_drag(resize_panel);
    let mut bar = panel(tint)
        .key("quest-bar")
        .hit()
        .w_full()
        .child(
            col()
                .w_full()
                .padding(14.0)
                .gap(11.0)
                .child(header(&pet_name, &s.status(now), tint, console))
                .child(rule(tint))
                // Every transcript line in full, scrolling inside the resizable viewport.
                .child(conversation),
        );
    let mut body = col().w_full().px(14.0).pb(12.0).gap(10.0);
    if let Some(offer) = &s.meeting_offer {
        body = body.child(meeting_offer_card(offer));
    }
    body = body.children(cards).child(composer(ui, s, tint)).child(resize);
    bar = bar.child(body);
    col().w_full().child(bar)
}

fn sticky(entry: &Entry) -> El {
    let amber = theme::c(theme::AMBER);
    let id = entry.id.clone();
    row()
        .key(format!("sticky-{}", entry.id))
        .hit()
        .w(250.0)
        .padding(10.0)
        .gap(8.0)
        .items_start()
        .radius(2.0)
        .fill(theme::c(0x140D02).alpha(0.9))
        .border(1.0, amber.alpha(0.55))
        .shadow(0.0, 14.0, amber.alpha(0.14))
        .child(el().w(2.0).h(16.0).fill(amber))
        .child(text(entry.body.clone()).font(theme::BODY).color(theme::c(0xFFE7BF)).wrap().max_lines(4).grow(1.0).shrink())
        .child(
            el().key(format!("sticky-x-{}", entry.id))
                .role("button")
                .label("Dismiss sticky note")
                .size(18.0, 18.0)
                .center()
                .radius(2.0)
                .hover_fill(amber.alpha(0.2))
                .child(text("×").font(theme::CODE).color(amber))
                .on_press(move |ui: &mut Ui| ui.hub.dismiss_sticky(&id)),
        )
}

/// Roughly how many wrapped lines `text` takes in a narrow column, for sizing a viewport.
fn wrapped_line_count(text: &str, chars_per_line: usize) -> usize {
    let per = chars_per_line.max(1);
    text.lines()
        .map(|line| {
            let n = line.chars().count();
            if n == 0 { 1 } else { n.div_ceil(per) }
        })
        .sum::<usize>()
        .max(1)
}

/// The pet's last words, shown beside it while the quest bar is closed. Long replies are shown
/// in full in a scrolling viewport that fits beside the pet.
fn bubble(ui: &Ui, l: &Line, tint: Color) -> El {
    let width = ui.panel_w.clamp(PANEL_MIN_W, 480.0);
    // About 44 characters fit on a wrapped line at the narrowest width; leaves room to scroll longer ones.
    let chars_per_line = (((width - 48.0) / 8.0).max(20.0)) as usize;
    let lines = wrapped_line_count(&l.text, chars_per_line) as f32;
    let height = (lines * 22.0).clamp(40.0, 320.0);
    panel(tint)
        .key("bubble")
        .hit()
        .w(width)
        .child(
            row().w_full().padding(12.0).child(
                col()
                    .w_full()
                    .h(height)
                    .min_h(0.0)
                    // One reply, read from its first word: it opens at the top, not the end.
                    .scroll(ScrollSpec::default())
                    .child(text(l.text.clone()).font(theme::BODY).color(ink()).wrap().selectable(true).grow(1.0).shrink()),
            ),
        )
        // It stays while the pointer is on it, and a little after: a long reply takes reading.
        .on_hover_change(|ui: &mut Ui, inside: bool, _: &mut Tx| {
            ui.bubble_held = inside;
            if !inside {
                ui.bubble_grace = now_ms() + BUBBLE_GRACE_MS;
            }
        })
        .on_press(|ui: &mut Ui| ui.hub.toggle_companion())
}

/// What the pet is up to, as a small tag: the timer while one runs, otherwise what it is doing.
/// Nothing when it is simply idle.
fn status_tag(s: &Session, now: i64) -> Option<El> {
    let (_, _, custom) = persona_of(s);
    let tint = theme::accent_for(s.mood(now), custom);
    let words = if let Some(hearing) = crate::ear::status(&s.ear) {
        text(hearing).font(theme::LABEL).color(theme::c(theme::GREEN))
    } else if let Some(meeting) = crate::meeting::status(s, now).filter(|_| !s.is_busy() && s.gates.is_empty()) {
        text(meeting).font(theme::LABEL).color(theme::c(theme::GREEN))
    } else if s.is_busy() || !s.gates.is_empty() {
        text(s.status(now)).font(theme::LABEL).color(tint)
    } else if s.pomodoro.is_running() {
        text(s.pomodoro.clock(now)).font(theme::CLOCK).color(tint)
    } else {
        return None;
    };
    Some(el().px(8.0).py(3.0).radius(2.0).fill(theme::glass()).border(1.0, tint.alpha(0.5)).child(words))
}

fn yolo_tag() -> El {
    // Always on show while it is on, and one press turns it off.
    button("yolo-off", "Auto-approve on · stop", theme::c(theme::AMBER)).fill(theme::glass()).hit().on_press(|ui: &mut Ui| ui.hub.set_yolo(false))
}

/// The pet for the console's side panel: standing still, with its tags underneath.
fn pet_card(s: &Session, now: i64) -> El {
    let (totem_id, _, _) = persona_of(s);
    let mut card = col().items_center().gap(6.0).child(sprite(&totem_id, Pose::Stand, 0, false, SPRITE_SCALE));
    if let Some(tag) = status_tag(s, now) {
        card = card.child(tag);
    }
    if s.policy.yolo {
        card = card.child(yolo_tag());
    }
    card
}

/// The overlay covers the screen and lets the pointer through everywhere but the pet and its
/// panels. The pet stands where its roaming puts it; stickies, the quest bar or speech bubble and
/// its tags follow it, above its head when there is room and below it otherwise.
pub fn companion(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    let s = ui.hub.session();
    let now = now_ms();
    let (w, h) = cx.window_size();
    ui.bounds.set([w, h]);
    let mut roam = ui.roam.clone();
    roam.settle([w, h], PET_BOX, s.settings.pet_at, now);
    let (totem_id, pet_name, custom) = persona_of(&s);
    let tint = theme::accent_for(s.mood(now), custom);
    let show_bar = ui.open || !s.gates.is_empty() || s.meeting_offer.is_some();

    let pose = match roam.gait {
        Gait::Walking => Pose::Walk,
        Gait::Sleeping => Pose::Sleep,
        Gait::Standing | Gait::Held => Pose::Stand,
    };
    // Carried, it dangles a little off the ground it was on.
    let lift = if roam.gait == Gait::Held { -4.0 } else { 0.0 };
    let pet = el()
        .key("pet")
        .hit()
        .role("button")
        .label(format!("{pet_name}. Press to open the quest bar, or drag to move."))
        .absolute(roam.x, roam.y + lift)
        .child(sprite(&totem_id, pose, roam.frame(now), roam.facing_left, SPRITE_SCALE))
        .on_drag(drag_pet);

    // The panel can be dragged wider or narrower by its corner handle; keep it on screen.
    let panel_w = ui.panel_w.clamp(PANEL_MIN_W, PANEL_MAX_W.min((w - 16.0).max(PANEL_MIN_W)));
    let overlap = PET_BOX[1] * 0.08;
    let above = roam.y + overlap;
    let top = roam.y + PET_BOX[1] + 6.0;
    let fits_above = above >= 380.0 || above >= h - (roam.y + PET_BOX[1]);
    let available = if fits_above { (above - 8.0).max(0.0) } else { (h - top - 8.0).max(0.0) };

    let mut panels: Vec<El> = Vec::new();
    if !show_bar {
        panels.extend(s.stickies().iter().rev().take(3).rev().map(sticky));
    }
    if show_bar {
        panels.push(quest_bar(ui, &s, now, available));
    } else if let Some(reply) = s.last_reply().filter(|l| ui.bubble_shows(l, now)) {
        panels.push(bubble(ui, reply, tint));
    }
    if s.policy.yolo {
        panels.push(yolo_tag());
    }
    panels.extend(status_tag(&s, now));

    // The column is centred on the pet and pushed back on screen at the edges.
    let left = (roam.x + PET_BOX[0] / 2.0 - panel_w / 2.0).clamp(8.0, (w - panel_w - 8.0).max(8.0));
    // The art leaves room above the animal's back, so the column may dip into the pet's box.
    let column = if fits_above {
        col().absolute(left, 8.0).size(panel_w, (above - 8.0).max(0.0)).justify_end().items_center().gap(8.0).children(panels)
    } else {
        panels.reverse();
        col().absolute(left, top).size(panel_w, (h - top - 8.0).max(0.0)).items_center().gap(8.0).children(panels)
    };
    el().w_full().h_full().child(column).child(pet)
}

pub fn companion_key(ui: &mut Ui, event: &KeyEvent, _: &mut Tx) -> bool {
    event.key == Key::Escape && escape(ui)
}

/// Keys in the console that no control took: Cmd+1 to Cmd+8 change tab, Esc stops the agent.
pub fn console_key(ui: &mut Ui, event: &KeyEvent, _: &mut Tx) -> bool {
    let tabs = [Tab::Link, Tab::Log, Tab::Journal, Tab::Spaces, Tab::Agents, Tab::Sessions, Tab::Skills, Tab::Setup];
    if let Some(tab) = ('1'..='8').zip(tabs).find(|(digit, _)| event.is_command(*digit)).map(|(_, tab)| tab) {
        show_tab(ui, tab);
        return true;
    }
    event.key == Key::Escape && ui.tab == Tab::Link && escape(ui)
}

/// Starts or ends a look at the work log. A look starts by remembering what had been seen
/// before it, so the new work keeps its heading while it is read, and ends by counting
/// everything up to now as seen.
fn look_at_log(ui: &mut Ui, looking: bool) {
    if looking {
        ui.log_seen = ui.hub.session().settings.worklog_seen_at;
    }
    ui.hub.worklog_seen();
}

/// Switches the console to `tab`.
fn show_tab(ui: &mut Ui, tab: Tab) {
    if (ui.tab == Tab::Log) != (tab == Tab::Log) {
        look_at_log(ui, tab == Tab::Log);
    }
    ui.tab = tab;
}

/// The console window came to the front or went behind. With the Log tab showing, that is where
/// a look at the work log starts and ends.
pub fn console_focus(ui: &mut Ui, focused: bool) {
    ui.hub.console_is_focused(focused);
    if ui.tab == Tab::Log {
        look_at_log(ui, focused);
    }
}

/// A tab's button. `news` is how many things under it are new, shown beside its name.
fn tab_button(ui: &Ui, tab: Tab, caption: &str, news: usize, tint: Color) -> El {
    let active = ui.tab == tab;
    let mut face = row().gap(6.0).items_center().child(label(caption, if active { tint } else { dim() }));
    if news > 0 {
        face = face.child(el().h(14.0).min_w(14.0).px(4.0).center().radius(7.0).fill(tint.alpha(0.22)).child(text(news.to_string()).font(theme::LABEL).color(tint)));
    }
    el().key(format!("tab-{caption}"))
        .role("tab")
        .label(if news > 0 { format!("{caption}, {news} new") } else { caption.to_owned() })
        .focusable(true)
        .h(28.0)
        // Narrow enough that all eight, and the count on Log, stay on one row at the default width.
        .px(7.0)
        .center()
        .fill(if active { tint.alpha(0.16) } else { tint.alpha(0.0) })
        .hover_fill(tint.alpha(0.1))
        .border(1.0, if active { tint.alpha(0.7) } else { tint.alpha(0.18) })
        .radius(2.0)
        .child(face)
        .on_press(move |ui: &mut Ui| show_tab(ui, tab))
}

fn kind_color(kind: Kind) -> Color {
    theme::c(match kind {
        Kind::Note => theme::CYAN,
        Kind::Sticky | Kind::Focus => theme::AMBER,
        Kind::Todo => theme::GREEN,
        Kind::Ask | Kind::Reply => theme::VIOLET,
        Kind::Action => theme::RED,
        Kind::Work => theme::SLATE,
    })
}

/// A small choice among a few: lit when it is the one chosen.
fn chip(key: String, caption: &str, active: bool, tint: Color) -> El {
    el().key(key)
        .role("button")
        .label(caption.to_owned())
        .focusable(true)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(2.0)
        .fill(if active { tint.alpha(0.16) } else { tint.alpha(0.0) })
        .hover_fill(tint.alpha(0.08))
        .border(1.0, if active { tint.alpha(0.7) } else { tint.alpha(0.18) })
        .child(label(caption, if active { tint } else { dim() }))
}

/// The journal: everything logged, newest first, narrowed by words or by kind. Todos are ticked
/// off here as well as with `done`.
fn journal_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let query = ui.journal_input.text.trim().to_owned();
    let found = if query.is_empty() { s.journal.recent(300) } else { s.journal.search(&query, 120) };
    let mut entries: Vec<Entry> = found.unwrap_or_default().into_iter().filter(|e| ui.shelf.holds(e.kind)).take(120).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.created_at));
    let offset = s.utc_offset_secs;
    let shelves = [(Shelf::All, "All"), (Shelf::Notes, "Notes"), (Shelf::Todos, "Todos"), (Shelf::Stickies, "Stickies"), (Shelf::Focus, "Focus"), (Shelf::Agent, "Agent")];
    let top = col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().child(field("journal-search", "Search the journal", &ui.journal_input, "Search the journal...", |ui| &mut ui.journal_input, false)))
        .child(row().w_full().gap(6.0).flex_wrap().children(shelves.into_iter().map(|(shelf, caption)| chip(format!("shelf-{caption}"), caption, ui.shelf == shelf, tint).on_press(move |ui: &mut Ui| ui.shelf = shelf))));
    let mut list = col().w_full().gap(2.0);
    let mut day = String::new();
    for e in &entries {
        let stamp = workmate_core::format_stamp(e.created_at, offset);
        if stamp[..10] != day {
            day = stamp[..10].to_owned();
            list = list.child(el().pt(10.0).pb(4.0).child(label(day.clone(), dim())));
        }
        // A meeting's entry holds its whole transcript; its first line says which meeting.
        let body = words(&e.body, theme::BODY, if e.done { dim() } else { ink() }).max_lines(6);
        let mut item = row()
            .w_full()
            .gap(10.0)
            .py(5.0)
            .items_start()
            .child(text(format_clock(e.created_at, offset)).font(theme::CODE).color(dim()).w(44.0))
            .child(el().w(58.0).child(label(e.kind.as_str(), kind_color(e.kind))));
        if e.kind == Kind::Todo {
            let (id, done) = (e.id.clone(), e.done);
            let green = theme::c(theme::GREEN);
            item = item.child(
                el().key(format!("todo-{}", e.id))
                    .role("button")
                    .label(if done { "Done. Press to open it again." } else { "Open. Press to mark it done." })
                    .focusable(true)
                    .size(16.0, 16.0)
                    .mt(2.0)
                    .center()
                    .radius(2.0)
                    .border(1.0, if done { green.alpha(0.7) } else { dim().alpha(0.7) })
                    .hover_fill(green.alpha(0.2))
                    .child(el().size(8.0, 8.0).radius(1.0).fill(if done { green } else { green.alpha(0.0) }))
                    .on_press(move |ui: &mut Ui| ui.hub.set_todo_done(&id, !done)),
            );
        }
        list = list.child(item.child(body));
    }
    if entries.is_empty() {
        let nothing = if query.is_empty() && ui.shelf == Shelf::All { "Nothing logged yet. Try: note: my first note" } else { "Nothing in the journal matches." };
        list = list.child(text(nothing).font(theme::BODY).color(dim()));
    }
    col().w_full().grow(1.0).min_h(0.0).gap(8.0).child(top).child(col().key("journal").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list))
}

fn nature_color(nature: Nature) -> Color {
    theme::c(match nature {
        Nature::Changes => theme::CYAN,
        Nature::Lookups => theme::SLATE,
        Nature::Problems => theme::RED,
    })
}

/// Who did a piece of work, as a picture: the pet for the main agent, a lettered tile for a worker.
fn work_face(s: &Session, worker: Option<&str>, color: Color) -> El {
    let Some(role) = worker else {
        return sprite(&s.settings.pet, Pose::Stand, 0, false, 1.0);
    };
    let initial = role.chars().find(|c| c.is_alphanumeric()).unwrap_or('W').to_uppercase().to_string();
    el().size(PET_BOX[0] / SPRITE_SCALE, PET_BOX[1] / SPRITE_SCALE)
        .center()
        .child(el().size(36.0, 36.0).center().radius(2.0).fill(color.alpha(0.1)).border(1.0, color.alpha(0.55)).child(text(initial).font(theme::CLOCK).color(color)))
}

/// A line that opens and closes what is under it.
fn fold(key: String, caption: String, what: &str, open: bool, toggle: impl Fn(&mut Ui) + 'static) -> El {
    row()
        .key(key)
        .role("button")
        .label(format!("{} {what}", if open { "Hide" } else { "Show" }))
        .focusable(true)
        .w_full()
        .gap(8.0)
        .items_start()
        .radius(2.0)
        .hover_fill(dim().alpha(0.08))
        .child(text(if open { "▾" } else { "▸" }).font(theme::CODE).color(dim()).w(12.0))
        .child(text(caption).font(theme::CODE).color(dim()).wrap().grow(1.0).shrink())
        .on_press(toggle)
}

/// One turn or worker's task inside a piece of work: when, who, one line on it, and, when
/// pressed, its steps and what the agent said at the end.
fn work_part(ui: &Ui, s: &Session, item: &worklog::Item, pet_name: &str, tint: Color) -> El {
    let work = &item.work;
    let red = theme::c(theme::RED);
    let open = ui.open_work.contains(&item.id);
    let mut part = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(10.0)
            .items_start()
            .child(text(format_clock(item.at, s.utc_offset_secs)).font(theme::CODE).color(dim()))
            .child(el().pt(2.0).child(label(item.who(pet_name), if work.worker { theme::c(theme::VIOLET) } else { tint })))
            .child(words(&item.headline, theme::BODY, theme::quiet())),
    );
    match work.outcome {
        Outcome::Done => {}
        Outcome::Stopped => part = part.child(words(if work.error.is_empty() { "Stopped before it was finished." } else { &work.error }, theme::BODY, red)),
        Outcome::Failed => part = part.child(words(&format!("Failed: {}", if work.error.is_empty() { "it did not finish." } else { &work.error }), theme::BODY, red)),
    }
    let id = item.id.clone();
    part = part.child(fold(format!("work-fold-{}", item.id), work.counts(), "the steps and the reply", open, move |ui: &mut Ui| {
        if !ui.open_work.remove(&id) {
            ui.open_work.insert(id.clone());
        }
    }));
    if open {
        let mut more = col().w_full().pl(20.0).gap(8.0);
        if work.summarised {
            more = more.child(text(format!("Asked: {}", work.request.lines().next().unwrap_or("").trim())).font(theme::BODY).color(dim()).wrap());
        }
        if !work.steps.is_empty() {
            more = more.child(steps_list(&work.steps));
        }
        if !work.reply.trim().is_empty() {
            more = more.child(col().w_full().gap(4.0).child(label(if work.worker { "Its report" } else { "The reply" }, dim())).child(rich(&work.reply, theme::quiet())));
        }
        part = part.child(more);
    }
    part
}

/// One entry of the work log: a piece of work summed up in a sentence, with who worked on it
/// and when. Pressed, it opens into the turns and workers' tasks that went into it, the files
/// they changed, and a way to the conversation.
fn work_card(ui: &Ui, s: &Session, thread: &worklog::Thread, pet_name: &str, tint: Color) -> El {
    let nature = thread.nature();
    let color = nature_color(nature);
    let violet = theme::c(theme::VIOLET);
    let open = ui.open_threads.contains(&thread.id);
    let offset = s.utc_offset_secs;
    let people = thread.people(pet_name);
    let (from, to) = (format_clock(thread.began(), offset), format_clock(thread.ended(), offset));
    let mut top = row().w_full().gap(10.0).items_center();
    for (i, who) in people.iter().enumerate() {
        let main = who == pet_name && thread.items.iter().any(|item| !item.work.worker);
        top = top.child(label(if i + 1 < people.len() { format!("{who} +") } else { who.clone() }, if main { tint } else { violet }));
    }
    top = top
        .child(text(if from == to { to } else { format!("{from} to {to}") }).font(theme::CODE).color(dim()))
        .child(el().grow(1.0))
        .child(label(nature.caption(), color));
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(5.0).child(top).child(words(&thread.headline(), theme::HEADLINE, ink()));
    // How it ended, when it ended badly, without having to open it.
    let last = thread.last();
    if last.work.outcome != Outcome::Done {
        let why = match (last.work.outcome, last.work.error.trim()) {
            (Outcome::Stopped, "") => "Stopped before it was finished.".to_owned(),
            (_, "") => "Failed: it did not finish.".to_owned(),
            (Outcome::Stopped, why) => why.to_owned(),
            (_, why) => format!("Failed: {why}"),
        };
        body = body.child(words(&why, theme::BODY, theme::c(theme::RED)));
    }
    let id = thread.id.clone();
    body = body.child(fold(format!("thread-fold-{}", thread.id), thread.counts(), "what went into it", open, move |ui: &mut Ui| {
        if !ui.open_threads.remove(&id) {
            ui.open_threads.insert(id.clone());
        }
    }));
    if open {
        let mut more = col().w_full().pl(20.0).gap(10.0);
        for item in &thread.items {
            more = more.child(work_part(ui, s, item, pet_name, tint));
        }
        let files = thread.files();
        if !files.is_empty() {
            more = more.child(col().w_full().gap(3.0).child(label("Files changed", dim())).children(files.iter().map(|file| words(file, theme::CODE, theme::quiet()))));
        }
        // The whole conversation is a press away, unless it is the one already open.
        let conversation = thread.first().work.conversation.clone();
        if !conversation.is_empty() && conversation != s.session_id {
            more = more.child(row().child(button(format!("thread-session-{}", thread.id), "Open the conversation", tint).on_press(move |ui: &mut Ui| {
                ui.hub.open_session(&conversation);
                show_tab(ui, Tab::Link);
            })));
        }
        body = body.child(more);
    }
    // The face is the main agent's when it took part, and the first worker's otherwise.
    let face = thread.items.iter().all(|i| i.work.worker).then(|| thread.first().who(pet_name));
    row().key(format!("thread-{}", thread.id)).w_full().gap(14.0).py(12.0).items_start().child(work_face(s, face, violet)).child(body)
}

/// The work log: a summary of the journal. One entry is one piece of work, whatever number of
/// requests, workers and steps it took, summed up in a sentence; newest first, with what ended
/// since the last look at the top. The journal keeps every entry; this says what came of them.
fn log_tab(ui: &Ui, s: &Session, pet_name: &str, tint: Color, now: i64) -> El {
    let log = worklog::log(&s.journal, 400);
    let count = |nature: Option<Nature>| log.iter().filter(|t| nature.is_none_or(|n| t.nature() == n)).count();
    let shelves = std::iter::once((None, "All")).chain(Nature::ALL.into_iter().map(|n| (Some(n), n.caption())));
    let chips = row().w_full().gap(6.0).flex_wrap().children(shelves.map(|(shelf, caption)| {
        let (active, color) = (ui.log_shelf == shelf, shelf.map_or(tint, nature_color));
        el().key(format!("log-shelf-{caption}"))
            .role("button")
            .label(format!("{caption}, {}", count(shelf)))
            .focusable(true)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(13.0)
            .fill(if active { color.alpha(0.16) } else { color.alpha(0.0) })
            .hover_fill(color.alpha(0.08))
            .border(1.0, if active { color.alpha(0.7) } else { tint.alpha(0.18) })
            .child(row().gap(6.0).items_center().child(label(caption, if active { color } else { dim() })).child(text(count(shelf).to_string()).font(theme::LABEL).color(dim())))
            .on_press(move |ui: &mut Ui| ui.log_shelf = shelf)
    }));
    let mut list = col().w_full();
    let mut under: Option<Section> = None;
    for thread in log.iter().filter(|t| ui.log_shelf.is_none_or(|n| t.nature() == n)) {
        let section = worklog::section(thread.ended(), now, ui.log_seen, s.utc_offset_secs);
        if under.as_ref() != Some(&section) {
            let (title, aside) = match &section {
                // Before the first look there is no "last looked" to count from.
                Section::New if ui.log_seen <= 0 => ("New".to_owned(), String::new()),
                Section::New => ("Since you last looked".to_owned(), format!(", {}", worklog::ago(now - ui.log_seen))),
                Section::Today => ("Today".to_owned(), String::new()),
                Section::Yesterday => ("Yesterday".to_owned(), String::new()),
                Section::Day(day) => (day.clone(), String::new()),
            };
            let first = under.is_none();
            list = list.child(row().w_full().pt(if first { 4.0 } else { 22.0 }).pb(2.0).items_end().child(text(title).font(theme::HEADING).color(ink())).child(text(aside).font(theme::HEADING).color(dim())));
            under = Some(section);
        } else {
            list = list.child(el().w_full().h(1.0).fill(tint.alpha(0.12)));
        }
        list = list.child(work_card(ui, s, thread, pet_name, tint));
    }
    if under.is_none() {
        let nothing = if log.is_empty() {
            "No work logged yet. When the agent and its workers finish a piece of work, it is summed up here in a sentence: what came of it, who worked on it, and, when you open it, the turns that went into it."
        } else {
            "No work of that kind yet."
        };
        list = list.child(text(nothing).font(theme::BODY).color(dim()).wrap());
    }
    col().w_full().grow(1.0).min_h(0.0).gap(8.0).child(chips).child(col().key("worklog").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list))
}

/// Delegated worker agents: what each was asked, what it is doing, its approvals, and its
/// whole conversation.
fn agents_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let mut agents = ui.hub.agent_snapshots();
    // Those still at work, and so able to need the user, come first.
    agents.sort_by_key(|a| a.finished);
    let mut list = col().w_full().gap(14.0);
    if agents.is_empty() {
        list = list.child(
            text("No delegated agents yet. The main agent can call delegate_task through Workmate's MCP tools to start workers; each gets its own conversation, tools and approval prompts.")
                .font(theme::BODY)
                .color(dim())
                .wrap(),
        );
    }
    for agent in agents {
        let color = if agent.error.is_some() {
            theme::c(theme::RED)
        } else if agent.gate.is_some() && !agent.finished {
            theme::c(theme::AMBER)
        } else if agent.finished {
            theme::c(theme::GREEN)
        } else {
            tint
        };
        let title = if agent.role.trim().is_empty() { agent.goal.clone() } else { format!("{} · {}", agent.role, agent.goal) };
        // A finished worker is one line until asked for: its report is already in the conversation.
        let folded = agent.finished && !ui.open_agents.contains(&agent.id);
        if agent.finished {
            let id = agent.id.clone();
            list = list.child(
                row()
                    .key(format!("agent-fold-{}", agent.id))
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(text(if folded { "▸" } else { "▾" }).font(theme::CODE).color(dim()).w(12.0))
                    .child(text(title.clone()).font(theme::BODY).color(theme::quiet()).truncate().grow(1.0).shrink())
                    .child(label(agent.status.clone(), color))
                    .child(button(format!("agent-show-{}", agent.id), if folded { "Show" } else { "Hide" }, dim()).on_press(move |ui: &mut Ui| {
                        if !ui.open_agents.remove(&id) {
                            ui.open_agents.insert(id.clone());
                        }
                    })),
            );
            if folded {
                continue;
            }
        }
        let mut card = col()
            .key(format!("agent-{}", agent.id))
            .w_full()
            .gap(6.0)
            .padding(10.0)
            .radius(2.0)
            .fill(theme::c(0x000000).alpha(0.3))
            .border(1.0, color.alpha(0.5))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(text(title).font(theme::BODY).color(ink()).wrap().grow(1.0).shrink())
                    .child(label(agent.status.clone(), color)),
            )
            .child(label(format!("depth {} · parent {}", agent.depth, agent.parent_id), dim()));
        if let Some(live) = &agent.live {
            card = card.child(text(live.clone()).font(theme::CODE).color(tint).wrap());
        }
        if let Some(worktree) = &agent.worktree {
            card = card.child(label(format!("isolated worktree: {worktree}"), dim()));
        }
        if let Some(error) = &agent.error {
            card = card.child(text(format!("Error: {error}")).font(theme::BODY).color(theme::c(theme::RED)).wrap());
        }
        if let Some(gate) = &agent.gate {
            if !agent.finished {
                card = card.child(gate_card(ui, "", Some(agent.id.clone()), gate, None, 1));
            }
        }
        for entry_line in &agent.transcript {
            // Full lines, never clamped: the agents tab scrolls.
            card = card.child(if entry_line.role == Role::Tool && !entry_line.steps.is_empty() {
                work_line(&entry_line.text, &entry_line.steps, entry_line.at, ui.expanded.contains(&entry_line.at))
            } else {
                line(entry_line, color)
            });
        }
        if !agent.finished {
            let id = agent.id.clone();
            card = card.child(button(format!("agent-stop-{}", agent.id), "Stop agent", theme::c(theme::RED)).on_press(move |ui: &mut Ui| ui.hub.stop_agent(&id)));
        }
        list = list.child(card);
    }
    let _ = s;
    col().key("agents").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list)
}

/// A server's address the way it is typed: SSH, the usual kind, without its prefix.
fn shown_address(address: &str) -> String {
    let address = address.trim();
    address.strip_prefix("ssh://").unwrap_or(address).to_owned()
}

fn save_server(ui: &mut Ui) {
    let invite = std::mem::take(&mut ui.invite_input.text);
    ui.invite_input.clear();
    ui.server_said = match ui.hub.link_server(&ui.server_input.text, &invite) {
        Ok(address) => {
            ui.server_input = TextEdit::new(shown_address(&address));
            String::new()
        }
        Err(why) => why,
    };
}

/// Setup's part for the server: where it is, how the connection is doing, and leaving it.
fn server_section(ui: &Ui, s: &Session, tint: Color) -> El {
    let linked = !s.settings.sync_server.trim().is_empty();
    let connected = ui.hub.server().is_some();
    let typed = ui.server_input.text.trim();
    let mut all = section("Server", tint)
        .child(text("A server is Workmate running on a machine that is always on. Your journal is the same on every device linked to it, and a conversation started there keeps going when this computer sleeps.").font(theme::BODY).color(dim()).wrap())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(field("server-address", "Server address", &ui.server_input, "Server address, e.g. you@your-server", |ui| &mut ui.server_input, false))
                .child(button("server-save", if linked { "Reconnect" } else { "Connect" }, tint).on_press(save_server)),
        );
    // Only a server reached over the web asks for a code; one reached over SSH knows this computer by its key.
    if typed.starts_with("ws") {
        all = all.child(row().w_full().gap(8.0).child(field("server-invite", "Invitation code", &ui.invite_input, "Invitation code from the server (first time only)", |ui| &mut ui.invite_input, false)));
    }
    let state = ui.hub.link_state();
    let (color, note) = if !ui.server_said.is_empty() {
        (theme::c(theme::AMBER), ui.server_said.clone())
    } else if !linked {
        (dim(), "Not linked to a server. The machine has to be running Workmate (\"workmate serve\") and has to accept this computer over SSH. Then type its address above, the way you would for SSH, and press Connect.".to_owned())
    } else if connected {
        (theme::c(theme::GREEN), state)
    } else {
        (theme::c(theme::AMBER), if state.is_empty() { "Connecting.".to_owned() } else { state })
    };
    all = all.child(text(note).font(theme::BODY).color(color).wrap());
    if linked {
        all = all.child(row().gap(10.0).items_center().child(button("server-unlink", "Disconnect from server", theme::c(theme::RED)).on_press(|ui: &mut Ui| {
            ui.hub.unlink_server();
            ui.server_input.clear();
            ui.server_said = "No longer linked. What was shared so far stays on this computer.".into();
        })));
    }
    all
}

/// Previous conversations, newest first: open one to continue it, or start a new one.
fn sessions_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let history = ui.hub.history(s);
    let current_id = s.session_id.clone();
    let query = ui.session_input.text.trim().to_lowercase();
    let mut list = col().w_full().gap(8.0);
    // Workers' conversations are kept, but they are not the user's own: they go below.
    let mut workers = col().w_full().gap(8.0);
    let mut any_worker = false;
    if history.is_empty() {
        list = list.child(text("No saved sessions yet. Every conversation is saved automatically.").font(theme::BODY).color(dim()).wrap());
    } else if !query.is_empty() && !history.iter().any(|e| e.title.to_lowercase().contains(&query)) {
        list = list.child(text("No session has that in its title.").font(theme::BODY).color(dim()).wrap());
    }
    for entry in history.iter().filter(|e| query.is_empty() || e.title.to_lowercase().contains(&query)) {
        let id = entry.id.clone();
        let current = id == current_id;
        let stamp = workmate_core::format_stamp(entry.updated_at, s.utc_offset_secs);
        // A conversation whose agent runs on another device says where.
        let elsewhere = entry.home.as_deref().filter(|home| *home != s.device).map(|home| format!(" · on {}", s.device_name(home))).unwrap_or_default();
        let meta = format!(
            "{stamp} · {} message{}{}{elsewhere}",
            entry.message_count,
            if entry.message_count == 1 { "" } else { "s" },
            if entry.imported { " · found in Pi's history" } else { "" }
        );
        let mut card = col()
            .key(format!("session-{id}"))
            .w_full()
            .gap(4.0)
            .py(6.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(text(entry.title.clone()).font(theme::BODY).color(if current { tint } else { ink() }).wrap().grow(1.0).shrink())
                    .child(label(if current { "CURRENT" } else { "" }, tint)),
            )
            .child(row().w_full().gap(10.0).items_center().child(label(meta, dim()).grow(1.0).shrink()));
        if !current {
            card = card.child(
                button(format!("session-open-{id}"), "Continue this session", tint).on_press(move |ui: &mut Ui| {
                    ui.hub.open_session(&id);
                    ui.tab = Tab::Link;
                }),
            );
        }
        if entry.parent_id.is_some() {
            any_worker = true;
            workers = workers.child(card);
        } else {
            list = list.child(card);
        }
    }
    let mut top = row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(field("session-search", "Search sessions", &ui.session_input, "Search by title...", |ui| &mut ui.session_input, false))
        .child(button("session-new", "New session", tint).on_press(|ui: &mut Ui| {
            ui.hub.new_session();
            ui.tab = Tab::Link;
        }));
    // With a server connected, a conversation can be started there: its agent keeps working
    // when this computer sleeps, and any device can carry it on.
    if let Some((_, name)) = ui.hub.server() {
        top = top.child(button("session-new-server", &format!("New on {name}"), tint).on_press(|ui: &mut Ui| {
            ui.hub.new_session_on_server();
            ui.tab = Tab::Link;
        }));
    }
    let mut all = col().w_full().gap(14.0).child(section("Your conversations", tint)).child(list);
    if any_worker {
        all = all.child(section("Workers' conversations", tint)).child(workers);
    }
    col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(top).child(col().key("sessions").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(all))
}

fn skills_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let installed = ui.hub.skills(&s.skills_dir);
    // Workmate's own installs first; the shared folder can be long and is not managed here, so
    // it goes last, below the registry.
    let mut installed_list = col().w_full().gap(8.0);
    let mut shared_list = col().w_full().gap(8.0);
    if !installed.iter().any(|s| s.source == "workmate") {
        installed_list = installed_list.child(text("Nothing installed here yet. Pick one from the trusted registry below, or add a local skill folder.").font(theme::BODY).color(dim()).wrap());
    }
    for skill in installed.iter() {
        let id = skill.id.clone();
        let managed = skill.source == "workmate";
        let where_from = if managed { "installed in Workmate" } else { "shared · ~/.agents/skills" };
        let mut item = row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(text(skill.name.clone()).font(theme::BODY).color(ink()))
                    .child(text(skill.description.clone()).font(theme::BODY).color(dim()).wrap().max_lines(2))
                    .child(label(where_from, dim())),
            );
        if !managed {
            shared_list = shared_list.child(item);
            continue;
        }
        if managed {
            item = item.child(button(format!("skill-remove-{}", skill.id), "Remove", theme::c(theme::RED)).on_press(move |ui: &mut Ui| {
                ui.skills_note.clear();
                ui.hub.submit(&format!("skill remove {id}"));
            }));
        }
        installed_list = installed_list.child(item);
    }

    let mut registry_list = col().w_full().gap(8.0);
    for entry in workmate_core::skills::REGISTRY {
        let already = installed.iter().any(|s| s.id == entry.id || s.name.eq_ignore_ascii_case(entry.name));
        let id = entry.id;
        let action = if s.skill_downloads.iter().any(|d| d == id) {
            label("Downloading…", tint)
        } else if already {
            label("Installed", theme::c(theme::GREEN))
        } else {
            button(format!("skill-install-{id}"), "Install", tint).on_press(move |ui: &mut Ui| {
                ui.skills_note.clear();
                ui.hub.install_skill(id);
            })
        };
        let item = row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(3.0)
                    .child(row().gap(8.0).items_center().child(text(entry.name.to_owned()).font(theme::BODY).color(ink())).child(label(entry.source, dim())))
                    .child(text(entry.description.to_owned()).font(theme::BODY).color(dim()).wrap().max_lines(2)),
            )
            .child(action);
        registry_list = registry_list.child(item);
    }

    let mut content = col()
        .w_full()
        .gap(18.0)
        .child(text("Skills are folders of instructions and scripts the agent loads only when a task needs them. Install from the trusted registry below, from a local folder, or paste a GitHub link: a repository installs every skill in it, a link to one folder installs just that skill. Skills from a link are not vetted and can include scripts I may run, so add only ones you trust. Installing needs git and an internet connection.").font(theme::BODY).color(dim()).wrap());
    // The tab's own complaint if there is one, else how the last install or removal went.
    let note = if ui.skills_note.is_empty() { s.skill_note.as_str() } else { ui.skills_note.as_str() };
    if !note.is_empty() {
        content = content.child(text(note.to_owned()).font(theme::BODY).color(tint).wrap().max_lines(4));
    }
    content = content
        .child(section("Installed", tint).child(installed_list))
        .child(
            section("Add a skill from a folder or GitHub", tint).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(field("skill-path", "Skill folder or GitHub repo", &ui.skill_input, "Paste a GitHub URL, or a folder path, e.g. https://github.com/user/repo", |ui| &mut ui.skill_input, false))
                    .child(button("skill-add", "Add", tint).on_press(|ui: &mut Ui| {
                        let source = ui.skill_input.text.trim().to_owned();
                        if source.is_empty() {
                            ui.skills_note = "Enter a GitHub URL or a skill folder first.".into();
                            return;
                        }
                        ui.skill_input.clear();
                        ui.skills_note.clear();
                        ui.hub.install_skill(&source);
                    })),
            ),
        )
        .child(section("Trusted registry", tint).child(registry_list));
    if installed.iter().any(|s| s.source != "workmate") {
        content = content.child(section("Shared with other agents", tint).child(text("Already available to me from ~/.agents/skills. Manage them there.").font(theme::BODY).color(dim()).wrap()).child(shared_list));
    }
    col().key("skills").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(content)
}

fn field(key: &'static str, name: &str, edit: &TextEdit, hint: &str, bind: fn(&mut Ui) -> &mut TextEdit, secret: bool) -> El {
    let mut input = text_input(edit, theme::CODE).key(key).label(name.to_owned()).single_line().color(ink()).placeholder(hint.to_owned(), dim()).grow(1.0).shrink().on_edit(bind);
    if secret {
        input = input.secure();
    }
    row().grow(1.0).shrink().h(32.0).px(10.0).items_center().radius(2.0).fill(theme::c(0x000000).alpha(0.35)).border(1.0, theme::c(theme::CYAN).alpha(0.3)).child(input)
}

/// Like [`field`], but for a secret that should be masked while typed.
fn secret_field(key: &'static str, name: &str, edit: &TextEdit, hint: &str, bind: fn(&mut Ui) -> &mut TextEdit) -> El {
    row()
        .grow(1.0)
        .shrink()
        .h(32.0)
        .px(10.0)
        .items_center()
        .radius(2.0)
        .fill(theme::c(0x000000).alpha(0.35))
        .border(1.0, theme::c(theme::CYAN).alpha(0.3))
        .child(text_input(edit, theme::CODE).key(key).label(name.to_owned()).single_line().color(ink()).placeholder(hint.to_owned(), dim()).grow(1.0).shrink().secure().on_edit(bind))
}

/// Stores (or, when blank, removes) a key under a user-chosen name for spaces to reference.
fn save_named_key(ui: &mut Ui) {
    let name = ui.named_key_name.text.trim().to_lowercase();
    // Checked before the secret is taken, so a bad name does not throw away what was pasted.
    if let Err(why) = hub::named_key_id(&name) {
        ui.setup_note = why;
        return;
    }
    let secret = std::mem::take(&mut ui.named_key_secret.text);
    ui.named_key_secret.clear();
    let stored = hub::store_named_key(&name, &secret);
    let mut note = match &stored {
        Ok(()) if secret.trim().is_empty() => format!("Removed the named key \"{name}\"."),
        Ok(()) => format!("Saved key named \"{name}\" to {}. Use it on a space with: space set <space> key {name}", hub::storage_place()),
        Err(e) => format!("Could not save the key: {e}"),
    };
    // The agent reads its key when it starts, so the current space picks this one up by a
    // restart, as saving a provider key does.
    let (in_use, busy) = {
        let s = ui.hub.session();
        (s.resolved().key_ref.is_some_and(|k| k.trim().eq_ignore_ascii_case(&name)), s.is_busy())
    };
    if stored.is_ok() && in_use {
        if busy {
            note.push_str(" The agent is working; it will use this key from its next restart.");
        } else {
            ui.hub.start_agent();
        }
    }
    ui.setup_note = note;
}

/// Saves a global spend cap from its box on the Spaces tab. What is typed is checked here: a
/// `budget set` command that does not parse is, like any other text, a request for the agent.
fn save_global_cap(ui: &mut Ui, monthly: bool) {
    let typed = if monthly { ui.budget_monthly_input.text.trim().to_owned() } else { ui.budget_daily_input.text.trim().to_owned() };
    let period = if monthly { "monthly" } else { "daily" };
    let command = if typed.is_empty() { format!("budget set {period} off") } else { format!("budget set {period} {typed}") };
    if matches!(command::parse(&command), command::Command::Budget(command::BudgetAction::Set { .. })) {
        ui.budget_note.clear();
        ui.hub.submit(&command);
    } else {
        ui.budget_note = format!("\"{typed}\" is not an amount. Type a number of dollars such as 5 or 12.50, or leave the box blank for no {period} cap.");
    }
}

fn save_key(ui: &mut Ui) {
    let provider = ui.hub.session().settings.provider.clone();
    if provider.is_empty() {
        ui.setup_note = "Choose a provider first.".into();
        return;
    }
    let key = std::mem::take(&mut ui.key_input.text);
    ui.key_input.clear();
    ui.setup_note = match hub::store_key(&provider, &key) {
        Ok(()) if key.trim().is_empty() => format!("Removed the stored key for {provider}."),
        Ok(()) => format!("Key for {provider} saved to {}.", hub::storage_place()),
        Err(e) => format!("Could not save the key: {e}"),
    };
    ui.hub.start_agent();
}

fn save_summary(ui: &mut Ui) {
    let model = ui.summary_input.text.trim().to_owned();
    ui.hub.set_summary_model(&model);
    ui.models_note = "Summary model saved.".into();
}

fn save_decider(ui: &mut Ui) {
    let model = ui.decider_input.text.trim().to_owned();
    ui.hub.set_decision_model(&model);
    ui.models_note = if model.is_empty() { "Decisions model off.".into() } else { "Decisions model saved.".into() };
}

fn save_model(ui: &mut Ui) {
    let model = ui.model_input.text.trim().to_owned();
    ui.hub.set_model(&model);
    ui.setup_note = "Model saved.".into();
}

fn section(title: &str, tint: Color) -> El {
    col().w_full().gap(8.0).child(label(title, tint)).child(rule(tint))
}

/// A setting that is on or off: a switch, what it is, and what it does, all one press target.
/// The caller adds the press.
fn switch(key: &'static str, on: bool, title: &str, detail: &str) -> El {
    let green = theme::c(theme::GREEN);
    let track = el()
        .w(32.0)
        .h(18.0)
        .mt(1.0)
        .radius(9.0)
        .fill(if on { green.alpha(0.3) } else { theme::c(0x000000).alpha(0.4) })
        .border(1.0, if on { green.alpha(0.8) } else { dim().alpha(0.6) })
        .child(el().absolute(if on { 17.0 } else { 3.0 }, 3.0).size(10.0, 10.0).radius(5.0).fill(if on { green } else { dim() }));
    let mut words_col = col().grow(1.0).shrink().gap(2.0).child(text(title.to_owned()).font(theme::BODY).color(ink()).wrap());
    if !detail.is_empty() {
        words_col = words_col.child(text(detail.to_owned()).font(theme::BODY).color(dim()).wrap());
    }
    row()
        .key(key)
        .role("button")
        .label(format!("{title}: {}", if on { "on" } else { "off" }))
        .focusable(true)
        .w_full()
        .gap(12.0)
        .px(6.0)
        .py(5.0)
        .items_start()
        .radius(2.0)
        .hover_fill(dim().alpha(0.07))
        .child(track)
        .child(words_col)
}

/// A numbered step of setting the agent up.
fn step(number: &str, what: &str, tint: Color) -> El {
    row().w_full().gap(8.0).items_center().pt(4.0).child(el().size(18.0, 18.0).center().radius(9.0).border(1.0, tint.alpha(0.6)).child(label(number, tint))).child(text(what.to_owned()).font(theme::BODY).color(ink()))
}

/// A small whole number with a button either side.
fn stepper(key: &'static str, caption: &str, value: u32, range: (u32, u32), tint: Color, set: fn(&mut settings::Settings, u32)) -> El {
    let (least, most) = range;
    row()
        .gap(8.0)
        .items_center()
        .child(text(caption.to_owned()).font(theme::BODY).color(ink()).w(170.0))
        .child(button(format!("{key}-less"), "-", if value > least { tint } else { dim() }).on_press(move |ui: &mut Ui| {
            if value > least {
                ui.hub.update_settings(move |s| set(s, value - 1));
            }
        }))
        .child(el().w(26.0).center().child(text(value.to_string()).font(theme::CLOCK).color(ink())))
        .child(button(format!("{key}-more"), "+", if value < most { tint } else { dim() }).on_press(move |ui: &mut Ui| {
            if value < most {
                ui.hub.update_settings(move |s| set(s, value + 1));
            }
        }))
}

fn setup_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let chosen = totems::totem(&s.settings.pet);
    let pets = row().w_full().gap(8.0).flex_wrap().children(totems::TOTEMS.iter().map(|t| {
        let active = t.id == chosen.id;
        let id = t.id;
        col().key(format!("pet-{}", t.id))
            .role("button")
            .label(format!("{} the {}", t.name, t.animal))
            .focusable(true)
            .w(92.0)
            .py(8.0)
            .gap(2.0)
            .items_center()
            .radius(2.0)
            .fill(if active { tint.alpha(0.14) } else { tint.alpha(0.0) })
            .hover_fill(tint.alpha(0.08))
            .border(1.0, if active { tint.alpha(0.7) } else { tint.alpha(0.15) })
            .child(label(t.name, if active { tint } else { ink() }))
            .child(text(t.animal).font(theme::READOUT).color(dim()))
            .on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.pet = id.to_owned()))
    }));
    let providers = row().w_full().gap(6.0).flex_wrap().children(settings::PROVIDERS.iter().map(|p| {
        let active = s.settings.provider == *p;
        let name = *p;
        el().key(format!("provider-{p}"))
            .role("button")
            .label(name.to_owned())
            .focusable(true)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(2.0)
            .fill(if active { tint.alpha(0.16) } else { tint.alpha(0.0) })
            .hover_fill(tint.alpha(0.08))
            .border(1.0, if active { tint.alpha(0.7) } else { tint.alpha(0.18) })
            .child(label(name, if active { tint } else { dim() }))
            .on_press(move |ui: &mut Ui| {
                ui.hub.update_settings(|s| s.provider = name.to_owned());
                ui.setup_note = if hub::stored_key(name).is_some() { format!("Using the stored key for {name}.") } else { format!("Now paste your {name} API key below.") };
            })
    }));
    let (agent_color, agent_text) = match &s.agent {
        AgentStatus::Ready => (theme::c(theme::GREEN), "Agent online.".to_owned()),
        AgentStatus::Off(reason) => (theme::c(theme::AMBER), reason.clone()),
    };
    let speak = s.settings.speak;
    let computer = s.settings.computer_use;
    let yolo = s.policy.yolo;
    let roam = s.settings.roam;
    let (meeting_detect, meeting_auto, meeting_notes) = (s.settings.meeting_detect, s.settings.meeting_auto, s.settings.meeting_notes);
    let in_meeting = s.meeting.is_some();
    let meeting_calendar = s.settings.meeting_calendar;
    let calendar_note = crate::meeting::calendar_note(meeting_calendar);
    let max_children = s.settings.max_children.max(1);
    let max_depth = s.settings.max_depth.max(1);
    // macOS asks for these two; other platforms report "unsupported" and need neither.
    let ungranted: Vec<&str> = [(rune::privacy::Permission::Accessibility, "Accessibility"), (rune::privacy::Permission::ScreenRecording, "Screen Recording")]
        .into_iter()
        .filter(|(permission, _)| computer && matches!(rune::privacy::status(*permission), rune::privacy::PermissionStatus::Denied | rune::privacy::PermissionStatus::NotDetermined))
        .map(|(_, name)| name)
        .collect();
    let computer_note = if !crate::COMPUTER_USE_BUILT {
        "This build has no computer use. Rebuild with: cargo build --release -p workmate --features computer-use".to_owned()
    } else if !ungranted.is_empty() {
        format!("Allow Workmate under System Settings, Privacy & Security: {}. Then turn this off and on again.", ungranted.join(" and "))
    } else if computer {
        "The agent can list and read your windows, screenshots included, and those go to your model provider. Every click, keystroke and typed text asks you first.".to_owned()
    } else {
        "Lets the agent see and control your other apps. Off: it cannot see your screen.".to_owned()
    };
    let allow = col().w_full().gap(4.0).children(s.settings.always_allow.iter().enumerate().map(|(i, command)| {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(text(command.clone()).font(theme::CODE).color(ink()).truncate().grow(1.0).shrink())
            .child(button(format!("allow-x-{i}"), "Remove", theme::c(theme::RED)).on_press(move |ui: &mut Ui| {
                ui.hub.update_settings(|s| {
                    if i < s.always_allow.len() {
                        s.always_allow.remove(i);
                    }
                })
            }))
    }));
    let current_model = s.settings.model.clone();
    let models = row().w_full().gap(8.0).flex_wrap().children(s.settings.models.iter().enumerate().map(|(i, model)| {
        let active = *model == current_model;
        let id = model.clone();
        button(format!("model-{i}"), model, if active { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| {
            ui.model_input = TextEdit::new(id.clone());
            ui.hub.set_model(&id);
        })
    }));
    let voice_ready = workmate_core::voice::model_ready(&crate::ear::model());
    let talk_key = s.settings.talk_hotkey.clone();
    let voice_note = if !crate::ear::BUILT {
        "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice".to_owned()
    } else if let Some(busy) = crate::ear::status(&s.ear) {
        busy
    } else if !voice_ready {
        format!("To talk to me, download the speech model first (about {} MB, once, from huggingface.co). After that nothing you say leaves this computer.", workmate_core::voice::MODEL_MEGABYTES)
    } else if talk_key.trim().is_empty() {
        "No talk key is set (talk_hotkey in machine.json).".to_owned()
    } else {
        format!("Hold {talk_key}, speak, and let go. What you say is turned into text on this computer and answered aloud. Holding the key also stops me talking.")
    };
    let current_decider = s.settings.decision_model.clone();
    let deciders = row().w_full().gap(8.0).flex_wrap().children(s.settings.decision_models.iter().enumerate().map(|(i, model)| {
        let active = *model == current_decider;
        let id = model.clone();
        button(format!("decider-{i}"), model, if active { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| {
            ui.decider_input = TextEdit::new(id.clone());
            ui.hub.set_decision_model(&id);
        })
    }));
    let queue = s.settings.queue_while_busy;
    let agent_off = s.agent != AgentStatus::Ready;
    let mut status = row().w_full().gap(10.0).items_center().child(text(agent_text).font(theme::BODY).color(agent_color).wrap().grow(1.0).shrink());
    if agent_off {
        status = status.child(button("setup-restart", "Restart agent", tint).on_press(|ui: &mut Ui| ui.hub.start_agent()));
    }
    // What a new user must do comes first and in order: provider, key, and only then the rest.
    let mut agent = section("Agent · bring your own key", tint)
        .child(status)
        .child(step("1", "Choose who runs the model", tint))
        .child(providers)
        .child(step("2", "Paste your API key for them", tint))
        .child(row().w_full().gap(8.0).child(field("api-key", "API key", &ui.key_input, &format!("Paste API key (stored in {}, never in settings)", hub::storage_place()), |ui| &mut ui.key_input, true)).child(button("key-save", "Save key", tint).on_press(save_key)))
        .child(step("3", "Pick a chat model, or leave it to the provider", tint))
        .child(row().w_full().gap(8.0).child(field("model", "Model", &ui.model_input, "Model id (optional; blank uses the provider default)", |ui| &mut ui.model_input, false)).child(button("model-save", "Save", tint).on_press(save_model)))
        .child(models);
    if !ui.setup_note.is_empty() {
        agent = agent.child(text(ui.setup_note.clone()).font(theme::BODY).color(tint).wrap());
    }
    let mut more_models = section("Helper models", tint)
        .child(text("Summary model: writes one sentence on what I did after a task with several steps. Blank uses the chat model; a small, cheap chat model is a good choice. \"off\" shows plain counts.").font(theme::BODY).color(dim()).wrap())
        .child(row().w_full().gap(8.0).child(field("summary", "Summary model", &ui.summary_input, "Summary model id (blank: the chat model; off: none)", |ui| &mut ui.summary_input, false)).child(button("summary-save", "Save", tint).on_press(save_summary)))
        .child(text("Decisions model: not a chat model. Used only with computer use, on OpenRouter, to find things on screen and check what it shows. Blank turns it off.").font(theme::BODY).color(dim()).wrap())
        .child(row().w_full().gap(8.0).child(field("decider", "Decisions model", &ui.decider_input, "Decisions model id, e.g. typesafe/jev-1.14 (optional)", |ui| &mut ui.decider_input, false)).child(button("decider-save", "Save", tint).on_press(save_decider)))
        .child(deciders);
    if !ui.models_note.is_empty() {
        more_models = more_models.child(text(ui.models_note.clone()).font(theme::BODY).color(tint).wrap());
    }
    let named_keys = section("Named keys · for spaces", tint)
        .child(text("A space can run on its own API key. Store it here under a name (letters, digits, - and _), then pick that name in the Spaces tab or run: space set <space> key <name>. Leave the key blank to remove the named key.").font(theme::BODY).color(dim()).wrap())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(field("named-key-name", "Key name", &ui.named_key_name, "Key name, e.g. acme-key", |ui| &mut ui.named_key_name, false))
                .child(secret_field("named-key-secret", "Named API key", &ui.named_key_secret, "Paste the key (stored encrypted, never in settings)", |ui| &mut ui.named_key_secret))
                .child(button("named-key-save", "Save named key", tint).on_press(save_named_key)),
        );
    let content = col()
        .w_full()
        .gap(18.0)
        .child(agent)
        .child(named_keys)
        .child(
            section("Your mutupo", tint)
                .child(pets)
                .child(text(chosen.praise).font(theme::BODY).color(dim()))
                .child(switch("roam", roam, "Walks around", "Strolls along the screen when you are not talking to it. Drag it anywhere; it keeps to the level you put it down at.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.roam = !roam))),
        )
        .child(
            section("While I work", tint)
                .child(switch("queue", queue, "New requests wait their turn", "On: what you type while I work is queued and sent when I finish; \"Send now\" on a queued request interrupts. Off: it reaches me at once and steers the work.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.queue_while_busy = !queue)))
                .child(switch("yolo", yolo, "Approve everything without asking, this session", "Not saved: it resets when Workmate restarts. Catastrophic commands and dangerous key combinations are still refused.").on_press(move |ui: &mut Ui| ui.hub.set_yolo(!yolo)))
                .child(el().pt(4.0).child(text("Commands I may run without asking").font(theme::BODY).color(ink())))
                .child(allow)
                .child(text("Everything else asks first. Commands that chain, pipe or redirect always ask.").font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Voice", tint)
                .child(switch("speak", speak, "Speak typed replies aloud", "What you say aloud is always answered aloud.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.speak = !speak)))
                .child(row().gap(10.0).items_center().child(
                    button("voice-model", if voice_ready { "Speech model: ready" } else { "Download speech model" }, if voice_ready { theme::c(theme::GREEN) } else { tint }).on_press(|ui: &mut Ui| crate::ear::download(&ui.hub)),
                ))
                .child(text(voice_note).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Meetings", tint)
                .child(row().gap(10.0).items_center().child(button("meeting-now", if in_meeting { "Stop listening" } else { "Listen to a meeting now" }, if in_meeting { theme::c(theme::GREEN) } else { tint }).on_press(move |ui: &mut Ui| ui.hub.submit(if in_meeting { "meeting stop" } else { "meeting" }))))
                .child(switch("meeting-detect", meeting_detect, "Notice calls", "When Zoom, Teams, FaceTime, Slack or a browser keeps the microphone, I put up a card offering to listen.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_detect = !meeting_detect)))
                .child(switch("meeting-auto", meeting_auto, "Listen without asking", "Start as soon as a call is noticed, with no card.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_auto = !meeting_auto)))
                .child(switch("meeting-calendar", meeting_calendar, "Read the calendar", &calendar_note).on_press(move |ui: &mut Ui| {
                    if !meeting_calendar {
                        crate::meeting::ask_for_calendar();
                    }
                    ui.hub.update_settings(|s| s.meeting_calendar = !meeting_calendar)
                }))
                .child(switch("meeting-notes", meeting_notes, "Notes by the agent", "When a meeting ends, the transcript is sent to your model provider for a summary, decisions and action items. Off keeps it on this computer.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_notes = !meeting_notes)))
                .child(text(if crate::ear::BUILT {
                    "I don't join the call: I listen on this computer. Your microphone is \"Me\", the computer's sound is \"Them\", and both are turned into text here with the speech model above; no audio is saved. I stop when the call ends. The transcript goes to the journal and the meetings folder."
                } else {
                    "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice"
                }).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Computer use", tint).child(switch("computer-use", computer, "Control other apps", &computer_note).on_press(move |ui: &mut Ui| {
                if !computer && crate::COMPUTER_USE_BUILT {
                    // The driver never prompts when it is linked into an app; the app asks.
                    rune::privacy::request(rune::privacy::Permission::Accessibility, |_| {});
                    rune::privacy::request(rune::privacy::Permission::ScreenRecording, |_| {});
                }
                ui.hub.update_settings(|s| s.computer_use = !computer);
            })),
        )
        .child(
            section("Delegation", tint)
                .child(stepper("max-children", "Workers at once", max_children, (1, 5), tint, |s, n| s.max_children = n))
                .child(stepper("max-depth", "Delegation depth", max_depth, (1, 3), tint, |s, n| s.max_depth = n))
                .child(text("Workers get a fresh conversation, the same tools, and their own approval prompts (auto-approve, when on, covers them too); only their final report and a receipt return. Depth 1 means workers cannot delegate again. Each further worker counts against the limit; changing this restarts the agent.").font(theme::BODY).color(dim()).wrap()),
        )
        .child(more_models)
        .child(server_section(ui, s, tint));
    col().key("setup").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(content)
}

/// Loads a space's current values into the Spaces tab editor fields.
fn load_space(ui: &mut Ui, sp: &workmate_core::spaces::Space) {
    ui.space_selected = Some(sp.id.clone());
    ui.space_brief = TextEdit::new(if sp.brief.is_empty() { String::new() } else { sp.brief.clone() });
    ui.space_pet_name = TextEdit::new(sp.persona.name.clone().unwrap_or_default());
    ui.space_color = TextEdit::new(sp.persona.color.clone().unwrap_or_default());
    ui.space_greeting = TextEdit::new(sp.persona.greeting.clone().unwrap_or_default());
    ui.space_budget_daily = TextEdit::new(sp.overrides.daily_budget_usd.map(|v| format!("{v}")).unwrap_or_default());
    ui.space_budget_monthly = TextEdit::new(sp.overrides.monthly_budget_usd.map(|v| format!("{v}")).unwrap_or_default());
    ui.space_model = TextEdit::new(sp.overrides.model.clone().unwrap_or_default());
    ui.space_key = TextEdit::new(sp.overrides.key_ref.clone().unwrap_or_default());
}

/// A `space set` value where an empty box means "inherit from global".
fn inherit_or(text: &str) -> &str {
    let t = text.trim();
    if t.is_empty() { "inherit" } else { t }
}

/// The Spaces tab: every space, which are active, the editor for the selected one, global
/// budget caps, spend and background jobs.
fn spaces_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let now = now_ms();
    let spaces = s.journal.spaces(false).unwrap_or_default();
    let all_spaces = s.journal.spaces(true).unwrap_or_default();
    let active: Vec<String> = s.settings.active_spaces.clone();
    let current = active.last().cloned();
    let offset = s.utc_offset_secs;
    let space_name = |id: &str| all_spaces.iter().find(|x| x.id == id).map(|x| x.name.clone()).unwrap_or_else(|| "Inbox".to_owned());

    let create = row()
        .w_full()
        .gap(8.0)
        .child(field("space-new", "New space", &ui.space_input, "Name, optionally: Name for purpose", |ui| &mut ui.space_input, false))
        .child(button("space-new-save", "Create space", tint).on_press(|ui: &mut Ui| {
            let text = ui.space_input.text.trim().to_owned();
            if !text.is_empty() {
                ui.hub.submit(&format!("space new {text}"));
                ui.space_input = TextEdit::new("");
            }
        }));

    let mut list = col().w_full().gap(6.0);
    for sp in &spaces {
        let is_active = active.iter().any(|a| a == &sp.id);
        let is_current = current.as_deref() == Some(sp.id.as_str());
        let handle = sp.handle.clone();
        let handle_enter = sp.handle.clone();
        let sp_for_edit = sp.clone();
        let selected = ui.space_selected.as_deref() == Some(sp.id.as_str());
        let enter_caption = if is_active { "Leave" } else { "Enter" };
        let mut row_el = row()
            .key(format!("space-row-{}", sp.handle))
            .w_full()
            .gap(8.0)
            .items_center()
            .padding(8.0)
            .radius(2.0)
            .fill(if selected { tint.alpha(0.10) } else { theme::c(0x000000).alpha(0.22) })
            .border(1.0, if is_current { tint.alpha(0.7) } else { tint.alpha(0.18) })
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(text(format!("{}  @{}", sp.name, sp.handle)).font(theme::BODY).color(ink()))
                    .child(text(if sp.purpose.is_empty() { "No purpose set".to_owned() } else { sp.purpose.clone() }).font(theme::CODE).color(dim()).truncate())
                    .child(text(if is_current { "● current space" } else if is_active { "○ active" } else { "· not active" }).font(theme::LABEL).color(if is_active { tint } else { dim() })),
            )
            .child(button(format!("space-enter-{handle}"), enter_caption, if is_active { dim() } else { tint }).on_press(move |ui: &mut Ui| {
                let cmd = if is_active { format!("space off {handle_enter}") } else { format!("space use {handle_enter}") };
                ui.hub.submit(&cmd);
            }))
            .child(button(format!("space-edit-{handle}"), "Edit", tint).on_press(move |ui: &mut Ui| load_space(ui, &sp_for_edit)));
        if sp.id != workmate_core::spaces::INBOX_ID {
            let archive_handle = sp.handle.clone();
            let archive_id = sp.id.clone();
            row_el = row_el.child(button(format!("space-archive-{handle}"), "Archive", theme::c(theme::RED)).on_press(move |ui: &mut Ui| {
                ui.hub.submit(&format!("space archive {archive_handle}"));
                if ui.space_selected.as_deref() == Some(archive_id.as_str()) {
                    ui.space_selected = None;
                }
            }));
        }
        list = list.child(row_el);
    }
    if spaces.is_empty() {
        list = list.child(text("No spaces yet. Create one above.").font(theme::BODY).color(dim()));
    }

    // Editor for the selected space.
    let mut editor = col().w_full().gap(8.0);
    let selected_space = ui.space_selected.as_deref().and_then(|id| spaces.iter().find(|x| x.id == id)).cloned();
    if let Some(sp) = selected_space {
        let handle = sp.handle.clone();
        let handle2 = handle.clone();
        let handle3 = handle.clone();
        let handle4 = handle.clone();
        let handle5 = handle.clone();
        let handle6 = handle.clone();
        let handle7 = handle.clone();
        let handle8 = handle.clone();
        let handle9 = handle.clone();
        let resolved = workmate_core::spaces::resolve(&s.settings, Some(&sp));
        let status = workmate_core::budget::status(&s.journal, &s.settings, Some(&sp), now, offset).ok();
        editor = editor
            .child(label(format!("Editing {} (@{})", sp.name, sp.handle), tint))
            .child(text(format!("In force: {} the {} · model {} · {}{}", resolved.pet_name, crate::totems::totem(&resolved.totem).animal, if resolved.model.is_empty() { "provider default".to_owned() } else { resolved.model.clone() }, status.as_ref().map(|b| b.summary()).unwrap_or_default(), if status.as_ref().is_some_and(|b| b.exhausted()) { " · exhausted" } else { "" })).font(theme::BODY).color(dim()).wrap())
            .child(label("Brief", dim()))
            .child(row().w_full().gap(8.0).child(field("space-brief", "Space brief", &ui.space_brief, "Context and conventions for this space", |ui| &mut ui.space_brief, false)).child(button("space-brief-save", "Save brief", tint).on_press(move |ui: &mut Ui| {
                let text = ui.space_brief.text.trim().to_owned();
                if !text.is_empty() { ui.hub.submit(&format!("space brief {handle}: {text}")); }
            })))
            .child(label("Persona", dim()))
            .child({
                let handle_global = handle2.clone();
                let chosen_totem = sp.persona.totem.clone();
                let mut picker = row().w_full().gap(6.0).flex_wrap().children(totems::TOTEMS.iter().map(|t| {
                    let active_totem = chosen_totem.as_deref() == Some(t.id);
                    let h = handle2.clone();
                    let id = t.id;
                    chip(format!("space-totem-{}", t.id), &format!("{} the {}", t.name, t.animal), active_totem, tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {h} totem {id}")))
                }));
                picker = picker.child(chip("space-totem-global".to_owned(), "Global pet", chosen_totem.is_none(), tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle_global} totem inherit"))));
                picker
            })
            .child(row().w_full().gap(8.0).flex_wrap()
                .child(field("space-pet-name", "Pet name", &ui.space_pet_name, "What the pet is called here (blank: inherit)", |ui| &mut ui.space_pet_name, false))
                .child(button("space-pet-name-save", "Save name", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle3} pet-name {}", inherit_or(&ui.space_pet_name.text)))))
                .child(field("space-color", "Colour", &ui.space_color, "Accent colour, e.g. #ff8800 (blank: inherit)", |ui| &mut ui.space_color, false))
                .child(button("space-color-save", "Save colour", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle4} color {}", inherit_or(&ui.space_color.text))))))
            .child(row().w_full().gap(8.0)
                .child(field("space-greeting", "Greeting", &ui.space_greeting, "Said when you enter this space (blank: inherit)", |ui| &mut ui.space_greeting, false))
                .child(button("space-greeting-save", "Save greeting", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle5} greeting {}", inherit_or(&ui.space_greeting.text))))))
            .child(label("Model, key and budget (blank inherits global)", dim()))
            .child(row().w_full().gap(8.0).flex_wrap()
                .child(field("space-model", "Space model", &ui.space_model, "Model id (blank: inherit global)", |ui| &mut ui.space_model, false))
                .child(button("space-model-save", "Save model", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle6} model {}", inherit_or(&ui.space_model.text)))))
                .child(field("space-key", "Space key", &ui.space_key, "Named key, e.g. acme-key (blank: global key)", |ui| &mut ui.space_key, false))
                .child(button("space-key-save", "Save key", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle7} key {}", inherit_or(&ui.space_key.text))))))
            .child(row().w_full().gap(8.0).flex_wrap()
                .child(field("space-budget-daily", "Daily cap", &ui.space_budget_daily, "Daily USD cap (blank: inherit global)", |ui| &mut ui.space_budget_daily, false))
                .child(button("space-budget-daily-save", "Save daily cap", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle8} budget {}", inherit_or(&ui.space_budget_daily.text)))))
                .child(field("space-budget-monthly", "Monthly cap", &ui.space_budget_monthly, "Monthly USD cap (blank: inherit global)", |ui| &mut ui.space_budget_monthly, false))
                .child(button("space-budget-monthly-save", "Save monthly cap", tint).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("space set {handle9} monthly-budget {}", inherit_or(&ui.space_budget_monthly.text))))));
    } else {
        editor = editor.child(text("Select Edit on a space to change its brief, persona, model, key or budget.").font(theme::BODY).color(dim()).wrap());
    }

    // Global budget caps + per-space spend.
    let hub_status = workmate_core::budget::status(&s.journal, &s.settings, None, now, offset).ok();
    let mut spend_rows = col().w_full().gap(3.0);
    if let Some(st) = &hub_status {
        spend_rows = spend_rows.child(text(format!("Hub (all spaces): {} rolling into every space's cap", st.summary())).font(theme::CODE).color(dim()).wrap());
    }
    for sp in &spaces {
        if let Ok(st) = workmate_core::budget::status(&s.journal, &s.settings, Some(sp), now, offset) {
            let ex = if st.exhausted() { " · exhausted" } else { "" };
            spend_rows = spend_rows.child(row().w_full().gap(8.0).items_center().child(label(&sp.name, tint).w(160.0)).child(text(format!("{}{ex}", st.summary())).font(theme::CODE).color(dim()).wrap().grow(1.0)));
        }
    }
    let budgets = section("Budgets", tint)
        .child(row().w_full().gap(8.0).flex_wrap()
            .child(field("budget-daily-global", "Global daily cap", &ui.budget_daily_input, "Global daily cap in USD, blank or off for none", |ui| &mut ui.budget_daily_input, false))
            .child(button("budget-daily-save", "Save global daily", tint).on_press(|ui: &mut Ui| save_global_cap(ui, false)))
            .child(field("budget-monthly-global", "Global monthly cap", &ui.budget_monthly_input, "Global monthly cap in USD, blank or off for none", |ui| &mut ui.budget_monthly_input, false))
            .child(button("budget-monthly-save", "Save global monthly", tint).on_press(|ui: &mut Ui| save_global_cap(ui, true))))
        .child(if ui.budget_note.is_empty() { el() } else { text(ui.budget_note.clone()).font(theme::BODY).color(theme::c(theme::AMBER)).wrap() })
        .child(spend_rows);

    // Background jobs.
    let jobs = s.journal.jobs(None, true).unwrap_or_default();
    let mut job_rows = col().w_full().gap(4.0);
    if jobs.is_empty() {
        job_rows = job_rows.child(text("No background jobs yet. Queue one from the quest bar with: work in <space>: <task>").font(theme::BODY).color(dim()).wrap());
    } else {
        for j in jobs.iter().take(12) {
            let jid = j.id.clone();
            let live = matches!(j.status.as_str(), "queued" | "running" | "interrupted");
            let detail = if !j.result.trim().is_empty() { j.result.trim().chars().take(160).collect::<String>() } else if !j.error.trim().is_empty() { j.error.trim().chars().take(160).collect::<String>() } else if !j.checkpoint.trim().is_empty() { j.checkpoint.trim().chars().take(120).collect::<String>() } else { String::new() };
            let status_color = match j.status.as_str() { "done" => theme::c(theme::GREEN), "failed" | "cancelled" | "interrupted" => theme::c(theme::AMBER), _ => tint };
            let mut r = row().w_full().gap(8.0).items_center()
                .child(label(&j.status, status_color).w(86.0))
                .child(text(format!("{}: {}", space_name(&j.space_id), j.title)).font(theme::BODY).color(ink()).grow(1.0).shrink().wrap());
            if !detail.is_empty() {
                r = r.child(text(detail).font(theme::CODE).color(dim()).wrap().max_lines(2).w(300.0));
            }
            if live {
                r = r.child(button(format!("job-stop-{}", j.id), "Stop", theme::c(theme::AMBER)).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("jobs stop {jid}"))));
            }
            job_rows = job_rows.child(r);
        }
    }
    let jobs_section = section("Background jobs", tint).child(job_rows);

    let content = col()
        .w_full()
        .gap(18.0)
        .child(section("Spaces", tint).child(create).child(list))
        .child(section("Space editor", tint).child(editor))
        .child(budgets)
        .child(jobs_section);
    col().key("spaces").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(content)
}

/// The console window: the pet on the left, the conversation, journal and setup on the right.
pub fn console(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    if ui.surface == Surface::Sheet {
        return sheet();
    }
    if ui.surface == Surface::Companion {
        // Lets a headless snapshot render the overlay inside the window. WORKMATE_SNAP_BACKDROP
        // (hex, e.g. 000000) changes the colour behind it: two snapshots on different colours
        // give the overlay's true transparency, for laying it over a picture of a desktop.
        let behind = std::env::var("WORKMATE_SNAP_BACKDROP").ok().and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()).unwrap_or(0x3A4A5C);
        return el().w_full().h_full().fill(theme::c(behind)).child(companion(ui, cx));
    }
    let s = ui.hub.session();
    let now = now_ms();
    let mood = s.mood(now);
    let (totem_id, pet_name, custom) = persona_of(&s);
    let tint = theme::accent_for(mood, custom);
    let totem = totems::totem(&totem_id);

    let today = {
        let start = workmate_core::day_start_ms(now, s.utc_offset_secs);
        let entries = s.journal.between(start, start + 86_400_000).unwrap_or_default();
        let focus: i64 = entries.iter().filter(|e| e.kind == Kind::Focus).filter_map(|e| e.meta.get("minutes").and_then(|m| m.as_i64())).sum();
        let count = |k: Kind| entries.iter().filter(|e| e.kind == k).count();
        let open = s.journal.of_kind(Kind::Todo, true, 500).map(|t| t.len()).unwrap_or(0);
        [("Focus min", focus.to_string()), ("Notes", count(Kind::Note).to_string()), ("Todos", open.to_string())]
    };
    // Each count opens the journal on what it counts.
    let stats = row().w_full().gap(8.0).children(today.into_iter().zip([Shelf::Focus, Shelf::Notes, Shelf::Todos]).map(|((name, value), shelf)| {
        col().key(format!("stat-{name}"))
            .role("button")
            .label(format!("{value} {name}. Press to see them in the journal."))
            .focusable(true)
            .grow(1.0)
            .py(8.0)
            .items_center()
            .gap(2.0)
            .radius(2.0)
            .border(1.0, tint.alpha(0.2))
            .hover_fill(tint.alpha(0.1))
            .child(text(value).font(theme::CLOCK).color(ink()))
            .child(label(name, dim()))
            .on_press(move |ui: &mut Ui| {
                ui.journal_input = TextEdit::new("");
                ui.shelf = shelf;
                ui.tab = Tab::Journal;
            })
    }));
    let phase = match &s.pomodoro.phase {
        pomodoro::Phase::Focus { topic, .. } if !topic.is_empty() => format!("Focus: {topic}"),
        pomodoro::Phase::Focus { .. } => "Focus session".to_owned(),
        pomodoro::Phase::Break { .. } => "On a break".to_owned(),
        pomodoro::Phase::Idle => totem.praise.to_owned(),
    };
    let side = col()
        .w(280.0)
        .h_full()
        .padding(18.0)
        .gap(14.0)
        .items_center()
        .child(text(pet_name.to_uppercase()).font(theme::TITLE).color(tint))
        .child(label(format!("{} · mutupo", totem.animal), dim()))
        .child(el().grow(1.0))
        .child(pet_card(&s, now))
        .child(text(phase).font(theme::BODY).color(dim()).wrap().align(rune::Align::Center).max_lines(2))
        .child(el().grow(1.0))
        .child(stats);

    let agents = ui.hub.agent_snapshots();
    let active_agents = agents.iter().filter(|a| !a.finished).count();
    let waiting_gates = agents.iter().filter(|a| !a.finished && a.gate.is_some()).count();
    // Work that ended since the log was last looked at is counted on its tab, until it is opened.
    let unseen_work = if ui.tab == Tab::Log { 0 } else { worklog::unseen(&s.journal, s.settings.worklog_seen_at) };
    let tabs = row()
        .w_full()
        .gap(4.0)
        .flex_wrap()
        .child(tab_button(ui, Tab::Link, "Chat", 0, tint))
        .child(tab_button(ui, Tab::Log, "Log", unseen_work, tint))
        .child(tab_button(ui, Tab::Journal, "Journal", 0, tint))
        .child(tab_button(ui, Tab::Spaces, "Spaces", 0, tint))
        .child(tab_button(ui, Tab::Agents, "Agents", 0, if waiting_gates > 0 { theme::c(theme::AMBER) } else { tint }))
        .child(tab_button(ui, Tab::Sessions, "Sessions", 0, tint))
        .child(tab_button(ui, Tab::Skills, "Skills", 0, tint))
        .child(tab_button(ui, Tab::Setup, "Setup", 0, tint));
    let body = match ui.tab {
        Tab::Link => {
            let mut link = col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(transcript(ui, &s, tint));
            if active_agents > 0 || waiting_gates > 0 {
                let color = if waiting_gates > 0 { theme::c(theme::AMBER) } else { tint };
                link = link.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(label(format!("Workers: {active_agents} active · {waiting_gates} waiting for approval"), color).grow(1.0).shrink())
                        .child(button("open-agents", "View agents", tint).on_press(|ui: &mut Ui| ui.tab = Tab::Agents)),
                );
            }
            if let Some(offer) = &s.meeting_offer {
                link = link.child(meeting_offer_card(offer));
            }
            link.children(gate_cards(ui, &s, &pet_name, usize::MAX)).child(composer(ui, &s, tint))
        }
        Tab::Log => log_tab(ui, &s, &pet_name, tint, now),
        Tab::Journal => journal_tab(ui, &s, tint),
        Tab::Spaces => spaces_tab(ui, &s, tint),
        Tab::Agents => agents_tab(ui, &s, tint),
        Tab::Sessions => sessions_tab(ui, &s, tint),
        Tab::Skills => skills_tab(ui, &s, tint),
        Tab::Setup => setup_tab(ui, &s, tint),
    };
    let main = panel(tint).grow(1.0).min_w(0.0).h_full().child(
        // The tabs have a row to themselves: beside the name they pushed the status, and the last of them, off the edge.
        col().w_full().h_full().min_h(0.0).padding(18.0).gap(12.0).child(header("Workmate", &s.status(now), tint, el())).child(tabs).child(rule(tint)).child(body),
    );
    row()
        .w_full()
        .h_full()
        .padding(14.0)
        .gap(14.0)
        .fill(theme::c(0x02070D))
        .radial_gradient([0.16, 0.62], [0.5, 0.6], [(0.0, tint.alpha(0.1)), (1.0, tint.alpha(0.0))])
        .child(side)
        .child(main)
}

/// Fills the session with a believable afternoon, for snapshots.
pub fn demo(ui: &mut Ui) {
    let now = now_ms();
    let mut s = ui.hub.session();
    s.agent = AgentStatus::Ready;
    s.submit("note: API key for staging rotates on Friday", now - 3_000_000);
    s.submit("todo: reply to Tariro about the invoice", now - 2_400_000);
    s.submit("sticky: stand-up moved to 10:30", now - 2_000_000);
    s.submit("todo: review the auth pull request", now - 1_500_000);
    s.submit("pomodoro 25 on the auth bug", now - 9 * 60_000);
    s.submit("what is still open from this morning?", now - 20_000);
    s.on_agent(workmate_core::pi::PiEvent::MessageEnd { text: "Two things are open: replying to Tariro about the invoice, and reviewing the auth pull request. Your staging key also rotates on Friday.".into(), error: None, usage: None }, now - 15_000);
    s.on_agent(workmate_core::pi::PiEvent::Settled { aborted: false }, now - 15_000);
}

/// A few spaces, an edited space, budgets and a background job, for the Spaces tab snapshot.
pub fn demo_spaces(ui: &mut Ui) {
    demo(ui);
    let now = now_ms();
    let selected = {
        let mut s = ui.hub.session();
        let _ = s.submit("space new Workmate Dev for the repo and PRs", now - 100);
        let _ = s.submit("space new Client Acme for the redesign", now - 90);
        let _ = s.submit("space use workmate-dev", now - 80);
        let _ = s.submit("space set workmate-dev totem nzou", now - 70);
        let _ = s.submit("space set workmate-dev pet-name Tembo", now - 60);
        let _ = s.submit("space set workmate-dev color #ff8800", now - 50);
        let _ = s.submit("space set workmate-dev budget 5", now - 40);
        let _ = s.submit("space set workmate-dev greeting Ready when you are.", now - 30);
        let _ = s.submit("budget set daily 20", now - 20);
        let _ = s.submit("work in workmate-dev: fix the failing gate test", now - 10);
        s.journal.find_space("workmate-dev").ok().flatten()
    };
    if let Some(sp) = selected {
        load_space(ui, &sp);
    }
    ui.budget_daily_input = TextEdit::new("20");
}

/// A conversation longer than the window, to check that it follows the newest line.
pub fn demo_long(ui: &mut Ui) {
    demo(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    for i in 1..=14 {
        s.submit(&format!("note: long-conversation filler line number {i}"), now - 10_000 + i);
    }
    s.submit("find staging", now - 100);
}

/// A reply far longer than the bubble or the quest bar, in a transcript at its full length:
/// to check that it reads from the top, scrolls, and still draws quickly.
pub fn demo_long_reply(ui: &mut Ui) {
    demo(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    let reply = (1..=40).map(|i| format!("{i}. This is point number {i} of a long answer, written out at enough length that it wraps onto a second line in the narrow panel beside the pet.")).collect::<Vec<_>>().join("\n");
    for i in 0..66 {
        s.submit(&format!("explain everything, part {i}"), now - 9_000 + i);
        s.on_agent(workmate_core::pi::PiEvent::MessageEnd { text: reply.clone(), error: None, usage: None }, now - 8_999 + i);
        s.on_agent(workmate_core::pi::PiEvent::Settled { aborted: false }, now - 8_999 + i);
    }
}

/// A turn with several steps, one of them failed, opened to show them; and a request waiting its turn.
pub fn demo_work(ui: &mut Ui) {
    use workmate_core::pi::PiEvent;
    demo(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    s.settings.queue_while_busy = true;
    s.settings.model = "anthropic/claude-sonnet-5-5".into();
    s.settings.models = vec!["anthropic/claude-sonnet-5-5".into(), "anthropic/claude-haiku-5-5".into()];
    s.submit("tidy the old build folders in my shop project", now - 60_000);
    for (i, (tool, args, error)) in [
        ("ls", serde_json::json!({"path": "~/code/shop"}), None),
        ("bash", serde_json::json!({"command": "du -sh ~/code/shop/dist ~/code/shop/.cache"}), None),
        ("bash", serde_json::json!({"command": "rm -rf ~/code/shop/.cache"}), Some("rm: ~/code/shop/.cache/lock: Permission denied")),
        ("bash", serde_json::json!({"command": "rm -rf ~/code/shop/dist"}), None),
    ]
    .into_iter()
    .enumerate()
    {
        s.on_agent(PiEvent::ToolStart { id: format!("t{i}"), tool: tool.into(), args }, now - 50_000);
        s.on_agent(PiEvent::ToolEnd { id: format!("t{i}"), tool: tool.into(), is_error: error.is_some(), output: error.unwrap_or_default().into() }, now - 49_000);
    }
    s.on_agent(PiEvent::MessageEnd { text: "The `dist` folder is gone and 412 MB is free.\n\n- `dist`: removed\n- `.cache`: one lock file would not delete\n\nTo finish it by hand:\n```\nsudo rm -rf ~/code/shop/.cache\n```".into(), error: None, usage: None }, now - 40_000);
    s.on_agent(PiEvent::Settled { aborted: false }, now - 40_000);
    let work = s.transcript.iter().find(|l| !l.steps.is_empty()).map(|l| l.at);
    s.submit("which other projects have a dist folder?", now - 5_000);
    s.submit("and how big are they?", now - 2_000);
    drop(s);
    ui.expanded.extend(work);
    ui.input = TextEdit::new("to");
}

/// A day and a half of finished work for the Log tab: five pieces of work, two of them made of
/// several turns and workers, some new since the last look, and the newest opened.
pub fn demo_worklog(ui: &mut Ui) {
    use workmate_core::worklog::Work;
    demo(ui);
    const MIN: i64 = 60_000;
    let now = now_ms();
    let step = |what: &str, failed: Option<&str>| Step { what: what.into(), failed: failed.map(str::to_owned) };
    let mut s = ui.hub.session();
    // The log was last looked at three hours ago.
    s.settings.worklog_seen_at = now - 3 * 60 * MIN;
    let s = s;
    let here = s.session_id.clone();
    let log = |ago_min: i64, sentence: Option<&str>, work: Work| {
        let entry = work.record(&s.journal, now - ago_min * MIN).expect("in-memory journal");
        if let Some(sentence) = sentence {
            worklog::summarise(&s.journal, &entry.id, sentence, now - ago_min * MIN);
        }
        entry.id
    };
    // Yesterday: one request that a worker did most of.
    let invoices = log(31 * 60, Some("Compared three invoicing tools on price, bank feeds and multi-currency, and wrote the comparison to invoices.md."), Work {
        who: "Researcher".into(),
        worker: true,
        request: "Compare the three invoicing tools Tariro shortlisted and write up which fits a two-person shop".into(),
        took_ms: 6 * MIN + 12_000,
        steps: vec![step("read: ~/notes/shortlist.md", None), step("bash: curl -s https://example.com/pricing", None), step("write: ~/notes/invoices.md", None)],
        reply: "The comparison is in ~/notes/invoices.md. The second tool is the cheapest that has bank feeds; none of the three does multi-currency on its lowest plan.".into(),
        session: "demo-researcher".into(),
        conversation: "demo-yesterday".into(),
        ..Default::default()
    });
    log(31 * 60 - 4, Some("Added a todo to try the second invoicing tool, with a link to the comparison."), Work {
        request: "which invoicing tool should we use? get someone to compare the three on Tariro's shortlist".into(),
        took_ms: 9 * MIN,
        steps: vec![step("workmate delegate task", None), step("workmate journal add", None)],
        reply: "The second one: it is the cheapest with bank feeds. The comparison is in ~/notes/invoices.md and I added a todo to try it.".into(),
        session: "demo-yesterday".into(),
        ..Default::default()
    });
    worklog::sum_up(&s.journal, &invoices, 2, "Compared the three invoicing tools on Tariro's shortlist and picked the second, the cheapest with bank feeds; the comparison is in invoices.md.", now);
    log(28 * 60, Some("Renamed 38 screenshots on the Desktop by date and moved them into Pictures/Screenshots."), Work {
        request: "sort out the screenshots on my desktop".into(),
        took_ms: 48_000,
        steps: vec![step("ls: ~/Desktop", None), step("bash: mkdir -p ~/Pictures/Screenshots", None), step("bash: mv ~/Desktop/Screenshot*.png ~/Pictures/Screenshots/", None)],
        reply: "Done: 38 screenshots are now in Pictures/Screenshots, named by the date they were taken.".into(),
        session: "demo-screenshots".into(),
        ..Default::default()
    });
    // Earlier today.
    log(5 * 60 + 2, Some("Wrote the launch checklist from this morning's notes to launch-checklist.md."), Work {
        request: "turn this morning's notes into a launch checklist for Tariro".into(),
        took_ms: 2 * MIN + 4_000,
        steps: vec![step("workmate journal search", None), step("write: ~/notes/launch-checklist.md", None)],
        reply: "The checklist is in ~/notes/launch-checklist.md: eleven items, three of them yours.".into(),
        session: "demo-morning".into(),
        ..Default::default()
    });
    // Since the last look: the shop project tidied over two requests...
    let shop = log(102, Some("Found three projects with a dist folder; the largest is shop at 412 MB."), Work {
        request: "which of my projects have a dist folder, and how big are they?".into(),
        took_ms: 9_000,
        steps: vec![step("bash: find ~/code -maxdepth 2 -name dist", None), step("bash: du -sh ~/code/shop/dist ~/code/blog/dist ~/code/api/dist", None)],
        reply: "Three: shop (412 MB), blog (38 MB) and api (6 MB).".into(),
        session: "demo-shop".into(),
        ..Default::default()
    });
    log(96, Some("Removed the old dist folder from the shop project; one lock file in .cache would not delete."), Work {
        request: "tidy the old build folders in my shop project".into(),
        took_ms: 65_000,
        steps: vec![
            step("ls: ~/code/shop", None),
            step("bash: du -sh ~/code/shop/dist ~/code/shop/.cache", None),
            step("bash: rm -rf ~/code/shop/.cache", Some("rm: ~/code/shop/.cache/lock: Permission denied")),
            step("bash: rm -rf ~/code/shop/dist", None),
        ],
        reply: "The dist folder is gone and 412 MB is free. One lock file in .cache would not delete; to finish it by hand, remove ~/code/shop/.cache with sudo.".into(),
        session: "demo-shop".into(),
        ..Default::default()
    });
    worklog::sum_up(&s.journal, &shop, 2, "Cleared the old build folder out of the shop project, freeing 412 MB; one lock file in .cache is still there.", now);
    // ...and the auth pull request, by the pet and two workers.
    let auth = log(68, Some("Reviewed the auth pull request and found two things to fix before merging: the session token is logged, and the expiry check is off by one."), Work {
        who: "Reviewer".into(),
        worker: true,
        request: "Review the auth pull request and list anything that must change before it merges".into(),
        took_ms: 3 * MIN + 40_000,
        steps: vec![step("bash: git diff main...auth-refresh", None), step("read: src/auth/session.rs", None), step("read: src/auth/expiry.rs", None), step("grep: token", None)],
        reply: "Two things must change:\n- `session.rs` writes the session token to the log on every refresh.\n- `expiry.rs` treats a token as valid for one second after it expires.\n\nThe rest reads well and the tests cover the refresh path.".into(),
        session: "demo-reviewer".into(),
        conversation: here.clone(),
        ..Default::default()
    });
    log(66, None, Work {
        who: "Tester".into(),
        worker: true,
        request: "Run the checkout tests against the auth-refresh branch".into(),
        outcome: Outcome::Failed,
        error: "429: the model provider is rate limiting requests.".into(),
        took_ms: 71_000,
        steps: vec![step("bash: git status", None), step("bash: npm test -- checkout", None)],
        session: "demo-tester".into(),
        conversation: here.clone(),
        ..Default::default()
    });
    log(41, Some("Stopped the session token being logged and fixed the expiry check, with a test for each."), Work {
        request: "fix the two things the review found".into(),
        took_ms: 4 * MIN + 10_000,
        steps: vec![step("edit: src/auth/session.rs", None), step("edit: src/auth/expiry.rs", None), step("write: tests/auth_expiry.rs", None), step("bash: cargo test auth", None)],
        reply: "Both are fixed and the auth tests pass. The checkout tests have still not run: the tester was rate limited.".into(),
        session: here.clone(),
        ..Default::default()
    });
    worklog::sum_up(&s.journal, &auth, 3, "Reviewed the auth pull request and fixed the two problems the review found; the checkout tests have not run, because the tester was rate limited.", now);
    drop(s);
    ui.tab = Tab::Log;
    ui.log_seen = now - 3 * 60 * MIN;
    ui.open_threads.insert(auth);
}

/// A first launch: nothing said yet, and no agent set up.
pub fn demo_first(ui: &mut Ui) {
    ui.hub.session().agent = AgentStatus::Off("No AI provider is set up yet. Choose one under Setup.".into());
}

pub fn demo_yolo(ui: &mut Ui) {
    demo(ui);
    ui.hub.session().set_yolo(true, now_ms());
}

/// A conversation that lives on a server: its answer so far, an approval waiting there, and
/// something just typed here that is on its way.
pub fn demo_server(ui: &mut Ui) {
    use workmate_core::session::{RemoteStatus, Role};
    use workmate_core::sessions::{self, StoredSession};
    let now = now_ms();
    let mut s = ui.hub.session();
    s.journal.conn_for_demo("INSERT INTO devices (id, name, kind) VALUES ('77', 'vps', 'server')");
    let lines = vec![
        Line::new(Role::User, "Run the nightly import and tell me what failed", now - 60_000),
        Line::new(Role::Pet, "The import ran. 3 of 1,240 rows failed: two have no email, one has a date in the future. I left them in failed.csv.", now - 30_000),
        Line::new(Role::User, "Fix the date and import those three again", now - 20_000),
    ];
    let stored = StoredSession { id: "demo-server".into(), title: "Nightly import".into(), created_at: now - 60_000, updated_at: now - 20_000, pi_session: None, parent_id: None, role: String::new(), space_id: None, home: Some("77".into()), lines };
    sessions::save(&s.journal, &stored).ok();
    s.device = "11".into();
    s.restore_session(&stored, now);
    s.remote_status(RemoteStatus { conversation: "demo-server".into(), busy: true, status: "AWAITING APPROVAL".into(), gate: Some(workmate_core::session::RemoteGate { tool: "bash".into(), input: serde_json::json!({"command": "psql shop -c \"UPDATE imports SET due = '2026-12-31' WHERE id = 1188\""}), summary: "bash: psql shop".into() }), streaming: "The date was 2062, a typo for 2026. I'll correct it and".into() });
    s.remote_sent.push(("m1".into(), "and email me when it's done".into(), false));
}

pub fn demo_gate(ui: &mut Ui) {
    demo(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    s.submit("clean up the old build folders in my project", now - 4_000);
    s.on_agent(workmate_core::pi::PiEvent::ToolStart { id: "t1".into(), tool: "ls".into(), args: serde_json::json!({"path": "~/code/shop"}) }, now - 3_000);
    s.on_agent(workmate_core::pi::PiEvent::Gate { request_id: "g1".into(), tool: "bash".into(), input: serde_json::json!({"command": "rm -rf ~/code/shop/dist ~/code/shop/.cache"}) }, now - 1_000);
    s.on_agent(workmate_core::pi::PiEvent::Gate { request_id: "g2".into(), tool: "write".into(), input: serde_json::json!({"path": "~/code/shop/.gitignore"}) }, now - 900);
}

/// A short morning, for the meeting scenes: little enough that the whole panel shows.
fn demo_before_meeting(ui: &mut Ui) {
    let now = now_ms();
    let mut s = ui.hub.session();
    s.agent = AgentStatus::Ready;
    s.submit("todo: send Tariro the launch checklist", now - 400_000);
    s.submit("sticky: design review at 14:00", now - 300_000);
}

/// A meeting on the calendar is starting, and the pet offers to listen.
pub fn demo_meeting(ui: &mut Ui) {
    demo_before_meeting(ui);
    ui.hub.session().meeting_offer = Some(workmate_core::meeting::Offer {
        title: "Design review".into(),
        why: "\"Design review\" is about to start.".into(),
        url: Some("https://meet.google.com/abc-defg-hij".into()),
        app: None,
        until_ms: i64::MAX,
    });
}

/// Twelve minutes into a meeting the pet is listening to.
pub fn demo_meeting_live(ui: &mut Ui) {
    demo_before_meeting(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    s.meeting = Some(workmate_core::meeting::Live { title: "Design review".into(), started_at: now - (12 * 60 + 4) * 1000, lines: 37 });
    s.note("Listening to \"Design review\" and writing down what is said. I'll stop when the call ends, or when you type \"meeting stop\". Do tell the others that notes are being taken.", now - 2_000);
}

/// The meeting is over and the agent has written its notes.
pub fn demo_meeting_notes(ui: &mut Ui) {
    demo_before_meeting(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    s.note("Meeting: Design review (32 min) is over. The transcript is in the journal and at ~/Library/Application Support/Workmate/meetings/2026-12-23 1400 Design review.md. Writing the notes now.", now - 30_000);
    s.on_agent(
        workmate_core::pi::PiEvent::MessageEnd {
            text: "Summary: the importer ships on Friday behind a flag, and the launch moves to the second week of January so the migration can be rehearsed first.\n\nDecisions\n• Ship the importer on Friday, switched off by default.\n• Move the launch to 12 January.\n\nYour action items\n• Send Tariro the launch checklist by Wednesday.\n\nOther people's\n• Tariro: write the migration plan by Wednesday.\n• Farai: confirm the staging freeze with the platform team.\n\nOpen questions\n• Who signs off the pricing page?".into(),
            error: None, usage: None},
        now - 5_000,
    );
    s.on_agent(workmate_core::pi::PiEvent::Settled { aborted: false }, now - 5_000);
}

fn sheet() -> El {
    use crate::sprite::Pose;
    let mut grid = col().w_full().h_full().fill(theme::c(0x3A4A5C)).padding(8.0).gap(2.0);
    for totem in totems::TOTEMS {
        let mut line = row().gap(2.0).items_center();
        for (pose, frames) in [(Pose::Stand, 0..2), (Pose::Walk, 0..6), (Pose::Sleep, 0..1)] {
            for frame in frames {
                line = line.child(crate::pet::sprite(totem.id, pose, frame, false, 2.0));
            }
        }
        grid = grid.child(line.child(crate::pet::sprite(totem.id, Pose::Stand, 0, true, 2.0)));
    }
    grid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_replies_get_more_bubble_time_and_a_taller_scroll_viewport() {
        let short = Line::new(Role::Pet, "Done.", 0);
        let long = Line::new(Role::Pet, "word ".repeat(700), 0);
        assert_eq!(bubble_ms(&short), BUBBLE_MS + 5 * 50);
        assert!(bubble_ms(&long) > bubble_ms(&short));
        assert_eq!(bubble_ms(&long), 120_000, "capped at two minutes");
        assert_eq!(wrapped_line_count("one\ntwo", 40), 2);
        assert_eq!(wrapped_line_count(&"x".repeat(85), 40), 3);
        assert_eq!(wrapped_line_count("", 40), 1);
        assert!(wrapped_line_count(&"word ".repeat(400), 40) > 10);
    }
}
