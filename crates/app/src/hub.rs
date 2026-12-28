//! The hub: the one shared object behind every surface.
//!
//! It owns the [`Session`], the agent process, the voice and the timers, carries out the
//! session's [`Effect`]s, and nudges the overlay and the console to redraw when something changes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use rune::{AppHandle, OverlayHandle};
use workmate_core::delegation;
use workmate_core::journal::{Delegation, Journal};
use workmate_core::pi::{self, Pi, PiConfig, PiEvent, PiSession};
use workmate_core::session::{AgentStatus, Effect, Line, Mood, PendingGate, Role, Screen, Session, persona};
use workmate_core::settings::{self, Settings};
use workmate_core::{now_ms, paths, sessions};

use crate::totems;
use crate::ui::Ui;

/// The approval gate, shipped inside the binary and written next to Pi's config at start-up.
const GATE_EXTENSION: &str = include_str!("../../../pi/workmate-gate.ts");
const SCREENS_EXTENSION: &str = include_str!("../../../pi/workmate-screens.ts");
const NOTIFY_ID: &str = "dev.workmate";

#[derive(Default)]
struct Surfaces {
    console: Option<AppHandle<Ui>>,
    companion: Option<OverlayHandle<Ui>>,
}

/// Whether an agent is a background job or was delegated, however indirectly, by one.
fn under_job(children: &[Arc<Agent>], agent: &Arc<Agent>) -> bool {
    let mut at = agent.clone();
    // Delegation depth is small and bounded; the limit only guards against a malformed chain.
    for _ in 0..64 {
        if at.job_id.is_some() {
            return true;
        }
        match children.iter().find(|c| c.id == at.parent_id) {
            Some(parent) => at = parent.clone(),
            None => return false,
        }
    }
    false
}

/// One delegated worker agent: its own conversation, Pi process, approvals and progress.
pub struct Agent {
    pub id: String,
    pub parent_id: String,
    pub depth: u32,
    pub role: String,
    pub goal: String,
    pub delegation_id: String,
    /// The space the delegation was requested in; usage and budget count against it.
    pub space_id: String,
    /// Set when this agent runs a background job in its space rather than a delegated worker.
    pub job_id: Option<String>,
    pub worktree: Option<PathBuf>,
    session: Mutex<Session>,
    pi: Mutex<Option<Arc<Pi>>>,
    generation: AtomicU64,
    outcome: Mutex<Option<Result<(), String>>>,
    /// The last model error reported by the worker's Pi, if any.
    model_error: Mutex<Option<String>>,
    /// Set when a message of this worker crossed its space's budget: it is stopped if it goes on
    /// to use another tool, and left to finish if that message was its report.
    over_budget: Mutex<Option<String>>,
    finished: AtomicBool,
}

impl Agent {
    fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

/// A read-only view of one delegated agent, for the Agents tab and approval prompts.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentSnapshot {
    pub id: String,
    pub parent_id: String,
    pub depth: u32,
    pub role: String,
    pub goal: String,
    pub status: String,
    pub live: Option<String>,
    pub gate: Option<PendingGate>,
    pub transcript: Vec<Line>,
    pub error: Option<String>,
    pub finished: bool,
    pub worktree: Option<String>,
}

pub struct Hub {
    session: Mutex<Session>,
    pi: Mutex<Option<Arc<Pi>>>,
    /// Worker agents started for delegated tasks.
    children: Mutex<Vec<Arc<Agent>>>,
    /// Bumped each time the agent is (re)started, so a dying process can't speak for its successor.
    generation: AtomicU64,
    surfaces: Mutex<Surfaces>,
    voice: Mutex<Option<mpsc::Sender<String>>>,
    /// How the agent was last started: the program, provider and keys a one-off question needs.
    launch: Mutex<Option<PiConfig>>,
    /// The skills on disk as last read, and when: the Skills tab draws often, the disk changes rarely.
    skills: Mutex<Option<(std::time::Instant, Arc<Vec<workmate_core::skills::Skill>>)>>,
    /// Previous conversations as last read, and when.
    history: Mutex<Option<(std::time::Instant, Arc<Vec<sessions::SessionSummary>>)>>,
    /// Voice input: the microphone and the speech model.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub ear: crate::ear::State,
    /// Listening to meetings: the one under way, and the call the watcher sees.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub meeting: crate::meeting::State,
    /// Whether the quest bar is open and whether the console window has the user's attention:
    /// while either is so, the end of a piece of work is on screen and needs no notification.
    bar_open: AtomicBool,
    console_focused: AtomicBool,
    /// Rendering for a snapshot or test: no agent, no timers, nothing written to disk.
    pub headless: bool,
    /// Running as the server (`workmate serve`): no screen, no sound, and other devices connect.
    pub serving: bool,
    /// This device's side of the link to the others; `None` when it has no journal to share.
    pub(crate) link: Mutex<Option<crate::remote::Link>>,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// The process-wide hub. Panics if [`install`] has not run, which is a start-up ordering bug.
pub fn hub() -> Arc<Hub> {
    HUB.get().expect("hub installed before any surface is built").clone()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn utc_offset_secs() -> i64 {
    i64::from(rune::LocalTime::at(now_ms()).offset)
}

/// Builds the hub. Headless runs get an in-memory journal and default settings.
pub fn install(headless: bool) -> Arc<Hub> {
    install_as(headless, false)
}

/// Builds the hub for `workmate serve`.
pub fn install_serving() -> Arc<Hub> {
    install_as(false, true)
}

fn install_as(headless: bool, serving: bool) -> Arc<Hub> {
    let (journal, settings) = if headless {
        (Journal::in_memory().expect("in-memory journal"), Settings::default())
    } else {
        paths::ensure_data_dir().ok();
        let journal = Journal::open(&paths::journal_path()).unwrap_or_else(|e| {
            eprintln!("workmate: {e}; continuing with a journal that will not be saved");
            Journal::in_memory().expect("in-memory journal")
        });
        (journal, Settings::load(&paths::settings_path()))
    };
    let hub = build(journal, settings, headless, serving);
    HUB.set(hub.clone()).ok();
    hub
}

/// Builds a hub around a journal. Tests use it to run several devices in one process.
pub(crate) fn build(journal: Journal, settings: Settings, headless: bool, serving: bool) -> Arc<Hub> {
    let now = now_ms();
    let workspace = agent_cwd(&settings);
    let mut session = Session::new(journal, settings, workspace, utc_offset_secs(), now);
    if headless {
        session.start_new_session(now);
    } else {
        // Pick up where the user left off; Pi sessions found on disk but not yet saved are
        // imported so older work stays reachable too.
        // Conversations used to be one JSON file each; bring any that are left into the store.
        match sessions::adopt_files(&session.journal, &paths::sessions_dir()) {
            Ok(0) => {}
            Ok(n) => eprintln!("workmate: moved {n} saved conversations into the journal"),
            Err(e) => eprintln!("workmate: could not move saved conversations into the journal: {e}"),
        }
        match sessions::most_recent(&session.journal, &paths::pi_agent_dir()) {
            Some(stored) => session.restore_session(&stored, now),
            None => session.start_new_session(now),
        }
    }
    // The server greets nobody: a conversation there starts with what a device sends it.
    if session.transcript.is_empty() && !serving {
        let totem = totems::totem(&session.settings.pet);
        session.transcript.push(workmate_core::session::Line::new(Role::Pet, format!("{} I am {}, your workmate. Type \"help\" to see what I can do.", totem.praise, totem.name), now));
    }
    let link = if headless { None } else { crate::remote::Link::open(&session.journal, serving) };
    let hub = Arc::new(Hub {
        link: Mutex::new(link),
        serving,
        session: Mutex::new(session),
        pi: Mutex::new(None),
        children: Mutex::new(Vec::new()),
        generation: AtomicU64::new(0),
        surfaces: Mutex::new(Surfaces::default()),
        voice: Mutex::new(None),
        launch: Mutex::new(None),
        skills: Mutex::new(None),
        history: Mutex::new(None),
        ear: crate::ear::State::default(),
        meeting: crate::meeting::State::default(),
        bar_open: AtomicBool::new(false),
        console_focused: AtomicBool::new(false),
        headless,
    });
    // No worker outlives the app, so anything still open in the journal is from an earlier run.
    if !headless {
        let _ = hub.session().journal.abandon_delegations("Workmate was restarted before this worker finished.", now);
        // Background jobs: queued ones stay queued and run when the clock starts; running ones
        // report cleanly as interrupted instead of being lost.
        let _ = hub.session().journal.interrupt_jobs("Workmate was restarted before this job finished.", now);
    }
    hub
}

fn agent_cwd(settings: &Settings) -> std::path::PathBuf {
    let chosen = settings.agent_cwd.trim();
    if chosen.is_empty() { paths::workspace_dir() } else { chosen.into() }
}

/// Reads the stored API key for `provider` from Workmate's credential store.
pub fn stored_key(provider: &str) -> Option<String> {
    crate::credentials::stored_key(provider)
}

/// Stores (or, for an empty key, removes) the API key for `provider` in Workmate's credential store.
pub fn store_key(provider: &str, key: &str) -> Result<(), String> {
    crate::credentials::store_key(provider, key)
}

/// The credential-store id of a key a space refers to by name (`space set <space> key <name>`).
/// Named keys have their own namespace, so a name such as "anthropic" can never read, replace
/// or remove a provider's key. Names are lowercase letters, digits, `-` and `_`.
pub fn named_key_id(name: &str) -> Result<String, String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return Err("Name the key first, e.g. acme-key.".to_owned());
    }
    if !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_')) {
        return Err(format!("\"{name}\" is not a usable key name: use letters, digits, - and _ only."));
    }
    Ok(format!("named:{name}"))
}

/// Reads the key stored under a space's key name.
pub fn stored_named_key(name: &str) -> Option<String> {
    stored_key(&named_key_id(name).ok()?)
}

/// Stores (or, for an empty key, removes) a key under a name for spaces to refer to.
pub fn store_named_key(name: &str, key: &str) -> Result<(), String> {
    store_key(&named_key_id(name)?, key)
}

/// Where API keys are kept, for the Setup tab's text.
pub fn storage_place() -> &'static str {
    crate::credentials::storage_place()
}

impl Hub {
    /// Locks the session for reading or changing. Keep the guard short-lived.
    pub fn session(&self) -> MutexGuard<'_, Session> {
        lock(&self.session)
    }

    pub fn attach_console(&self, handle: AppHandle<Ui>) {
        lock(&self.surfaces).console = Some(handle);
    }

    pub fn attach_companion(&self, handle: OverlayHandle<Ui>) {
        lock(&self.surfaces).companion = Some(handle);
    }

    pub fn companion(&self) -> Option<OverlayHandle<Ui>> {
        lock(&self.surfaces).companion.clone()
    }

    pub fn console(&self) -> Option<AppHandle<Ui>> {
        lock(&self.surfaces).console.clone()
    }

    /// Asks every surface to redraw from the session.
    pub fn nudge(&self) {
        let surfaces = lock(&self.surfaces);
        if let Some(console) = &surfaces.console {
            console.update(|ui, _| ui.rev = ui.rev.wrapping_add(1));
        }
        if let Some(companion) = &surfaces.companion {
            companion.update(|ui, _| ui.rev = ui.rev.wrapping_add(1));
        }
    }

    /// Opens the console window and brings it forward.
    pub fn open_console(&self) {
        if let Some(console) = self.console() {
            console.open();
            console.focus();
        }
    }

    /// Opens the console window on Settings.
    pub fn open_setup(&self) {
        self.open_console_at(crate::ui::Tab::Settings);
    }

    /// Opens the console window on one of its places.
    pub fn open_console_at(&self, tab: crate::ui::Tab) {
        if let Some(console) = self.console() {
            console.update(move |ui, _| ui.tab = tab);
        }
        self.open_console();
    }

    /// Opens or closes the quest bar beside the pet. Falls back to the console window on desktops
    /// that cannot show overlays.
    pub fn toggle_companion(&self) {
        let Some(companion) = self.companion() else { return self.open_console() };
        if companion.availability() == rune::Availability::Unavailable {
            return self.open_console();
        }
        let keys = companion.clone();
        let hub = HUB.get().cloned();
        companion.update(move |ui, tx| {
            ui.open = !ui.open;
            if let Some(hub) = &hub {
                hub.bar_open.store(ui.open, Ordering::Relaxed);
            }
            if ui.open {
                keys.request_keys();
                tx.focus_when_shown("input", false);
            } else {
                keys.release_keys();
            }
        });
    }

    /// Brings every running worker's auto-approval in line with the main agent's. Turning it
    /// off reaches them as surely as turning it on. A call a worker runs unasked is put on
    /// record in the user's journal, since nobody saw it.
    fn sync_yolo(self: &Arc<Self>) {
        let on = self.session().policy.yolo;
        let children: Vec<Arc<Agent>> = lock(&self.children).iter().filter(|c| !c.is_finished()).cloned().collect();
        for child in children {
            let (effects, approved) = {
                let mut session = lock(&child.session);
                if session.policy.yolo == on {
                    continue;
                }
                session.inherit_yolo(on)
            };
            for gate in &approved {
                self.record_worker_auto_approval(&gate.tool, &gate.summary);
            }
            self.run_for(&child, effects);
        }
    }

    fn record_worker_auto_approval(&self, tool: &str, summary: &str) {
        let _ = self.session().journal.add(workmate_core::journal::Kind::Action, summary, serde_json::json!({"tool": tool, "verdict": "approved (session auto, worker)"}), now_ms());
    }

    /// The console window says whether it is in front, each time it draws.
    pub fn console_is_focused(&self, focused: bool) {
        self.console_focused.store(focused, Ordering::Relaxed);
    }

    /// Whether the user has Workmate in front of them right now.
    fn watching(&self) -> bool {
        self.bar_open.load(Ordering::Relaxed) || self.console_focused.load(Ordering::Relaxed)
    }

    /// Stops whatever the agent is doing: the Esc key and the Stop button.
    pub fn cancel(self: &Arc<Self>) {
        let effects = self.session().cancel(now_ms());
        self.run(effects);
        self.save_session();
        self.nudge();
    }

    /// Sends a queued request now instead of in its turn.
    pub fn send_queued(self: &Arc<Self>, index: usize) {
        // The user has written again, so a stop they put on the screen work (Esc) is over.
        workmate_core::presence::resume(&workmate_core::paths::data_dir());
        let effects = self.session().send_queued(index, now_ms());
        self.run(effects);
        self.save_session();
        self.nudge();
    }

    /// Drops a queued request unsent.
    pub fn remove_queued(&self, index: usize) {
        self.session().remove_queued(index);
        self.nudge();
    }

    /// Ticks a todo off, or opens it again.
    pub fn set_todo_done(&self, id: &str, done: bool) {
        self.session().journal.set_done(id, done, now_ms()).ok();
        self.nudge();
    }

    /// Handles something the user typed or said.
    pub fn submit(self: &Arc<Self>, text: &str) {
        // The user has written again, so a stop they put on the screen work (Esc) is over.
        workmate_core::presence::resume(&workmate_core::paths::data_dir());
        let effects = self.session().submit(text, now_ms());
        self.run(effects);
        // "yolo on" and "yolo off" can be typed.
        self.sync_yolo();
        self.save_session();
        self.nudge();
    }

    /// Handles something the user said aloud: as if typed, and answered aloud.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub fn submit_spoken(self: &Arc<Self>, text: &str) {
        // The user has written again, so a stop they put on the screen work (Esc) is over.
        workmate_core::presence::resume(&workmate_core::paths::data_dir());
        let effects = self.session().submit_spoken(text, now_ms());
        self.run(effects);
        self.sync_yolo();
        self.save_session();
        self.nudge();
    }

    /// Previous conversations, newest first, including Pi sessions not yet saved by Workmate.
    /// Takes the session the caller already holds, since reading the list needs its journal.
    pub fn history(&self, session: &Session) -> Arc<Vec<sessions::SessionSummary>> {
        // Screenshots and demos never show the real history.
        if self.headless {
            return Arc::new(Vec::new());
        }
        let mut cached = lock(&self.history);
        if let Some((read, list)) = cached.as_ref() {
            if read.elapsed() < Duration::from_secs(2) {
                return list.clone();
            }
        }
        let list = Arc::new(sessions::summaries(&session.journal, &paths::pi_agent_dir()));
        *cached = Some((std::time::Instant::now(), list.clone()));
        list
    }

    /// The list of previous conversations changed under the app: read it again when next shown.
    pub(crate) fn forget_history(&self) {
        *lock(&self.history) = None;
    }

    /// Saves the current conversation to disk, so it can be reopened later.
    pub fn save_session(&self) {
        if self.headless {
            return;
        }
        let now = now_ms();
        {
            let mut session = self.session();
            // A conversation nobody has said anything in yet is not worth keeping: otherwise every
            // "New session" and every launch leaves an empty one in the list.
            if !session.transcript.iter().any(|l| l.role == workmate_core::session::Role::User) {
                return;
            }
            // A conversation at home on another device is that device's to write.
            if session.remote_home().is_some() {
                return;
            }
            session.session_updated_at = now;
            let stored = session.stored_session(now);
            if let Err(e) = sessions::save(&session.journal, &stored) {
                eprintln!("workmate: could not save session: {e}");
            }
        }
        *lock(&self.history) = None;
    }

    /// Starts a brand-new conversation with a fresh agent session.
    pub fn new_session(self: &Arc<Self>) {
        let now = now_ms();
        let effects = {
            let mut session = self.session();
            let effects = session.new_session(now);
            if !effects.is_empty() {
                let totem = totems::totem(&session.settings.pet);
                session.note(format!("{} I am {}, your workmate. Type \"help\" to see what I can do.", totem.praise, totem.name), now);
            }
            effects
        };
        self.run(effects);
        self.save_session();
        self.nudge();
    }

    /// Opens a previous conversation and continues it with its agent context.
    pub fn open_session(self: &Arc<Self>, id: &str) {
        let effects = self.session().open_session(id, now_ms());
        self.run(effects);
        self.save_session();
        self.nudge();
    }

    /// Read-only views of every delegated worker agent, for the Agents tab and approval prompts.
    pub fn agent_snapshots(&self) -> Vec<AgentSnapshot> {
        let children = lock(&self.children).clone();
        children
            .iter()
            .map(|child| {
                let session = lock(&child.session);
                let outcome = lock(&child.outcome).clone();
                let gate = session.gates.front().cloned();
                let error = outcome.as_ref().and_then(|o| o.clone().err());
                let status = match (&outcome, &gate) {
                    (Some(Ok(())), _) => "Finished".to_owned(),
                    (Some(Err(_)), _) => "Failed".to_owned(),
                    (None, Some(_)) => "Waiting for your OK".to_owned(),
                    (None, None) => match &session.agent {
                        AgentStatus::Ready if session.is_busy() => "Working".to_owned(),
                        AgentStatus::Ready => {
                            if session.progress.live_line().is_some() { "Working".to_owned() } else { "Starting".to_owned() }
                        }
                        AgentStatus::Off(reason) => {
                            if child.is_finished() { "Finished".to_owned() } else { format!("Starting: {reason}") }
                        }
                    },
                };
                AgentSnapshot {
                    id: child.id.clone(),
                    parent_id: child.parent_id.clone(),
                    depth: child.depth,
                    role: child.role.clone(),
                    goal: child.goal.clone(),
                    status,
                    live: session.progress.live_line().map(str::to_owned),
                    gate,
                    transcript: session.transcript.clone(),
                    error,
                    finished: child.is_finished(),
                    worktree: child.worktree.as_ref().map(|p| p.to_string_lossy().into_owned()),
                }
            })
            .collect()
    }

    /// Answers the pending approval of the main agent (`agent_id` is `None` or the main session's
    /// id) or of one delegated worker agent.
    pub fn resolve_gate_for(self: &Arc<Self>, agent_id: Option<&str>, allow: bool, always: bool) {
        let now = now_ms();
        let primary_id = self.session().session_id.clone();
        let child = match agent_id {
            None => None,
            Some(id) if id == primary_id => None,
            Some(id) => lock(&self.children).iter().find(|c| c.id == id).cloned(),
        };
        let Some(child) = child else {
            let effects = self.session().resolve_gate(allow, always, now);
            self.run(effects);
            self.save_session();
            self.nudge();
            return;
        };
        let mut guard = lock(&child.session);
        let command = if allow && always {
            guard.gates.front().and_then(|g| g.input.get("command").and_then(|v| v.as_str())).map(|c| c.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|c| !c.is_empty())
        } else {
            None
        };
        // A worker's approvals never silently widen its own policy; "always allow" updates the
        // user's main allow-list instead.
        let effects = guard.resolve_gate(allow, false, now);
        if let Some(command) = &command {
            guard.settings.always_allow.push(command.clone());
            guard.policy.always_allow = guard.settings.always_allow.clone();
        }
        drop(guard);
        if let Some(command) = command {
            self.update_settings(|s| {
                if !s.always_allow.contains(&command) {
                    s.always_allow.push(command);
                }
            });
        }
        self.run_for(&child, effects);
        self.nudge();
    }

    /// Stops a running delegated worker.
    pub fn stop_agent(self: &Arc<Self>, id: &str) {
        let child = lock(&self.children).iter().find(|c| c.id == id).cloned();
        let Some(child) = child else { return };
        if child.is_finished() {
            return;
        }
        let steps = {
            let session = lock(&child.session);
            session.progress.steps().to_vec()
        };
        let receipt = delegation::receipt(&steps, None);
        self.complete_agent(&child, "cancelled", "", "Stopped by the user.", &receipt);
    }

    /// A meeting is over: keeps its transcript and asks the agent for notes.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub fn meeting_ended(self: &Arc<Self>, title: &str, minutes: i64, transcript: &str, file: &str) {
        let effects = self.session().meeting_ended(title, minutes, transcript, file, now_ms());
        self.run(effects);
        self.save_session();
        self.nudge();
    }

    /// Something the pet tells the user on its own account.
    pub fn note(&self, text: impl Into<String>) {
        self.session().note(text, now_ms());
        self.nudge();
    }

    /// Stops the pet talking, mid-word if need be.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub fn hush(&self) {
        if let Some(voice) = lock(&self.voice).as_ref() {
            voice.send(String::new()).ok();
        }
    }

    /// Installs a skill by path, shared name or registry name. A local one is copied at once; a
    /// registry one is downloaded in the background and reported when it lands.
    pub fn install_skill(self: &Arc<Self>, source: &str) {
        if !source.trim().is_empty() {
            self.submit(&format!("skill add {}", source.trim()));
        }
    }

    /// Downloads a registry skill off the UI thread and without holding the session.
    fn fetch_skill(self: &Arc<Self>, id: &'static str) {
        let hub = self.clone();
        let spawned = std::thread::Builder::new().name("skill".into()).spawn(move || {
            let fetched = match workmate_core::skills::find_registry(id) {
                Some(entry) => workmate_core::skills::fetch(entry),
                None => Err(format!("\"{id}\" is not in the registry.")),
            };
            let effects = hub.session().skill_fetched(id, fetched.as_ref().map(|f| f.dir.as_path()).map_err(Clone::clone), now_ms());
            *lock(&hub.skills) = None;
            hub.run(effects);
            hub.nudge();
        });
        if let Err(why) = spawned {
            let effects = self.session().skill_fetched(id, Err(why.to_string()), now_ms());
            self.run(effects);
        }
    }

    /// Downloads a whole repository (GitHub or any git URL) off the UI thread and installs every
    /// skill it holds.
    fn fetch_repo(self: &Arc<Self>, url: String) {
        let hub = self.clone();
        let asked = url.clone();
        let spawned = std::thread::Builder::new().name("skill".into()).spawn(move || {
            let url = asked;
            let fetched = workmate_core::skills::fetch_repo(&url);
            let effects = hub.session().repo_fetched(&url, fetched.as_ref().map(|f| f.dir.as_path()).map_err(Clone::clone), now_ms());
            *lock(&hub.skills) = None;
            hub.run(effects);
            hub.nudge();
        });
        if let Err(why) = spawned {
            let effects = self.session().repo_fetched(&url, Err(why.to_string()), now_ms());
            self.run(effects);
        }
    }

    /// The skills the agent can see, read from disk at most every few seconds.
    pub fn skills(&self, workmate_root: &std::path::Path) -> Arc<Vec<workmate_core::skills::Skill>> {
        let mut cached = lock(&self.skills);
        if let Some((read, skills)) = cached.as_ref() {
            if read.elapsed() < Duration::from_secs(3) {
                return skills.clone();
            }
        }
        let skills = Arc::new(workmate_core::skills::list_all(workmate_root, &workmate_core::paths::global_skills_dir()));
        *cached = Some((std::time::Instant::now(), skills.clone()));
        skills
    }

    /// Switches the agent's model and restarts it.
    pub fn set_model(self: &Arc<Self>, model: &str) {
        let effects = self.session().set_model(model, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Sets the decisions model (empty turns it off) and restarts the agent.
    pub fn set_decision_model(self: &Arc<Self>, model: &str) {
        let effects = self.session().set_decision_model(model, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Sets the model that sums up each turn: empty for the chat model, "off" for none.
    pub fn set_summary_model(self: &Arc<Self>, model: &str) {
        let effects = self.session().set_summary_model(model, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Turns session-only auto-approval on or off (not saved; resets on restart).
    pub fn set_yolo(self: &Arc<Self>, on: bool) {
        let effects = self.session().set_yolo(on, now_ms());
        self.run(effects);
        self.sync_yolo();
        self.save_session();
        self.nudge();
    }

    pub fn dismiss_sticky(self: &Arc<Self>, id: &str) {
        self.session().dismiss_sticky(id, now_ms());
        // Where it had been put down goes with it.
        if self.session().settings.sticky_at.contains_key(id) {
            let id = id.to_owned();
            self.update_settings(move |s| {
                s.sticky_at.remove(&id);
            });
        }
        self.nudge();
    }

    /// Puts a dismissed sticky note back, for Undo.
    pub fn restore_sticky(&self, id: &str) {
        self.session().restore_sticky(id, now_ms());
        self.nudge();
    }

    /// Changes one setting of a space from its editor, quietly: no line in the conversation.
    pub fn edit_space(self: &Arc<Self>, id: &str, key: &str, value: &str) -> Result<(), String> {
        let effects = self.session().edit_space(id, key, value, now_ms())?;
        self.run(effects);
        self.nudge();
        Ok(())
    }

    /// Brings an archived space back, for Undo.
    pub fn restore_space(self: &Arc<Self>, id: &str, reenter: bool) {
        let effects = self.session().restore_space(id, reenter, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Changes settings, saves them, and restarts the agent if its configuration changed.
    pub fn update_settings(self: &Arc<Self>, change: impl FnOnce(&mut Settings)) {
        let restart = {
            let mut session = self.session();
            let before = session.settings.clone();
            change(&mut session.settings);
            session.policy.always_allow = session.resolved().always_allow;
            let s = &session.settings;
            (
                s.provider.as_str(), s.model.as_str(), s.pet.as_str(), s.pi_path.as_str(), s.agent_cwd.as_str(), s.computer_use,
                s.max_children, s.max_depth, s.child_model.as_str(),
            ) != (
                before.provider.as_str(), before.model.as_str(), before.pet.as_str(), before.pi_path.as_str(), before.agent_cwd.as_str(), before.computer_use,
                before.max_children, before.max_depth, before.child_model.as_str(),
            )
        };
        self.save_settings();
        if restart {
            self.start_agent();
        }
        self.nudge();
    }

    fn save_settings(&self) {
        if self.headless {
            return;
        }
        let settings = self.session().settings.clone();
        if let Err(e) = settings.save(&paths::settings_path()) {
            eprintln!("workmate: could not save settings: {e}");
        }
    }

    fn say_system(&self, text: String) {
        let mut session = self.session();
        session.transcript.push(workmate_core::session::Line::new(Role::System, text, now_ms()));
    }

    /// Carries out what the session asked for.
    pub(crate) fn run(self: &Arc<Self>, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Prompt(text) => self.to_agent(|pi| pi.prompt(&text)),
                Effect::Abort => {
                    self.to_agent(|pi| pi.abort());
                    // Cancelling the main agent cancels the workers it is waiting on: otherwise
                    // they would carry on, and keep asking for approvals, with nobody to report to.
                    // Background space jobs are independent of this conversation and keep going.
                    // So do the workers a job delegated to: they report to the job, not to this turn.
                    let running: Vec<String> = {
                        let children = lock(&self.children);
                        children.iter().filter(|c| !c.is_finished() && !under_job(&children, c)).map(|c| c.id.clone()).collect()
                    };
                    for id in running {
                        self.stop_agent(&id);
                    }
                }
                Effect::AnswerGate { request_id, allow } => self.to_agent(|pi| pi.answer_gate(&request_id, allow)),
                // The server has no speaker and no screen to post a notice on.
                Effect::Speak(_) | Effect::Notify { .. } | Effect::Attention { .. } if self.serving => {}
                Effect::Remote { home, conversation, ask } => self.ask_remote(&home, &conversation, ask),
                Effect::Speak(text) => self.speak(text),
                Effect::Notify { title, body } => notify(&title, &body),
                Effect::Attention { title, body } => {
                    if !self.watching() {
                        notify(&title, &body);
                    }
                }
                Effect::SaveSettings => self.save_settings(),
                Effect::RestartAgent => {
                    *lock(&self.skills) = None;
                    self.start_agent()
                }
                Effect::Meeting(action) => crate::meeting::act(self, action),
                Effect::FetchSkill(id) => self.fetch_skill(id),
                Effect::FetchRepo(url) => self.fetch_repo(url),
                Effect::Summarise { model, system, prompt, target } => self.summarise(model, system, prompt, target),
                Effect::CancelJob(id) => {
                    let now = now_ms();
                    let _ = self.session().journal.cancel_job(&id, "Stopped by the user.", now);
                    let target = lock(&self.children).iter().find(|c| c.job_id.as_deref() == Some(id.as_str()) && !c.is_finished()).cloned();
                    if let Some(child) = target {
                        if let Some(pi) = lock(&child.pi).clone() {
                            pi.abort().ok();
                        }
                        self.complete_agent(&child, "cancelled", "", "Stopped by the user.", "");
                    }
                }
            }
        }
    }

    fn to_agent(&self, send: impl FnOnce(&Pi) -> std::io::Result<()>) {
        let pi = lock(&self.pi).clone();
        let result = match pi {
            Some(pi) => send(&pi),
            None => Err(std::io::Error::other("the agent is not running")),
        };
        if let Err(e) = result {
            self.say_system(format!("Could not reach the agent: {e}"));
            self.session().activity = workmate_core::session::Activity::Idle;
        }
    }

    /// Asks the summary model for a sentence on the turn that just ended and puts it in front of
    /// the counts line. Best effort: if the model cannot be asked, the counts stay as they are.
    fn summarise(self: &Arc<Self>, model: String, system: &'static str, prompt: String, target: workmate_core::session::SummaryFor) {
        let config = lock(&self.launch).clone();
        // A decisions model cannot write a sentence; the counts stand.
        let usable = config.filter(|c| !self.headless && pi::model_kind(&c.agent_dir, &c.provider, &model).as_deref() != Some("classifier"));
        let Some(config) = usable else {
            self.session().summary_answered(&target, None, now_ms());
            return;
        };
        let hub = self.clone();
        std::thread::Builder::new()
            .name("summary".into())
            .spawn(move || {
                let reply = pi::one_shot(&config, &model, system, &prompt, Duration::from_secs(45));
                if let Err(why) = &reply {
                    eprintln!("workmate: summary: {why}");
                }
                // Always answered, even with nothing, so the next question can be asked.
                if hub.session().summary_answered(&target, reply.as_deref().ok(), now_ms()) {
                    hub.save_session();
                    hub.nudge();
                }
            })
            .ok();
    }

    /// Reads text aloud with the system voice. The synthesizer lives on its own thread.
    fn speak(&self, text: String) {
        if self.headless {
            return;
        }
        let mut voice = lock(&self.voice);
        let sender = voice.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<String>();
            std::thread::Builder::new()
                .name("voice".into())
                .spawn(move || {
                    let speech = rune::speech::Speech::new();
                    let options = rune::speech::SpeechOptions::default();
                    for text in rx {
                        if speech.is_available() {
                            speech.stop();
                            // An empty text is the request to be quiet.
                            if !text.is_empty() {
                                speech.speak(text, &options);
                            }
                        }
                    }
                })
                .ok();
            tx
        });
        sender.send(text).ok();
    }

    fn set_agent_off(&self, reason: impl Into<String>) {
        self.session().agent = AgentStatus::Off(reason.into());
    }

    /// Starts (or restarts) the Pi sidecar from the current settings.
    /// Global settings with a space's overrides layered on, together with the resolved view the
    /// agent start needs (key name, persona, limits). `space_id` of `None` resolves the hub.
    fn effective_settings(&self, space_id: Option<&str>) -> (Settings, workmate_core::spaces::Resolved) {
        let s = self.session();
        let space = space_id.and_then(|id| s.journal.space(id).ok().flatten()).filter(|x| x.deleted_at.is_none());
        let resolved = workmate_core::spaces::resolve(&s.settings, space.as_ref());
        let mut eff = s.settings.clone();
        eff.provider = resolved.provider.clone();
        eff.model = resolved.model.clone();
        eff.summary_model = resolved.summary_model.clone();
        eff.decision_model = resolved.decision_model.clone();
        eff.child_model = resolved.child_model.clone();
        eff.computer_use = resolved.computer_use;
        eff.agent_cwd = resolved.agent_cwd.clone();
        eff.max_children = resolved.max_children;
        eff.max_depth = resolved.max_depth;
        eff.always_allow = resolved.always_allow.clone();
        (eff, resolved)
    }

    /// Points the approval policy at the current space: its always-allow list and its folder.
    /// Approvals are decided by the session's policy, not by the settings the agent starts from.
    fn apply_space_policy(&self) {
        let space_id = self.session().current_space().map(|s| s.id);
        let (settings, resolved) = self.effective_settings(space_id.as_deref());
        let mut session = self.session();
        session.policy.always_allow = resolved.always_allow;
        session.policy.workspace = agent_cwd(&settings);
    }

    pub fn start_agent(self: &Arc<Self>) {
        // Every change of space restarts the agent, so this keeps the policy in step with it.
        self.apply_space_policy();
        if self.headless {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(old) = lock(&self.pi).take() {
            std::thread::spawn(move || old.shutdown());
        }
        let space_id = self.session().current_space().map(|s| s.id);
        let active_spaces: Vec<String> = self.session().active_spaces().into_iter().map(|s| s.id).collect();
        let (settings, resolved) = self.effective_settings(space_id.as_deref());
        let provider = settings.provider.trim().to_lowercase();
        if provider.is_empty() {
            return self.set_agent_off("No AI provider is set up yet. Open the console (tray icon, then Console) and choose one under Setup.");
        }
        let mut env = Vec::new();
        let key_name = resolved.key_ref.clone().unwrap_or_else(|| provider.clone());
        let key = match &resolved.key_ref {
            Some(name) => stored_named_key(name),
            None => stored_key(&provider),
        };
        match (settings::api_key_env(&provider), key) {
            (Some(var), Some(key)) => env.push((var.to_owned(), key)),
            (Some(_), None) if resolved.key_ref.is_some() => {
                return self.set_agent_off(format!("No API key named {key_name} is stored for this space. Add one in the console under Setup, or clear the space's key with: space set <space> key inherit"));
            }
            (Some(var), None) if std::env::var_os(var).is_none() => {
                return self.set_agent_off(format!("No API key is stored for {provider}. Add one in the console under Setup."));
            }
            _ => {}
        }
        // A decisions model in the chat model's place is refused by the provider on every
        // message, so say what is wrong here, and likewise for a chat model set to decide.
        let model = settings.model.trim();
        if pi::model_kind(&paths::pi_agent_dir(), &provider, model).as_deref() == Some("classifier") {
            return self.set_agent_off(format!(
                "{model} is a decisions model: it answers set questions and cannot hold a conversation. Pick a chat model with \"model <name>\", and set this one with \"decider {model}\"."
            ));
        }
        let decider = settings.decision_model.trim();
        if pi::model_kind(&paths::pi_agent_dir(), "openrouter", decider).as_deref() == Some("chat") {
            self.session().note(format!("{decider} is a chat model, not a decisions model, so finding things on screen with it will fail. Change it with \"decider <name>\" or \"decider off\"."), now_ms());
        }
        // The decisions model is reached on OpenRouter whatever the chat provider is. Its key goes
        // to Pi's environment only, and from there to `workmate computer` by reference.
        let deciding = settings.computer_use && crate::COMPUTER_USE_BUILT && !settings.decision_model.trim().is_empty();
        if deciding && !env.iter().any(|(var, _)| var == workmate_core::decisions::KEY_ENV) {
            if let Some(key) = stored_key("openrouter") {
                env.push((workmate_core::decisions::KEY_ENV.to_owned(), key));
            }
        }
        // What the system prompt says about the screen: the decisions rules only when the
        // computer server will really have a decisions model to ask.
        let screen = match (settings.computer_use && crate::COMPUTER_USE_BUILT, deciding && (env.iter().any(|(var, _)| var == workmate_core::decisions::KEY_ENV) || std::env::var_os(workmate_core::decisions::KEY_ENV).is_some())) {
            (false, _) => Screen::Off,
            (true, false) => Screen::Looking,
            (true, true) => Screen::Deciding,
        };
        // Tells the MCP server which agent is calling and how deep delegation may go.
        let primary_session = self.session().session_id.clone();
        env.push(("WORKMATE_AGENT_SESSION".to_owned(), primary_session));
        env.push(("WORKMATE_AGENT_DEPTH".to_owned(), "0".to_owned()));
        env.push(("WORKMATE_MAX_DEPTH".to_owned(), settings.max_depth.max(1).to_string()));
        env.push(("WORKMATE_MAX_CHILDREN".to_owned(), settings.max_children.max(1).to_string()));
        if let Some(id) = &space_id {
            env.push(("WORKMATE_SPACE".to_owned(), id.clone()));
        }
        env.push(("WORKMATE_ACTIVE_SPACES".to_owned(), active_spaces.join(",")));
        if let Some(tools) = &resolved.tools {
            env.push(("WORKMATE_TOOLS".to_owned(), tools.join(",")));
        }
        let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf));
        // In a macOS app bundle the agent ships in Contents/Resources, next to Contents/MacOS.
        let resources = beside.as_ref().and_then(|dir| dir.parent()).map(|contents| contents.join("Resources"));
        // The driver never prompts when it is linked into an app; the app asks. macOS shows its
        // prompt once per app, so asking on every start is quiet once the user has answered.
        if settings.computer_use && crate::COMPUTER_USE_BUILT {
            use rune::privacy::{Permission, PermissionStatus, request, status};
            for permission in [Permission::Accessibility, Permission::ScreenRecording] {
                if matches!(status(permission), PermissionStatus::Denied | PermissionStatus::NotDetermined) {
                    request(permission, |_| {});
                }
            }
        }
        let near: Vec<std::path::PathBuf> = [beside, resources, std::env::current_dir().ok()]
            .into_iter()
            .flatten()
            .collect();
        let Some(program) = pi::find_pi(&settings.pi_path, &near) else {
            return self.set_agent_off(
                "The Pi agent is not installed. Install it with: npm install -g @earendil-works/pi-coding-agent (needs Node.js 22.19 or newer), then restart Workmate.",
            );
        };
        let agent_dir = paths::pi_agent_dir();
        let gate = agent_dir.join("workmate-gate.ts");
        let screens = agent_dir.join("workmate-screens.ts");
        let totem = totems::totem(&resolved.totem);
        // One persona file per space, so parallel space agents never overwrite each other's.
        let persona_file = agent_dir.join(format!("workmate-persona-{}.md", space_id.as_deref().unwrap_or("hub")));
        let prepared = std::fs::create_dir_all(&agent_dir)
            .and_then(|_| std::fs::write(&gate, GATE_EXTENSION))
            .and_then(|_| std::fs::write(&screens, SCREENS_EXTENSION))
            .and_then(|_| std::fs::write(&persona_file, persona(resolved.pet_name_or(totem.name), totem.animal, screen) + &resolved.prompt_notes()))
            .and_then(|_| pi::write_mcp_config(&agent_dir, &std::env::current_exe()?, &paths::data_dir(), settings.computer_use && crate::COMPUTER_USE_BUILT, &settings.decision_model));
        if let Err(e) = prepared {
            return self.set_agent_off(format!("Could not prepare the agent's files: {e}"));
        }
        // Resume the conversation's own Pi session when there is one; otherwise start fresh
        // rather than silently continuing some other conversation.
        let pi_session = match self.session().pi_session.as_deref() {
            Some(path) if !path.trim().is_empty() && std::path::Path::new(path).is_file() => PiSession::Resume(std::path::PathBuf::from(path)),
            _ => PiSession::New,
        };
        let config = PiConfig {
            program,
            agent_dir,
            cwd: agent_cwd(&settings),
            // The gate goes first: it must load or nothing is checked. The second only trims old
            // screenshots out of what is sent to the model.
            extensions: vec![gate, screens],
            provider,
            model: settings.model.clone(),
            env,
            persona_file: Some(persona_file),
            session: pi_session,
            thinking: settings.thinking.clone(),
        };
        *lock(&self.launch) = Some(config.clone());
        let hub = self.clone();
        match Pi::spawn(&config, move |event| hub.on_agent(generation, event)) {
            Ok(pi) => {
                // Ask which session file Pi opened, so the conversation remembers where its
                // agent context lives (a new session gets a new file).
                pi.get_state().ok();
                *lock(&self.pi) = Some(pi);
                self.session().agent = AgentStatus::Ready;
            }
            Err(e) => self.set_agent_off(format!("Could not start the Pi agent: {e}")),
        }
        self.nudge();
    }

    fn on_agent(self: &Arc<Self>, generation: u64, event: PiEvent) {
        if generation != self.generation.load(Ordering::SeqCst) {
            // The agent was replaced while this message was in flight. It is billed all the
            // same, so it still goes in the ledger; nothing else of it is used.
            if let PiEvent::MessageEnd { usage: Some(usage), .. } = &event {
                self.session().meter(usage, now_ms());
            }
            return;
        }
        if let PiEvent::Diagnostic(line) = &event {
            eprintln!("pi: {line}");
        }
        let changed = !matches!(event, PiEvent::TextDelta(_) | PiEvent::AgentStart | PiEvent::ToolStart { .. } | PiEvent::ToolEnd { .. } | PiEvent::Diagnostic(_));
        let effects = self.session().on_agent(event, now_ms());
        self.run(effects);
        if changed {
            self.save_session();
        }
        self.nudge();
    }

    /// Shuts down the process of an agent that was stopped while it was still starting. Stopping
    /// marks it finished before its Pi is stored, so nothing else would ever shut that Pi down:
    /// it would keep working and spending, with its events ignored.
    fn reap_if_finished(&self, child: &Arc<Agent>) {
        if child.is_finished() {
            if let Some(pi) = lock(&child.pi).take() {
                std::thread::spawn(move || pi.shutdown());
            }
        }
    }

    /// How many background jobs are running now.
    fn running_jobs(&self) -> usize {
        lock(&self.children).iter().filter(|c| !c.is_finished() && c.job_id.is_some()).count()
    }

    /// Why the space with this id (the hub, when it is empty) may not start or continue work:
    /// the cap that is used up, judged against the shared ledger. `None` when there is room.
    fn budget_reason(&self, space_id: &str, now: i64) -> Option<String> {
        let s = self.session();
        let space = Some(space_id).filter(|id| !id.is_empty()).and_then(|id| s.journal.space(id).ok().flatten()).filter(|x| x.deleted_at.is_none());
        workmate_core::budget::status(&s.journal, &s.settings, space.as_ref(), now, utc_offset_secs()).ok()?.reason()
    }

    /// Starts a worker agent for a delegation request left in the journal by an MCP tool.
    /// Starts one background job in its own space: a fresh agent session (separate from the main
    /// conversation and from every other job), the space's settings, persona and journal scope.
    fn dispatch_job(self: &Arc<Self>, job: workmate_core::journal::Job) {
        let now = now_ms();
        let space_id = job.space_id.clone();
        let primary_id = self.session().session_id.clone();
        match self.session().journal.claim_job(&job.id, now) {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                eprintln!("workmate: could not claim job {}: {e}", job.id);
                return;
            }
        }
        let (settings, resolved) = self.effective_settings(Some(&space_id));
        // A space archived after the job was queued: its settings no longer resolve, so running
        // the job would quietly use the hub's key, model and folder under the space's name.
        let Some(space) = self.session().journal.space(&space_id).ok().flatten().filter(|s| s.deleted_at.is_none()) else {
            let _ = self.session().journal.finish_job(&job.id, "failed", "", "The job's space was archived before it started.", "", None, now);
            return;
        };
        let space_name = space.name.clone();
        if let Some(why) = self.budget_reason(&space_id, now) {
            let err = format!("Budget reached: {why}. Raise the cap before starting more work.");
            let _ = self.session().journal.finish_job(&job.id, "failed", "", &err, "", None, now);
            return;
        }
        let cwd = if resolved.agent_cwd.trim().is_empty() { paths::workspace_dir() } else { PathBuf::from(resolved.agent_cwd.trim()) };
        let mut child_settings = settings.clone();
        // As for workers: the hub judges the budget against the shared ledger, not the job's own session.
        child_settings.daily_budget_usd = None;
        child_settings.monthly_budget_usd = None;
        child_settings.speak = false;
        child_settings.summary_model = "off".to_owned();
        // Each job gets its own in-memory journal, so it never mixes its transcript with the main
        // journal; its tools still reach the shared journal in its space.
        let journal = Journal::in_memory().expect("in-memory journal");
        let mut child_session = Session::new(journal, child_settings.clone(), cwd.clone(), utc_offset_secs(), now);
        child_session.start_new_session(now);
        child_session.parent_id = Some(primary_id.clone());
        child_session.policy.yolo = self.session().policy.yolo;
        let role = format!("Space · {space_name}");
        child_session.role = role.clone();
        let context = format!("Space: {space_name}\nSpace brief: {}\n\nYou are the background agent for this space. Work on the task and report back; the user is not watching this conversation.", resolved.brief.trim());
        // The whole task: the title is only its first 64 characters, for lists and labels.
        let prompt = delegation::worker_prompt(&role, &job.prompt, &context);
        child_session.begin_delegation(prompt.clone(), now);
        let child_id = child_session.session_id.clone();
        let config = match self.child_config(&child_settings, &resolved, Some(&space_id), cwd, &child_id, 0) {
            Ok(config) => config,
            Err(e) => {
                let _ = self.session().journal.finish_job(&job.id, "failed", "", &e, "", None, now);
                return;
            }
        };
        let child = Arc::new(Agent {
            id: child_id.clone(),
            parent_id: primary_id,
            depth: 0,
            role,
            goal: job.title.clone(),
            delegation_id: String::new(),
            space_id,
            job_id: Some(job.id.clone()),
            worktree: None,
            session: Mutex::new(child_session),
            pi: Mutex::new(None),
            generation: AtomicU64::new(0),
            outcome: Mutex::new(None),
            model_error: Mutex::new(None),
            over_budget: Mutex::new(None),
            finished: AtomicBool::new(false),
        });
        let generation = child.generation.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.children).push(child.clone());
        self.nudge();
        let hub = self.clone();
        let child_for_events = child.clone();
        match Pi::spawn(&config, move |event| hub.on_child_agent(child_for_events.clone(), generation, event)) {
            Ok(pi) => {
                pi.get_state().ok();
                match pi.prompt(&prompt) {
                    Ok(()) => {
                        *lock(&child.pi) = Some(pi);
                        lock(&child.session).agent = AgentStatus::Ready;
                        self.reap_if_finished(&child);
                    }
                    Err(e) => {
                        *lock(&child.pi) = Some(pi);
                        self.complete_agent(&child, "failed", "", &format!("Could not send the job to its agent: {e}"), "");
                        self.reap_if_finished(&child);
                    }
                }
            }
            Err(e) => self.complete_agent(&child, "failed", "", &format!("Could not start the job's agent: {e}"), ""),
        }
        self.nudge();
    }

    fn dispatch_delegation(self: &Arc<Self>, d: Delegation) {
        let now = now_ms();
        let primary_id = self.session().session_id.clone();
        let parent_depth = if d.parent_id == primary_id {
            Some(0u32)
        } else {
            lock(&self.children).iter().find(|c| c.id == d.parent_id).map(|c| c.depth)
        };
        let Some(parent_depth) = parent_depth else {
            self.fail_delegation(&d, "The agent that asked for this worker is no longer running.");
            return;
        };
        let depth = parent_depth + 1;
        // An empty id is a delegation from the hub; the Inbox is a space like any other.
        let space_id = Some(d.space_id.clone()).filter(|id| !id.is_empty());
        let (settings, resolved) = self.effective_settings(space_id.as_deref());
        if let Some(why) = self.budget_reason(&d.space_id, now) {
            self.fail_delegation(&d, &format!("Budget reached: {why}. Raise the cap before starting more work."));
            return;
        }
        let max_depth = settings.max_depth.max(1);
        if depth > max_depth {
            self.fail_delegation(&d, &format!("Delegation depth limit reached (depth {depth}, limit {max_depth})."));
            return;
        }
        let max_children = settings.max_children.max(1) as usize;
        // Background jobs have their own limit (see the clock loop) and do not use up this one.
        let active = lock(&self.children).iter().filter(|c| !c.is_finished() && c.job_id.is_none()).count();
        if active >= max_children {
            self.fail_delegation(&d, &format!("Too many worker agents are running right now (limit {max_children}). Wait for one to finish."));
            return;
        }
        match self.session().journal.claim_delegation(&d.id, now) {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                self.fail_delegation(&d, &format!("Could not record the worker request: {e}"));
                return;
            }
        }
        let mut child_settings = settings.clone();
        // A worker's own session has no space and an empty ledger, so it cannot judge a budget.
        // The hub does, against the shared ledger and the delegation's space (`on_child_agent`).
        child_settings.daily_budget_usd = None;
        child_settings.monthly_budget_usd = None;
        // Workers never speak aloud and never ask the summary model; they report once at the end.
        child_settings.speak = false;
        child_settings.summary_model = "off".to_owned();
        if !child_settings.child_model.trim().is_empty() {
            child_settings.model = child_settings.child_model.trim().to_owned();
        }
        let cwd = if d.worktree.as_deref() == Some("requested") {
            match self.make_worktree(&d, &settings, now) {
                Ok(path) => path,
                Err(e) => {
                    self.fail_delegation(&d, &e);
                    return;
                }
            }
        } else {
            agent_cwd(&settings)
        };
        // The worker's own conversation uses its own in-memory journal: its briefing and replies
        // must not mix with the user's journal. Tools it runs still reach the shared journal.
        let journal = Journal::in_memory().expect("in-memory journal");
        let mut child_session = Session::new(journal, child_settings.clone(), cwd.clone(), utc_offset_secs(), now);
        child_session.start_new_session(now);
        child_session.parent_id = Some(d.parent_id.clone());
        // Auto-approval carries over from the main agent, and follows it if it changes.
        child_session.policy.yolo = self.session().policy.yolo;
        child_session.role = d.role.clone();
        let prompt = delegation::worker_prompt(&d.role, &d.goal, &d.context);
        child_session.begin_delegation(prompt.clone(), now);
        let child_id = child_session.session_id.clone();
        let child = Arc::new(Agent {
            id: child_id.clone(),
            parent_id: d.parent_id.clone(),
            depth,
            role: d.role.clone(),
            goal: d.goal.clone(),
            delegation_id: d.id.clone(),
            space_id: d.space_id.clone(),
            job_id: None,
            worktree: d.worktree.as_deref().filter(|w| *w != "requested").map(PathBuf::from),
            session: Mutex::new(child_session),
            pi: Mutex::new(None),
            generation: AtomicU64::new(0),
            outcome: Mutex::new(None),
            model_error: Mutex::new(None),
            over_budget: Mutex::new(None),
            finished: AtomicBool::new(false),
        });
        let generation = child.generation.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.children).push(child.clone());
        self.nudge();
        let config = match self.child_config(&child_settings, &resolved, space_id.as_deref(), cwd, &child_id, depth) {
            Ok(config) => config,
            Err(e) => {
                self.complete_agent(&child, "failed", "", &e, "");
                return;
            }
        };
        let hub = self.clone();
        let child_for_events = child.clone();
        match Pi::spawn(&config, move |event| hub.on_child_agent(child_for_events.clone(), generation, event)) {
            Ok(pi) => {
                pi.get_state().ok();
                match pi.prompt(&prompt) {
                    Ok(()) => {
                        *lock(&child.pi) = Some(pi);
                        lock(&child.session).agent = AgentStatus::Ready;
                        self.reap_if_finished(&child);
                    }
                    Err(e) => {
                        *lock(&child.pi) = Some(pi);
                        self.complete_agent(&child, "failed", "", &format!("Could not send the task to the worker: {e}"), "");
                        self.reap_if_finished(&child);
                        return;
                    }
                }
            }
            Err(e) => {
                self.complete_agent(&child, "failed", "", &format!("Could not start the worker agent: {e}"), "");
                return;
            }
        }
        self.nudge();
    }

    /// Builds the Pi configuration for a worker agent: same provider, keys and tools as the
    /// parent, but its own fresh session and its own depth.
    fn child_config(&self, settings: &Settings, resolved: &workmate_core::spaces::Resolved, space_id: Option<&str>, cwd: PathBuf, session_id: &str, depth: u32) -> Result<PiConfig, String> {
        let provider = settings.provider.trim().to_lowercase();
        if provider.is_empty() {
            return Err("No AI provider is set up yet.".to_owned());
        }
        let mut env = Vec::new();
        let key_name = resolved.key_ref.clone().unwrap_or_else(|| provider.clone());
        let key = match &resolved.key_ref {
            Some(name) => stored_named_key(name),
            None => stored_key(&provider),
        };
        match (settings::api_key_env(&provider), key) {
            (Some(var), Some(key)) => env.push((var.to_owned(), key)),
            (Some(_), None) if resolved.key_ref.is_some() => return Err(format!("No API key named {key_name} is stored for this space.")),
            (Some(var), None) if std::env::var_os(var).is_none() => return Err(format!("No API key is stored for {provider}.")),
            _ => {}
        }
        let deciding = settings.computer_use && crate::COMPUTER_USE_BUILT && !settings.decision_model.trim().is_empty();
        if deciding && !env.iter().any(|(var, _)| var == workmate_core::decisions::KEY_ENV) {
            if let Some(key) = stored_key("openrouter") {
                env.push((workmate_core::decisions::KEY_ENV.to_owned(), key));
            }
        }
        // What the system prompt says about the screen: the decisions rules only when the
        // computer server will really have a decisions model to ask.
        let screen = match (settings.computer_use && crate::COMPUTER_USE_BUILT, deciding && (env.iter().any(|(var, _)| var == workmate_core::decisions::KEY_ENV) || std::env::var_os(workmate_core::decisions::KEY_ENV).is_some())) {
            (false, _) => Screen::Off,
            (true, false) => Screen::Looking,
            (true, true) => Screen::Deciding,
        };
        env.push(("WORKMATE_AGENT_SESSION".to_owned(), session_id.to_owned()));
        env.push(("WORKMATE_AGENT_DEPTH".to_owned(), depth.to_string()));
        env.push(("WORKMATE_MAX_DEPTH".to_owned(), settings.max_depth.max(1).to_string()));
        env.push(("WORKMATE_MAX_CHILDREN".to_owned(), settings.max_children.max(1).to_string()));
        if let Some(id) = space_id {
            env.push(("WORKMATE_SPACE".to_owned(), id.to_owned()));
        }
        env.push(("WORKMATE_ACTIVE_SPACES".to_owned(), space_id.unwrap_or("").to_owned()));
        if let Some(tools) = &resolved.tools {
            env.push(("WORKMATE_TOOLS".to_owned(), tools.join(",")));
        }

        let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf));
        let resources = beside.as_ref().and_then(|dir| dir.parent()).map(|contents| contents.join("Resources"));
        let near: Vec<std::path::PathBuf> = [beside, resources, std::env::current_dir().ok()].into_iter().flatten().collect();
        let program = pi::find_pi(&settings.pi_path, &near).ok_or("The Pi agent is not installed.")?;
        let agent_dir = paths::pi_agent_dir();
        let gate = agent_dir.join("workmate-gate.ts");
        let screens = agent_dir.join("workmate-screens.ts");
        let totem = totems::totem(&resolved.totem);
        let persona_file = agent_dir.join(format!("workmate-persona-{}.md", space_id.unwrap_or("hub")));
        let prepare = || -> std::io::Result<()> {
            std::fs::create_dir_all(&agent_dir)?;
            std::fs::write(&gate, GATE_EXTENSION)?;
            std::fs::write(&screens, SCREENS_EXTENSION)?;
            std::fs::write(&persona_file, persona(resolved.pet_name_or(totem.name), totem.animal, screen) + &resolved.prompt_notes())?;
            pi::write_mcp_config(&agent_dir, &std::env::current_exe()?, &paths::data_dir(), settings.computer_use && crate::COMPUTER_USE_BUILT, &settings.decision_model)
        };
        prepare().map_err(|e| format!("Could not prepare the agent's files: {e}"))?;
        Ok(PiConfig {
            program,
            agent_dir,
            cwd,
            extensions: vec![gate, screens],
            provider,
            model: settings.model.clone(),
            env,
            persona_file: Some(persona_file),
            session: PiSession::New,
            thinking: settings.thinking.clone(),
        })
    }

    /// Makes an isolated git worktree for a worker so parallel writers do not step on each other.
    fn make_worktree(&self, d: &Delegation, settings: &Settings, now: i64) -> Result<PathBuf, String> {
        let base = agent_cwd(settings);
        let run = |args: &[&str]| -> Result<std::process::Output, String> {
            std::process::Command::new("git")
                .args(args)
                .env("PATH", pi::search_path())
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("Could not run git: {e}"))
        };
        let base_str = base.to_string_lossy().into_owned();
        let top = run(&["-C", &base_str, "rev-parse", "--show-toplevel"])?;
        if !top.status.success() {
            return Err(format!("The working folder {} is not a git repository, so an isolated worktree cannot be made. Ask again without worktree isolation.", base.display()));
        }
        let repo = String::from_utf8_lossy(&top.stdout).trim().to_owned();
        let dir = paths::data_dir().join("worktrees").join(&d.id);
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not make the worktree folder: {e}"))?;
        }
        let dir_str = dir.to_string_lossy().into_owned();
        let out = run(&["-C", &repo, "worktree", "add", "--detach", &dir_str, "HEAD"])?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("git worktree add failed").trim().to_owned();
            return Err(format!("Could not make an isolated git worktree: {why}"));
        }
        {
            let session = self.session();
            let _ = session.journal.set_delegation_worktree(&d.id, &dir_str, now);
        }
        Ok(dir)
    }

    /// Records a delegation that could not start, and says so in the parent's transcript.
    fn fail_delegation(&self, d: &Delegation, error: &str) {
        let now = now_ms();
        {
            let mut primary = self.session();
            let _ = primary.journal.finish_delegation(&d.id, "failed", "", error, "", None, now);
            if d.parent_id == primary.session_id {
                primary.transcript.push(Line::new(Role::Tool, format!("Subagent could not start: {} ({error})", d.goal), now));
            }
        }
        self.nudge();
    }

    fn on_child_agent(self: &Arc<Self>, child: Arc<Agent>, generation: u64, event: PiEvent) {
        let now = now_ms();
        // A worker's own journal is in memory, so its spend is written to the shared journal here,
        // under the space the delegation was requested in. This comes before anything else: a
        // message that was in flight when the worker was stopped is billed all the same.
        let metered = match &event {
            PiEvent::MessageEnd { usage: Some(usage), .. } if usage.cost_usd > 0.0 || usage.input > 0 || usage.output > 0 => {
                let _ = self.session().journal.record_usage(&child.space_id, Some(&child.id), usage, now);
                true
            }
            _ => false,
        };
        if generation != child.generation.load(Ordering::SeqCst) || child.is_finished() {
            return;
        }
        if let PiEvent::Diagnostic(line) = &event {
            eprintln!("pi (subagent {}): {line}", child.goal);
        }
        if metered {
            *lock(&child.over_budget) = self.budget_reason(&child.space_id, now);
        }
        // Over budget and reaching for another tool: stop here. A worker whose last message was
        // its report settles as done instead.
        if matches!(event, PiEvent::ToolStart { .. } | PiEvent::Gate { .. }) {
            if let Some(why) = lock(&child.over_budget).take() {
                let (reply, receipt) = {
                    let session = lock(&child.session);
                    let reply = session.transcript.iter().rev().find(|l| l.role == Role::Pet).map(|l| l.text.clone()).unwrap_or_default();
                    let summary_line = session.transcript.iter().rev().find(|l| l.role == Role::Tool).map(|l| l.text.clone());
                    (reply, delegation::receipt(session.progress.steps(), summary_line.as_deref()))
                };
                if let Some(pi) = lock(&child.pi).clone() {
                    pi.abort().ok();
                }
                self.complete_agent(&child, "failed", &reply, &format!("Budget reached: {why}. Raise the cap before starting more work."), &receipt);
                return;
            }
        }
        let fail_reason = match &event {
            PiEvent::CommandFailed { command, error } if command == "prompt" => Some(format!("The worker rejected the task: {error}")),
            PiEvent::Exited(code) => Some(format!(
                "The worker's agent process stopped{} before finishing.",
                code.map(|c| format!(" (exit code {c})")).unwrap_or_default()
            )),
            _ => None,
        };
        if let PiEvent::MessageEnd { error: Some(error), .. } = &event {
            *lock(&child.model_error) = Some(error.clone());
        }
        let settled = matches!(event, PiEvent::Settled { .. });
        let aborted = matches!(event, PiEvent::Settled { aborted: true });
        let tool_event = matches!(event, PiEvent::ToolStart { .. } | PiEvent::ToolEnd { .. });
        // The worker's own journal is thrown away, so what it runs unasked is recorded in the user's.
        let unasked = match &event {
            PiEvent::Gate { tool, input, .. } if lock(&child.session).policy.allowed_by_yolo(tool, input) => Some((tool.clone(), workmate_core::approval::describe(tool, input))),
            _ => None,
        };
        if let Some((tool, summary)) = unasked {
            self.record_worker_auto_approval(&tool, &summary);
        }
        let (effects, snapshot) = {
            let mut session = lock(&child.session);
            let steps = session.progress.steps().to_vec();
            let effects = session.on_agent(event, now);
            let snapshot = if settled || fail_reason.is_some() {
                let final_reply = session.transcript.iter().rev().find(|l| l.role == Role::Pet).map(|l| l.text.clone()).unwrap_or_default();
                let summary_line = session.transcript.iter().rev().find(|l| l.role == Role::Tool).map(|l| l.text.clone());
                Some((steps, final_reply, summary_line))
            } else {
                None
            };
            (effects, snapshot)
        };
        self.run_for(&child, effects);
        // Keep a background job's checkpoint current so an interruption is easy to pick up.
        if tool_event {
            if let Some(job_id) = &child.job_id {
                let line = lock(&child.session).progress.live_line().unwrap_or_default().to_owned();
                if !line.is_empty() {
                    let _ = self.session().journal.progress_job(job_id, &line, now);
                }
            }
        }
        if let Some((steps, final_reply, summary_line)) = snapshot {
            let receipt = delegation::receipt(&steps, summary_line.as_deref());
            let model_error = lock(&child.model_error).clone();
            if let Some(why) = fail_reason {
                self.complete_agent(&child, "failed", &final_reply, &why, &receipt);
            } else if let (true, Some(why)) = (settled, model_error) {
                self.complete_agent(&child, "failed", &final_reply, &why, &receipt);
            } else if settled && !aborted {
                self.complete_agent(&child, "done", &final_reply, "", &receipt);
            } else if settled {
                self.complete_agent(&child, "cancelled", "", "The worker stopped before finishing.", &receipt);
            } else {
                self.complete_agent(&child, "failed", "", "The worker did not finish.", &receipt);
            }
        } else {
            self.nudge();
        }
    }

    /// Carries out a worker agent's effects on that worker's own Pi process.
    fn run_for(self: &Arc<Self>, child: &Arc<Agent>, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Prompt(text) => {
                    if let Some(pi) = lock(&child.pi).clone() {
                        if let Err(e) = pi.prompt(&text) {
                            eprintln!("workmate: subagent prompt: {e}");
                        }
                    }
                }
                Effect::Abort => {
                    if let Some(pi) = lock(&child.pi).clone() {
                        pi.abort().ok();
                    }
                }
                Effect::AnswerGate { request_id, allow } => {
                    if let Some(pi) = lock(&child.pi).clone() {
                        pi.answer_gate(&request_id, allow).ok();
                    }
                }
                Effect::Notify { title, body } => notify(&format!("Subagent: {title}"), &body),
                // Workers never speak aloud, save settings, summarise, manage skills or sit in meetings.
                // Nor call the user back themselves: the main agent reports what they did.
                Effect::Attention { .. } | Effect::Meeting(_) | Effect::Speak(_) | Effect::SaveSettings | Effect::RestartAgent | Effect::FetchSkill(_) | Effect::FetchRepo(_) | Effect::Summarise { .. } | Effect::CancelJob(_) | Effect::Remote { .. } => {}
            }
        }
    }

    /// Puts a finished worker's task in the work log, and asks the summary model for a sentence
    /// to head it. The worker's own journal is thrown away, so this is the lasting record of
    /// what it was asked, what it ran and what it reported.
    fn log_worker(self: &Arc<Self>, child: &Arc<Agent>, status: &str, result: &str, error: &str, now: i64) {
        use workmate_core::worklog::{Outcome, Work};
        let (steps, took_ms) = {
            let session = lock(&child.session);
            // Turns that settled keep their steps on the transcript; one cut short still has them in hand.
            let mut steps: Vec<_> = session.transcript.iter().flat_map(|l| l.steps.iter().cloned()).collect();
            steps.extend(session.progress.steps().iter().cloned());
            (steps, now.saturating_sub(session.session_created_at))
        };
        let work = Work {
            who: child.role.trim().to_owned(),
            worker: true,
            request: child.goal.trim().to_owned(),
            outcome: match status {
                "done" => Outcome::Done,
                "cancelled" => Outcome::Stopped,
                _ => Outcome::Failed,
            },
            error: error.trim().to_owned(),
            took_ms,
            steps,
            reply: result.trim().to_owned(),
            session: child.id.clone(),
            // A background job is a piece of work of its own, not part of whatever conversation
            // was open when it started.
            conversation: child.job_id.clone().unwrap_or_else(|| self.conversation_of(child)),
            ..Default::default()
        };
        let (logged, model) = {
            let session = self.session();
            // It goes in the space the worker ran in, like the rest of that work.
            let space = if child.space_id.is_empty() { workmate_core::spaces::INBOX_ID } else { child.space_id.as_str() };
            (work.record_in(&session.journal, space, now), session.summary_model())
        };
        match (logged, model) {
            (Ok(entry), Some(model)) if work.steps.len() >= 2 => {
                let prompt = workmate_core::progress::summary_prompt(&work.request, &work.steps);
                self.summarise(model, workmate_core::progress::SUMMARY_SYSTEM, prompt, workmate_core::session::SummaryFor::Work(entry.id));
            }
            (Err(e), _) => eprintln!("workmate: work log: {e}"),
            _ => {}
        }
    }

    /// The user's conversation a worker belongs to: its parent's, or, for a worker started by
    /// another worker, the one at the top of that chain.
    fn conversation_of(&self, child: &Agent) -> String {
        let children = lock(&self.children).clone();
        let mut id = child.parent_id.clone();
        // No deeper than delegation can nest, so a broken chain cannot loop.
        for _ in 0..32 {
            match children.iter().find(|c| c.id == id) {
                Some(parent) => id = parent.parent_id.clone(),
                None => break,
            }
        }
        id
    }

    /// The work log is on screen: what has ended up to now is no longer new.
    pub fn worklog_seen(self: &Arc<Self>) {
        let now = now_ms();
        let newer = {
            let session = self.session();
            workmate_core::worklog::unseen(&session.journal, session.settings.worklog_seen_at) > 0
        };
        if newer {
            self.update_settings(|s| s.worklog_seen_at = now);
        }
    }

    /// Finishes a worker agent: records the result in the shared journal, tells the parent's
    /// transcript, shuts the worker's Pi down and saves the worker's conversation.
    fn complete_agent(self: &Arc<Self>, child: &Arc<Agent>, status: &str, result: &str, error: &str, receipt: &str) {
        if child.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        let outcome = if status == "done" {
            Ok(())
        } else {
            Err(if error.trim().is_empty() { "The worker did not finish.".to_owned() } else { error.trim().to_owned() })
        };
        *lock(&child.outcome) = Some(outcome);
        let now = now_ms();
        self.log_worker(child, status, result, error, now);
        let primary_id = self.session().session_id.clone();
        let note = match &child.job_id {
            Some(job_id) => {
                let job = self.session().journal.get_job(job_id).ok().flatten();
                let label = job.as_ref().map(|j| j.title.clone()).unwrap_or_else(|| child.goal.clone());
                let _ = self.session().journal.finish_job(job_id, status, result, error, receipt, Some(&child.id), now);
                format!("{} {}: {}", child.role, if status == "done" { "finished" } else { status }, label)
            }
            None => {
                let note = format!("Subagent {}: {}", if status == "done" { "finished" } else { status }, child.goal);
                let _ = self.session().journal.finish_delegation(&child.delegation_id, status, result, error, receipt, Some(&child.id), now);
                note
            }
        };
        {
            let mut primary = self.session();
            // A job belongs to no one conversation: its outcome is told in whichever is open
            // now, which need not be the one it was queued from.
            if child.parent_id == primary_id || child.job_id.is_some() {
                primary.transcript.push(Line::new(Role::Tool, note.clone(), now));
            }
        }
        if child.parent_id != primary_id {
            let parent = lock(&self.children).iter().find(|c| c.id == child.parent_id).cloned();
            if let Some(parent) = parent {
                let mut p = lock(&parent.session);
                p.transcript.push(Line::new(Role::Tool, note.clone(), now));
            }
        }
        if let Some(pi) = lock(&child.pi).take() {
            pi.shutdown();
        }
        if !self.headless {
            let stored = {
                let s = lock(&child.session);
                let mut stored = s.stored_session(now);
                let role = if child.role.trim().is_empty() { "Subagent".to_owned() } else { child.role.trim().to_owned() };
                stored.title = format!("{role} · {}", child.goal);
                if child.job_id.is_some() {
                    stored.space_id = Some(child.space_id.clone());
                }
                stored
            };
            let _ = sessions::save(&self.session().journal, &stored);
        }
        if child.job_id.is_some() && !self.watching() {
            let title = if status == "done" { "Background job finished" } else { "Background job stopped" };
            notify(title, &format!("{}: {}", child.role, child.goal));
        }
        if child.parent_id == primary_id || child.job_id.is_some() {
            self.save_session();
        }
        self.nudge();
    }

    /// Stops the agent; called as the app quits.
    pub fn shutdown(&self) {
        self.save_session();
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(pi) = lock(&self.pi).take() {
            pi.shutdown();
        }
        for child in lock(&self.children).clone() {
            child.generation.fetch_add(1, Ordering::SeqCst);
            if let Some(pi) = lock(&child.pi).take() {
                pi.shutdown();
            }
        }
        if !self.headless {
            let _ = self.session().journal.abandon_delegations("Workmate quit before this worker finished.", now_ms());
        }
    }

    /// Runs the clock: advances timers, picks up agent requests, and redraws while anything on
    /// screen depends on the time.
    /// Starts the ticker that walks the pet. The view only re-runs when a step changes what shows.
    pub fn start_roaming(self: &Arc<Self>) {
        if self.headless {
            return;
        }
        let hub = self.clone();
        std::thread::Builder::new()
            .name("roam".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(66));
                    if let Some(companion) = hub.companion() {
                        companion.update_if(|ui, _| ui.step(now_ms()));
                    }
                }
            })
            .ok();
    }

    pub fn start_clock(self: &Arc<Self>) {
        if self.headless {
            return;
        }
        let hub = self.clone();
        std::thread::Builder::new()
            .name("clock".into())
            .spawn(move || {
                let mut last: Option<(Mood, String, bool)> = None;
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    let now = now_ms();
                    let (effects, changed, face) = {
                        let mut session = hub.session();
                        session.utc_offset_secs = utc_offset_secs();
                        let (effects, changed) = session.tick(now);
                        let fresh_reply = session.last_reply().is_some_and(|l| now - l.at < crate::ui::bubble_ms(l));
                        (effects, changed, (session.mood(now), session.status(now), fresh_reply))
                    };
                    hub.run(effects);
                    hub.sync_tick();
                    // Pick up tasks delegated by any agent and keep worker progress ticking.
                    let requested = {
                        let session = hub.session();
                        session.journal.requested_delegations().unwrap_or_default()
                    };
                    let mut redraw = changed;
                    for d in requested {
                        hub.dispatch_delegation(d);
                        redraw = true;
                    }
                    // Pick up background space jobs queued from this conversation or a previous run.
                    let jobs = {
                        let session = hub.session();
                        session.journal.requested_jobs().unwrap_or_default()
                    };
                    // No more at once than workers may run; the rest stay queued for a later tick.
                    let most = hub.session().settings.max_children.max(1) as usize;
                    for job in jobs {
                        if hub.running_jobs() >= most {
                            break;
                        }
                        hub.dispatch_job(job);
                        redraw = true;
                    }
                    let children = lock(&hub.children).clone();
                    for child in children {
                        let mut session = lock(&child.session);
                        if session.progress.heartbeat(now) {
                            redraw = true;
                        }
                    }
                    if redraw || last.as_ref() != Some(&face) {
                        hub.nudge();
                    }
                    last = Some(face);
                }
            })
            .ok();
    }
}

/// `WORKMATE_HOME` is one for the whole process: tests that set it take turns.
#[cfg(test)]
static HOME: Mutex<()> = Mutex::new(());

#[cfg(all(test, unix))]
mod link_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn named_keys_live_apart_from_provider_keys() {
        assert_eq!(named_key_id(" Acme-Key ").unwrap(), "named:acme-key");
        // A key named after a provider is a different credential from that provider's key.
        assert_eq!(named_key_id("anthropic").unwrap(), "named:anthropic");
        assert_ne!(named_key_id("OpenAI ").unwrap(), "openai");
        for bad in ["", "  ", "acme key", "../openai", "acme.key", "clé"] {
            assert!(named_key_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn delegations_run_workers_in_isolated_sessions_and_report_back() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("workmate-hub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Isolate Workmate's data files for this test before the hub is built.
        let _home = lock(&HOME);
        unsafe {
            std::env::set_var("WORKMATE_HOME", &tmp);
        }
        let hub = install(true);
        let parent = hub.session().session_id.clone();

        // 1. Without a provider the worker is never started, and the failure is reported clearly.
        let id = hub.session().journal.add_delegation(&parent, "Fix the build", "error in main.rs", "coder", false, 1).unwrap();
        let d = hub.session().journal.get_delegation(&id).unwrap().unwrap();
        hub.dispatch_delegation(d);
        let snaps = hub.agent_snapshots();
        assert_eq!(snaps.len(), 1);
        assert!(snaps[0].finished);
        assert!(snaps[0].error.as_deref().unwrap_or("").contains("No AI provider"));
        assert_eq!(hub.session().journal.get_delegation(&id).unwrap().unwrap().status, "failed");

        // 2. With a Pi program, the worker gets its own session, runs, and reports its reply + receipt.
        let session_file = tmp.join("fake-pi-session.jsonl");
        std::fs::write(&session_file, "").unwrap();
        let script = tmp.join("fake-pi.sh");
        let body = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"get_state\"'*) printf '{{\"id\":\"wm-1\",\"type\":\"response\",\"command\":\"get_state\",\"success\":true,\"data\":{{\"sessionFile\":\"{}\",\"sessionId\":\"fake-id\"}}}}\\n' ;;\n    *'\"prompt\"'*) printf '{{\"type\":\"agent_start\"}}\\n'; printf '{{\"type\":\"tool_execution_start\",\"toolCallId\":\"t1\",\"toolName\":\"bash\",\"args\":{{\"command\":\"echo hi\"}}}}\\n'; printf '{{\"type\":\"tool_execution_end\",\"toolCallId\":\"t1\",\"toolName\":\"bash\",\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"hi\"}}]}},\"isError\":false}}\\n'; printf '{{\"type\":\"message_end\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"Worker finished the job.\"}}],\"stopReason\":\"stop\"}}}}\\n'; printf '{{\"type\":\"agent_settled\",\"aborted\":false}}\\n' ;;\n  esac\ndone\n",
            session_file.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        {
            let mut s = hub.session();
            s.settings.provider = "fake".into();
            s.settings.model = "fake-model".into();
            s.settings.pi_path = script.display().to_string();
        }
        let id2 = hub.session().journal.add_delegation(&parent, "Say hi", "Use the fake worker.", "tester", false, 2).unwrap();
        let d2 = hub.session().journal.get_delegation(&id2).unwrap().unwrap();
        hub.dispatch_delegation(d2);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let snaps = hub.agent_snapshots();
            if snaps.iter().any(|a| a.goal == "Say hi" && a.finished) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the fake worker did not finish: {snaps:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
        let finished = hub.session().journal.get_delegation(&id2).unwrap().unwrap();
        assert_eq!(finished.status, "done");
        assert_eq!(finished.result, "Worker finished the job.");
        assert!(finished.receipt.contains("Done in ") && finished.receipt.contains("· 1 command"), "{}", finished.receipt);
        assert!(finished.receipt.contains("1. bash: echo hi"), "{}", finished.receipt);
        assert!(finished.child_session.is_some());
        let snaps = hub.agent_snapshots();
        let worker = snaps.iter().find(|a| a.goal == "Say hi").unwrap();
        assert!(worker.transcript.iter().any(|l| l.role == Role::Pet && l.text == "Worker finished the job."));
        assert!(worker.transcript.iter().any(|l| l.role == Role::Tool && l.text.contains("· 1 command")));
        assert!(
            hub.session().transcript.iter().any(|l| l.role == Role::Tool && l.text.contains("Subagent finished: Say hi")),
            "the parent conversation says the worker finished"
        );
        // The worker's task is in the work log, under its role, with what it ran and reported.
        let logged = workmate_core::worklog::recent(&hub.session().journal, 10);
        let work = &logged.iter().find(|i| i.headline == "Say hi").expect("the worker's task is logged").work;
        assert_eq!((work.who.as_str(), work.worker, work.outcome), ("tester", true, workmate_core::worklog::Outcome::Done));
        assert_eq!((work.reply.as_str(), work.steps.len(), work.steps[0].what.as_str()), ("Worker finished the job.", 1, "bash: echo hi"));
        assert_eq!((work.session.as_str(), work.conversation.as_str()), (worker.id.as_str(), parent.as_str()), "it belongs to the conversation that started it");
        // 3. Cancelling the main agent stops a worker that is still going, and records it.
        let slow = tmp.join("slow-pi.sh");
        std::fs::write(&slow, "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"prompt\"'*) printf '{\"type\":\"agent_start\"}\\n' ;;\n  esac\ndone\n").unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        hub.session().settings.pi_path = slow.display().to_string();
        let id3 = hub.session().journal.add_delegation(&parent, "Take for ever", "", "", false, 3).unwrap();
        let d3 = hub.session().journal.get_delegation(&id3).unwrap().unwrap();
        hub.dispatch_delegation(d3);
        assert!(hub.agent_snapshots().iter().any(|a| a.goal == "Take for ever" && !a.finished));
        assert_eq!(hub.session().journal.get_delegation(&id3).unwrap().unwrap().status, "running");
        hub.run(vec![Effect::Abort]);
        assert!(hub.agent_snapshots().iter().any(|a| a.goal == "Take for ever" && a.finished));
        let stopped = hub.session().journal.get_delegation(&id3).unwrap().unwrap();
        assert_eq!((stopped.status.as_str(), stopped.error.as_str()), ("cancelled", "Stopped by the user."));
        let logged = workmate_core::worklog::recent(&hub.session().journal, 10);
        let work = &logged.iter().find(|i| i.headline == "Take for ever").expect("a stopped worker is logged too").work;
        assert_eq!((work.outcome, work.nature(), work.error.as_str()), (workmate_core::worklog::Outcome::Stopped, workmate_core::worklog::Nature::Problems, "Stopped by the user."));
        // 4. Auto-approval carries over to a worker, follows the main agent when it changes, and
        //    what the worker then runs unasked is on record in the user's journal.
        hub.set_yolo(true);
        let id4 = hub.session().journal.add_delegation(&parent, "Work unattended", "", "", false, 4).unwrap();
        let d4 = hub.session().journal.get_delegation(&id4).unwrap().unwrap();
        hub.dispatch_delegation(d4);
        let worker = lock(&hub.children).iter().find(|c| c.goal == "Work unattended").cloned().unwrap();
        assert!(lock(&worker.session).policy.yolo, "a worker starts with the main agent's auto-approval");
        let generation = worker.generation.load(Ordering::SeqCst);
        let gate = |id: &str, command: &str| PiEvent::Gate { request_id: id.into(), tool: "bash".into(), input: serde_json::json!({"command": command}) };
        hub.on_child_agent(worker.clone(), generation, gate("g1", "make deploy"));
        assert!(lock(&worker.session).gates.is_empty(), "approved without asking");
        let logged = |body: &str| hub.session().journal.of_kind(workmate_core::journal::Kind::Action, false, 50).unwrap().iter().any(|e| e.body == body && e.meta["verdict"] == "approved (session auto, worker)");
        assert!(logged("bash: make deploy"), "and recorded in the user's journal");
        hub.set_yolo(false);
        assert!(!lock(&worker.session).policy.yolo, "turning it off reaches the worker");
        hub.on_child_agent(worker.clone(), generation, gate("g2", "rm -r build"));
        assert_eq!(lock(&worker.session).gates.len(), 1, "now it asks");
        assert!(!logged("bash: rm -r build"));
        hub.submit("yolo on");
        assert!(lock(&worker.session).gates.is_empty() && lock(&worker.session).policy.yolo, "turning it on by typing answers what was waiting");
        assert!(logged("bash: rm -r build"));
        hub.set_yolo(false);
        hub.stop_agent(&worker.id);
        // A worker's briefing and replies stay out of the user's journal.
        assert!(hub.session().journal.recent(50).unwrap().iter().all(|e| !e.body.contains("delegated worker agent") && e.body != "Worker finished the job."));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

pub(crate) fn notify(title: &str, body: &str) {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let registered = *REGISTERED.get_or_init(|| rune_notify::register(&rune_notify::Identity::new(NOTIFY_ID, "Workmate")).is_ok());
    if registered && rune_notify::available() {
        rune_notify::post(&rune_notify::Notification::new(format!("workmate-{}", now_ms()), title).body(body));
    }
}
