//! Believable sessions for headless snapshots, and the sheet of every pet in every pose.

use rune::{El, TextEdit, col, row};
use workmate_core::now_ms;
use workmate_core::progress::Step;
use workmate_core::session::{AgentStatus, Line};
use workmate_core::worklog::{self, Outcome};

use super::{Tab, Ui, load_space};
use crate::{theme, totems};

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
    ui.tab = Tab::Activity;
    ui.log_seen = now - 3 * 60 * MIN;
    ui.open_threads.insert(auth);
}

/// A first launch: nothing said yet, and no agent set up.
pub fn demo_first(ui: &mut Ui) {
    ui.hub.session().agent = AgentStatus::Off("No AI provider is set up yet. Choose one under Settings.".into());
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
    s.remote_status(RemoteStatus { conversation: "demo-server".into(), busy: true, status: "Waiting for your OK".into(), gate: Some(workmate_core::session::RemoteGate { tool: "bash".into(), input: serde_json::json!({"command": "psql shop -c \"UPDATE imports SET due = '2026-12-31' WHERE id = 1188\""}), summary: "bash: psql shop".into() }), streaming: "The date was 2062, a typo for 2026. I'll correct it and".into() });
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

pub(super) fn sheet() -> El {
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

