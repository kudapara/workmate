//! Settings: ten short panes. What a new user must do is in the first; what few people change is
//! in the last.

use workmate_core::settings as prefs;

use super::console::{heading, scrolling};
use super::*;
use crate::theme::{Kind as Look, chip};

const PANES: [(Pane, &str); 10] = [
    (Pane::Agent, "Agent"),
    (Pane::Mutupo, "Your mutupo"),
    (Pane::Permissions, "Permissions"),
    (Pane::Voice, "Voice"),
    (Pane::Meetings, "Meetings"),
    (Pane::Computer, "Computer use"),
    (Pane::Budget, "Budget"),
    (Pane::Appearance, "Appearance"),
    (Pane::Server, "Server"),
    (Pane::Advanced, "Advanced"),
];

/// A quiet sentence under a control: what it does, or what leaves the computer when it is used.
fn note(words: impl Into<String>) -> El {
    text(words.into()).font(theme::SMALL).color(sub()).wrap()
}

/// What came of the last action, in plain text.
fn said(words: &str) -> El {
    text(words.to_owned()).font(theme::BODY).color(ink()).wrap()
}

/// A setting that is on or off. The whole row is the target: a title, one sentence saying what
/// on or off means, and the switch. The caller adds the press.
fn switch(key: &'static str, on: bool, title: &str, detail: &str) -> El {
    let track = el()
        .w(40.0)
        .h(24.0)
        .radius(12.0)
        .fill(if on { theme::good().solid } else { theme::fill_strong() })
        .child(el().absolute(if on { 18.0 } else { 2.0 }, 2.0).size(20.0, 20.0).radius(10.0).fill(theme::c(0xFFFFFF)).shadow(1.0, 3.0, theme::c(0x000000).alpha(0.25)));
    let mut words_col = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(title.to_owned()).font(theme::BODY).color(ink()).wrap());
    if !detail.is_empty() {
        words_col = words_col.child(note(detail));
    }
    row()
        .key(key)
        .role("switch")
        .label(format!("{title}: {}", if on { "on" } else { "off" }))
        .focusable(true)
        .w_full()
        .min_h(theme::ROW_H)
        .gap(16.0)
        .px(12.0)
        .py(12.0)
        .ml(-12.0)
        .items_center()
        .radius(theme::RADIUS_FIELD)
        .hover_fill(theme::fill())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(words_col)
        .child(track)
}

/// A small whole number with a button either side.
fn stepper(key: &'static str, caption: &str, value: u32, range: (u32, u32), set: fn(&mut prefs::Settings, u32)) -> El {
    let (least, most) = range;
    let step = |key: String, glyph: &'static Icon, what: &str, to: Option<u32>| {
        let button = icon_button(key, glyph, what).fill(theme::fill_strong());
        match to {
            Some(to) => button.on_press(move |ui: &mut Ui| ui.hub.update_settings(move |s| set(s, to))),
            None => button.aria_disabled(true).opacity(0.4),
        }
    };
    row()
        .w_full()
        .min_h(theme::ROW_H)
        .gap(8.0)
        .items_center()
        .child(text(caption.to_owned()).font(theme::BODY).color(ink()).grow(1.0).shrink())
        .child(step(format!("{key}-less"), &icons::MINUS, "One fewer", (value > least).then(|| value - 1)))
        .child(el().w(28.0).center().child(text(value.to_string()).font(theme::CLOCK).color(ink())))
        .child(step(format!("{key}-more"), &icons::PLUS, "One more", (value < most).then_some(value + 1)))
}

/// A box with a button beside it that saves what is in it.
fn saved_field(input: El, save: El) -> El {
    row().w_full().gap(8.0).items_center().child(input).child(save)
}

fn save_key(ui: &mut Ui) {
    let provider = ui.hub.session().settings.provider.clone();
    if provider.is_empty() {
        ui.setup_note = "Choose who runs the model first, then paste its key.".into();
        return;
    }
    let key = std::mem::take(&mut ui.key_input.text);
    ui.key_input.clear();
    ui.setup_note = match hub::store_key(&provider, &key) {
        Ok(()) if key.trim().is_empty() => format!("Removed the stored key for {provider}."),
        Ok(()) => format!("Key for {provider} saved to {}.", hub::storage_place()),
        Err(e) => format!("The key could not be saved: {e}. Check that {} is unlocked, then paste it again.", hub::storage_place()),
    };
    ui.hub.start_agent();
}

fn save_model(ui: &mut Ui) {
    let model = ui.model_input.text.trim().to_owned();
    ui.hub.set_model(&model);
    ui.setup_note = "Model saved.".into();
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

/// Stores (or, when blank, removes) a key under a user-chosen name for spaces to reference.
fn save_named_key(ui: &mut Ui) {
    let name = ui.named_key_name.text.trim().to_lowercase();
    // Checked before the secret is taken, so a bad name does not throw away what was pasted.
    if let Err(why) = hub::named_key_id(&name) {
        ui.models_note = why;
        return;
    }
    let secret = std::mem::take(&mut ui.named_key_secret.text);
    ui.named_key_secret.clear();
    let stored = hub::store_named_key(&name, &secret);
    let mut note = match &stored {
        Ok(()) if secret.trim().is_empty() => format!("Removed the key named \"{name}\"."),
        Ok(()) => format!("Saved the key named \"{name}\" to {}. Choose it for a space under Spaces.", hub::storage_place()),
        Err(e) => format!("The key could not be saved: {e}. Check that {} is unlocked, then paste it again.", hub::storage_place()),
    };
    // The agent reads its key when it starts, so the current space picks this one up by a
    // restart, as saving a provider key does.
    let (in_use, busy) = {
        let s = ui.hub.session();
        (s.resolved().key_ref.is_some_and(|k| k.trim().eq_ignore_ascii_case(&name)), s.is_busy())
    };
    if stored.is_ok() && in_use {
        if busy {
            note.push_str(" I am working; I will use this key from my next restart.");
        } else {
            ui.hub.start_agent();
        }
    }
    ui.models_note = note;
}

/// Saves a global spend cap from its box. What is typed is checked here: a `budget set` command
/// that does not parse is, like any other text, a request for the agent.
fn save_global_cap(ui: &mut Ui, monthly: bool) {
    let typed = if monthly { ui.budget_monthly_input.text.trim().to_owned() } else { ui.budget_daily_input.text.trim().to_owned() };
    let period = if monthly { "monthly" } else { "daily" };
    let command = if typed.is_empty() { format!("budget set {period} off") } else { format!("budget set {period} {typed}") };
    if matches!(command::parse(&command), command::Command::Budget(command::BudgetAction::Set { .. })) {
        ui.budget_note.clear();
        ui.hub.submit(&command);
        ui.say(if typed.is_empty() { format!("No {period} cap.") } else { format!("The {period} cap is now ${typed}.") }, None);
    } else {
        ui.budget_note = format!("\"{typed}\" is not an amount. Type a number of dollars such as 5 or 12.50, or leave the box blank for no {period} cap.");
    }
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

/// The agent: whether it is there, and the three things that bring it up, in the order a new
/// user does them. Provider, key, and only then the model.
fn agent_pane(ui: &Ui, s: &Session, accent: Accent) -> El {
    let off = s.agent != AgentStatus::Ready;
    let status = match &s.agent {
        AgentStatus::Ready => row().w_full().child(stated(Some(&icons::CHECK), "The agent is ready", theme::good().tint, theme::STRONG)),
        AgentStatus::Off(reason) => row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(row().grow(1.0).shrink().min_w(0.0).gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(text(reason.clone()).font(theme::BODY).color(ink()).wrap().grow(1.0).shrink()))
            .child(small_button("setup-restart", "Restart agent", Look::Neutral).on_press(|ui: &mut Ui| ui.hub.start_agent())),
    };
    let providers = row().w_full().gap(4.0).flex_wrap().children(prefs::PROVIDERS.iter().map(|p| {
        let name = *p;
        chip(format!("provider-{p}"), name, s.settings.provider == name).on_press(move |ui: &mut Ui| {
            ui.hub.update_settings(|s| s.provider = name.to_owned());
            ui.setup_note = if hub::stored_key(name).is_some() { format!("Using the stored key for {name}.") } else { format!("Now paste your {name} API key below.") };
        })
    }));
    let provider = if s.settings.provider.is_empty() { "the provider".to_owned() } else { s.settings.provider.clone() };
    let current_model = s.settings.model.clone();
    let models = row().w_full().gap(4.0).flex_wrap().children(s.settings.models.iter().enumerate().map(|(i, model)| {
        let id = model.clone();
        chip(format!("model-{i}"), model, *model == current_model).on_press(move |ui: &mut Ui| {
            ui.model_input = TextEdit::new(id.clone());
            ui.hub.set_model(&id);
        })
    }));
    let queue = s.settings.queue_while_busy;
    let mut pane = col().w_full().gap(12.0).child(status);
    if !ui.setup_note.is_empty() {
        pane = pane.child(said(&ui.setup_note));
    }
    pane.child(el().pt(12.0).child(heading("Who runs the model", "")))
        .child(providers)
        .child(el().pt(12.0).child(heading("Your API key", "")))
        // The one filled button is the next step: saving the key while the agent is not up.
        .child(saved_field(
            field("api-key", "API key", &ui.key_input, "Paste your API key", |ui| &mut ui.key_input, true),
            button("key-save", "Save key", if off { Look::Primary(accent) } else { Look::Neutral }).on_press(save_key),
        ))
        .child(note(format!("Kept in {}, never in the settings file. It leaves this computer only to reach {provider}. Save a blank box to remove it.", hub::storage_place())))
        .child(el().pt(12.0).child(heading("Chat model", "")))
        .child(saved_field(field("model", "Model", &ui.model_input, "Model id, or blank for the provider's own choice", |ui| &mut ui.model_input, false), button("model-save", "Save model", Look::Neutral).on_press(save_model)))
        .child(models)
        .child(el().pt(12.0).child(heading("While I work", "")))
        .child(switch("queue", queue, "New requests wait their turn", "On: what you type while I work is sent when I finish. Off: it reaches me at once and steers the work.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.queue_while_busy = !queue)))
}

/// The pet: which animal, and whether it walks about.
fn mutupo_pane(s: &Session) -> El {
    let chosen = totems::totem(&s.settings.pet);
    let pets = row().w_full().gap(8.0).flex_wrap().children(totems::TOTEMS.iter().map(|t| {
        let active = t.id == chosen.id;
        let id = t.id;
        col().key(format!("pet-{}", t.id))
            .role("button")
            .label(if active { format!("{} the {}, chosen", t.name, t.animal) } else { format!("{} the {}", t.name, t.animal) })
            .focusable(true)
            .w(112.0)
            .pt(8.0)
            .pb(12.0)
            .items_center()
            .radius(theme::RADIUS_CARD)
            .fill(if active { theme::fill_strong() } else { theme::fill().alpha(0.0) })
            .hover_fill(if active { theme::fill_strong() } else { theme::fill() })
            .press_scale(0.96)
            .focus_ring(2.0, 0.0, ink().alpha(0.55))
            .child(sprite(t.id, Pose::Stand, 0, false, 1.0))
            .child(text(t.name).font(if active { theme::STRONG } else { theme::BODY }).color(ink()))
            .child(text(t.animal).font(theme::SMALL).color(sub()))
            .on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.pet = id.to_owned()))
    }));
    let roam = s.settings.roam;
    col().w_full()
        .gap(12.0)
        .child(pets)
        .child(text(chosen.praise).font(theme::BODY).color(sub()).wrap())
        .child(el().pt(12.0).w_full().child(switch("roam", roam, "Walks around", "On: it strolls along the screen when you are not talking to it. Off: it stays where you put it.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.roam = !roam))))
}

/// What may run without asking.
fn permissions_pane(s: &Session) -> El {
    let yolo = s.policy.yolo;
    let mut allow = col().w_full();
    for (i, command) in s.settings.always_allow.iter().enumerate() {
        if i > 0 {
            allow = allow.child(theme::hairline());
        }
        let removed = command.clone();
        allow = allow.child(
            row()
                .w_full()
                .min_h(theme::ROW_H)
                .gap(12.0)
                .items_center()
                .child(text(command.clone()).font(theme::CODE).color(ink()).truncate().grow(1.0).shrink())
                .child(small_button(format!("allow-x-{i}"), "Remove", Look::Remove).on_press(move |ui: &mut Ui| {
                    let command = removed.clone();
                    ui.hub.update_settings(|s| {
                        if s.always_allow.get(i) == Some(&command) {
                            s.always_allow.remove(i);
                        }
                    });
                    ui.say("That command asks first again.", Some(Undo::Allowed(i, removed.clone())));
                })),
        );
    }
    let mut pane = col()
        .w_full()
        .gap(12.0)
        .child(switch("yolo", yolo, "Approve everything without asking", "On: nothing asks until Workmate restarts. Commands that could destroy your files, and dangerous key combinations, are still refused.").on_press(move |ui: &mut Ui| ui.hub.set_yolo(!yolo)))
        .child(el().pt(12.0).child(heading("Commands that run without asking", "")));
    pane = if s.settings.always_allow.is_empty() {
        pane.child(text("None yet. \"Always allow this\" on an approval adds one.").font(theme::BODY).color(sub()).wrap())
    } else {
        pane.child(allow)
    };
    pane.child(note("Everything else asks first. Commands that chain, pipe or redirect always ask."))
}

fn voice_pane(s: &Session, accent: Accent) -> El {
    let speak = s.settings.speak;
    let ready = workmate_core::voice::model_ready(&crate::ear::model());
    let talk_key = s.settings.talk_hotkey.clone();
    let about = if !crate::ear::BUILT {
        "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice".to_owned()
    } else if let Some(busy) = crate::ear::status(&s.ear) {
        busy
    } else if !ready {
        format!("To talk to me, download the speech model first: about {} MB, once, from huggingface.co. After that nothing you say leaves this computer.", workmate_core::voice::MODEL_MEGABYTES)
    } else if talk_key.trim().is_empty() {
        "No talk key is set. Add talk_hotkey to machine.json, then restart Workmate.".to_owned()
    } else {
        format!("Hold {talk_key}, speak, and let go. What you say is turned into text on this computer and answered aloud. Holding the key also stops me talking.")
    };
    let model = if ready {
        row().w_full().child(stated(Some(&icons::CHECK), "The speech model is ready", theme::good().tint, theme::BODY))
    } else {
        row().w_full().child(button("voice-model", "Download speech model", Look::Primary(accent)).on_press(|ui: &mut Ui| crate::ear::download(&ui.hub)))
    };
    col().w_full()
        .gap(12.0)
        .child(switch("speak", speak, "Speak typed replies aloud", "On: I read every reply aloud. Off: only what you say aloud is answered aloud.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.speak = !speak)))
        .child(el().pt(12.0).child(heading("Talking to me", "")))
        .child(model)
        .child(note(about))
}

fn meetings_pane(s: &Session, accent: Accent) -> El {
    let (detect, auto, notes, calendar) = (s.settings.meeting_detect, s.settings.meeting_auto, s.settings.meeting_notes, s.settings.meeting_calendar);
    let in_meeting = s.meeting.is_some();
    let calendar_note = crate::meeting::calendar_note(calendar);
    col().w_full()
        .gap(4.0)
        .child(row().w_full().pb(8.0).child(
            button("meeting-now", if in_meeting { "Stop listening" } else { "Take notes now" }, if in_meeting { Look::Neutral } else { Look::Primary(accent) }).on_press(move |ui: &mut Ui| ui.hub.submit(if in_meeting { "meeting stop" } else { "meeting" })),
        ))
        .child(switch("meeting-detect", detect, "Notice calls", "On: when Zoom, Teams, FaceTime, Slack or a browser keeps the microphone, I offer to listen.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_detect = !detect)))
        .child(switch("meeting-auto", auto, "Listen without asking", "On: I start as soon as a call is noticed, with no card.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_auto = !auto)))
        .child(switch("meeting-calendar", calendar, "Read the calendar", if calendar_note.is_empty() { "On: I offer to listen as a meeting on your calendar starts." } else { &calendar_note }).on_press(move |ui: &mut Ui| {
            if !calendar {
                crate::meeting::ask_for_calendar();
            }
            ui.hub.update_settings(|s| s.meeting_calendar = !calendar)
        }))
        .child(switch("meeting-notes", notes, "Notes by the agent", "On: when a meeting ends, its transcript is sent to your model provider for a summary, decisions and action items. Off: it stays on this computer.").on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.meeting_notes = !notes)))
        .child(el().pt(8.0).child(note(if crate::ear::BUILT {
            "I don't join the call: I listen on this computer. Your microphone is \"Me\" and the computer's sound is \"Them\". Both are turned into text here, and no audio is saved. I stop when the call ends. The transcript goes to the journal and the meetings folder."
        } else {
            "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice"
        })))
}

fn computer_pane(s: &Session) -> El {
    let computer = s.settings.computer_use;
    // macOS asks for these two; other platforms report "unsupported" and need neither.
    let ungranted: Vec<&str> = [(rune::privacy::Permission::Accessibility, "Accessibility"), (rune::privacy::Permission::ScreenRecording, "Screen Recording")]
        .into_iter()
        .filter(|(permission, _)| computer && matches!(rune::privacy::status(*permission), rune::privacy::PermissionStatus::Denied | rune::privacy::PermissionStatus::NotDetermined))
        .map(|(_, name)| name)
        .collect();
    let about = if !crate::COMPUTER_USE_BUILT {
        "This build has no computer use. Rebuild with: cargo build --release -p workmate --features computer-use".to_owned()
    } else if !ungranted.is_empty() {
        format!("Workmate is not allowed yet. Open System Settings, Privacy & Security, and allow it under {}. Then turn this off and on again.", ungranted.join(" and "))
    } else if computer {
        "On: I can list and read your windows, screenshots included, and those go to your model provider. Every click, keystroke and typed text asks you first.".to_owned()
    } else {
        "Off: I cannot see your screen. On: I can see and control your other apps, asking before every click and keystroke.".to_owned()
    };
    col().w_full().child(switch("computer-use", computer, "Control other apps", &about).on_press(move |ui: &mut Ui| {
        if !computer && crate::COMPUTER_USE_BUILT {
            // The driver never prompts when it is linked into an app; the app asks.
            rune::privacy::request(rune::privacy::Permission::Accessibility, |_| {});
            rune::privacy::request(rune::privacy::Permission::ScreenRecording, |_| {});
        }
        ui.hub.update_settings(|s| s.computer_use = !computer);
    }))
}

/// The caps on spending for everything together, and what each space has spent.
fn budget_pane(ui: &Ui, s: &Session, now: i64) -> El {
    let offset = s.utc_offset_secs;
    let money = |spent: f64, cap: Option<f64>| match cap {
        Some(cap) => format!("${spent:.2} of ${cap:.2}"),
        None => format!("${spent:.2}"),
    };
    let line = |name: &str, status: &workmate_core::budget::BudgetStatus| {
        let mut item = row().w_full().min_h(theme::ROW_H).gap(12.0).items_center().child(text(name.to_owned()).font(theme::BODY).color(ink()).truncate().grow(1.0).shrink());
        if status.exhausted() {
            item = item.child(stated(Some(&icons::WARNING), "Used up", theme::warning(), theme::SMALL_STRONG));
        }
        item.child(text(format!("{} today", money(status.daily_spent, status.daily_cap))).font(theme::FIGURES).color(sub())).child(el().w(152.0).child(text(format!("{} this month", money(status.monthly_spent, status.monthly_cap))).font(theme::FIGURES).color(sub()).align(rune::Align::End).w_full()))
    };
    let mut spend = col().w_full();
    if let Ok(status) = workmate_core::budget::status(&s.journal, &s.settings, None, now, offset) {
        spend = spend.child(line("Everything", &status));
    }
    for space in s.journal.spaces(false).unwrap_or_default() {
        if let Ok(status) = workmate_core::budget::status(&s.journal, &s.settings, Some(&space), now, offset) {
            spend = spend.child(theme::hairline()).child(line(&space.name, &status));
        }
    }
    let mut pane = col()
        .w_full()
        .gap(12.0)
        .child(text("A cap stops work when it is reached. Each space counts against these unless it sets its own.").font(theme::BODY).color(sub()).wrap())
        .child(saved_field(field("budget-daily-global", "Daily cap", &ui.budget_daily_input, "Dollars a day, or blank for no cap", |ui| &mut ui.budget_daily_input, false), button("budget-daily-save", "Save daily cap", Look::Neutral).on_press(|ui: &mut Ui| save_global_cap(ui, false))))
        .child(saved_field(field("budget-monthly-global", "Monthly cap", &ui.budget_monthly_input, "Dollars a month, or blank for no cap", |ui| &mut ui.budget_monthly_input, false), button("budget-monthly-save", "Save monthly cap", Look::Neutral).on_press(|ui: &mut Ui| save_global_cap(ui, true))));
    if !ui.budget_note.is_empty() {
        pane = pane.child(row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(said(&ui.budget_note).grow(1.0).shrink()));
    }
    pane.child(el().pt(12.0).child(heading("Spent", ""))).child(spend)
}

fn appearance_pane(s: &Session) -> El {
    let current = s.settings.appearance.clone();
    let choice = |key: &'static str, caption: &'static str, value: &'static str| chip(key, caption, current == value).on_press(move |ui: &mut Ui| ui.hub.update_settings(|s| s.appearance = value.to_owned()));
    col().w_full()
        .gap(12.0)
        .child(heading("Theme", ""))
        .child(row().w_full().gap(4.0).child(choice("theme-system", "Match the system", "")).child(choice("theme-light", "Light", "light")).child(choice("theme-dark", "Dark", "dark")))
        .child(note("The accent colour is not chosen here: it follows the pet's mood, and a space may set its own."))
}

/// The server: where it is, how the connection is doing, and leaving it.
fn server_pane(ui: &Ui, s: &Session, accent: Accent) -> El {
    let linked = !s.settings.sync_server.trim().is_empty();
    let connected = ui.hub.server().is_some();
    let typed = ui.server_input.text.trim();
    let mut pane = col()
        .w_full()
        .gap(12.0)
        .child(text("A server is Workmate running on a machine that is always on. Your journal is the same on every device linked to it, and a conversation started there keeps going when this computer sleeps.").font(theme::BODY).color(sub()).wrap())
        .child(saved_field(
            field("server-address", "Server address", &ui.server_input, "you@your-server", |ui| &mut ui.server_input, false),
            button("server-save", if linked { "Reconnect" } else { "Connect" }, if linked { Look::Neutral } else { Look::Primary(accent) }).on_press(save_server),
        ));
    // Only a server reached over the web asks for a code; one reached over SSH knows this computer by its key.
    if typed.starts_with("ws") {
        pane = pane.child(row().w_full().child(field("server-invite", "Invitation code", &ui.invite_input, "Invitation code from the server, the first time only", |ui| &mut ui.invite_input, false)));
    }
    let state = ui.hub.link_state();
    pane = pane.child(if !ui.server_said.is_empty() {
        row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(said(&ui.server_said).grow(1.0).shrink())
    } else if !linked {
        row().w_full().child(note("Not linked. The machine has to be running \"workmate serve\" and accept this computer over SSH. Type its address the way you would for SSH, then press Connect. Your journal and conversations are then copied to it."))
    } else if connected {
        row().w_full().child(stated(Some(&icons::CHECK), if state.is_empty() { "Connected".to_owned() } else { state }, theme::good().tint, theme::BODY))
    } else {
        row().w_full().child(stated(Some(&icons::SPINNER), if state.is_empty() { "Connecting".to_owned() } else { state }, sub(), theme::BODY))
    });
    if linked {
        pane = pane.child(row().pt(12.0).child(button("server-unlink", "Disconnect from server", Look::Remove).on_press(|ui: &mut Ui| {
            ui.hub.unlink_server();
            ui.server_input.clear();
            ui.server_said = "No longer linked. What was shared so far stays on this computer.".into();
        })));
    }
    pane
}

/// What few people change: the helper models, keys for single spaces, and how far work may be
/// handed on.
fn advanced_pane(ui: &Ui, s: &Session) -> El {
    let current_decider = s.settings.decision_model.clone();
    let deciders = row().w_full().gap(4.0).flex_wrap().children(s.settings.decision_models.iter().enumerate().map(|(i, model)| {
        let id = model.clone();
        chip(format!("decider-{i}"), model, *model == current_decider).on_press(move |ui: &mut Ui| {
            ui.decider_input = TextEdit::new(id.clone());
            ui.hub.set_decision_model(&id);
        })
    }));
    let max_children = s.settings.max_children.max(1);
    let max_depth = s.settings.max_depth.max(1);
    let mut pane = col().w_full().gap(12.0);
    if !ui.models_note.is_empty() {
        pane = pane.child(said(&ui.models_note));
    }
    pane.child(heading("Summary model", ""))
        .child(saved_field(field("summary", "Summary model", &ui.summary_input, "Model id, blank for the chat model, or off", |ui| &mut ui.summary_input, false), button("summary-save", "Save", Look::Neutral).on_press(save_summary)))
        .child(note("Writes the one sentence on what I did after a task with several steps. A small, cheap chat model is a good choice. \"off\" shows plain counts."))
        .child(el().pt(12.0).child(heading("Decisions model", "")))
        .child(saved_field(field("decider", "Decisions model", &ui.decider_input, "Model id, such as typesafe/jev-1.14, or blank for none", |ui| &mut ui.decider_input, false), button("decider-save", "Save", Look::Neutral).on_press(save_decider)))
        .child(deciders)
        .child(note("Not a chat model. Used only with computer use, on OpenRouter, to find things on screen and check what it shows."))
        .child(el().pt(12.0).child(heading("Keys for single spaces", "")))
        .child(row().w_full().gap(8.0).child(field("named-key-name", "Key name", &ui.named_key_name, "A name, such as acme-key", |ui| &mut ui.named_key_name, false)).child(field("named-key-secret", "Named API key", &ui.named_key_secret, "Paste the key", |ui| &mut ui.named_key_secret, true)))
        .child(row().w_full().child(button("named-key-save", "Save named key", Look::Neutral).on_press(save_named_key)))
        .child(note(format!("A space can run on its own API key. Store it here under a name (letters, digits, - and _), then choose that name in the space's editor. Kept in {}. Save a blank key to remove the name.", hub::storage_place())))
        .child(el().pt(12.0).child(heading("Handing work on", "")))
        .child(stepper("max-children", "Workers at once", max_children, (1, 5), |s, n| s.max_children = n))
        .child(theme::hairline())
        .child(stepper("max-depth", "How deep workers may hand on", max_depth, (1, 3), |s, n| s.max_depth = n))
        .child(note("A worker gets a fresh conversation, the same tools, and its own approvals; only its report comes back. At depth 1 a worker cannot hand work on again. Changing either restarts the agent."))
}

/// Settings: the list of panes on the left, the open pane beside it.
pub(super) fn settings(ui: &Ui, s: &Session, accent: Accent, now: i64) -> El {
    let list = col().w(168.0).gap(2.0).children(PANES.iter().map(|(pane, caption)| {
        let (pane, active) = (*pane, ui.pane == *pane);
        row()
            .key(format!("pane-{caption}"))
            .role("tab")
            .label((*caption).to_owned())
            .focusable(true)
            .w_full()
            .h(theme::BUTTON_H)
            .px(12.0)
            .items_center()
            .radius(theme::RADIUS_FIELD)
            .fill(if active { theme::fill_strong() } else { theme::fill().alpha(0.0) })
            .hover_fill(if active { theme::fill_strong() } else { theme::fill() })
            .focus_ring(2.0, 0.0, ink().alpha(0.55))
            .child(text(*caption).font(if active { theme::STRONG } else { theme::BODY }).color(if active { ink() } else { sub() }).truncate())
            .on_press(move |ui: &mut Ui| ui.pane = pane)
    }));
    let pane = match ui.pane {
        Pane::Agent => agent_pane(ui, s, accent),
        Pane::Mutupo => mutupo_pane(s),
        Pane::Permissions => permissions_pane(s),
        Pane::Voice => voice_pane(s, accent),
        Pane::Meetings => meetings_pane(s, accent),
        Pane::Computer => computer_pane(s),
        Pane::Budget => budget_pane(ui, s, now),
        Pane::Appearance => appearance_pane(s),
        Pane::Server => server_pane(ui, s, accent),
        Pane::Advanced => advanced_pane(ui, s),
    };
    let title = PANES.iter().find(|(pane, _)| *pane == ui.pane).map_or("Settings", |(_, caption)| caption);
    super::console::page_plain(row().w_full().grow(1.0).min_h(0.0).gap(24.0).child(list).child(col().grow(1.0).shrink().min_w(0.0).h_full().min_h(0.0).gap(16.0).child(text(title).font(theme::TITLE).color(ink())).child(scrolling("setup", el().w_full().pb(24.0).child(pane)))))
}
