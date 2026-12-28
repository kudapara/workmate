//! The console window: solid, for reading. A sidebar with the pet and seven places, and beside
//! it the place that is open, in a column no wider than reads well.

use workmate_core::worklog::{self, Outcome, Section};
use workmate_core::{format_clock, format_stamp};

use super::*;
use crate::theme::{Kind as Look, chip};

/// A page's column: centred, and no wider than a line of text should run.
fn column() -> El {
    col().w_full().max_w(theme::CONTENT_W).h_full().min_h(0.0).px(24.0).pt(24.0).pb(16.0)
}

/// A page with a title, whatever sits beside the title, and its body.
pub(super) fn page(title: &str, aside: Option<El>, body: El) -> El {
    let mut head = row().w_full().gap(12.0).items_center().child(text(title.to_owned()).font(theme::TITLE).color(ink()).grow(1.0).shrink().truncate());
    if let Some(aside) = aside {
        head = head.child(aside);
    }
    column().gap(16.0).child(head).child(body)
}

/// A page that brings its own title: the column alone.
pub(super) fn page_plain(body: El) -> El {
    column().child(body)
}

/// A heading inside a page, with a few quieter words after it when there are any.
pub(super) fn heading(title: &str, aside: &str) -> El {
    let mut line = row().w_full().gap(8.0).items_end().child(text(title.to_owned()).font(theme::HEADING).color(ink()));
    if !aside.is_empty() {
        line = line.child(text(aside.to_owned()).font(theme::SMALL).color(sub()).pb(2.0));
    }
    line
}

/// A scrolling body for a page.
pub(super) fn scrolling(key: &'static str, content: El) -> El {
    col().key(key).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(content)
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
pub(super) fn show_tab(ui: &mut Ui, tab: Tab) {
    if (ui.tab == Tab::Activity) != (tab == Tab::Activity) {
        look_at_log(ui, tab == Tab::Activity);
    }
    ui.tab = tab;
}

/// The console window came to the front or went behind. With Activity showing, that is where
/// a look at the work log starts and ends.
pub fn console_focus(ui: &mut Ui, focused: bool) {
    ui.hub.console_is_focused(focused);
    if ui.tab == Tab::Activity {
        look_at_log(ui, focused);
    }
}

const PLACES: [Tab; 7] = [Tab::Chat, Tab::Activity, Tab::Journal, Tab::Conversations, Tab::Spaces, Tab::Skills, Tab::Settings];

/// Keys in the console that no control took: Cmd+1 to Cmd+7 change place, Esc stops the agent.
pub fn console_key(ui: &mut Ui, event: &KeyEvent, _: &mut Tx) -> bool {
    if let Some(tab) = ('1'..='7').zip(PLACES).find(|(digit, _)| event.is_command(*digit)).map(|(_, tab)| tab) {
        show_tab(ui, tab);
        return true;
    }
    event.key == Key::Escape && ui.tab == Tab::Chat && escape(ui)
}

/// One place in the sidebar. `news` is how many things under it are new, shown beside its name.
fn place(ui: &Ui, tab: Tab, glyph: &'static Icon, caption: &str, news: usize, accent: Accent) -> El {
    let active = ui.tab == tab;
    let mut face = row()
        .key(format!("tab-{caption}"))
        .role("tab")
        .label(if news > 0 { format!("{caption}, {news} new") } else { caption.to_owned() })
        .focusable(true)
        .w_full()
        .h(theme::BUTTON_H)
        .px(12.0)
        .gap(12.0)
        .items_center()
        .radius(theme::RADIUS_FIELD)
        .fill(if active { theme::fill_strong() } else { theme::fill().alpha(0.0) })
        .hover_fill(if active { theme::fill_strong() } else { theme::fill() })
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(icon(glyph, 16.0).color(if active { ink() } else { sub() }))
        .child(text(caption.to_owned()).font(if active { theme::STRONG } else { theme::BODY }).color(if active { ink() } else { sub() }).grow(1.0).shrink().truncate());
    if news > 0 {
        face = face.child(text(news.to_string()).font(theme::FIGURES).color(accent.tint));
    }
    face.on_press(move |ui: &mut Ui| show_tab(ui, tab))
}

/// The sidebar: the pet with its name and state, then the places. Three for every day, three
/// for now and then, and Settings by itself at the foot.
fn sidebar(ui: &Ui, s: &Session, mood: Mood, accent: Accent, now: i64, news: usize) -> El {
    let (totem_id, pet_name, _) = persona_of(s);
    let pet = col()
        .w_full()
        .items_center()
        .gap(4.0)
        .pb(24.0)
        .child(sprite(&totem_id, Pose::Stand, 0, false, 2.0))
        .child(text(pet_name).font(theme::NAME).color(ink()).truncate())
        .child(status_line(s, mood, accent, now));
    let mut side = col()
        .w(theme::SIDEBAR_W)
        .h_full()
        .fill(theme::card())
        .px(12.0)
        .pt(24.0)
        .pb(12.0)
        .gap(4.0)
        .child(pet)
        .child(place(ui, Tab::Chat, &icons::CHAT, "Chat", 0, accent))
        .child(place(ui, Tab::Activity, &icons::ACTIVITY, "Activity", news, accent))
        .child(place(ui, Tab::Journal, &icons::JOURNAL, "Journal", 0, accent))
        .child(el().h(12.0))
        .child(place(ui, Tab::Conversations, &icons::CONVERSATIONS, "Conversations", 0, accent))
        .child(place(ui, Tab::Spaces, &icons::SPACES, "Spaces", 0, accent))
        .child(place(ui, Tab::Skills, &icons::SKILLS, "Skills", 0, accent))
        .child(el().grow(1.0));
    if s.policy.yolo {
        side = side.child(el().w_full().center().pb(8.0).child(yolo_pill()));
    }
    side.child(place(ui, Tab::Settings, &icons::SETTINGS, "Settings", 0, accent))
}

/// The chat: the conversation, whatever needs an answer, and the input.
fn chat(ui: &Ui, s: &Session, pet_name: &str, accent: Accent, now: i64) -> El {
    let agents = ui.hub.agent_snapshots();
    let active = agents.iter().filter(|a| !a.finished).count();
    let waiting = agents.iter().filter(|a| !a.finished && a.gate.is_some()).count();
    let mut all = column().gap(12.0).child(transcript(ui, s));
    if active > 0 {
        let said = match (active, waiting) {
            (1, 0) => "1 worker is running".to_owned(),
            (n, 0) => format!("{n} workers are running"),
            (n, w) => format!("{n} running · {w} waiting for your OK"),
        };
        all = all.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(el().grow(1.0).shrink().min_w(0.0).child(stated(Some(&icons::WORKER), said, sub(), theme::SMALL)))
                .child(small_button("open-agents", "Show in Activity", Look::Plain).on_press(|ui: &mut Ui| show_tab(ui, Tab::Activity))),
        );
    }
    if let Some(offer) = &s.meeting_offer {
        all = all.child(meeting_offer_card(offer));
    }
    all.children(gate_cards(ui, s, pet_name, usize::MAX)).child(composer(ui, s, accent, now))
}

/// A todo's tick: a round box, filled with a tick when it is done.
fn tick(id: &str, done: bool) -> El {
    let green = theme::good();
    let id = id.to_owned();
    el().key(format!("todo-{id}"))
        .role("checkbox")
        .label(if done { "Done. Press to open it again." } else { "Open. Press to mark it done." })
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(14.0)
        .hover_fill(theme::fill())
        .focus_ring(2.0, 0.0, ink().alpha(0.55))
        .child(if done {
            el().size(20.0, 20.0).center().radius(10.0).fill(green.solid).child(icon(&icons::CHECK, 12.0).color(theme::on_solid()))
        } else {
            el().size(20.0, 20.0).radius(10.0).border(1.5, sub())
        })
        .on_press(move |ui: &mut Ui| ui.hub.set_todo_done(&id, !done))
}

/// The journal: everything logged, newest first, narrowed by words or by kind. Todos are ticked
/// off here as well as with `done`.
fn journal(ui: &Ui, s: &Session) -> El {
    let query = ui.journal_input.text.trim().to_owned();
    let found = if query.is_empty() { s.journal.recent(300) } else { s.journal.search(&query, 120) };
    let mut entries: Vec<Entry> = found.unwrap_or_default().into_iter().filter(|e| ui.shelf.holds(e.kind)).take(120).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.created_at));
    let offset = s.utc_offset_secs;
    let shelves = [(Shelf::All, "All"), (Shelf::Notes, "Notes"), (Shelf::Todos, "Todos"), (Shelf::Stickies, "Stickies"), (Shelf::Focus, "Focus"), (Shelf::Agent, "Agent")];
    let top = col()
        .w_full()
        .gap(12.0)
        .child(row().w_full().child(field("journal-search", "Search the journal", &ui.journal_input, "Search the journal", |ui| &mut ui.journal_input, false)))
        .child(row().w_full().gap(4.0).flex_wrap().children(shelves.into_iter().map(|(shelf, caption)| chip(format!("shelf-{caption}"), caption, ui.shelf == shelf).on_press(move |ui: &mut Ui| ui.shelf = shelf))));
    let mut list = col().w_full();
    let today = format_stamp(now_ms(), offset)[..10].to_owned();
    let mut day = String::new();
    for e in &entries {
        let stamp = format_stamp(e.created_at, offset);
        if stamp[..10] != day {
            let first = day.is_empty();
            day = stamp[..10].to_owned();
            list = list.child(el().pt(if first { 4.0 } else { 24.0 }).pb(4.0).child(heading(if day == today { "Today" } else { &day }, "")));
        } else {
            list = list.child(theme::hairline());
        }
        let kind = match e.kind {
            Kind::Note => "Note",
            Kind::Todo => "Todo",
            Kind::Sticky => "Sticky",
            Kind::Focus => "Focus",
            Kind::Ask => "Asked",
            Kind::Reply => "Reply",
            Kind::Action => "Action",
            Kind::Work => "Work",
        };
        let mut item = row().w_full().min_h(theme::ROW_H).gap(12.0).py(12.0).items_start().child(el().w(44.0).pt(3.0).child(text(format_clock(e.created_at, offset)).font(theme::FIGURES).color(sub())));
        if e.kind == Kind::Todo {
            item = item.child(el().mt(-3.0).child(tick(&e.id, e.done)));
        }
        // A meeting's entry holds its whole transcript; its first line says which meeting.
        item = item.child(words(&e.body, theme::BODY, if e.done { sub() } else { ink() }).max_lines(6)).child(el().w(52.0).pt(3.0).child(text(kind).font(theme::SMALL).color(sub()).align(rune::Align::End).w_full()));
        list = list.child(item);
    }
    if entries.is_empty() {
        list = if query.is_empty() && ui.shelf == Shelf::All {
            list.child(theme::empty(&icons::JOURNAL, "Everything you note, and everything I do, is kept here.")).child(
                row().w_full().justify_center().child(small_button("journal-try", "Try: note: my first note", Look::Neutral).on_press(|ui: &mut Ui, tx: &mut Tx| {
                    show_tab(ui, Tab::Chat);
                    ui.fill_input("note: ", tx);
                })),
            )
        } else {
            list.child(theme::empty(&icons::SEARCH, "Nothing in the journal matches. Try fewer words, or another kind."))
        };
    }
    page("Journal", None, col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(top).child(scrolling("journal", list)))
}

/// Who did a piece of work, as a picture: the pet for the main agent, a lettered tile for a worker.
fn work_face(s: &Session, worker: Option<&str>) -> El {
    let Some(role) = worker else {
        return sprite(&s.settings.pet, Pose::Stand, 0, false, 1.0);
    };
    let initial = role.chars().find(|c| c.is_alphanumeric()).unwrap_or('W').to_uppercase().to_string();
    el().size(PET_BOX[0] / SPRITE_SCALE, PET_BOX[1] / SPRITE_SCALE).center().child(el().size(36.0, 36.0).center().radius(18.0).fill(theme::fill_strong()).child(text(initial).font(theme::STRONG).color(sub())))
}

/// How a piece of work ended, when it ended badly: a triangle and the reason.
fn trouble(why: &str) -> El {
    row().w_full().gap(8.0).items_start().child(el().pt(3.0).child(icon(&icons::WARNING, 14.0).color(theme::warning()))).child(words(why, theme::BODY, ink()))
}

/// One turn or worker's task inside a piece of work: when, who, one line on it, and, when
/// pressed, its steps and what the agent said at the end.
fn work_part(ui: &Ui, s: &Session, item: &worklog::Item, pet_name: &str) -> El {
    let work = &item.work;
    let open = ui.open_work.contains(&item.id);
    let mut part = col()
        .w_full()
        .gap(4.0)
        .child(text(format!("{} · {}", format_clock(item.at, s.utc_offset_secs), item.who(pet_name))).font(theme::FIGURES).color(sub()))
        .child(words(&item.headline, theme::BODY, ink()));
    match work.outcome {
        Outcome::Done => {}
        Outcome::Stopped => part = part.child(trouble(if work.error.is_empty() { "Stopped before it was finished." } else { &work.error })),
        Outcome::Failed => part = part.child(trouble(&format!("Failed: {}", if work.error.is_empty() { "it did not finish." } else { &work.error }))),
    }
    let id = item.id.clone();
    part = part.child(el().w_full().ml(-8.0).child(fold_row(format!("work-fold-{}", item.id), &work.counts(), "the steps and the reply", open, false).on_press(move |ui: &mut Ui| {
        if !ui.open_work.remove(&id) {
            ui.open_work.insert(id.clone());
        }
    })));
    if open {
        let mut more = col().w_full().pl(22.0).gap(8.0);
        if work.summarised {
            more = more.child(text(format!("Asked: {}", work.request.lines().next().unwrap_or("").trim())).font(theme::SMALL).color(sub()).wrap());
        }
        if !work.steps.is_empty() {
            more = more.child(steps_list(&work.steps));
        }
        if !work.reply.trim().is_empty() {
            more = more.child(col().w_full().gap(4.0).child(text(if work.worker { "Its report" } else { "The reply" }).font(theme::SMALL_STRONG).color(sub())).child(rich(&work.reply, ink())));
        }
        part = part.child(more);
    }
    part
}

/// One finished piece of work: summed up in a sentence, with who worked on it and when.
/// Pressed, it opens into the turns and workers' tasks that went into it, the files they
/// changed, and a way to the conversation.
fn work_card(ui: &Ui, s: &Session, thread: &worklog::Thread, pet_name: &str) -> El {
    let open = ui.open_threads.contains(&thread.id);
    let offset = s.utc_offset_secs;
    let (from, to) = (format_clock(thread.began(), offset), format_clock(thread.ended(), offset));
    let when = if from == to { to } else { format!("{from} to {to}") };
    let meta = format!("{} · {when} · {}", thread.people(pet_name).join(" + "), thread.nature().caption());
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(words(&thread.headline(), theme::BODY, ink())).child(text(meta).font(theme::FIGURES).color(sub()).wrap());
    // How it ended, when it ended badly, without having to open it.
    let last = thread.last();
    if last.work.outcome != Outcome::Done {
        let why = match (last.work.outcome, last.work.error.trim()) {
            (Outcome::Stopped, "") => "Stopped before it was finished.".to_owned(),
            (_, "") => "Failed: it did not finish.".to_owned(),
            (Outcome::Stopped, why) => why.to_owned(),
            (_, why) => format!("Failed: {why}"),
        };
        body = body.child(trouble(&why));
    }
    let id = thread.id.clone();
    body = body.child(el().w_full().ml(-8.0).child(fold_row(format!("thread-fold-{}", thread.id), &thread.counts(), "what went into it", open, false).on_press(move |ui: &mut Ui| {
        if !ui.open_threads.remove(&id) {
            ui.open_threads.insert(id.clone());
        }
    })));
    if open {
        let mut more = col().w_full().pl(22.0).pt(4.0).gap(16.0);
        for item in &thread.items {
            more = more.child(work_part(ui, s, item, pet_name));
        }
        let files = thread.files();
        if !files.is_empty() {
            more = more.child(col().w_full().gap(4.0).child(text("Files changed").font(theme::SMALL_STRONG).color(sub())).children(files.iter().map(|file| words(file, theme::CODE, ink()))));
        }
        // The whole conversation is a press away, unless it is the one already open.
        let conversation = thread.first().work.conversation.clone();
        if !conversation.is_empty() && conversation != s.session_id {
            more = more.child(row().child(small_button(format!("thread-session-{}", thread.id), "Open the conversation", Look::Neutral).on_press(move |ui: &mut Ui| {
                ui.hub.open_session(&conversation);
                show_tab(ui, Tab::Chat);
            })));
        }
        body = body.child(more);
    }
    // The face is the main agent's when it took part, and the first worker's otherwise.
    let face = thread.items.iter().all(|i| i.work.worker).then(|| thread.first().who(pet_name));
    row().key(format!("thread-{}", thread.id)).w_full().gap(12.0).py(16.0).items_start().child(work_face(s, face.as_deref())).child(body)
}

/// A worker that is still at it: what it was asked, what it is doing, its approval when it
/// needs one, its conversation behind a fold, and a way to stop it.
fn worker_card(ui: &Ui, agent: &hub::AgentSnapshot, accent: Accent) -> El {
    let title = if agent.role.trim().is_empty() { agent.goal.clone() } else { format!("{} · {}", agent.role, agent.goal) };
    let state = if agent.error.is_some() {
        stated(Some(&icons::WARNING), agent.status.clone(), theme::warning(), theme::SMALL_STRONG)
    } else if agent.gate.is_some() {
        stated(Some(&icons::SHIELD), "Waiting for your OK", theme::danger().tint, theme::SMALL_STRONG)
    } else {
        stated(Some(&icons::SPINNER), agent.status.clone(), accent.tint, theme::SMALL_STRONG)
    };
    let mut card = theme::group().key(format!("agent-{}", agent.id)).padding(16.0).gap(8.0).child(row().w_full().gap(12.0).items_start().child(text(title).font(theme::STRONG).color(ink()).wrap().grow(1.0).shrink()).child(state));
    if let Some(live) = &agent.live {
        card = card.child(text(live.clone()).font(theme::SMALL).color(sub()).wrap());
    }
    if let Some(worktree) = &agent.worktree {
        card = card.child(text(format!("Working in its own copy: {worktree}")).font(theme::SMALL).color(sub()).wrap());
    }
    if let Some(error) = &agent.error {
        card = card.child(trouble(error));
    }
    if let Some(gate) = &agent.gate {
        card = card.child(gate_card(ui, "", Some(agent.id.clone()), gate, None, 1));
    }
    let open = ui.open_agents.contains(&agent.id);
    let id = agent.id.clone();
    let stop_id = agent.id.clone();
    card = card.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(el().grow(1.0).shrink().min_w(0.0).ml(-8.0).child(fold_row(format!("agent-fold-{}", agent.id), "Its conversation", "its conversation", open, false).on_press(move |ui: &mut Ui| {
                if !ui.open_agents.remove(&id) {
                    ui.open_agents.insert(id.clone());
                }
            })))
            .child(small_button(format!("agent-stop-{}", agent.id), "Stop", Look::Neutral).on_press(move |ui: &mut Ui| ui.hub.stop_agent(&stop_id))),
    );
    if open {
        let mut lines = col().w_full().gap(12.0).pt(4.0);
        for l in &agent.transcript {
            // Full lines, never clamped: the page scrolls.
            lines = lines.child(if l.role == Role::Tool && !l.steps.is_empty() { work_line(&l.text, &l.steps, l.at, ui.expanded.contains(&l.at)) } else { line(l) });
        }
        card = card.child(lines);
    }
    card
}

/// Activity: what is being worked on now, then what was finished. One finished entry is one
/// piece of work, whatever number of requests, workers and steps it took, summed up in a
/// sentence; newest first, with what ended since the last look at the top.
fn activity(ui: &Ui, s: &Session, pet_name: &str, mood: Mood, accent: Accent, now: i64) -> El {
    let log = worklog::log(&s.journal, 400);
    let count = |nature: Option<Nature>| log.iter().filter(|t| nature.is_none_or(|n| t.nature() == n)).count();
    let shelves = std::iter::once((None, "All")).chain(Nature::ALL.into_iter().map(|n| (Some(n), n.caption())));
    let chips = row().w_full().gap(4.0).flex_wrap().children(shelves.map(|(shelf, caption)| chip(format!("log-shelf-{caption}"), &format!("{caption} {}", count(shelf)), ui.log_shelf == shelf).on_press(move |ui: &mut Ui| ui.log_shelf = shelf)));
    let mut list = col().w_full();

    // Now: the main agent when it is busy, every worker still running, and background jobs.
    let workers: Vec<hub::AgentSnapshot> = ui.hub.agent_snapshots().into_iter().filter(|a| !a.finished).collect();
    let spaces = s.journal.spaces(true).unwrap_or_default();
    let jobs: Vec<_> = s.journal.jobs(None, true).unwrap_or_default().into_iter().filter(|j| matches!(j.status.as_str(), "queued" | "running" | "interrupted")).collect();
    let busy = s.is_busy() || !s.gates.is_empty();
    let anything_now = busy || !workers.is_empty() || !jobs.is_empty();
    if anything_now {
        let mut current = col().w_full().gap(12.0).pt(12.0).pb(24.0);
        if busy {
            let mut said = col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(status_line(s, mood, accent, now));
            if let Some(live) = s.progress.live_note().or(s.progress.live_line()) {
                said = said.child(text(live.to_owned()).font(theme::SMALL).color(sub()).wrap());
            }
            current = current.child(
                theme::group().key("now-main").padding(16.0).child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_center()
                        .child(sprite(&persona_of(s).0, Pose::Stand, 0, false, 1.0))
                        .child(said)
                        .child(small_button("now-chat", "Open Chat", Look::Neutral).on_press(|ui: &mut Ui| show_tab(ui, Tab::Chat))),
                ),
            );
        }
        for agent in &workers {
            current = current.child(worker_card(ui, agent, accent));
        }
        for job in &jobs {
            let id = job.id.clone();
            let place = spaces.iter().find(|x| x.id == job.space_id).map(|x| x.name.clone()).unwrap_or_else(|| "Inbox".to_owned());
            let state = match job.status.as_str() {
                "queued" => "Queued",
                "interrupted" => "Interrupted",
                _ => "Running",
            };
            current = current.child(
                theme::group().key(format!("job-{}", job.id)).padding(16.0).child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_center()
                        .child(col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(text(job.title.clone()).font(theme::BODY).color(ink()).wrap()).child(text(format!("{state} in {place}")).font(theme::SMALL).color(sub())))
                        .child(small_button(format!("job-stop-{}", job.id), "Stop", Look::Neutral).on_press(move |ui: &mut Ui| ui.hub.submit(&format!("jobs stop {id}")))),
                ),
            );
        }
        list = list.child(heading("Now", "")).child(current);
    }

    let mut under: Option<Section> = None;
    for thread in log.iter().filter(|t| ui.log_shelf.is_none_or(|n| t.nature() == n)) {
        let section = worklog::section(thread.ended(), now, ui.log_seen, s.utc_offset_secs);
        if under.as_ref() != Some(&section) {
            let (title, aside) = match &section {
                // Before the first look there is no "last looked" to count from.
                Section::New if ui.log_seen <= 0 => ("New".to_owned(), String::new()),
                Section::New => ("Since you last looked".to_owned(), worklog::ago(now - ui.log_seen)),
                Section::Today => ("Today".to_owned(), String::new()),
                Section::Yesterday => ("Yesterday".to_owned(), String::new()),
                Section::Day(day) => (day.clone(), String::new()),
            };
            list = list.child(el().w_full().pt(if under.is_none() { 0.0 } else { 24.0 }).child(heading(&title, &aside)));
            under = Some(section);
        } else {
            list = list.child(theme::hairline());
        }
        list = list.child(work_card(ui, s, thread, pet_name));
    }
    if under.is_none() {
        list = if !log.is_empty() {
            list.child(theme::empty(&icons::ACTIVITY, "No work of that kind yet."))
        } else if anything_now {
            list
        } else {
            list.child(theme::empty(&icons::ACTIVITY, "When I finish a piece of work, I sum it up here in one sentence: what came of it, and who worked on it.")).child(
                row().w_full().justify_center().child(small_button("activity-try", "Try: tidy my Downloads folder", Look::Neutral).on_press(|ui: &mut Ui, tx: &mut Tx| {
                    show_tab(ui, Tab::Chat);
                    ui.fill_input("tidy my Downloads folder", tx);
                })),
            )
        };
    }
    page("Activity", None, col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(chips).child(scrolling("worklog", list)))
}

/// Earlier conversations, newest first: press one to carry it on, or start a new one.
fn conversations(ui: &Ui, s: &Session, accent: Accent) -> El {
    let history = ui.hub.history(s);
    let current_id = s.session_id.clone();
    let query = ui.session_input.text.trim().to_lowercase();
    let mut list = col().w_full();
    // Workers' conversations are kept, but they are not the user's own: they go below.
    let mut workers = col().w_full();
    let (mut any, mut any_worker) = (false, false);
    for entry in history.iter().filter(|e| query.is_empty() || e.title.to_lowercase().contains(&query)) {
        let id = entry.id.clone();
        let current = id == current_id;
        let stamp = format_stamp(entry.updated_at, s.utc_offset_secs);
        // A conversation whose agent runs on another device says where.
        let elsewhere = entry.home.as_deref().filter(|home| *home != s.device).map(|home| format!(" · on {}", s.device_name(home))).unwrap_or_default();
        let meta = format!("{stamp} · {} message{}{}{elsewhere}", entry.message_count, if entry.message_count == 1 { "" } else { "s" }, if entry.imported { " · found in Pi's history" } else { "" });
        let mut item = row()
            .key(format!("session-{id}"))
            .w_full()
            .min_h(56.0)
            .px(12.0)
            .py(8.0)
            .gap(12.0)
            .items_center()
            .radius(theme::RADIUS_FIELD)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(entry.title.clone()).font(if current { theme::STRONG } else { theme::BODY }).color(ink()).wrap().max_lines(2))
                    .child(text(meta).font(theme::FIGURES).color(sub()).truncate()),
            );
        item = if current {
            item.child(stated(Some(&icons::CHECK), "Open now", accent.tint, theme::SMALL_STRONG))
        } else {
            item.role("button").label(format!("Continue: {}", entry.title)).focusable(true).hover_fill(theme::fill()).focus_ring(2.0, 0.0, ink().alpha(0.55)).child(icon(&icons::CHEVRON_RIGHT, 14.0).color(sub())).on_press(move |ui: &mut Ui| {
                ui.hub.open_session(&id);
                show_tab(ui, Tab::Chat);
            })
        };
        if entry.parent_id.is_some() {
            if any_worker {
                workers = workers.child(theme::hairline());
            }
            any_worker = true;
            workers = workers.child(item);
        } else {
            if any {
                list = list.child(theme::hairline());
            }
            any = true;
            list = list.child(item);
        }
    }
    if history.is_empty() {
        list = list.child(theme::empty(&icons::CONVERSATIONS, "Every conversation is saved as you go. Earlier ones will be listed here, ready to carry on."));
    } else if !any && !any_worker {
        list = list.child(theme::empty(&icons::SEARCH, "No conversation has that in its title."));
    }
    let mut starts = row().gap(8.0).items_center();
    // With a server connected, a conversation can be started there: its agent keeps working
    // when this computer sleeps, and any device can carry it on.
    if let Some((_, name)) = ui.hub.server() {
        starts = starts.child(button("session-new-server", &format!("New on {name}"), Look::Neutral).on_press(|ui: &mut Ui| {
            ui.hub.new_session_on_server();
            show_tab(ui, Tab::Chat);
        }));
    }
    starts = starts.child(button("session-new", "New conversation", Look::Primary(accent)).on_press(|ui: &mut Ui| {
        ui.hub.new_session();
        show_tab(ui, Tab::Chat);
    }));
    let mut all = col().w_full().child(list);
    if any_worker {
        all = all.child(el().pt(24.0).pb(4.0).child(heading("Workers' conversations", ""))).child(workers);
    }
    let search = row().w_full().child(field("session-search", "Search conversations", &ui.session_input, "Search by title", |ui| &mut ui.session_input, false));
    page("Conversations", Some(starts), col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(search).child(scrolling("sessions", all)))
}

/// Skills: what is installed, a way to add one, and the trusted registry.
fn skills(ui: &Ui, s: &Session, accent: Accent) -> El {
    let installed = ui.hub.skills(&s.skills_dir);
    let described = |name: &str, about: &str, from: &str| {
        col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(2.0)
            .child(row().gap(8.0).items_end().child(text(name.to_owned()).font(theme::BODY).color(ink())).child(text(from.to_owned()).font(theme::SMALL).color(sub())))
            .child(text(about.to_owned()).font(theme::SMALL).color(sub()).wrap().max_lines(2))
    };
    let rows = |items: Vec<El>| {
        let mut list = col().w_full();
        for (i, item) in items.into_iter().enumerate() {
            if i > 0 {
                list = list.child(theme::hairline());
            }
            list = list.child(item);
        }
        list
    };
    let item = || row().w_full().min_h(theme::ROW_H).py(12.0).gap(12.0).items_center();
    // Workmate's own installs first; the shared folder can be long and is not managed here, so
    // it goes last, below the registry.
    let (mut own, mut shared) = (Vec::new(), Vec::new());
    for skill in installed.iter() {
        if skill.source != "workmate" {
            shared.push(item().child(described(&skill.name, &skill.description, "")));
            continue;
        }
        let id = skill.id.clone();
        own.push(item().child(described(&skill.name, &skill.description, "")).child(small_button(format!("skill-remove-{}", skill.id), "Remove", Look::Remove).on_press(move |ui: &mut Ui| {
            ui.skills_note.clear();
            ui.hub.submit(&format!("skill remove {id}"));
        })));
    }
    let registry: Vec<El> = workmate_core::skills::REGISTRY
        .iter()
        .map(|entry| {
            let already = installed.iter().any(|s| s.id == entry.id || s.name.eq_ignore_ascii_case(entry.name));
            let id = entry.id;
            let action = if s.skill_downloads.iter().any(|d| d == id) {
                stated(Some(&icons::SPINNER), "Downloading", sub(), theme::SMALL_STRONG)
            } else if already {
                stated(Some(&icons::CHECK), "Installed", theme::good().tint, theme::SMALL_STRONG)
            } else {
                small_button(format!("skill-install-{id}"), "Install", Look::Neutral).on_press(move |ui: &mut Ui| {
                    ui.skills_note.clear();
                    ui.hub.install_skill(id);
                })
            };
            item().child(described(entry.name, entry.description, entry.source)).child(action)
        })
        .collect();

    let mut content = col().w_full().gap(12.0).child(
        text("Skills are folders of instructions and scripts that I load only when a task needs them.").font(theme::BODY).color(sub()).wrap(),
    );
    // The page's own complaint if there is one, else how the last install or removal went.
    let note = if ui.skills_note.is_empty() { s.skill_note.as_str() } else { ui.skills_note.as_str() };
    if !note.is_empty() {
        content = content.child(text(note.to_owned()).font(theme::BODY).color(ink()).wrap().max_lines(4));
    }
    content = content.child(el().pt(12.0).child(heading("Installed", "")));
    content = if own.is_empty() { content.child(text("Nothing installed here yet. Pick one from the registry below, or add your own.").font(theme::BODY).color(sub()).wrap()) } else { content.child(rows(own)) };
    content = content
        .child(el().pt(12.0).child(heading("Add your own", "")))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(field("skill-path", "Skill folder or GitHub link", &ui.skill_input, "A GitHub link, or a folder on this computer", |ui| &mut ui.skill_input, false))
                .child(button("skill-add", "Add skill", Look::Primary(accent)).on_press(|ui: &mut Ui| {
                    let source = ui.skill_input.text.trim().to_owned();
                    if source.is_empty() {
                        ui.skills_note = "Nothing to add yet. Paste a GitHub link or a skill folder first.".into();
                        return;
                    }
                    ui.skill_input.clear();
                    ui.skills_note.clear();
                    ui.hub.install_skill(&source);
                })),
        )
        .child(text("A link to a repository installs every skill in it; a link to one folder installs that skill. Skills from a link are not checked and can include scripts I may run, so add only ones you trust. Installing needs git and an internet connection.").font(theme::SMALL).color(sub()).wrap())
        .child(el().pt(12.0).child(heading("Trusted registry", "")))
        .child(rows(registry));
    if !shared.is_empty() {
        content = content.child(el().pt(12.0).child(heading("Shared with other agents", ""))).child(text("Already available to me from ~/.agents/skills. Manage them there.").font(theme::SMALL).color(sub()).wrap()).child(rows(shared));
    }
    page("Skills", None, scrolling("skills", content))
}

/// The console window: the sidebar on the left, and the open place beside it.
pub fn console(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    if ui.surface == Surface::Sheet {
        return demo::sheet();
    }
    if ui.surface == Surface::Companion {
        // Lets a headless snapshot render the overlay inside the window. WORKMATE_SNAP_BACKDROP
        // (hex, e.g. 000000) changes the colour behind it: two snapshots on different colours
        // give the overlay's true transparency, for laying it over a picture of a desktop.
        let behind = std::env::var("WORKMATE_SNAP_BACKDROP").ok().and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()).unwrap_or(0x3A4A5C);
        return el().w_full().h_full().fill(theme::c(behind)).child(companion(ui, cx));
    }
    let s = ui.hub.session();
    theme::set_theme(&s.settings.appearance, cx.system_dark());
    let now = now_ms();
    let mood = s.mood(now);
    let (_, pet_name, custom) = persona_of(&s);
    let accent = theme::accent_for(mood, custom);

    // Work that ended since Activity was last looked at, and workers waiting for an answer,
    // are counted beside its name until it is opened.
    let waiting = ui.hub.agent_snapshots().iter().filter(|a| !a.finished && a.gate.is_some()).count();
    let news = if ui.tab == Tab::Activity { 0 } else { worklog::unseen(&s.journal, s.settings.worklog_seen_at) + waiting };
    let body = match ui.tab {
        Tab::Chat => chat(ui, &s, &pet_name, accent, now),
        Tab::Activity => activity(ui, &s, &pet_name, mood, accent, now),
        Tab::Journal => journal(ui, &s),
        Tab::Conversations => conversations(ui, &s, accent),
        Tab::Spaces => spaces::spaces(ui, &s, accent, now),
        Tab::Skills => skills(ui, &s, accent),
        Tab::Settings => settings::settings(ui, &s, accent, now),
    };
    let mut main = row().grow(1.0).min_w(0.0).h_full().justify_center().child(body);
    if let Some(toast) = toast(ui, now) {
        main = main.child(row().pin(Some(0.0), None, Some(0.0), Some(20.0)).justify_center().child(toast));
    }
    row().w_full().h_full().fill(theme::window()).child(sidebar(ui, &s, mood, accent, now, news)).child(main)
}
