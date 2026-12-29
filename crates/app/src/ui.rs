//! What you see: the companion overlay (pet, quest bar, stickies) and the console window. Both
//! are views of the same [`Hub`] session. This file holds the state they share, the conversation
//! and its cards, and the companion; the console's places are in the modules below.

mod console;
mod demo;
mod settings;
mod spaces;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rune::{Color, Cx, Drag, El, Icon, Key, KeyEvent, Phase, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};
use workmate_core::journal::{Entry, Kind};
use workmate_core::progress::Step;
use workmate_core::roam::{Gait, Roam, Wish};
use workmate_core::session::{AgentStatus, Line, Mood, PendingGate, Role, Session};
use workmate_core::worklog::Nature;
use workmate_core::{command, now_ms};

use crate::hub::{self, Hub};
use crate::icons;
use crate::pet::sprite;
use crate::sprite::Pose;
use crate::theme::{self, Accent, button, icon_button, ink, small_button, stated, sub};
use crate::totems;

pub use console::{console, console_focus, console_key};
pub use demo::*;
pub(crate) use spaces::load_space;

/// How long the pet's last words stay in the speech bubble while the quest bar is closed, at
/// minimum. Longer messages stay longer: see [`bubble_ms`].
pub const BUBBLE_MS: i64 = 9_000;

/// How long a particular line stays in the speech bubble: 9 seconds plus 50 ms per character,
/// up to 2 minutes, so a long reply can be read and scrolled before it fades.
pub fn bubble_ms(l: &Line) -> i64 {
    (BUBBLE_MS + l.text.chars().count() as i64 * 50).min(120_000)
}
/// Screen points per art pixel on the desktop. Pixel art is shown only at whole-number scale:
/// 3 here, 2 in the console's sidebar, 1 in lists.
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
pub const CONSOLE_SIZE: (f32, f32) = (960.0, 720.0);
/// The smallest the console window can be resized to.
pub const CONSOLE_MIN_SIZE: (f32, f32) = (760.0, 520.0);
/// How long an approval card ignores its buttons and keys after it appears, so that a key or a
/// click meant for something else cannot approve it.
const GATE_GUARD_MS: i64 = 400;
/// How long a toast stays: with Undo, and without.
const TOAST_UNDO_MS: i64 = 7_000;
const TOAST_MS: i64 = 2_800;
/// A sticky note's width on the desktop.
const STICKY_W: f32 = 220.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Every pet in every pose, for checking the art.
    Sheet,
    /// The always-on-top overlay in the corner of the screen.
    Companion,
    /// The ordinary window.
    Console,
}

/// A place in the console's sidebar: three for every day, three for now and then, and Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    /// The conversation.
    Chat,
    /// What is being worked on now, and what was finished, newest first.
    Activity,
    Journal,
    /// Earlier conversations.
    Conversations,
    Spaces,
    Skills,
    Settings,
}

/// A pane of Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Agent,
    Mutupo,
    Permissions,
    Voice,
    Meetings,
    Computer,
    Budget,
    Appearance,
    Server,
    Advanced,
}

/// Which journal entries the Journal shows.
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

/// What Undo on a toast puts back.
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// A sticky note that was dismissed.
    Sticky(String),
    /// A space that was archived, and whether it had been open.
    Space { id: String, reenter: bool },
    /// A command taken off the list of those that run unasked, and where it stood.
    Allowed(usize, String),
}

/// One line at the bottom of the window: what just happened, and a way back when there is one.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub text: String,
    pub undo: Option<Undo>,
    pub until: i64,
}

/// The key of the work line for the turn still running, in [`Ui::expanded`].
const LIVE_WORK: i64 = -1;
/// How long the speech bubble stays after the pointer leaves it.
const BUBBLE_GRACE_MS: i64 = 4_000;

pub struct Ui {
    pub hub: Arc<Hub>,
    pub surface: Surface,
    pub tab: Tab,
    /// Which pane of Settings is showing.
    pub pane: Pane,
    /// Whether the quest bar beside the pet is open.
    pub open: bool,
    pub input: TextEdit,
    pub key_input: TextEdit,
    pub model_input: TextEdit,
    pub decider_input: TextEdit,
    pub summary_input: TextEdit,
    pub skill_input: TextEdit,
    /// Spaces: the name of a new one, the one whose editor is open, and the editor's boxes.
    pub space_input: TextEdit,
    pub space_selected: Option<String>,
    pub space_purpose: TextEdit,
    pub space_brief: TextEdit,
    pub space_pet_name: TextEdit,
    pub space_color: TextEdit,
    pub space_greeting: TextEdit,
    pub space_budget_daily: TextEdit,
    pub space_budget_monthly: TextEdit,
    pub space_model: TextEdit,
    pub space_key: TextEdit,
    /// What was wrong with the last thing typed in the space editor: which box, and why.
    pub space_note: Option<(&'static str, String)>,
    /// Global budget caps, in Settings.
    pub budget_daily_input: TextEdit,
    pub budget_monthly_input: TextEdit,
    /// Settings: a key stored under a name for spaces to use.
    pub named_key_name: TextEdit,
    pub named_key_secret: TextEdit,
    /// What is being looked for in the Journal and in Conversations.
    pub journal_input: TextEdit,
    pub session_input: TextEdit,
    /// Settings: the server's address as typed, the code it gave for this device, and what came
    /// of the last try.
    pub server_input: TextEdit,
    pub invite_input: TextEdit,
    pub server_said: String,
    pub shelf: Shelf,
    /// Which finished work Activity shows: all of it, or one kind.
    pub log_shelf: Option<Nature>,
    /// When the work log had last been looked at as Activity was opened: what ended after this
    /// is under "Since you last looked" for as long as it stays open.
    pub log_seen: i64,
    /// Entries of the work log opened to show the turns that went into them, by thread id; and
    /// the turns among those opened to show their steps and the reply, by id.
    pub open_threads: HashSet<String>,
    pub open_work: HashSet<String>,
    /// Work lines opened to show their steps, by the line's time ([`LIVE_WORK`] for the turn running).
    pub expanded: HashSet<i64>,
    /// Workers whose conversation is shown in Activity.
    pub open_agents: HashSet<String>,
    /// Whether the approval card shows its less usual answers.
    pub gate_more: bool,
    /// Whether the saved models are offered under the input.
    pub model_menu: bool,
    /// What just happened, at the bottom of the window, until its time is up.
    pub toast: Option<Toast>,
    /// When each approval was first put in front of the user, by request id.
    gates_seen: RefCell<HashMap<String, i64>>,
    /// The earlier request brought back with the Up key: which one, counted from the newest, and its words.
    recalled: Option<(usize, String)>,
    /// The pointer is on the speech bubble, so it stays; and until when it stays after that.
    bubble_held: bool,
    bubble_grace: i64,
    /// Feedback from the last Settings or skill action.
    pub setup_note: String,
    /// What was wrong with the last global cap typed, if anything.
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
    /// The sticky note being carried: which, where it was picked up, and where it is now.
    sticky_drag: Option<(String, [f32; 2], [f32; 2])>,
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
            tab: Tab::Chat,
            pane: Pane::Agent,
            open: false,
            input: TextEdit::new(""),
            key_input: TextEdit::new(""),
            model_input: TextEdit::new(model),
            decider_input: TextEdit::new(decider),
            summary_input: TextEdit::new(summary),
            skill_input: TextEdit::new(""),
            space_input: TextEdit::new(""),
            space_selected: None,
            space_purpose: TextEdit::new(""),
            space_brief: spaces::brief_box(""),
            space_pet_name: TextEdit::new(""),
            space_color: TextEdit::new(""),
            space_greeting: TextEdit::new(""),
            space_budget_daily: TextEdit::new(""),
            space_budget_monthly: TextEdit::new(""),
            space_model: TextEdit::new(""),
            space_key: TextEdit::new(""),
            space_note: None,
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
            toast: None,
            gates_seen: RefCell::new(HashMap::new()),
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
            sticky_drag: None,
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

    /// Notes that the approval `id` is in front of the user, from the view that draws its card.
    fn saw_gate(&self, id: &str, now: i64) {
        let mut seen = self.gates_seen.borrow_mut();
        if seen.len() > 200 {
            seen.clear();
        }
        seen.entry(id.to_owned()).or_insert(now);
    }

    /// Whether the approval `id` has been on screen long enough to be answered on purpose.
    fn may_answer(&self, id: &str) -> bool {
        self.gates_seen.borrow().get(id).is_some_and(|seen| now_ms() - seen >= GATE_GUARD_MS)
    }

    /// Says what just happened at the bottom of the window, with a way back when there is one.
    fn say(&mut self, text: impl Into<String>, undo: Option<Undo>) {
        let stays = if undo.is_some() { TOAST_UNDO_MS } else { TOAST_MS };
        self.toast = Some(Toast { text: text.into(), undo, until: now_ms() + stays });
        // Nothing else is certain to redraw the window when its time is up.
        let hub = self.hub.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(stays as u64 + 50));
            hub.nudge();
        });
    }

    /// Takes back what the toast offers to undo.
    fn undo(&mut self) {
        let Some(Toast { undo: Some(undo), .. }) = self.toast.take() else { return };
        match undo {
            Undo::Sticky(id) => self.hub.restore_sticky(&id),
            Undo::Space { id, reenter } => self.hub.restore_space(&id, reenter),
            Undo::Allowed(at, command) => self.hub.update_settings(move |s| {
                if !s.always_allow.contains(&command) {
                    s.always_allow.insert(at.min(s.always_allow.len()), command);
                }
            }),
        }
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
    let typed = std::mem::take(&mut ui.input.text);
    ui.input.clear();
    ui.recalled = None;
    ui.model_menu = false;
    // A command picked from the slash list may still carry its slash.
    let words = match typed.trim_start().strip_prefix('/') {
        Some(rest) if !matches!(command::parse(rest), command::Command::Ask(_) | command::Command::Empty) => rest.to_owned(),
        _ => typed,
    };
    if !words.trim().is_empty() {
        ui.hub.submit(&words);
    }
    tx.focus("input", false);
}

/// Text as it was written, selectable, wrapping in whatever width is left.
fn words(body: &str, style: rune::tok::TextStyle, color: Color) -> El {
    text(body.to_owned()).font(style).color(color).wrap().selectable(true).grow(1.0).shrink()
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
    let mut blocks = col().gap(8.0).grow(1.0).shrink().min_w(0.0);
    let mut para = String::new();
    let mut code: Option<String> = None;
    for raw in source.lines() {
        if raw.trim_start().starts_with("```") {
            blocks = match code.take() {
                Some(body) => blocks.child(theme::code_box(body)),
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
            blocks = flush(blocks, &mut para, color).child(row().w_full().gap(8.0).items_start().child(text("•").font(theme::BODY).color(sub())).child(words(&unmark(&item), theme::BODY, color)));
        } else {
            if !para.is_empty() {
                para.push('\n');
            }
            para.push_str(&unmark(trimmed));
        }
    }
    if let Some(body) = code {
        blocks = blocks.child(theme::code_box(body));
    }
    flush(blocks, &mut para, color)
}

/// One line of the conversation. What the user said sits to the right on a grey ground, in one
/// colour whatever the mood; what the pet said is plain text across the width; a problem comes
/// with a triangle. Never clamped: a long reply is shown in full and the viewport scrolls.
fn line(l: &Line) -> El {
    match l.role {
        Role::User => row().w_full().justify_end().pl(40.0).child(
            el().shrink()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .radius(18.0)
                .fill(theme::fill_strong())
                .child(text(l.text.clone()).font(theme::BODY).color(ink()).wrap().selectable(true).shrink()),
        ),
        Role::Pet => row().w_full().child(rich(&l.text, ink())),
        Role::System => row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(words(&l.text, theme::BODY, ink())),
        Role::Tool => row().w_full().child(words(&l.text, theme::SMALL, sub())),
    }
}

/// A line that opens and closes what is under it: an arrow, then its words.
fn fold_row(key: String, caption: &str, what: &str, open: bool, live: bool) -> El {
    let mut head = row()
        .key(key)
        .role("button")
        .label(format!("{} {what}", if open { "Hide" } else { "Show" }))
        .focusable(true)
        .w_full()
        .min_h(theme::BUTTON_SMALL_H)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .items_start()
        .radius(theme::RADIUS_FIELD)
        .hover_fill(theme::fill())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(el().pt(2.0).child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 14.0).color(sub())));
    if live {
        head = head.child(el().pt(2.0).child(icon(&icons::SPINNER, 14.0).color(sub()).sequence(rune::Sequence::new(&icons::SPIN).repeating().fps(30.0))));
    }
    head.child(text(caption.to_owned()).font(theme::SMALL).color(sub()).wrap().grow(1.0).shrink())
}

/// The line that stands for a turn's work. While it runs: a spinner, what it is doing and the
/// step count. When finished: one sentence with its time and cost. Pressed, every command, file
/// and click behind it, with the ones that failed marked.
fn work_line(summary: &str, steps: &[Step], key: i64, open: bool) -> El {
    let head = fold_row(format!("work-{key}"), summary, "the steps", open, key == LIVE_WORK).on_press(move |ui: &mut Ui| {
        if !ui.expanded.remove(&key) {
            ui.expanded.insert(key);
        }
    });
    if !open {
        return head;
    }
    col().w_full().gap(4.0).child(head).child(steps_list(steps).pl(30.0))
}

/// Every step of a piece of work, numbered, with the ones that failed marked and why.
fn steps_list(steps: &[Step]) -> El {
    let mut list = col().w_full().gap(4.0);
    for (i, step) in steps.iter().enumerate() {
        list = list.child(words(&format!("{}. {}", i + 1, step.what), theme::CODE, if step.failed.is_some() { ink() } else { sub() }));
        if let Some(why) = &step.failed {
            list = list.child(row().w_full().pl(20.0).gap(6.0).items_start().child(el().pt(2.0).child(icon(&icons::WARNING, 12.0).color(theme::warning()))).child(words(&format!("Failed: {why}"), theme::CODE, ink())));
        }
    }
    list
}

/// A few things to try, shown until the user has said something.
fn starters() -> El {
    let fill = |key: &'static str, caption: &'static str, words: &'static str| small_button(key, caption, theme::Kind::Neutral).on_press(move |ui: &mut Ui, tx: &mut Tx| ui.fill_input(words, tx));
    let run = |key: &'static str, caption: &'static str, words: &'static str| small_button(key, caption, theme::Kind::Neutral).on_press(move |ui: &mut Ui| ui.hub.submit(words));
    col().w_full().pt(8.0).gap(8.0).child(text("Something to try").font(theme::SMALL).color(sub())).child(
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

fn transcript_lines(ui: &Ui, s: &Session, keep: usize) -> El {
    let live = s.progress.live_line();
    let keep = keep.saturating_sub(usize::from(live.is_some()));
    let lines = &s.transcript[s.transcript.len().saturating_sub(keep)..];
    let mut list = col().w_full().gap(12.0).children(lines.iter().map(|l| {
        if l.role == Role::Tool && !l.steps.is_empty() { work_line(&l.text, &l.steps, l.at, ui.expanded.contains(&l.at)) } else { line(l) }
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
        list = list.child(line(&Line::new(Role::User, sent.clone(), 0)).opacity(0.6));
    }
    if !s.streaming.is_empty() {
        let partial = Line::new(Role::Pet, format!("{}▍", s.streaming), 0);
        list = list.child(line(&partial));
    }
    if !s.is_busy() && !s.transcript.iter().any(|l| l.role == Role::User) {
        list = list.child(starters());
    }
    list
}

/// The whole conversation in a scrolling viewport that follows the newest line. Scrolling up
/// stays where the user put it until they scroll back to the bottom; the window itself resizes.
fn transcript(ui: &Ui, s: &Session) -> El {
    col().key("transcript").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::stick_bottom()).child(transcript_lines(ui, s, 200))
}

/// A card that needs an answer: a quiet ground in its accent, an icon and a heading that say
/// what it is, then whatever the caller adds.
fn ask_card(key: String, glyph: &'static Icon, heading: String, accent: Accent) -> El {
    col().key(key)
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(theme::RADIUS_CARD)
        .fill(accent.tint.alpha(0.09))
        .transition(theme::appear())
        .child(row().w_full().gap(8.0).items_center().child(icon(glyph, 16.0).color(accent.tint)).child(text(heading).font(theme::STRONG).color(ink()).wrap().grow(1.0).shrink()))
}

/// The offer to listen to a meeting that was noticed or is on the calendar, and its answers.
fn meeting_offer_card(offer: &workmate_core::meeting::Offer, notes: bool) -> El {
    use workmate_core::meeting::MeetingAction;
    let green = theme::good();
    let mut actions = row().w_full().gap(8.0).flex_wrap();
    // One filled button: joining when there is a link to join by, taking notes otherwise.
    if offer.url.is_some() {
        actions = actions
            .child(small_button("meeting-join", "Join and take notes", theme::Kind::Primary(green)).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Accept { join: true })))
            .child(small_button("meeting-accept", "Take notes", theme::Kind::Neutral).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Accept { join: false })));
    } else {
        actions = actions.child(small_button("meeting-accept", "Take notes", theme::Kind::Primary(green)).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Accept { join: false })));
    }
    actions = actions.child(small_button("meeting-decline", "Not this one", theme::Kind::Plain).on_press(|ui: &mut Ui| crate::meeting::act(&ui.hub, MeetingAction::Decline)));
    ask_card("meeting-offer".into(), &icons::MIC, offer.why.clone(), green)
        // What leaves the computer is said where the answer is given: with notes by the agent on,
        // the transcript goes to the model provider when the call ends.
        .child(text(if notes {
            "Shall I listen in and write down what is said? No audio is kept. When the call ends, the transcript goes to your model provider for the notes; Settings, Meetings turns that off."
        } else {
            "Shall I listen in and write down what is said? No audio is kept, and the words stay on this computer."
        }).font(theme::BODY).color(sub()).wrap())
        .child(actions)
}

/// The approval card: a shield, who needs the OK, what it wants in a sentence, the exact command
/// in a code box, then Deny and Allow once at equal size. The answers that widen what runs
/// unasked are behind the arrow. `agent_id` is `None` for the main agent and `Some(id)` for a
/// delegated worker; `next` is what waits behind this one.
fn gate_card(ui: &Ui, who: &str, agent_id: Option<String>, gate: &PendingGate, next: Option<&str>, waiting: usize) -> El {
    ui.saw_gate(&gate.request_id, now_ms());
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
    let more = ui.gate_more;
    // Every answer waits out the guard: a press that lands as the card appears was not meant for it.
    let answer = |allow: bool, always: bool| {
        let (agent, request) = (agent_id.clone(), gate.request_id.clone());
        move |ui: &mut Ui| {
            if ui.may_answer(&request) {
                ui.hub.resolve_gate_for(agent.as_deref(), allow, always);
            }
        }
    };
    let heading = match (main, waiting > 1) {
        (true, true) => format!("{who} needs your OK · {} more waiting", waiting - 1),
        (true, false) => format!("{who} needs your OK"),
        (false, _) => "A worker needs your OK".to_owned(),
    };
    let asks = if shell {
        "It wants to run this command.".to_owned()
    } else if gate.input.get("path").is_some() {
        format!("It wants to {} this file.", gate.tool)
    } else {
        format!("It wants to use {}.", gate.tool.replace("mcp__", "").replace("__", " ").replace('_', " "))
    };
    let mut actions = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(button(format!("gate-deny{tag}"), "Deny", theme::Kind::Neutral).grow(1.0).flex_basis(0.0).on_press(answer(false, false)))
        .child(button(format!("gate-allow{tag}"), "Allow once", theme::Kind::Primary(theme::good())).grow(1.0).flex_basis(0.0).on_press(answer(true, false)));
    // The wider answers exist only for a command or the main agent; without them there is no arrow.
    if shell || main {
        actions = actions.child(icon_button(format!("gate-more{tag}"), if more { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, if more { "Fewer answers" } else { "More answers" }).on_press(|ui: &mut Ui| ui.gate_more = !ui.gate_more));
    }
    let mut card = ask_card(format!("gate{tag}"), &icons::SHIELD, heading, theme::danger()).child(text(asks).font(theme::BODY).color(sub()).wrap()).child(theme::code_box(detail)).child(actions);
    let wider = |answer: El, what: &str| row().w_full().gap(12.0).items_center().child(answer).child(text(what.to_owned()).font(theme::SMALL).color(sub()).wrap().grow(1.0).shrink());
    if more && shell {
        card = card.child(wider(small_button(format!("gate-always{tag}"), "Always allow this", theme::Kind::Neutral).on_press(answer(true, true)), "This exact command runs unasked from now on. Take it back under Settings, Permissions."));
    }
    if more && main {
        let request = gate.request_id.clone();
        let stop_asking = small_button("gate-yolo", "Stop asking", theme::Kind::Neutral).on_press(move |ui: &mut Ui| {
            if ui.may_answer(&request) {
                ui.hub.set_yolo(true);
            }
        });
        card = card.child(wider(stop_asking, "Approves this and everything after it, until Workmate restarts."));
    }
    if let Some(next) = next {
        card = card.child(text(format!("Next: {next}")).font(theme::SMALL).color(sub()).truncate());
    }
    if !main {
        card = card.child(text("This worker is paused until you answer.").font(theme::SMALL).color(sub()).wrap());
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
            cards.push(stated(Some(&icons::WORKER), task, sub(), theme::SMALL));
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
        (s.gates.front().map(|g| g.request_id.clone()), s.is_busy())
    };
    if let Some(request) = asking {
        // Inside the guard the key is swallowed: it was on its way to something else.
        if ui.may_answer(&request) {
            ui.hub.resolve_gate_for(None, false, false);
        }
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
        Key::Enter if event.mods.cmd => {
            let waiting = ui.hub.session().gates.front().map(|g| g.request_id.clone());
            match waiting {
                Some(request) => {
                    if ui.may_answer(&request) {
                        ui.hub.resolve_gate_for(None, true, false);
                    }
                    true
                }
                None => false,
            }
        }
        Key::Escape => escape(ui),
        _ => false,
    }
}

/// The input: a round field with the command list on its left, and voice and send on its right.
/// While work runs there is always a red Stop: in Send's place when nothing is typed, beside it otherwise.
fn input_row(ui: &Ui, s: &Session, accent: Accent) -> El {
    let hint = if !s.gates.is_empty() {
        "Or say what to do instead"
    } else if !s.is_busy() {
        "Ask me, or type / for commands"
    } else if s.settings.queue_while_busy {
        "Working. Type what comes next"
    } else {
        "Working. Type to steer"
    };
    let empty = ui.input.text.trim().is_empty();
    let listing = ui.input.text.trim_start().starts_with('/');
    let commands = icon_button("commands", &icons::SLASH, if listing { "Hide the commands" } else { "Show every command" }).on_press(move |ui: &mut Ui, tx: &mut Tx| ui.fill_input(if listing { "" } else { "/" }, tx));
    let mut field = row()
        .w_full()
        .min_h(44.0)
        .px(6.0)
        .py(6.0)
        .gap(4.0)
        .items_end()
        .radius(22.0)
        .fill(theme::fill())
        .border(1.0, theme::line())
        .child(commands)
        .child(
            // Several lines when there are several: Shift+Enter starts one, and a pasted error keeps its shape.
            el().grow(1.0).shrink().min_w(0.0).min_h(theme::BUTTON_SMALL_H).px(4.0).center_y().child(
                text_input(&ui.input, theme::INPUT)
                    .key("input")
                    .label("Message")
                    .color(ink())
                    .placeholder(hint, sub())
                    .grow(1.0)
                    .shrink()
                    .max_h(132.0)
                    .on_edit(|ui: &mut Ui| &mut ui.input)
                    .on_input_key(input_key)
                    .on_submit(send),
            ),
        );
    if crate::ear::BUILT && !s.settings.talk_hotkey.trim().is_empty() {
        field = field.child(icon_button("talk", &icons::MIC, "Hold to talk").on_pressing_change(|ui: &mut Ui, pressed: bool, _: &mut Tx| crate::ear::talk(&ui.hub, pressed)));
    }
    let round = |key: &'static str, glyph: &'static Icon, what: &'static str, ground: Color, mark: Color| {
        el().key(key)
            .role("button")
            .label(what)
            .help(what)
            .focusable(true)
            .size(theme::BUTTON_SMALL_H, theme::BUTTON_SMALL_H)
            .center()
            .radius(theme::BUTTON_SMALL_H / 2.0)
            .fill(ground)
            .press_scale(0.96)
            .focus_ring(2.0, 2.0, ink().alpha(0.55))
            .child(icon(glyph, 16.0).color(mark))
    };
    let stop = || round("stop", &icons::STOP, "Stop", theme::danger().solid, theme::on_solid()).on_press(|ui: &mut Ui| ui.hub.cancel());
    if s.is_busy() && !empty {
        // Something is typed while work runs: Stop stays beside Send, so the pointer can always stop it.
        field = field.child(stop());
    }
    field.child(if s.is_busy() && empty {
        stop()
    } else if empty {
        round("send", &icons::SEND, "Send", theme::fill_strong(), sub()).aria_disabled(true)
    } else {
        round("send", &icons::SEND, "Send", accent.solid, theme::on_solid()).on_press(send)
    })
}

/// Why the agent is not there, and the two things that bring it back.
fn agent_banner(reason: &str, accent: Accent) -> El {
    col().key("agent-off")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(theme::RADIUS_CARD)
        .fill(theme::fill())
        .child(row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(text(reason.to_owned()).font(theme::BODY).color(ink()).wrap().grow(1.0).shrink()))
        .child(
            row()
                .gap(8.0)
                .flex_wrap()
                .child(small_button("agent-setup", "Open Settings", theme::Kind::Primary(accent)).on_press(|ui: &mut Ui| ui.hub.open_setup()))
                .child(small_button("agent-restart", "Restart agent", theme::Kind::Neutral).on_press(|ui: &mut Ui| ui.hub.start_agent())),
        )
        .child(text("Notes, todos, the timer and the journal work without it.").font(theme::SMALL).color(sub()).wrap())
}

/// What has been spent today, for the line under the input. Nothing until something has been.
fn spent_today(s: &Session, now: i64) -> Option<String> {
    let status = workmate_core::budget::status(&s.journal, &s.settings, s.current_space().as_ref(), now, s.utc_offset_secs).ok()?;
    (status.daily_spent >= 0.005).then(|| match status.daily_cap {
        Some(cap) => format!("${:.2} of ${cap:.2} today", status.daily_spent),
        None => format!("${:.2} today", status.daily_spent),
    })
}

/// Everything around the input: why the agent is off, what is queued, the commands the typing
/// so far could become, the saved models, the input itself, and under it the keys, today's
/// spend and the model.
fn composer(ui: &Ui, s: &Session, accent: Accent, now: i64) -> El {
    let mut all = col().w_full().gap(8.0);
    // A conversation whose agent runs on another device does not need this one's.
    if let (AgentStatus::Off(reason), None) = (&s.agent, s.remote_home()) {
        all = all.child(agent_banner(reason, accent));
    }
    for (i, queued) in s.queue.iter().enumerate() {
        all = all.child(
            row()
                .key(format!("queued-{i}"))
                .w_full()
                .gap(8.0)
                .items_center()
                .child(text("Queued").font(theme::SMALL_STRONG).color(sub()))
                .child(text(queued.clone()).font(theme::BODY).color(ink()).truncate().grow(1.0).shrink())
                .child(small_button(format!("queued-send-{i}"), "Send now", theme::Kind::Neutral).on_press(move |ui: &mut Ui| ui.hub.send_queued(i)))
                .child(icon_button(format!("queued-drop-{i}"), &icons::CLOSE, "Remove from the queue").on_press(move |ui: &mut Ui| ui.hub.remove_queued(i))),
        );
    }
    let offered = command::suggest(&ui.input.text);
    if !offered.is_empty() {
        let mut list = col().w_full().gap(2.0);
        for (i, offer) in offered.into_iter().enumerate() {
            let fill = offer.fill;
            let mut item = row()
                .key(format!("suggest-{i}"))
                .role("button")
                .label(format!("{}: {}", offer.shape, offer.what))
                .w_full()
                .min_h(theme::BUTTON_H)
                .px(12.0)
                .gap(12.0)
                .items_center()
                .radius(theme::RADIUS_FIELD)
                .fill(if i == 0 { theme::fill() } else { theme::fill().alpha(0.0) })
                .hover_fill(theme::fill_strong())
                .child(text(offer.shape).font(theme::CODE).color(ink()))
                .child(text(offer.what).font(theme::SMALL).color(sub()).truncate().grow(1.0).shrink());
            if i == 0 {
                item = item.child(text("Tab").font(theme::SMALL).color(sub()));
            }
            list = list.child(item.on_press(move |ui: &mut Ui, tx: &mut Tx| ui.fill_input(fill, tx)));
        }
        // A slash lists them all, which is more than fits: the list scrolls and the input stays put.
        all = all.child(col().key("suggestions").w_full().max_h(228.0).min_h(0.0).scroll(ScrollSpec::default()).child(list));
    }
    if ui.model_menu {
        let current = s.settings.model.clone();
        let mut models = row().key("model-menu").w_full().gap(8.0).flex_wrap();
        if s.settings.models.is_empty() {
            models = models.child(text("No saved models yet. Type \"model <id>\" to switch, or add one under Settings, Agent.").font(theme::SMALL).color(sub()).wrap().grow(1.0).shrink());
        }
        for (i, model) in s.settings.models.iter().enumerate() {
            let id = model.clone();
            models = models.child(theme::chip(format!("pick-model-{i}"), model, *model == current).on_press(move |ui: &mut Ui| {
                ui.model_menu = false;
                // Typed, so it is refused in the same words when work is under way.
                ui.hub.submit(&format!("model {id}"));
            }));
        }
        all = all.child(models);
    }
    let keys = if !s.gates.is_empty() {
        "Cmd+Enter allows · Esc denies"
    } else if s.is_busy() {
        if s.settings.queue_while_busy { "Enter queues · Esc stops" } else { "Enter steers · Esc stops" }
    } else if ui.surface == Surface::Companion {
        "Enter sends · Esc hides"
    } else {
        "Enter sends · Shift+Enter for a new line"
    };
    let model = if s.settings.model.trim().is_empty() { "Default model".to_owned() } else { s.settings.model.rsplit('/').next().unwrap_or_default().to_owned() };
    let chip = row()
        .key("model-chip")
        .role("button")
        .label(format!("Chat model: {model}. Press to switch."))
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(12.0)
        .hover_fill(theme::fill_strong())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(text(model).font(theme::SMALL).color(sub()))
        .child(icon(if ui.model_menu { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(sub()))
        .on_press(|ui: &mut Ui| ui.model_menu = !ui.model_menu);
    let mut foot = row().w_full().px(8.0).gap(12.0).items_center().child(text(keys).font(theme::SMALL).color(sub()).truncate().grow(1.0).shrink());
    if let Some(spent) = spent_today(s, now) {
        foot = foot.child(text(spent).font(theme::FIGURES).color(sub()));
    }
    all.child(input_row(ui, s, accent)).child(foot.child(chip))
}

/// The persona in force right now (the current space's overrides on the global pet): totem id,
/// pet name and the space's own accent colour, if it has one.
fn persona_of(s: &Session) -> (String, String, Option<u32>) {
    let resolved = s.resolved();
    // In the hub the pet answers to its totem's own name.
    let name = resolved.pet_name_or(totems::totem(&resolved.totem).name).to_owned();
    let color = resolved.color.as_deref().and_then(theme::parse_hex);
    (resolved.totem, name, color)
}

/// The state in three ways that always agree: the mood's colour, its icon, and a few words.
fn status_line(s: &Session, mood: Mood, accent: Accent, now: i64) -> El {
    stated(theme::mood_icon(mood), s.status(now), accent.tint, theme::SMALL_STRONG)
}

/// The quest bar, top to bottom: name and status, the conversation, any card that needs an
/// answer, the input. `available` is the height of the space on this side of the pet.
fn quest_bar(ui: &Ui, s: &Session, now: i64, available: f32) -> El {
    let mood = s.mood(now);
    let (_, pet_name, custom) = persona_of(s);
    let accent = theme::accent_for(mood, custom);
    // Leave room for the header, the input and whatever stands above it just now (an approval, the
    // queue, suggestions, the agent's absence); the conversation scrolls inside what is left.
    let cards = gate_cards(ui, s, &pet_name, 2);
    let above_input = cards.len() as f32 * 236.0
        + if s.meeting_offer.is_some() { 200.0 } else { 0.0 }
        + if s.agent == AgentStatus::Ready { 0.0 } else { 170.0 }
        + s.queue.len() as f32 * 40.0
        + (command::suggest(&ui.input.text).len() as f32 * 38.0).min(236.0)
        + if ui.model_menu { 44.0 } else { 0.0 }
        + (ui.input.text.lines().count().clamp(1, 5) - 1) as f32 * 22.0;
    let transcript_h = ui.transcript_h.max(TRANSCRIPT_MIN_H).min(TRANSCRIPT_MAX_H).min((available - 220.0 - above_input).max(64.0));
    let conversation = col().key("quest-transcript").w_full().h(transcript_h).min_h(0.0).scroll(ScrollSpec::stick_bottom()).child(transcript_lines(ui, s, usize::MAX));
    let open_at = |key: &'static str, glyph: &'static Icon, what: &'static str, tab: Option<Tab>| {
        icon_button(key, glyph, what).on_press(move |ui: &mut Ui| match tab {
            Some(tab) => ui.hub.open_console_at(tab),
            None => ui.hub.open_console(),
        })
    };
    let header = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text(pet_name.clone()).font(theme::NAME).color(ink()))
        .child(el().grow(1.0).shrink().min_w(0.0).child(status_line(s, mood, accent, now)))
        .child(open_at("open-activity", &icons::ACTIVITY, "Activity", Some(Tab::Activity)))
        .child(open_at("open-journal", &icons::JOURNAL, "Journal", Some(Tab::Journal)))
        .child(open_at("open-console", &icons::CONSOLE, "Open the console", None));
    let mut body = col().w_full().padding(16.0).gap(12.0).child(header).child(conversation);
    if let Some(offer) = &s.meeting_offer {
        body = body.child(meeting_offer_card(offer, s.settings.meeting_notes));
    }
    body = body.children(cards).child(composer(ui, s, accent, now));
    let grip = el()
        .key("resize")
        .label("Drag to resize")
        .pin(None, None, Some(4.0), Some(4.0))
        .size(20.0, 20.0)
        .center()
        .hit()
        .cursor(rune::Cursor::ResizeNwse)
        .child(icon(&icons::GRIP, 14.0).color(sub().alpha(0.7)))
        .on_drag(resize_panel);
    // When it needs you, the bar's edge turns with the glow and the status.
    let edge = if mood == Mood::Alert { accent.tint.alpha(0.7) } else { theme::line() };
    theme::floating(theme::RADIUS_BAR).key("quest-bar").hit().w_full().border(1.0, edge).child(body).child(grip)
}

/// Where a sticky note sits before it has been moved: down the right-hand edge, newest lowest.
fn sticky_home(index: usize, screen_w: f32) -> [f32; 2] {
    [(screen_w - STICKY_W - 24.0).max(8.0), 48.0 + index as f32 * 104.0]
}

/// A sticky note: paper, wherever on the desktop it was put down. Drag it to move it.
fn sticky(ui: &Ui, entry: &Entry, home: [f32; 2], saved: Option<[f32; 2]>) -> El {
    let id = entry.id.clone();
    let carried = ui.sticky_drag.as_ref().filter(|(carried, ..)| *carried == entry.id).map(|(_, _, at)| *at);
    let rest = saved.unwrap_or(home);
    let at = carried.unwrap_or(rest);
    let drag_id = entry.id.clone();
    row()
        .key(format!("sticky-{}", entry.id))
        .hit()
        .absolute(at[0], at[1])
        .w(STICKY_W)
        .pl(12.0)
        .pr(4.0)
        .py(8.0)
        .gap(4.0)
        .items_start()
        .radius(4.0)
        .fill(theme::paper())
        .box_shadow(rune::Shadow { x: 0.0, y: if carried.is_some() { 10.0 } else { 4.0 }, blur: if carried.is_some() { 28.0 } else { 14.0 }, spread: 0.0, color: theme::c(0x000000).alpha(0.22), inset: false })
        .transition(theme::appear())
        .child(el().grow(1.0).shrink().min_w(0.0).py(4.0).child(text(entry.body.clone()).font(theme::BODY).color(theme::paper_ink()).wrap().max_lines(5)))
        .child(
            el().key(format!("sticky-x-{}", entry.id))
                .role("button")
                .label("Remove this sticky note")
                .focusable(true)
                .size(28.0, 28.0)
                .center()
                .radius(14.0)
                .hover_fill(theme::paper_ink().alpha(0.12))
                .child(icon(&icons::CLOSE, 14.0).color(theme::paper_ink().alpha(0.7)))
                .on_press(move |ui: &mut Ui| {
                    ui.hub.dismiss_sticky(&id);
                    ui.say("Sticky note removed.", Some(Undo::Sticky(id.clone())));
                }),
        )
        .on_drag(move |ui: &mut Ui, drag: &mut Drag, _: &mut Tx| {
            let [w, h] = ui.bounds.get();
            match drag.phase {
                Phase::Down => ui.sticky_drag = Some((drag_id.clone(), rest, rest)),
                Phase::Move => {
                    if let Some((_, from, at)) = ui.sticky_drag.as_mut() {
                        *at = [(from[0] + drag.dx).clamp(0.0, (w - STICKY_W).max(0.0)), (from[1] + drag.dy).clamp(0.0, (h - 60.0).max(0.0))];
                    }
                }
                Phase::Up => {
                    if let Some((id, from, at)) = ui.sticky_drag.take() {
                        if at != from {
                            ui.hub.update_settings(move |s| {
                                s.sticky_at.insert(id, at);
                            });
                        }
                    }
                }
            }
        })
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
fn bubble(ui: &Ui, l: &Line) -> El {
    let width = ui.panel_w.clamp(PANEL_MIN_W, 480.0);
    // About 40 characters fit on a wrapped line at the narrowest width; leaves room to scroll longer ones.
    let chars_per_line = (((width - 40.0) / 7.6).max(20.0)) as usize;
    let lines = wrapped_line_count(&l.text, chars_per_line) as f32;
    let height = (lines * 21.0).clamp(21.0, 320.0);
    theme::floating(18.0)
        .key("bubble")
        .hit()
        .max_w(width)
        .child(
            row().px(16.0).py(12.0).child(
                col()
                    .w(width - 32.0)
                    .h(height)
                    .min_h(0.0)
                    // One reply, read from its first word: it opens at the top, not the end.
                    .scroll(ScrollSpec::default())
                    .child(text(l.text.clone()).font(theme::BODY).color(ink()).wrap().selectable(true).shrink()),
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

/// A small floating pill under the bar: the ground every status on the desktop stands on.
fn pill() -> El {
    theme::floating(theme::BUTTON_SMALL_H / 2.0).h(theme::BUTTON_SMALL_H).px(12.0).center()
}

/// What the pet is up to, as a pill: only when there is something to say. Listening, working,
/// waiting for an answer, or the timer while one runs; nothing when it is simply idle.
fn status_pill(s: &Session, now: i64) -> Option<El> {
    let (_, _, custom) = persona_of(s);
    let mood = s.mood(now);
    let accent = theme::accent_for(mood, custom);
    let said = if let Some(hearing) = crate::ear::status(&s.ear) {
        stated(Some(&icons::MIC), hearing, theme::good().tint, theme::SMALL_STRONG)
    } else if let Some(meeting) = crate::meeting::status(s, now).filter(|_| !s.is_busy() && s.gates.is_empty()) {
        stated(Some(&icons::MIC), meeting, theme::good().tint, theme::FIGURES)
    } else if s.is_busy() || !s.gates.is_empty() {
        status_line(s, mood, accent, now)
    } else if s.pomodoro.is_running() {
        stated(Some(&icons::CLOCK), s.pomodoro.clock(now), accent.tint, theme::CLOCK)
    } else if mood == Mood::Happy {
        status_line(s, mood, accent, now)
    } else {
        return None;
    };
    Some(pill().key("status").child(said))
}

/// The auto-approve pill: always on show while that mode is on, and one press turns it off.
fn yolo_pill() -> El {
    let (ground, words) = theme::amber_pill();
    row()
        .key("yolo-off")
        .role("button")
        .label("Auto-approve is on. Press to turn it off.")
        .focusable(true)
        .hit()
        .h(theme::BUTTON_SMALL_H)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .radius(theme::BUTTON_SMALL_H / 2.0)
        .fill(ground)
        .press_scale(0.96)
        .focus_ring(2.0, 2.0, ink().alpha(0.55))
        .child(icon(&icons::SHIELD, 14.0).color(words))
        .child(text("Auto-approve is on · Turn off").font(theme::SMALL_STRONG).color(words))
        .on_press(|ui: &mut Ui| ui.hub.set_yolo(false))
}

/// The toast: one line, and Undo when what happened can be taken back.
fn toast(ui: &Ui, now: i64) -> Option<El> {
    let toast = ui.toast.as_ref().filter(|t| now < t.until)?;
    let mut line = row().gap(12.0).items_center().child(text(toast.text.clone()).font(theme::SMALL_STRONG).color(ink()).truncate().shrink());
    if toast.undo.is_some() {
        line = line.child(
            el().key("undo")
                .role("button")
                .label("Undo")
                .focusable(true)
                .h(24.0)
                .px(8.0)
                .center()
                .radius(12.0)
                .hover_fill(theme::fill_strong())
                .focus_ring(2.0, 0.0, ink().alpha(0.55))
                .child(text("Undo").font(theme::SMALL_STRONG).color(theme::accent(Mood::Calm).tint))
                .on_press(|ui: &mut Ui| ui.undo()),
        );
    }
    Some(pill().key("toast").hit().max_w(420.0).transition(theme::slide_in()).child(line))
}

/// The overlay covers the screen and lets the pointer through everywhere but the pet and its
/// panels. The pet stands where its roaming puts it. One column follows it, above its head when
/// there is room and below it otherwise: the quest bar or the speech bubble, a status pill when
/// there is something to say, and the auto-approve pill whenever that mode is on. Stickies float
/// freely on the desktop.
pub fn companion(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    let s = ui.hub.session();
    theme::set_theme(&s.settings.appearance, cx.system_dark());
    let now = now_ms();
    let (w, h) = cx.window_size();
    ui.bounds.set([w, h]);
    let mut roam = ui.roam.clone();
    roam.settle([w, h], PET_BOX, s.settings.pet_at, now);
    let (totem_id, pet_name, custom) = persona_of(&s);
    let mood = s.mood(now);
    let accent = theme::accent_for(mood, custom);
    let show_bar = ui.open || !s.gates.is_empty() || s.meeting_offer.is_some();

    let pose = match roam.gait {
        Gait::Walking => Pose::Walk,
        Gait::Sleeping => Pose::Sleep,
        Gait::Standing | Gait::Held => Pose::Stand,
    };
    // Picked up, it lifts a little; its shadow stays on the ground it was on.
    let lift = if roam.gait == Gait::Held { -4.0 } else { 0.0 };
    let ground = roam.y + PET_BOX[1];
    let shadow = el()
        .inert()
        .absolute(roam.x + PET_BOX[0] * 0.2, ground - 9.0)
        .size(PET_BOX[0] * 0.6, 12.0)
        .radial_gradient([0.5, 0.5], [PET_BOX[0] * 0.3, 6.0], [(0.0, theme::c(0x000000).alpha(0.3)), (1.0, theme::c(0x000000).alpha(0.0))]);
    // The glow under it is the mood: there when it thinks, needs you, focuses or has finished,
    // and breathing while it waits or thinks.
    let glow = (!matches!(mood, Mood::Calm | Mood::Sleeping)).then(|| {
        let light = el()
            .key("glow")
            .inert()
            .absolute(roam.x - PET_BOX[0] * 0.1, ground - 22.0)
            .size(PET_BOX[0] * 1.2, 36.0)
            .radial_gradient([0.5, 0.5], [PET_BOX[0] * 0.6, 18.0], [(0.0, accent.tint.alpha(0.6)), (1.0, accent.tint.alpha(0.0))]);
        if matches!(mood, Mood::Alert | Mood::Thinking) { light.sequence(rune::Sequence::new(&icons::BREATHE).repeating().fps(15.0)) } else { light }
    });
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
    let top = roam.y + PET_BOX[1] + 8.0;
    let fits_above = above >= 380.0 || above >= h - (roam.y + PET_BOX[1]);
    let available = if fits_above { (above - 8.0).max(0.0) } else { (h - top - 8.0).max(0.0) };

    let mut panels: Vec<El> = Vec::new();
    if show_bar {
        panels.push(quest_bar(ui, &s, now, available));
    } else if let Some(reply) = s.last_reply().filter(|l| ui.bubble_shows(l, now)) {
        panels.push(bubble(ui, reply));
    }
    panels.extend(toast(ui, now));
    panels.extend(status_pill(&s, now));
    if s.policy.yolo {
        panels.push(yolo_pill());
    }

    // The column is centred on the pet and pushed back on screen at the edges.
    let left = (roam.x + PET_BOX[0] / 2.0 - panel_w / 2.0).clamp(8.0, (w - panel_w - 8.0).max(8.0));
    // The art leaves room above the animal's back, so the column may dip into the pet's box.
    let column = if fits_above {
        col().absolute(left, 8.0).size(panel_w, (above - 8.0).max(0.0)).justify_end().items_center().gap(8.0).children(panels)
    } else {
        panels.reverse();
        col().absolute(left, top).size(panel_w, (h - top - 8.0).max(0.0)).items_center().gap(8.0).children(panels)
    };
    let notes = s.stickies();
    let mut all = el().w_full().h_full();
    // Stickies stay out while the quest bar is open: one thing at a time.
    if !show_bar {
        for (i, note) in notes.iter().rev().take(4).rev().enumerate() {
            all = all.child(sticky(ui, note, sticky_home(i, w), s.settings.sticky_at.get(&note.id).copied()));
        }
    }
    all = all.child(shadow);
    if let Some(glow) = glow {
        all = all.child(glow);
    }
    all.child(column).child(pet)
}

pub fn companion_key(ui: &mut Ui, event: &KeyEvent, _: &mut Tx) -> bool {
    event.key == Key::Escape && escape(ui)
}

/// A server's address the way it is typed: SSH, the usual kind, without its prefix.
fn shown_address(address: &str) -> String {
    let address = address.trim();
    address.strip_prefix("ssh://").unwrap_or(address).to_owned()
}

/// A text box: one line on a quiet ground. `secret` masks what is typed.
fn field(key: &'static str, name: &str, edit: &TextEdit, hint: &str, bind: fn(&mut Ui) -> &mut TextEdit, secret: bool) -> El {
    let mut input = text_input(edit, theme::BODY).key(key).label(name.to_owned()).single_line().color(ink()).placeholder(hint.to_owned(), sub()).grow(1.0).shrink().on_edit(bind);
    if secret {
        input = input.secure();
    }
    row().grow(1.0).shrink().min_w(0.0).h(theme::BUTTON_H).px(12.0).items_center().radius(theme::RADIUS_FIELD).fill(theme::fill()).child(input)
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
