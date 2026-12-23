//! The hub: the one shared object behind every surface.
//!
//! It owns the [`Session`], the agent process, the voice and the timers, carries out the
//! session's [`Effect`]s, and nudges the overlay and the console to redraw when something changes.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use rune::{AppHandle, OverlayHandle};
use workmate_core::journal::Journal;
use workmate_core::pi::{self, Pi, PiConfig, PiEvent};
use workmate_core::session::{AgentStatus, Effect, Mood, Role, Session, persona};
use workmate_core::settings::{self, Settings};
use workmate_core::{now_ms, paths};

use crate::totems;
use crate::ui::Ui;

/// The approval gate, shipped inside the binary and written next to Pi's config at start-up.
const GATE_EXTENSION: &str = include_str!("../../../pi/workmate-gate.ts");
const SCREENS_EXTENSION: &str = include_str!("../../../pi/workmate-screens.ts");
const KEYCHAIN_SERVICE: &str = "dev.workmate.api-key";
const NOTIFY_ID: &str = "dev.workmate";

#[derive(Default)]
struct Surfaces {
    console: Option<AppHandle<Ui>>,
    companion: Option<OverlayHandle<Ui>>,
}

pub struct Hub {
    session: Mutex<Session>,
    pi: Mutex<Option<Arc<Pi>>>,
    /// Bumped each time the agent is (re)started, so a dying process can't speak for its successor.
    generation: AtomicU64,
    surfaces: Mutex<Surfaces>,
    voice: Mutex<Option<mpsc::Sender<String>>>,
    /// Voice input: the microphone and the speech model.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub ear: crate::ear::State,
    /// Rendering for a snapshot or test: no agent, no timers, nothing written to disk.
    pub headless: bool,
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
    let now = now_ms();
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
    let workspace = agent_cwd(&settings);
    let mut session = Session::new(journal, settings, workspace, utc_offset_secs(), now);
    let totem = totems::totem(&session.settings.pet);
    session.transcript.push(workmate_core::session::Line {
        role: Role::Pet,
        text: format!("{} I am {}, your workmate. Type \"help\" to see what I can do.", totem.praise, totem.name),
        at: now,
    });
    let hub = Arc::new(Hub {
        session: Mutex::new(session),
        pi: Mutex::new(None),
        generation: AtomicU64::new(0),
        surfaces: Mutex::new(Surfaces::default()),
        voice: Mutex::new(None),
        ear: crate::ear::State::default(),
        headless,
    });
    HUB.set(hub.clone()).ok();
    hub
}

fn agent_cwd(settings: &Settings) -> std::path::PathBuf {
    let chosen = settings.agent_cwd.trim();
    if chosen.is_empty() { paths::workspace_dir() } else { chosen.into() }
}

/// Reads the stored API key for `provider` from the OS keychain.
pub fn stored_key(provider: &str) -> Option<String> {
    let store = rune::credentials::Credentials::system();
    let credential = store.read_account(KEYCHAIN_SERVICE, provider).ok()??;
    String::from_utf8(credential.secret().to_vec()).ok().filter(|k| !k.trim().is_empty())
}

/// Stores (or, for an empty key, removes) the API key for `provider` in the OS keychain.
pub fn store_key(provider: &str, key: &str) -> Result<(), String> {
    let store = rune::credentials::Credentials::system();
    let key = key.trim();
    if key.is_empty() {
        store.delete_account(KEYCHAIN_SERVICE, provider).map(|_| ()).map_err(|e| e.to_string())
    } else {
        store.write_account(KEYCHAIN_SERVICE, provider, key.as_bytes()).map_err(|e| e.to_string())
    }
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

    /// Opens or closes the quest bar beside the pet. Falls back to the console window on desktops
    /// that cannot show overlays.
    pub fn toggle_companion(&self) {
        let Some(companion) = self.companion() else { return self.open_console() };
        if companion.availability() == rune::Availability::Unavailable {
            return self.open_console();
        }
        let keys = companion.clone();
        companion.update(move |ui, tx| {
            ui.open = !ui.open;
            if ui.open {
                keys.request_keys();
                tx.focus_when_shown("input", false);
            } else {
                keys.release_keys();
            }
        });
    }

    /// Handles something the user typed or said.
    pub fn submit(self: &Arc<Self>, text: &str) {
        let effects = self.session().submit(text, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Handles something the user said aloud: as if typed, and answered aloud.
    #[cfg_attr(not(feature = "voice"), allow(dead_code))]
    pub fn submit_spoken(self: &Arc<Self>, text: &str) {
        let effects = self.session().submit_spoken(text, now_ms());
        self.run(effects);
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

    /// The user's verdict on the pending approval.
    pub fn resolve_gate(self: &Arc<Self>, allow: bool, always: bool) {
        let effects = self.session().resolve_gate(allow, always, now_ms());
        self.run(effects);
        self.nudge();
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

    /// Turns session-only auto-approval on or off (not saved; resets on restart).
    pub fn set_yolo(self: &Arc<Self>, on: bool) {
        let effects = self.session().set_yolo(on, now_ms());
        self.run(effects);
        self.nudge();
    }

    pub fn dismiss_sticky(&self, id: &str) {
        self.session().dismiss_sticky(id, now_ms());
        self.nudge();
    }

    /// Changes settings, saves them, and restarts the agent if its configuration changed.
    pub fn update_settings(self: &Arc<Self>, change: impl FnOnce(&mut Settings)) {
        let restart = {
            let mut session = self.session();
            let before = session.settings.clone();
            change(&mut session.settings);
            session.policy.always_allow = session.settings.always_allow.clone();
            let s = &session.settings;
            (s.provider.as_str(), s.model.as_str(), s.pet.as_str(), s.pi_path.as_str(), s.agent_cwd.as_str(), s.computer_use)
                != (before.provider.as_str(), before.model.as_str(), before.pet.as_str(), before.pi_path.as_str(), before.agent_cwd.as_str(), before.computer_use)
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
        session.transcript.push(workmate_core::session::Line { role: Role::System, text, at: now_ms() });
    }

    /// Carries out what the session asked for.
    fn run(self: &Arc<Self>, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Prompt(text) => self.to_agent(|pi| pi.prompt(&text)),
                Effect::Abort => self.to_agent(|pi| pi.abort()),
                Effect::AnswerGate { request_id, allow } => self.to_agent(|pi| pi.answer_gate(&request_id, allow)),
                Effect::Speak(text) => self.speak(text),
                Effect::Notify { title, body } => notify(&title, &body),
                Effect::SaveSettings => self.save_settings(),
                Effect::RestartAgent => self.start_agent(),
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
    pub fn start_agent(self: &Arc<Self>) {
        if self.headless {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(old) = lock(&self.pi).take() {
            std::thread::spawn(move || old.shutdown());
        }
        let settings = self.session().settings.clone();
        let provider = settings.provider.trim().to_lowercase();
        if provider.is_empty() {
            return self.set_agent_off("No AI provider is set up yet. Open the console (tray icon, then Console) and choose one under Setup.");
        }
        let mut env = Vec::new();
        match (settings::api_key_env(&provider), stored_key(&provider)) {
            (Some(var), Some(key)) => env.push((var.to_owned(), key)),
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
        let totem = totems::totem(&settings.pet);
        let persona_file = agent_dir.join("workmate-persona.md");
        let prepared = std::fs::create_dir_all(&agent_dir)
            .and_then(|_| std::fs::write(&gate, GATE_EXTENSION))
            .and_then(|_| std::fs::write(&screens, SCREENS_EXTENSION))
            .and_then(|_| std::fs::write(&persona_file, persona(totem.name, totem.animal)))
            .and_then(|_| pi::write_mcp_config(&agent_dir, &std::env::current_exe()?, &paths::data_dir(), settings.computer_use && crate::COMPUTER_USE_BUILT, &settings.decision_model));
        if let Err(e) = prepared {
            return self.set_agent_off(format!("Could not prepare the agent's files: {e}"));
        }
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
        };
        let hub = self.clone();
        match Pi::spawn(&config, move |event| hub.on_agent(generation, event)) {
            Ok(pi) => {
                *lock(&self.pi) = Some(pi);
                self.session().agent = AgentStatus::Ready;
            }
            Err(e) => self.set_agent_off(format!("Could not start the Pi agent: {e}")),
        }
        self.nudge();
    }

    fn on_agent(self: &Arc<Self>, generation: u64, event: PiEvent) {
        if generation != self.generation.load(Ordering::SeqCst) {
            return;
        }
        if let PiEvent::Diagnostic(line) = &event {
            eprintln!("pi: {line}");
        }
        let effects = self.session().on_agent(event, now_ms());
        self.run(effects);
        self.nudge();
    }

    /// Stops the agent; called as the app quits.
    pub fn shutdown(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(pi) = lock(&self.pi).take() {
            pi.shutdown();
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
                        let fresh_reply = session.last_reply().is_some_and(|l| now - l.at < crate::ui::BUBBLE_MS);
                        (effects, changed, (session.mood(now), session.status(now), fresh_reply))
                    };
                    hub.run(effects);
                    if changed || last.as_ref() != Some(&face) {
                        hub.nudge();
                    }
                    last = Some(face);
                }
            })
            .ok();
    }
}

fn notify(title: &str, body: &str) {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let registered = *REGISTERED.get_or_init(|| rune_notify::register(&rune_notify::Identity::new(NOTIFY_ID, "Workmate")).is_ok());
    if registered && rune_notify::available() {
        rune_notify::post(&rune_notify::Notification::new(format!("workmate-{}", now_ms()), title).body(body));
    }
}
