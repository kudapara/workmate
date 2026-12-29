//! Spaces: a set of cards. Pressing one opens a single editor. Each box saves as it is left.

use workmate_core::spaces::{self as core_spaces, Space};

use super::console::{heading, page, scrolling};
use super::*;
use crate::theme::{Kind as Look, chip};

/// Loads a space's current values into the editor's boxes and opens the editor on it.
pub(crate) fn load_space(ui: &mut Ui, sp: &Space) {
    ui.space_selected = Some(sp.id.clone());
    ui.space_note = None;
    ui.space_purpose = TextEdit::new(sp.purpose.clone());
    ui.space_brief = brief_box(&sp.brief);
    ui.space_pet_name = TextEdit::new(sp.persona.name.clone().unwrap_or_default());
    ui.space_color = TextEdit::new(sp.persona.color.clone().unwrap_or_default());
    ui.space_greeting = TextEdit::new(sp.persona.greeting.clone().unwrap_or_default());
    ui.space_budget_daily = TextEdit::new(sp.overrides.daily_budget_usd.map(|v| format!("{v}")).unwrap_or_default());
    ui.space_budget_monthly = TextEdit::new(sp.overrides.monthly_budget_usd.map(|v| format!("{v}")).unwrap_or_default());
    ui.space_model = TextEdit::new(sp.overrides.model.clone().unwrap_or_default());
    ui.space_key = TextEdit::new(sp.overrides.key_ref.clone().unwrap_or_default());
}

/// The box for a brief: several lines, so Return starts a new one (Cmd+Return saves at once).
pub(super) fn brief_box(words: &str) -> TextEdit {
    let mut edit = TextEdit::new(words);
    edit.set_return_inserts_newline(true);
    edit
}

/// Saves one setting of the space being edited. What is wrong with a value is kept to show
/// under its box, and cleared once the box holds something that saves. A value that is what the
/// space already has changes nothing.
fn save(ui: &mut Ui, setting: &'static str, value: &str) {
    let Some(id) = ui.space_selected.clone() else { return };
    let typed = value.trim();
    let checked = if matches!(setting, "color") && !typed.is_empty() && theme::parse_hex(typed).is_none() {
        Err(format!("\"{typed}\" is not a colour. Type six hex digits such as #ff8800, or leave the box blank."))
    } else {
        ui.hub.edit_space(&id, setting, value)
    };
    match checked {
        Ok(()) => {
            if ui.space_note.as_ref().is_some_and(|(at, _)| *at == setting) {
                ui.space_note = None;
            }
        }
        Err(why) => ui.space_note = Some((setting, why)),
    }
}

/// The editor's boxes and the setting each one holds.
const BOXES: [(&str, fn(&mut Ui) -> &mut TextEdit); 9] = [
    ("purpose", |ui| &mut ui.space_purpose),
    ("brief", |ui| &mut ui.space_brief),
    ("pet-name", |ui| &mut ui.space_pet_name),
    ("color", |ui| &mut ui.space_color),
    ("greeting", |ui| &mut ui.space_greeting),
    ("model", |ui| &mut ui.space_model),
    ("key", |ui| &mut ui.space_key),
    ("budget", |ui| &mut ui.space_budget_daily),
    ("monthly-budget", |ui| &mut ui.space_budget_monthly),
];

/// Saves every box of the editor that holds something new. Called before the editor is put
/// away by anything other than leaving a box, so that what was typed last is never dropped.
pub(super) fn save_all(ui: &mut Ui) {
    if ui.space_selected.is_none() {
        return;
    }
    for (setting, bind) in BOXES {
        let value = bind(ui).text.clone();
        save(ui, setting, &value);
    }
}

/// One box of the editor: its name above it, the box, and under it what is wrong with what was
/// typed, when something is. A box saves when it is left (for another box, a button or another
/// window) and on Return. Never at each keystroke: a cap typed as 0.50 would be a cap of nothing
/// for a moment, a model's name would restart the agent at every letter, and each letter would be
/// a change sent to every linked device.
#[allow(clippy::too_many_arguments)]
fn setting_box(ui: &Ui, key: &'static str, name: &str, edit: &TextEdit, hint: &str, bind: fn(&mut Ui) -> &mut TextEdit, setting: &'static str, lines: bool) -> El {
    let mut input = text_input(edit, theme::BODY).key(key).label(name.to_owned()).color(ink()).placeholder(hint.to_owned(), sub()).grow(1.0).shrink().on_edit(bind);
    if !lines {
        input = input.single_line();
    }
    let keep = move |ui: &mut Ui, _: &mut Tx| {
        let value = bind(ui).text.clone();
        save(ui, setting, &value);
    };
    input = input.on_focus_lost(keep).on_submit(keep);
    let ground = row().w_full().px(12.0).radius(theme::RADIUS_FIELD).fill(theme::fill());
    let ground = if lines { ground.min_h(96.0).py(8.0).items_start() } else { ground.h(theme::BUTTON_H).items_center() };
    let mut all = col().grow(1.0).shrink().min_w(0.0).flex_basis(200.0).gap(4.0).child(text(name.to_owned()).font(theme::SMALL_STRONG).color(sub())).child(ground.child(input));
    if let Some((_, why)) = ui.space_note.as_ref().filter(|(at, _)| *at == setting) {
        all = all.child(row().w_full().gap(6.0).items_start().child(el().pt(2.0).child(icon(&icons::WARNING, 12.0).color(theme::warning()))).child(text(why.clone()).font(theme::SMALL).color(ink()).wrap().grow(1.0).shrink()));
    }
    all
}

/// A space, as a card: its animal, its name, what it is for, and whether you are in it.
fn card(ui: &Ui, s: &Session, sp: &Space, active: bool, current: bool, accent: Accent) -> El {
    let resolved = core_spaces::resolve(&s.settings, Some(sp));
    let (handle, for_edit) = (sp.handle.clone(), sp.clone());
    let state = if current {
        stated(Some(&icons::CHECK), "You are here", accent.tint, theme::SMALL_STRONG)
    } else if active {
        stated(Some(&icons::CHECK), "Open", sub(), theme::SMALL_STRONG)
    } else {
        el()
    };
    let _ = ui;
    theme::group()
        .key(format!("space-row-{}", sp.handle))
        .role("button")
        .label(format!("{}. Press to edit.", sp.name))
        .focusable(true)
        .w(324.0)
        .padding(16.0)
        .gap(12.0)
        .hover_fill(theme::fill_strong())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(sprite(&resolved.totem, Pose::Stand, 0, false, 1.0))
                .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(sp.name.clone()).font(theme::STRONG).color(ink()).truncate()).child(text(if sp.purpose.is_empty() { "No purpose yet".to_owned() } else { sp.purpose.clone() }).font(theme::SMALL).color(sub()).wrap().max_lines(2))),
        )
        .child(row().w_full().min_h(theme::BUTTON_SMALL_H).gap(8.0).items_center().child(el().grow(1.0).shrink().min_w(0.0).child(state)).child(small_button(format!("space-enter-{}", sp.handle), if active { "Leave" } else { "Enter" }, Look::Neutral).on_press(move |ui: &mut Ui| {
            ui.hub.submit(&if active { format!("space off {handle}") } else { format!("space use {handle}") });
        })))
        .on_press(move |ui: &mut Ui| load_space(ui, &for_edit))
}

/// Archives the space being edited, and offers to take it back. Its background jobs stop with it.
fn archive(ui: &mut Ui, sp: &Space) {
    save_all(ui);
    let was_open = ui.hub.session().settings.active_spaces.iter().any(|id| id == &sp.id);
    ui.hub.submit(&format!("space archive {}", sp.handle));
    let gone = !ui.hub.session().journal.spaces(false).unwrap_or_default().iter().any(|x| x.id == sp.id);
    if gone {
        ui.space_selected = None;
        ui.say(format!("{} archived.", sp.name), Some(Undo::Space { id: sp.id.clone(), reenter: was_open }));
    } else {
        // Refused while work is under way there; the reason is in the conversation as well.
        ui.say(format!("I am working in {}. Stop the work first, then archive it.", sp.name), None);
    }
}

/// The editor for one space. Every box saves when it is left; there is nothing to press.
fn editor(ui: &Ui, s: &Session, sp: &Space, active: bool, accent: Accent, now: i64) -> El {
    let resolved = core_spaces::resolve(&s.settings, Some(sp));
    let status = workmate_core::budget::status(&s.journal, &s.settings, Some(sp), now, s.utc_offset_secs).ok();
    let handle = sp.handle.clone();
    let back = row()
        .key("space-back")
        .role("button")
        .label("Back to all spaces")
        .focusable(true)
        .h(theme::BUTTON_SMALL_H)
        .pl(4.0)
        .pr(12.0)
        .ml(-4.0)
        .gap(4.0)
        .items_center()
        .radius(theme::BUTTON_SMALL_H / 2.0)
        .hover_fill(theme::fill())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(icon(&icons::CHEVRON_LEFT, 14.0).color(sub()))
        .child(text("Spaces").font(theme::BODY).color(sub()))
        .on_press(|ui: &mut Ui| {
            save_all(ui);
            // What would not save is said as the editor closes, not dropped in silence.
            if let Some((_, why)) = ui.space_note.take() {
                ui.say(format!("Not saved. {why}"), None);
            }
            ui.space_selected = None;
        });
    let enter = button(format!("space-enter-{}", sp.handle), if active { "Leave space" } else { "Enter space" }, if active { Look::Neutral } else { Look::Primary(accent) }).on_press(move |ui: &mut Ui| {
        ui.hub.submit(&if active { format!("space off {handle}") } else { format!("space use {handle}") });
    });
    let head = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(sprite(&resolved.totem, Pose::Stand, 0, false, 1.0))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(sp.name.clone()).font(theme::TITLE).color(ink()).truncate()).child(text(format!("@{}", sp.handle)).font(theme::CODE).color(sub())))
        .child(enter);
    let in_force = format!(
        "Here I am {} the {}, on {}. Spent {}.",
        resolved.pet_name,
        totems::totem(&resolved.totem).animal,
        if resolved.model.is_empty() { "the provider's own model".to_owned() } else { resolved.model.clone() },
        status.as_ref().map(|b| b.summary()).unwrap_or_default()
    );
    let chosen_totem = sp.persona.totem.clone();
    let space_id = sp.id.clone();
    let mut animals = row().w_full().gap(4.0).flex_wrap().child(chip("space-totem-global", "Same as everywhere", chosen_totem.is_none()).on_press({
        let id = space_id.clone();
        move |ui: &mut Ui| {
            let _ = ui.hub.edit_space(&id, "totem", "inherit");
        }
    }));
    for t in totems::TOTEMS.iter() {
        let (id, totem) = (space_id.clone(), t.id);
        animals = animals.child(chip(format!("space-totem-{}", t.id), &format!("{} the {}", t.name, t.animal), chosen_totem.as_deref() == Some(t.id)).on_press(move |ui: &mut Ui| {
            let _ = ui.hub.edit_space(&id, "totem", totem);
        }));
    }
    let pair = || row().w_full().gap(12.0).flex_wrap().items_start();
    let mut content = col()
        .w_full()
        .gap(12.0)
        .pb(24.0)
        .child(text(in_force).font(theme::SMALL).color(sub()).wrap())
        .child(text("Each box is saved when you leave it.").font(theme::SMALL).color(sub()).wrap())
        .child(row().w_full().child(setting_box(ui, "space-purpose", "What it is for", &ui.space_purpose, "One line, such as: the shop's redesign", |ui| &mut ui.space_purpose, "purpose", false)))
        .child(row().w_full().child(setting_box(ui, "space-brief", "Brief", &ui.space_brief, "What I should know and how I should work here", |ui| &mut ui.space_brief, "brief", true)))
        .child(text("The brief is part of my instructions. Changing it restarts me when this space is the one I am in.").font(theme::SMALL).color(sub()).wrap())
        .child(el().pt(12.0).child(heading("The pet here", "")))
        .child(animals)
        .child(
            pair()
                .child(setting_box(ui, "space-pet-name", "Its name", &ui.space_pet_name, "Blank: the name it has everywhere", |ui| &mut ui.space_pet_name, "pet-name", false))
                .child(setting_box(ui, "space-color", "Accent colour", &ui.space_color, "Such as #ff8800, or blank", |ui| &mut ui.space_color, "color", false)),
        )
        .child(row().w_full().child(setting_box(ui, "space-greeting", "Greeting", &ui.space_greeting, "What I say when you enter this space", |ui| &mut ui.space_greeting, "greeting", false)))
        .child(el().pt(12.0).child(heading("Model and key", "")))
        .child(
            pair()
                .child(setting_box(ui, "space-model", "Model", &ui.space_model, "Blank: the model used everywhere", |ui| &mut ui.space_model, "model", false))
                .child(setting_box(ui, "space-key", "Named key", &ui.space_key, "Blank: the key used everywhere", |ui| &mut ui.space_key, "key", false)),
        )
        .child(text("A named key is stored under Settings, Advanced; with one, this space's requests are billed to it.").font(theme::SMALL).color(sub()).wrap())
        .child(el().pt(12.0).child(heading("Budget", "")))
        .child(
            pair()
                .child(setting_box(ui, "space-budget-daily", "Dollars a day", &ui.space_budget_daily, "Blank: the cap set in Settings", |ui| &mut ui.space_budget_daily, "budget", false))
                .child(setting_box(ui, "space-budget-monthly", "Dollars a month", &ui.space_budget_monthly, "Blank: the cap set in Settings", |ui| &mut ui.space_budget_monthly, "monthly-budget", false)),
        );
    if status.as_ref().is_some_and(|b| b.exhausted()) {
        content = content.child(row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(
            text(format!("{} has used its budget. Raise the cap here, or work in another space.", sp.name)).font(theme::BODY).color(ink()).wrap().grow(1.0).shrink(),
        ));
    }

    // Background jobs that ran, or are running, in this space.
    let jobs = s.journal.jobs(Some(&sp.id), true).unwrap_or_default();
    if !jobs.is_empty() {
        let mut list = col().w_full();
        for (i, job) in jobs.iter().take(8).enumerate() {
            if i > 0 {
                list = list.child(theme::hairline());
            }
            let live = matches!(job.status.as_str(), "queued" | "running" | "interrupted");
            let detail = [&job.result, &job.error, &job.checkpoint].into_iter().map(|t| t.trim()).find(|t| !t.is_empty()).map(|t| t.chars().take(160).collect::<String>());
            let state = match job.status.as_str() {
                "done" => stated(Some(&icons::CHECK), "Done", theme::good().tint, theme::SMALL_STRONG),
                "failed" | "cancelled" | "interrupted" => stated(Some(&icons::WARNING), capitalised(&job.status), theme::warning(), theme::SMALL_STRONG),
                "queued" => stated(Some(&icons::CLOCK), "Queued", sub(), theme::SMALL_STRONG),
                _ => stated(Some(&icons::SPINNER), "Running", accent.tint, theme::SMALL_STRONG),
            };
            let mut about = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(job.title.clone()).font(theme::BODY).color(ink()).wrap());
            if let Some(detail) = detail {
                about = about.child(text(detail).font(theme::SMALL).color(sub()).wrap().max_lines(2));
            }
            let mut item = row().w_full().min_h(theme::ROW_H).py(12.0).gap(12.0).items_center().child(about).child(state);
            if live {
                let id = job.id.clone();
                item = item.child(small_button(format!("job-stop-{}", job.id), "Stop", Look::Neutral).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("jobs stop {id}"))));
            }
            list = list.child(item);
        }
        content = content.child(el().pt(12.0).child(heading("Background jobs", ""))).child(list);
    }
    if sp.id != core_spaces::INBOX_ID {
        let gone = sp.clone();
        content = content.child(row().w_full().pt(24.0).gap(12.0).items_center().child(button("space-archive", "Archive space", Look::Remove).on_press(move |ui: &mut Ui| archive(ui, &gone))).child(text("Its journal entries stay. Its background jobs stop.").font(theme::SMALL).color(sub()).wrap().grow(1.0).shrink()));
    }
    super::console::page_plain(col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(row().child(back)).child(head).child(scrolling("space-editor", content)))
}

fn capitalised(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Spaces: every space as a card, and a way to make another. Pressing a card opens its editor.
pub(super) fn spaces(ui: &Ui, s: &Session, accent: Accent, now: i64) -> El {
    let all = s.journal.spaces(false).unwrap_or_default();
    let open: &[String] = &s.settings.active_spaces;
    let current = open.last().cloned();
    if let Some(sp) = ui.space_selected.as_deref().and_then(|id| all.iter().find(|x| x.id == id)) {
        return editor(ui, s, sp, open.iter().any(|a| a == &sp.id), accent, now);
    }
    let create = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(field("space-new", "New space", &ui.space_input, "A name, such as: Client Acme for the redesign", |ui| &mut ui.space_input, false))
        .child(button("space-new-save", "Create space", Look::Primary(accent)).on_press(|ui: &mut Ui| {
            let name = ui.space_input.text.trim().to_owned();
            if !name.is_empty() {
                ui.hub.submit(&format!("space new {name}"));
                ui.space_input = TextEdit::new("");
            }
        }));
    let cards = row().w_full().gap(12.0).flex_wrap().items_start().children(all.iter().map(|sp| card(ui, s, sp, open.iter().any(|a| a == &sp.id), current.as_deref() == Some(sp.id.as_str()), accent)));
    let mut content = col().w_full().gap(16.0).pb(24.0).child(text("A space keeps its own journal, pet, model and budget. Several can be open at once; what you write goes to the one you entered last.").font(theme::BODY).color(sub()).wrap()).child(create);
    content = if all.is_empty() { content.child(theme::empty(&icons::SPACES, "No spaces yet. Name one above to keep a client's or a project's work apart.")) } else { content.child(cards) };
    page("Spaces", None, scrolling("spaces", content))
}
