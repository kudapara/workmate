//! What you see: the companion overlay (pet, quest bar, stickies) and the console window
//! (conversation, journal, setup). Both are views of the same [`Hub`] session.

use std::cell::Cell;
use std::sync::Arc;

use rune::{Color, Cx, Drag, El, Key, KeyEvent, Phase, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};
use workmate_core::journal::{Entry, Kind};
use workmate_core::roam::{Gait, Roam, Wish};
use workmate_core::session::{AgentStatus, Line, Mood, PendingGate, Role, Session};
use workmate_core::{format_clock, now_ms, pomodoro, settings};

use crate::hub::{self, Hub};
use crate::pet::sprite;
use crate::sprite::Pose;
use crate::theme::{self, accent, button, dim, ink, label, panel, rule};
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
    Link,
    Journal,
    Agents,
    Sessions,
    Skills,
    Setup,
}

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
    /// Feedback from the last Setup or skill action.
    pub setup_note: String,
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
            setup_note: String::new(),
            skills_note: String::new(),
            rev: 0,
            roam: Roam::new(now_ms() as u64),
            bounds: Cell::new([0.0; 2]),
            panel_w: PANEL_W,
            transcript_h: TRANSCRIPT_H,
            grab_from: [0.0; 2],
            dragging: false,
            resize_from: [PANEL_W, TRANSCRIPT_H],
        }
    }

    /// Advances the pet's wandering. Returns whether the overlay needs redrawing.
    pub fn step(&mut self, now: i64) -> bool {
        let bounds = self.bounds.get();
        if bounds[0] <= 0.0 {
            return false;
        }
        let (wish, saved) = {
            let s = self.hub.session();
            let mood = s.mood(now);
            let speaking = s.last_reply().is_some_and(|l| now - l.at < bubble_ms(l));
            // It keeps still whenever it has the user's attention or is working for them.
            let may_walk = s.settings.roam && !self.open && !speaking && matches!(mood, Mood::Calm | Mood::Happy);
            (Wish { may_walk, sleepy: mood == Mood::Sleeping && !self.open }, s.settings.pet_at)
        };
        self.roam.settle(bounds, PET_BOX, saved, now);
        self.roam.step(now, bounds, PET_BOX, wish)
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
        Phase::Up => {}
    }
}

pub fn init_console() -> Ui {
    Ui::new(hub::hub(), Surface::Console)
}

fn send(ui: &mut Ui, tx: &mut Tx) {
    let words = std::mem::take(&mut ui.input.text);
    ui.input.clear();
    if !words.trim().is_empty() {
        ui.hub.submit(&words);
    }
    tx.focus("input", false);
}

/// One transcript line: a role mark in the gutter, then the words. Never clamped: a long
/// reply is shown in full and the surrounding viewport scrolls.
fn line(l: &Line, tint: Color) -> El {
    let (mark, mark_color, body_color, style) = match l.role {
        Role::User => ("›", ink(), ink(), theme::BODY),
        Role::Pet => ("◆", tint, tint.alpha(0.95), theme::BODY),
        Role::System => ("!", theme::c(theme::AMBER), theme::c(theme::AMBER), theme::BODY),
        Role::Tool => ("⌁", dim(), dim(), theme::CODE),
    };
    row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(text(mark).font(theme::CODE).color(mark_color).w(12.0))
        .child(text(l.text.clone()).font(style).color(body_color).wrap().selectable(true).grow(1.0).shrink())
}

fn transcript_lines(s: &Session, tint: Color, keep: usize) -> El {
    let live = s.progress.live_line();
    let keep = keep.saturating_sub(usize::from(live.is_some()));
    let lines = &s.transcript[s.transcript.len().saturating_sub(keep)..];
    let mut list = col().w_full().gap(7.0).children(lines.iter().map(|l| line(l, tint)));
    if let Some(text) = live {
        // All of the current turn's tool calls collapse into this one periodically refreshed line.
        // Above the counts, the summary model's latest sentence on the work so far, once there is one.
        let text = match s.progress.live_note() {
            Some(note) => format!("{note}\n{text}"),
            None => text.to_owned(),
        };
        let live_line = Line { role: Role::Tool, text, at: 0 };
        list = list.child(line(&live_line, tint));
    }
    if !s.streaming.is_empty() {
        let partial = Line { role: Role::Pet, text: format!("{}▍", s.streaming), at: 0 };
        list = list.child(line(&partial, tint));
    }
    list
}

/// The whole conversation in a scrolling viewport that follows the newest line. Scrolling up
/// stays where the user put it until they scroll back to the bottom; the window itself resizes.
fn transcript(s: &Session, tint: Color) -> El {
    col().key("transcript").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::stick_bottom()).child(transcript_lines(s, tint, 200))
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

/// The approval card: what the agent wants to run, and the three answers. `agent_id` is `None`
/// for the main agent and `Some(id)` for a delegated worker agent.
fn gate_card(agent_id: Option<String>, gate: &PendingGate, waiting: usize) -> El {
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
    let id_allow = agent_id.clone();
    let id_always = agent_id.clone();
    let id_deny = agent_id.clone();
    let mut actions = row()
        .gap(8.0)
        .child(button(format!("gate-allow{tag}"), "Allow once", theme::c(theme::GREEN)).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_allow.as_deref(), true, false)));
    if shell {
        actions = actions.child(button(format!("gate-always{tag}"), "Always allow", theme::c(theme::CYAN)).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_always.as_deref(), true, true)));
    }
    actions = actions.child(button(format!("gate-deny{tag}"), "Deny", red).on_press(move |ui: &mut Ui| ui.hub.resolve_gate_for(id_deny.as_deref(), false, false)));
    let more = if agent_id.is_some() {
        if waiting > 1 { format!("SUBAGENT AUTHORIZATION REQUIRED · {} WAITING", waiting) } else { "SUBAGENT AUTHORIZATION REQUIRED".to_owned() }
    } else if waiting > 1 {
        format!("AUTHORIZATION REQUIRED · {} WAITING", waiting)
    } else {
        "AUTHORIZATION REQUIRED".to_owned()
    };
    let mut card = col()
        .key(format!("gate{tag}"))
        .w_full()
        .padding(12.0)
        .gap(9.0)
        .radius(2.0)
        .fill(red.alpha(0.08))
        .border(1.0, red.alpha(0.7))
        .child(label(more, red))
        .child(text(format!("The agent wants to use {}:", gate.tool)).font(theme::BODY).color(ink()))
        .child(
            el().w_full().padding(8.0).radius(2.0).fill(theme::c(0x000000).alpha(0.45)).child(
                text(detail).font(theme::CODE).color(ink()).wrap().wrap_anywhere().selectable(true).grow(1.0).shrink(),
            ),
        )
        .child(actions);
    if agent_id.is_none() {
        // On its own line: four buttons do not fit the quest bar's width, and Deny must never be the one cut off.
        let yolo = row()
            .w_full()
            .gap(10.0)
            .items_center()
            .child(button("gate-yolo", "Stop asking this session", theme::c(theme::AMBER)).on_press(|ui: &mut Ui| ui.hub.set_yolo(true)))
            .child(text("Approves this and everything after it, until restart.").font(theme::LABEL).color(dim()).wrap().grow(1.0).shrink());
        card = card.child(yolo);
    } else {
        card = card.child(text("A worker agent is paused until you answer. Auto-approve, when on, covers workers too.").font(theme::LABEL).color(dim()).wrap());
    }
    card
}

fn input_row(ui: &Ui, tint: Color, busy: bool) -> El {
    let hint = if busy { "Working. Type to steer, or \"cancel\"." } else { "Give me a quest..." };
    row()
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(2.0)
        .fill(theme::c(0x000000).alpha(0.35))
        .border(1.0, tint.alpha(0.45))
        .child(text("›").font(theme::CLOCK).color(tint))
        .child(
            text_input(&ui.input, theme::BODY)
                .key("input")
                .label("Quest")
                .single_line()
                .color(ink())
                .placeholder(hint, dim())
                .grow(1.0)
                .shrink()
                .on_edit(|ui: &mut Ui| &mut ui.input)
                .on_submit(send),
        )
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

/// The quest bar: header, a scrollable conversation, any approval, and the input line.
/// `available` is the height of the space on this side of the pet.
fn quest_bar(ui: &Ui, s: &Session, now: i64, available: f32) -> El {
    let mood = s.mood(now);
    let tint = accent(mood);
    let totem = totems::totem(&s.settings.pet);
    let console = button("open-console", "Console", tint).on_press(|ui: &mut Ui| ui.hub.open_console());
    // Leave room for the header, input and approval card; the conversation scrolls inside what is left.
    let transcript_h = ui.transcript_h.clamp(TRANSCRIPT_MIN_H, TRANSCRIPT_MAX_H.min((available - 190.0).max(TRANSCRIPT_MIN_H)));
    let conversation = col()
        .key("quest-transcript")
        .w_full()
        .h(transcript_h)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .child(transcript_lines(s, tint, usize::MAX));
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
                .child(header(totem.name, &s.status(now), tint, console))
                .child(rule(tint))
                // Every transcript line in full, scrolling inside the resizable viewport.
                .child(conversation),
        );
    let mut body = col().w_full().px(14.0).pb(12.0).gap(10.0);
    if let Some(offer) = &s.meeting_offer {
        body = body.child(meeting_offer_card(offer));
    }
    if let Some(gate) = s.gates.front() {
        body = body.child(gate_card(None, gate, s.gates.len()));
    }
    // A delegated worker's approval is never hidden behind the main conversation.
    for agent in ui.hub.agent_snapshots().into_iter().filter(|a| !a.finished && a.gate.is_some()).take(2) {
        if let Some(gate) = agent.gate {
            let who = if agent.role.trim().is_empty() { agent.goal.clone() } else { format!("{} · {}", agent.role, agent.goal) };
            body = body
                .child(label(format!("Subagent: {who}"), theme::c(theme::AMBER)))
                .child(gate_card(Some(agent.id), &gate, 1));
        }
    }
    body = body
        .child(input_row(ui, tint, s.is_busy()))
        .child(label("Enter send · Esc hide · \"help\" lists commands", dim().alpha(0.7)))
        .child(resize);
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
        .on_press(|ui: &mut Ui| ui.hub.toggle_companion())
}

/// What the pet is up to, as a small tag: the timer while one runs, otherwise what it is doing.
/// Nothing when it is simply idle.
fn status_tag(s: &Session, now: i64) -> Option<El> {
    let tint = accent(s.mood(now));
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
    let mut card = col().items_center().gap(6.0).child(sprite(&s.settings.pet, Pose::Stand, 0, false, SPRITE_SCALE));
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
    let tint = accent(s.mood(now));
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
        .label("Workmate. Press to open the quest bar, or drag to move.")
        .absolute(roam.x, roam.y + lift)
        .child(sprite(&s.settings.pet, pose, roam.frame(now), roam.facing_left, SPRITE_SCALE))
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
    } else if let Some(reply) = s.last_reply().filter(|l| now - l.at < bubble_ms(l)) {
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
    if event.key == Key::Escape && ui.open {
        ui.hub.toggle_companion();
        return true;
    }
    false
}

fn tab_button(ui: &Ui, tab: Tab, caption: &str, tint: Color) -> El {
    let active = ui.tab == tab;
    el().key(format!("tab-{caption}"))
        .role("tab")
        .label(caption.to_owned())
        .focusable(true)
        .h(28.0)
        .px(14.0)
        .center()
        .fill(if active { tint.alpha(0.16) } else { tint.alpha(0.0) })
        .hover_fill(tint.alpha(0.1))
        .border(1.0, if active { tint.alpha(0.7) } else { tint.alpha(0.18) })
        .radius(2.0)
        .child(label(caption, if active { tint } else { dim() }))
        .on_press(move |ui: &mut Ui| ui.tab = tab)
}

fn kind_color(kind: Kind) -> Color {
    theme::c(match kind {
        Kind::Note => theme::CYAN,
        Kind::Sticky | Kind::Focus => theme::AMBER,
        Kind::Todo => theme::GREEN,
        Kind::Ask | Kind::Reply => theme::VIOLET,
        Kind::Action => theme::RED,
    })
}

fn journal_tab(s: &Session) -> El {
    let entries = s.journal.recent(80).unwrap_or_default();
    let offset = s.utc_offset_secs;
    let mut list = col().w_full().gap(2.0);
    let mut day = String::new();
    for e in &entries {
        let stamp = workmate_core::format_stamp(e.created_at, offset);
        if stamp[..10] != day {
            day = stamp[..10].to_owned();
            list = list.child(el().pt(10.0).pb(4.0).child(label(day.clone(), dim())));
        }
        let body = if e.kind == Kind::Todo { format!("{} {}", if e.done { "[x]" } else { "[ ]" }, e.body) } else { e.body.clone() };
        list = list.child(
            row()
                .w_full()
                .gap(10.0)
                .py(5.0)
                .items_start()
                .child(text(format_clock(e.created_at, offset)).font(theme::CODE).color(dim()).w(44.0))
                .child(el().w(58.0).child(label(e.kind.as_str(), kind_color(e.kind))))
                .child(text(body).font(theme::BODY).color(if e.done { dim() } else { ink() }).wrap().max_lines(6).selectable(true).grow(1.0).shrink()),
        );
    }
    if entries.is_empty() {
        list = list.child(text("Nothing logged yet. Try: note: my first note").font(theme::BODY).color(dim()));
    }
    col().key("journal").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list)
}

/// Delegated worker agents: what each was asked, what it is doing, its approvals, and its
/// whole conversation.
fn agents_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let agents = ui.hub.agent_snapshots();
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
                card = card.child(gate_card(Some(agent.id.clone()), gate, 1));
            }
        }
        for entry_line in &agent.transcript {
            // Full lines, never clamped: the agents tab scrolls.
            card = card.child(line(entry_line, color));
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

/// Previous conversations, newest first: open one to continue it, or start a new one.
fn sessions_tab(ui: &Ui, s: &Session, tint: Color) -> El {
    let history = ui.hub.history();
    let current_id = s.session_id.clone();
    let mut list = col().w_full().gap(8.0);
    if history.is_empty() {
        list = list.child(text("No saved sessions yet. Every conversation is saved automatically.").font(theme::BODY).color(dim()).wrap());
    }
    for entry in history.iter() {
        let id = entry.id.clone();
        let current = id == current_id;
        let stamp = workmate_core::format_stamp(entry.updated_at, s.utc_offset_secs);
        let meta = format!(
            "{stamp} · {} message{}{}{}",
            entry.message_count,
            if entry.message_count == 1 { "" } else { "s" },
            if entry.parent_id.is_some() { " · worker session" } else { "" },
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
        list = list.child(card);
    }
    let top = row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(button("session-new", "New session", tint).on_press(|ui: &mut Ui| {
            ui.hub.new_session();
            ui.tab = Tab::Link;
        }))
        .child(
            text("Opening a session restores its conversation and continues it with the agent. Type \"sessions\" in the quest bar for the same list.")
                .font(theme::BODY)
                .color(dim())
                .wrap()
                .grow(1.0)
                .shrink(),
        );
    col().key("sessions").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(
        col().w_full().gap(14.0).child(top).child(section("Previous sessions", tint)).child(list),
    )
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
    ui.setup_note = "Summary model saved.".into();
}

fn save_decider(ui: &mut Ui) {
    let model = ui.decider_input.text.trim().to_owned();
    ui.hub.set_decision_model(&model);
    ui.setup_note = if model.is_empty() { "Decisions model off.".into() } else { "Decisions model saved.".into() };
}

fn save_model(ui: &mut Ui) {
    let model = ui.model_input.text.trim().to_owned();
    ui.hub.set_model(&model);
    ui.setup_note = "Model saved.".into();
}

fn section(title: &str, tint: Color) -> El {
    col().w_full().gap(8.0).child(label(title, tint)).child(rule(tint))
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
    let workers_caption = format!("Workers at once: {max_children}");
    let depth_caption = format!("Delegation depth: {max_depth}");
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
        "No talk key is set (talk_hotkey in settings.json).".to_owned()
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
    let content = col()
        .w_full()
        .gap(18.0)
        .child(section("Your mutupo", tint).child(pets).child(text(chosen.praise).font(theme::BODY).color(dim())))
        .child(
            section("Agent · bring your own key", tint)
                .child(providers)
                .child(row().w_full().gap(8.0).child(field("model", "Model", &ui.model_input, "Model id (optional; blank uses the provider default)", |ui| &mut ui.model_input, false)).child(button("model-save", "Save", tint).on_press(save_model)))
                .child(models)
                .child(text("Summary model: writes one sentence on what I did after a task with several steps. Blank uses the chat model; a small, cheap chat model is a good choice. \"off\" shows plain counts.").font(theme::BODY).color(dim()).wrap())
                .child(row().w_full().gap(8.0).child(field("summary", "Summary model", &ui.summary_input, "Summary model id (blank: the chat model; off: none)", |ui| &mut ui.summary_input, false)).child(button("summary-save", "Save", tint).on_press(save_summary)))
                .child(text("Decisions model: not a chat model. Used only with computer use, on OpenRouter, to find things on screen and check what it shows. Blank turns it off.").font(theme::BODY).color(dim()).wrap())
                .child(row().w_full().gap(8.0).child(field("decider", "Decisions model", &ui.decider_input, "Decisions model id, e.g. typesafe/jev-1.14 (optional)", |ui| &mut ui.decider_input, false)).child(button("decider-save", "Save", tint).on_press(save_decider)))
                .child(deciders)
                .child(row().w_full().gap(8.0).child(field("api-key", "API key", &ui.key_input, &format!("Paste API key (stored in {}, never in settings)", hub::storage_place()), |ui| &mut ui.key_input, true)).child(button("key-save", "Save key", tint).on_press(save_key)))
                .child(text(agent_text).font(theme::BODY).color(agent_color).wrap().grow(1.0).shrink())
                .child(text(ui.setup_note.clone()).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Wandering", tint)
                .child(row().gap(10.0).items_center().child(
                    button("roam", if roam { "Walks around: on" } else { "Walks around: off" }, if roam { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.roam = !roam)),
                ))
                .child(text("The pet strolls along the screen when you are not talking to it. Drag it anywhere to move it; it keeps to the level you put it down at.").font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Voice", tint)
                .child(row().gap(10.0).items_center().child(button("speak", if speak { "Speaking typed replies: on" } else { "Speaking typed replies: off" }, if speak { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.speak = !speak))))
                .child(row().gap(10.0).items_center().child(
                    button("voice-model", if voice_ready { "Speech model: ready" } else { "Download speech model" }, if voice_ready { theme::c(theme::GREEN) } else { tint }).on_press(|ui: &mut Ui| crate::ear::download(&ui.hub)),
                ))
                .child(text(voice_note).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Meetings", tint)
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .flex_wrap()
                        .child(button("meeting-now", if in_meeting { "Stop listening" } else { "Listen to a meeting now" }, if in_meeting { theme::c(theme::GREEN) } else { tint }).on_press(move |ui: &mut Ui| ui.hub.submit(if in_meeting { "meeting stop" } else { "meeting" })))
                        .child(button("meeting-detect", if meeting_detect { "Noticing calls: on" } else { "Noticing calls: off" }, if meeting_detect { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_detect = !meeting_detect)))
                        .child(button("meeting-auto", if meeting_auto { "Listening without asking: on" } else { "Listening without asking: off" }, if meeting_auto { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_auto = !meeting_auto)))
                        .child(button("meeting-calendar", if meeting_calendar { "Reading the calendar: on" } else { "Reading the calendar: off" }, if meeting_calendar { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| {
                            if !meeting_calendar {
                                crate::meeting::ask_for_calendar();
                            }
                            ui.hub.update_settings(|s| s.meeting_calendar = !meeting_calendar)
                        }))
                        .child(button("meeting-notes", if meeting_notes { "Notes by the agent: on" } else { "Notes by the agent: off" }, if meeting_notes { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_notes = !meeting_notes))),
                )
                .child(text(if crate::ear::BUILT {
                    "I don't join the call: I listen on this computer. Your microphone is \"Me\", the computer's sound is \"Them\", and both are turned into text here with the speech model above; no audio is saved. When Zoom, Teams, FaceTime, Slack or a browser keeps the microphone I put up a card offering to listen (or just start, if you switch that on) and stop when the call ends. The transcript goes to the journal and the meetings folder. Notes by the agent send the transcript to your model provider."
                } else {
                    "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice"
                }).font(theme::BODY).color(dim()).wrap())
                .child(text(calendar_note).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Computer use", tint)
                .child(row().gap(10.0).items_center().child(
                    button("computer-use", if computer { "Controlling apps: on" } else { "Controlling apps: off" }, if computer { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| {
                        if !computer && crate::COMPUTER_USE_BUILT {
                            // The driver never prompts when it is linked into an app; the app asks.
                            rune::privacy::request(rune::privacy::Permission::Accessibility, |_| {});
                            rune::privacy::request(rune::privacy::Permission::ScreenRecording, |_| {});
                        }
                        ui.hub.update_settings(|s| s.computer_use = !computer);
                    }),
                ))
                .child(text(computer_note).font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Approvals", tint)
                .child(row().gap(10.0).items_center().child(
                    button("yolo", if yolo { "Auto-approving this session: on" } else { "Auto-approving this session: off" }, if yolo { theme::c(theme::GREEN) } else { dim() }).on_press(move |ui: &mut Ui| ui.hub.set_yolo(!yolo)),
                ))
                .child(text("While on, every tool call is approved without asking. Not saved: it resets when Workmate restarts. Catastrophic commands and dangerous key combinations are still refused.").font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Delegation", tint)
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(
                            button("max-children", &workers_caption, tint).on_press(move |ui: &mut Ui| {
                                let next = if max_children >= 5 { 1 } else { max_children + 1 };
                                ui.hub.update_settings(|s| s.max_children = next);
                            }),
                        )
                        .child(
                            button("max-depth", &depth_caption, tint).on_press(move |ui: &mut Ui| {
                                let next = if max_depth >= 3 { 1 } else { max_depth + 1 };
                                ui.hub.update_settings(|s| s.max_depth = next);
                            }),
                        ),
                )
                .child(text("Workers get a fresh conversation, the same tools, and their own approval prompts (auto-approve, when on, covers them too); only their final report and a receipt return. Depth 1 means workers cannot delegate again. Each further worker counts against the limit; changing this restarts the agent.").font(theme::BODY).color(dim()).wrap()),
        )
        .child(
            section("Commands the agent may run without asking", tint)
                .child(allow)
                .child(text("Everything else asks first. Commands that chain, pipe or redirect always ask.").font(theme::BODY).color(dim()).wrap()),
        );
    col().key("setup").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(content)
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
    let tint = accent(mood);
    let totem = totems::totem(&s.settings.pet);

    let today = {
        let start = workmate_core::day_start_ms(now, s.utc_offset_secs);
        let entries = s.journal.between(start, start + 86_400_000).unwrap_or_default();
        let focus: i64 = entries.iter().filter(|e| e.kind == Kind::Focus).filter_map(|e| e.meta.get("minutes").and_then(|m| m.as_i64())).sum();
        let count = |k: Kind| entries.iter().filter(|e| e.kind == k).count();
        let open = s.journal.of_kind(Kind::Todo, true, 500).map(|t| t.len()).unwrap_or(0);
        [("Focus min", focus.to_string()), ("Notes", count(Kind::Note).to_string()), ("Todos", open.to_string())]
    };
    let stats = row().w_full().gap(8.0).children(today.into_iter().map(|(name, value)| {
        col().grow(1.0).py(8.0).items_center().gap(2.0).radius(2.0).border(1.0, tint.alpha(0.2)).child(text(value).font(theme::CLOCK).color(ink())).child(label(name, dim()))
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
        .child(text(totem.name.to_uppercase()).font(theme::TITLE).color(tint))
        .child(label(format!("{} · mutupo", totem.animal), dim()))
        .child(el().grow(1.0))
        .child(pet_card(&s, now))
        .child(text(phase).font(theme::BODY).color(dim()).wrap().align(rune::Align::Center).max_lines(2))
        .child(el().grow(1.0))
        .child(stats);

    let agents = ui.hub.agent_snapshots();
    let active_agents = agents.iter().filter(|a| !a.finished).count();
    let waiting_gates = agents.iter().filter(|a| !a.finished && a.gate.is_some()).count();
    let tabs = row()
        .gap(6.0)
        .child(tab_button(ui, Tab::Link, "Link", tint))
        .child(tab_button(ui, Tab::Journal, "Journal", tint))
        .child(tab_button(ui, Tab::Agents, "Agents", if waiting_gates > 0 { theme::c(theme::AMBER) } else { tint }))
        .child(tab_button(ui, Tab::Sessions, "Sessions", tint))
        .child(tab_button(ui, Tab::Skills, "Skills", tint))
        .child(tab_button(ui, Tab::Setup, "Setup", tint));
    let body = match ui.tab {
        Tab::Link => {
            let mut link = col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(transcript(&s, tint));
            if active_agents > 0 || waiting_gates > 0 {
                let color = if waiting_gates > 0 { theme::c(theme::AMBER) } else { tint };
                link = link.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(label(format!("Subagents: {active_agents} active · {waiting_gates} waiting for approval"), color).grow(1.0).shrink())
                        .child(button("open-agents", "View agents", tint).on_press(|ui: &mut Ui| ui.tab = Tab::Agents)),
                );
            }
            if let Some(offer) = &s.meeting_offer {
                link = link.child(meeting_offer_card(offer));
            }
            if let Some(gate) = s.gates.front() {
                link = link.child(gate_card(None, gate, s.gates.len()));
            }
            for agent in agents.iter().filter(|a| !a.finished && a.gate.is_some()) {
                if let Some(gate) = &agent.gate {
                    let who = if agent.role.trim().is_empty() { agent.goal.clone() } else { format!("{} · {}", agent.role, agent.goal) };
                    link = link.child(label(format!("Subagent: {who}"), theme::c(theme::AMBER))).child(gate_card(Some(agent.id.clone()), gate, 1));
                }
            }
            link.child(input_row(ui, tint, s.is_busy()))
        }
        Tab::Journal => journal_tab(&s),
        Tab::Agents => agents_tab(ui, &s, tint),
        Tab::Sessions => sessions_tab(ui, &s, tint),
        Tab::Skills => skills_tab(ui, &s, tint),
        Tab::Setup => setup_tab(ui, &s, tint),
    };
    let main = panel(tint).grow(1.0).min_w(0.0).h_full().child(
        col().w_full().h_full().min_h(0.0).padding(18.0).gap(14.0).child(header("Workmate", &s.status(now), tint, tabs)).child(rule(tint)).child(body),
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
    s.on_agent(workmate_core::pi::PiEvent::MessageEnd { text: "Two things are open: replying to Tariro about the invoice, and reviewing the auth pull request. Your staging key also rotates on Friday.".into(), error: None }, now - 15_000);
    s.on_agent(workmate_core::pi::PiEvent::Settled { aborted: false }, now - 15_000);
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
        s.on_agent(workmate_core::pi::PiEvent::MessageEnd { text: reply.clone(), error: None }, now - 8_999 + i);
        s.on_agent(workmate_core::pi::PiEvent::Settled { aborted: false }, now - 8_999 + i);
    }
}

pub fn demo_yolo(ui: &mut Ui) {
    demo(ui);
    ui.hub.session().set_yolo(true, now_ms());
}

pub fn demo_gate(ui: &mut Ui) {
    demo(ui);
    let now = now_ms();
    let mut s = ui.hub.session();
    s.submit("clean up the old build folders in my project", now - 4_000);
    s.on_agent(workmate_core::pi::PiEvent::ToolStart { id: "t1".into(), tool: "ls".into(), args: serde_json::json!({"path": "~/code/shop"}) }, now - 3_000);
    s.on_agent(workmate_core::pi::PiEvent::Gate { request_id: "g1".into(), tool: "bash".into(), input: serde_json::json!({"command": "rm -rf ~/code/shop/dist ~/code/shop/.cache"}) }, now - 1_000);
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
            error: None,
        },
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
        let short = Line { role: Role::Pet, text: "Done.".into(), at: 0 };
        let long = Line { role: Role::Pet, text: "word ".repeat(700), at: 0 };
        assert_eq!(bubble_ms(&short), BUBBLE_MS + 5 * 50);
        assert!(bubble_ms(&long) > bubble_ms(&short));
        assert_eq!(bubble_ms(&long), 120_000, "capped at two minutes");
        assert_eq!(wrapped_line_count("one\ntwo", 40), 2);
        assert_eq!(wrapped_line_count(&"x".repeat(85), 40), 3);
        assert_eq!(wrapped_line_count("", 40), 1);
        assert!(wrapped_line_count(&"word ".repeat(400), 40) > 10);
    }
}
