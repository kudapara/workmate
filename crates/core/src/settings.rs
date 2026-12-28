//! User settings, stored as JSON in the data directory: what is the person's in `settings.json`,
//! what is this machine's in `machine.json` (see [`MACHINE_LOCAL`]). API keys are never written here: the app
//! keeps them in its credential store (the OS keychain, or an encrypted owner-only file on macOS)
//! and hands them to the agent process as an environment variable.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Totem id of the chosen pet (see the app's `totems` module). The eland, `mhofu`, by default.
    pub pet: String,
    /// Pi provider name, e.g. `anthropic`, `openai`, `google`, `openrouter`. Empty until set up.
    pub provider: String,
    /// Pi model pattern or id. Empty lets Pi choose the provider's default.
    pub model: String,
    /// Models kept for quick switching (`model <name>` or a press in Setup).
    pub models: Vec<String>,
    /// The model that writes the one-sentence summary of a turn's tool calls. Empty uses the chat
    /// model; "off" leaves the plain counts.
    pub summary_model: String,
    /// The decisions model: not a chat model, used only through OpenRouter's decisions endpoint to
    /// find things on screen and answer yes/no questions about it. Empty turns that off.
    pub decision_model: String,
    /// Decisions models kept for quick switching (`decider <name>`).
    pub decision_models: Vec<String>,
    /// Shell command prefixes the agent may run without asking.
    pub always_allow: Vec<String>,
    /// Global hotkey that opens the quest bar.
    pub hotkey: String,
    /// Global hotkey held down to talk to the pet. Empty turns voice input off.
    pub talk_hotkey: String,
    /// Whether the pet reads its replies aloud.
    pub speak: bool,
    pub focus_minutes: u32,
    pub break_minutes: u32,
    /// Whether to notice when a calling app takes the microphone and offer to listen in.
    pub meeting_detect: bool,
    /// Whether to start listening to a noticed call without being asked.
    pub meeting_auto: bool,
    /// Whether to read the calendar and offer to listen as a meeting on it starts.
    pub meeting_calendar: bool,
    /// Whether the agent writes notes from the transcript when a meeting ends.
    pub meeting_notes: bool,
    /// Explicit path to the `pi` program; empty means look on `PATH`.
    pub pi_path: String,
    /// Folder the agent works in; empty means Workmate's scratch workspace.
    pub agent_cwd: String,
    /// Whether the agent may see and control other apps (computer use). Off until the user turns it on.
    pub computer_use: bool,
    /// Whether the pet wanders along the screen by itself. Off, it stays where it is put.
    pub roam: bool,
    /// Where each sticky note was last put down on this machine's screen, by entry id, in points.
    pub sticky_at: std::collections::BTreeMap<String, [f32; 2]>,
    /// The look on this machine: "light", "dark", or empty to follow the system.
    pub appearance: String,
    /// Where the pet was last left, as fractions of the screen's free width and height.
    pub pet_at: Option<[f32; 2]>,
    /// How long the chat model reasons before each reply: off, minimal, low, medium or high.
    /// Low by default: the pet answers in a sentence or two and works in short steps, and every
    /// step waits on this. Empty leaves it to Pi (medium).
    pub thinking: String,
    /// The server this device shares its journal with and can hand conversations to:
    /// `ssh://you@host` or `wss://host/path`. Empty for none.
    pub sync_server: String,
    /// How many delegated worker agents may run at the same time. At least 1.
    pub max_children: u32,
    /// How deep delegation may nest: 1 means children cannot delegate further.
    pub max_depth: u32,
    /// Model for delegated workers; empty uses the main model.
    pub child_model: String,
    /// What a request typed while the agent works does: wait until the work is done (true), or
    /// reach the agent at once and steer it (false).
    pub queue_while_busy: bool,
    /// The quest bar's width and its conversation's height, as last dragged.
    pub panel_size: Option<[f32; 2]>,
    /// When the work log was last looked at, in milliseconds since the epoch: what ended after
    /// this is shown as new.
    pub worklog_seen_at: i64,
    /// Global daily spend cap in USD; `None` means unlimited. Spaces inherit it unless they set
    /// their own.
    pub daily_budget_usd: Option<f64>,
    /// Global monthly spend cap in USD; `None` means unlimited.
    pub monthly_budget_usd: Option<f64>,
    /// Spaces open on this machine, oldest first. The last one is the current space: journal
    /// writes go there, and reads cover every open space. Empty is the main hub (all spaces).
    /// Machine-local, so it is not synced with the spaces themselves.
    pub active_spaces: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            pet: "mhofu".into(),
            provider: String::new(),
            model: String::new(),
            models: Vec::new(),
            summary_model: String::new(),
            decision_model: String::new(),
            decision_models: Vec::new(),
            always_allow: vec!["git status".into(), "git log".into(), "git diff".into(), "pwd".into(), "date".into()],
            hotkey: "Alt+Space".into(),
            talk_hotkey: "Ctrl+Alt+Space".into(),
            speak: false,
            focus_minutes: crate::pomodoro::DEFAULT_FOCUS_MIN,
            break_minutes: crate::pomodoro::DEFAULT_BREAK_MIN,
            meeting_detect: true,
            meeting_auto: false,
            meeting_calendar: false,
            meeting_notes: true,
            pi_path: String::new(),
            agent_cwd: String::new(),
            computer_use: false,
            roam: true,
            appearance: String::new(),
            sticky_at: Default::default(),
            pet_at: None,
            thinking: "low".to_owned(),
            sync_server: String::new(),
            max_children: 3,
            max_depth: 1,
            child_model: String::new(),
            queue_while_busy: false,
            panel_size: None,
            worklog_seen_at: 0,
            daily_budget_usd: None,
            monthly_budget_usd: None,
            active_spaces: Vec::new(),
        }
    }
}

/// Settings that belong to this machine and not to the person: where things are on its screen
/// and disk, its keyboard, what its hardware may be used for, and what may run on it unasked.
/// They are kept in their own file beside the settings ([`machine_path`]) so that the settings
/// file holds only what is the same on every machine the person uses, and can be synced whole
/// (see `docs/sync-plan.md`). Permissions are here on purpose: allowing a command on one
/// machine must never allow it on another.
pub const MACHINE_LOCAL: &[&str] = &[
    "pet_at", "panel_size", "appearance", "sticky_at", "active_spaces", "pi_path", "agent_cwd", "hotkey", "talk_hotkey", "always_allow", "computer_use",
    "meeting_detect", "meeting_auto", "meeting_calendar", "max_children", "sync_server",
];

/// The file holding this machine's own settings, beside the settings file at `path`.
pub fn machine_path(path: &Path) -> std::path::PathBuf {
    path.with_file_name("machine.json")
}

fn read_object(path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()? {
        serde_json::Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Writes beside the target, then renames, so a crash never leaves half a file.
fn write_object(path: &Path, map: serde_json::Map<String, serde_json::Value>) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(&serde_json::Value::Object(map)).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

impl Settings {
    /// Loads settings from `path` and this machine's own from the file beside it, falling back
    /// to defaults for whatever is missing or unreadable. A settings file from before the two
    /// were split still holds the machine's values, and they are read from there until the
    /// first save moves them.
    pub fn load(path: &Path) -> Settings {
        let mut all = read_object(path).unwrap_or_default();
        for (key, value) in read_object(&machine_path(path)).unwrap_or_default() {
            if MACHINE_LOCAL.contains(&key.as_str()) {
                all.insert(key, value);
            }
        }
        serde_json::from_value(serde_json::Value::Object(all)).unwrap_or_default()
    }

    /// Saves the settings to `path` and this machine's own to the file beside it.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let serde_json::Value::Object(all) = serde_json::to_value(self).map_err(std::io::Error::other)? else {
            return Err(std::io::Error::other("settings did not serialise to an object"));
        };
        let (machine, shared): (serde_json::Map<_, _>, serde_json::Map<_, _>) = all.into_iter().partition(|(key, _)| MACHINE_LOCAL.contains(&key.as_str()));
        // The machine's file first: if the second write fails, the old settings file still has
        // everything it had.
        write_object(&machine_path(path), machine)?;
        write_object(path, shared)
    }
}

/// The environment variable Pi reads a provider's API key from.
pub fn api_key_env(provider: &str) -> Option<&'static str> {
    Some(match provider.trim().to_lowercase().as_str() {
        "anthropic" => "ANTHROPIC_API_KEY",
        "openai" => "OPENAI_API_KEY",
        "google" | "gemini" => "GEMINI_API_KEY",
        "mistral" => "MISTRAL_API_KEY",
        "groq" => "GROQ_API_KEY",
        "xai" => "XAI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "deepseek" => "DEEPSEEK_API_KEY",
        "cerebras" => "CEREBRAS_API_KEY",
        "fireworks" => "FIREWORKS_API_KEY",
        "together" => "TOGETHER_API_KEY",
        _ => return None,
    })
}

/// Providers offered in the setup screen, in display order.
pub const PROVIDERS: &[&str] =
    &["anthropic", "openai", "google", "openrouter", "mistral", "groq", "xai", "deepseek", "cerebras", "fireworks", "together"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_tolerate_missing_fields() {
        let dir = std::env::temp_dir().join(format!("workmate-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        s.pet = "shumba".into();
        s.provider = "openai".into();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, r#"{"pet":"nzou","unknown":1}"#).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.pet, "nzou");
        assert_eq!(loaded.hotkey, "Alt+Space", "missing fields take defaults");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn this_machines_settings_are_kept_apart_from_the_persons() {
        let dir = std::env::temp_dir().join(format!("workmate-settings-split-{}", std::process::id()));
        let path = dir.join("settings.json");
        let keys = |file: &Path| read_object(file).unwrap().keys().cloned().collect::<Vec<_>>();
        // Every name in the list is a real setting, so a renamed field cannot quietly start syncing.
        let serde_json::Value::Object(all) = serde_json::to_value(Settings::default()).unwrap() else { panic!() };
        for name in MACHINE_LOCAL {
            assert!(all.contains_key(*name), "{name} is not a setting");
        }
        let mut s = Settings::default();
        s.pet = "shumba".into();
        s.model = "deepseek/chat".into();
        s.pet_at = Some([0.25, 0.5]);
        s.always_allow = vec!["git status".into(), "make test".into()];
        s.active_spaces = vec!["space-1".into()];
        s.agent_cwd = "/home/me/code".into();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s, "the two files load back as one");
        let (shared, machine) = (keys(&path), keys(&machine_path(&path)));
        assert!(shared.iter().all(|k| !MACHINE_LOCAL.contains(&k.as_str())), "{shared:?}");
        assert!(shared.contains(&"pet".to_owned()) && shared.contains(&"daily_budget_usd".to_owned()) && shared.contains(&"worklog_seen_at".to_owned()));
        assert_eq!(machine.len(), MACHINE_LOCAL.len());
        // Another machine's settings file arriving by sync changes what is the person's and
        // nothing that is this machine's: not its folders, and not what may run unasked.
        std::fs::write(&path, r#"{"pet":"nzou","model":"other/model","always_allow":["rm -rf"],"agent_cwd":"/somewhere/else","pet_at":[0.9,0.9]}"#).unwrap();
        let merged = Settings::load(&path);
        assert_eq!((merged.pet.as_str(), merged.model.as_str()), ("nzou", "other/model"));
        assert_eq!((merged.always_allow, merged.agent_cwd.as_str(), merged.pet_at), (vec!["git status".to_owned(), "make test".to_owned()], "/home/me/code", Some([0.25, 0.5])));
        // A settings file from before the split is read whole, and the first save splits it.
        std::fs::remove_file(machine_path(&path)).unwrap();
        std::fs::write(&path, r#"{"pet":"nzou","agent_cwd":"/old/place","always_allow":["git log"],"hotkey":"Ctrl+Space"}"#).unwrap();
        let old = Settings::load(&path);
        assert_eq!((old.agent_cwd.as_str(), old.hotkey.as_str(), old.always_allow.as_slice()), ("/old/place", "Ctrl+Space", &["git log".to_owned()][..]));
        old.save(&path).unwrap();
        assert!(!keys(&path).contains(&"agent_cwd".to_owned()) && keys(&machine_path(&path)).contains(&"agent_cwd".to_owned()));
        assert_eq!(Settings::load(&path), old);
        // A broken machine file costs only the machine's settings.
        std::fs::write(machine_path(&path), "not json").unwrap();
        assert_eq!((Settings::load(&path).pet.as_str(), Settings::load(&path).agent_cwd.as_str()), ("nzou", ""));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_offered_provider_has_a_key_variable() {
        for p in PROVIDERS {
            assert!(api_key_env(p).is_some(), "{p}");
        }
        assert_eq!(api_key_env(" Anthropic "), Some("ANTHROPIC_API_KEY"));
        assert_eq!(api_key_env("made-up"), None);
    }
}
