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

/// How long the pet's last words stay in the speech bubble while the quest bar is closed.
pub const BUBBLE_MS: i64 = 9_000;
/// Screen points per art pixel.
const SPRITE_SCALE: f32 = 3.0;
/// The pet's box on screen.
pub const PET_BOX: [f32; 2] = [crate::sprite::W as f32 * SPRITE_SCALE, crate::sprite::H as f32 * SPRITE_SCALE];
/// Width of the column of panels that follows the pet.
const PANEL_W: f32 = 400.0;
pub const CONSOLE_SIZE: (f32, f32) = (900.0, 720.0);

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
    /// Feedback from the last Setup action.
    pub setup_note: String,
    /// Bumped by the hub to request a redraw.
    pub rev: u64,
    /// Where the pet is on the desktop and what it is doing.
    pub roam: Roam,
    /// The overlay's size, noted by the view for the roaming step.
    pub bounds: Cell<[f32; 2]>,
    /// Where the pet was when the pointer went down on it.
    grab_from: [f32; 2],
    /// Whether this press has turned into a drag.
    dragging: bool,
}

impl Ui {
    pub fn new(hub: Arc<Hub>, surface: Surface) -> Ui {
        let model = hub.session().settings.model.clone();
        let decider = hub.session().settings.decision_model.clone();
        Ui {
            hub,
            surface,
            tab: Tab::Link,
            open: false,
            input: TextEdit::new(""),
            key_input: TextEdit::new(""),
            model_input: TextEdit::new(model),
            decider_input: TextEdit::new(decider),
            setup_note: String::new(),
            rev: 0,
            roam: Roam::new(now_ms() as u64),
            bounds: Cell::new([0.0; 2]),
            grab_from: [0.0; 2],
            dragging: false,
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
            let speaking = s.last_reply().is_some_and(|l| now - l.at < BUBBLE_MS);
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

/// One transcript line: a role mark in the gutter, then the words.
fn line(l: &Line, tint: Color, clamp: impl Fn(El) -> El) -> El {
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
        .child(clamp(text(l.text.clone()).font(style).color(body_color).wrap().selectable(true).grow(1.0).shrink()))
}

fn transcript_lines(s: &Session, tint: Color, keep: usize, max_lines: Option<usize>) -> El {
    let lines = &s.transcript[s.transcript.len().saturating_sub(keep)..];
    let clamp = |l: El| match max_lines {
        Some(n) => l.max_lines(n),
        None => l,
    };
    let mut list = col().w_full().gap(7.0).children(lines.iter().map(|l| line(l, tint, clamp)));
    if !s.streaming.is_empty() {
        let partial = Line { role: Role::Pet, text: format!("{}▍", s.streaming), at: 0 };
        list = list.child(line(&partial, tint, clamp));
    }
    list
}

/// The whole conversation in a scrolling viewport that follows the newest line.
fn transcript(s: &Session, tint: Color) -> El {
    col().key("transcript").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::stick_bottom()).child(transcript_lines(s, tint, 200, None))
}

/// The approval card: what the agent wants to run, and the three answers.
fn gate_card(gate: &PendingGate, waiting: usize) -> El {
    let red = theme::c(theme::RED);
    let shell = matches!(gate.tool.as_str(), "bash" | "powershell");
    let detail = gate
        .input
        .get("command")
        .or_else(|| gate.input.get("path"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| gate.input.to_string());
    let mut actions = row().gap(8.0).child(button("gate-allow", "Allow once", theme::c(theme::GREEN)).on_press(|ui: &mut Ui| ui.hub.resolve_gate(true, false)));
    if shell {
        actions = actions.child(button("gate-always", "Always allow", theme::c(theme::CYAN)).on_press(|ui: &mut Ui| ui.hub.resolve_gate(true, true)));
    }
    actions = actions.child(button("gate-deny", "Deny", red).on_press(|ui: &mut Ui| ui.hub.resolve_gate(false, false)));
    // On its own line: four buttons do not fit the quest bar's width, and Deny must never be the one cut off.
    let yolo = row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(button("gate-yolo", "Stop asking this session", theme::c(theme::AMBER)).on_press(|ui: &mut Ui| ui.hub.set_yolo(true)))
        .child(text("Approves this and everything after it, until restart.").font(theme::LABEL).color(dim()).wrap().grow(1.0).shrink());
    let more = if waiting > 1 { format!("AUTHORIZATION REQUIRED · {} WAITING", waiting) } else { "AUTHORIZATION REQUIRED".to_owned() };
    col()
        .key("gate")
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
                text(detail).font(theme::CODE).color(ink()).wrap().wrap_anywhere().max_lines(8).selectable(true).grow(1.0).shrink(),
            ),
        )
        .child(actions)
        .child(yolo)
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

/// The quest bar: header, conversation, any approval, and the input line.
fn quest_bar(ui: &Ui, s: &Session, now: i64) -> El {
    let mood = s.mood(now);
    let tint = accent(mood);
    let totem = totems::totem(&s.settings.pet);
    let console = button("open-console", "Console", tint).on_press(|ui: &mut Ui| ui.hub.open_console());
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
                // The newest few lines; the console window has the full, scrolling conversation.
                .child(transcript_lines(s, tint, if s.gates.is_empty() { 6 } else { 3 }, Some(4))),
        );
    let mut body = col().w_full().px(14.0).pb(12.0).gap(10.0);
    if let Some(gate) = s.gates.front() {
        body = body.child(gate_card(gate, s.gates.len()));
    }
    body = body.child(input_row(ui, tint, s.is_busy())).child(label("Enter send · Esc hide · \"help\" lists commands", dim().alpha(0.7)));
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

/// The pet's last words, shown beside it while the quest bar is closed.
fn bubble(l: &Line, tint: Color) -> El {
    let shown: String = l.text.lines().take(4).collect::<Vec<_>>().join("\n");
    panel(tint).key("bubble").hit().w(290.0).child(
        row().w_full().padding(12.0).child(text(shown).font(theme::BODY).color(ink()).wrap().max_lines(5).grow(1.0).shrink()),
    )
    .on_press(|ui: &mut Ui| ui.hub.toggle_companion())
}

/// What the pet is up to, as a small tag: the timer while one runs, otherwise what it is doing.
/// Nothing when it is simply idle.
fn status_tag(s: &Session, now: i64) -> Option<El> {
    let tint = accent(s.mood(now));
    let words = if let Some(hearing) = crate::ear::status(&s.ear) {
        text(hearing).font(theme::LABEL).color(theme::c(theme::GREEN))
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
    let show_bar = ui.open || !s.gates.is_empty();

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

    let mut panels: Vec<El> = Vec::new();
    if !show_bar {
        panels.extend(s.stickies().iter().rev().take(3).rev().map(sticky));
    }
    if show_bar {
        panels.push(quest_bar(ui, &s, now));
    } else if let Some(reply) = s.last_reply().filter(|l| now - l.at < BUBBLE_MS) {
        panels.push(bubble(reply, tint));
    }
    if s.policy.yolo {
        panels.push(yolo_tag());
    }
    panels.extend(status_tag(&s, now));

    // The column is centred on the pet and pushed back on screen at the edges.
    let left = (roam.x + PET_BOX[0] / 2.0 - PANEL_W / 2.0).clamp(8.0, (w - PANEL_W - 8.0).max(8.0));
    // The art leaves room above the animal's back, so the column may dip into the pet's box.
    let overlap = PET_BOX[1] * 0.08;
    let above = roam.y + overlap;
    let column = if above >= 380.0 || above >= h - (roam.y + PET_BOX[1]) {
        col().absolute(left, 8.0).size(PANEL_W, (above - 8.0).max(0.0)).justify_end().items_center().gap(8.0).children(panels)
    } else {
        let top = roam.y + PET_BOX[1] + 6.0;
        panels.reverse();
        col().absolute(left, top).size(PANEL_W, (h - top - 8.0).max(0.0)).items_center().gap(8.0).children(panels)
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
        Ok(()) => format!("Key for {provider} saved to the system keychain."),
        Err(e) => format!("Could not save the key: {e}"),
    };
    ui.hub.start_agent();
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
                .child(text("Decisions model: not a chat model. Used only with computer use, on OpenRouter, to find things on screen and check what it shows. Blank turns it off.").font(theme::BODY).color(dim()).wrap())
                .child(row().w_full().gap(8.0).child(field("decider", "Decisions model", &ui.decider_input, "Decisions model id, e.g. typesafe/jev-1.14 (optional)", |ui| &mut ui.decider_input, false)).child(button("decider-save", "Save", tint).on_press(save_decider)))
                .child(deciders)
                .child(row().w_full().gap(8.0).child(field("api-key", "API key", &ui.key_input, "Paste API key (stored in the system keychain, never on disk)", |ui| &mut ui.key_input, true)).child(button("key-save", "Save key", tint).on_press(save_key)))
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
        // Lets a headless snapshot render the overlay inside the window.
        return el().w_full().h_full().fill(theme::c(0x3A4A5C)).child(companion(ui, cx));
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

    let tabs = row().gap(6.0).child(tab_button(ui, Tab::Link, "Link", tint)).child(tab_button(ui, Tab::Journal, "Journal", tint)).child(tab_button(ui, Tab::Setup, "Setup", tint));
    let body = match ui.tab {
        Tab::Link => {
            let mut link = col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(transcript(&s, tint));
            if let Some(gate) = s.gates.front() {
                link = link.child(gate_card(gate, s.gates.len()));
            }
            link.child(input_row(ui, tint, s.is_busy()))
        }
        Tab::Journal => journal_tab(&s),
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
