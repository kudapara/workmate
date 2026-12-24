//! Where Workmate keeps its files on each platform.
//!
//! | Platform | Data directory |
//! |---|---|
//! | macOS | `~/Library/Application Support/Workmate` |
//! | Linux | `$XDG_DATA_HOME/workmate` or `~/.local/share/workmate` |
//! | Windows | `%APPDATA%\Workmate` |
//!
//! `WORKMATE_HOME` overrides all of them (used by tests and for portable installs).

use std::path::PathBuf;

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The user's home directory.
pub fn home_dir() -> PathBuf {
    env_path("HOME").or_else(|| env_path("USERPROFILE")).unwrap_or_else(|| PathBuf::from("."))
}

/// Root of everything Workmate stores. Not created here; see [`ensure_data_dir`].
pub fn data_dir() -> PathBuf {
    if let Some(dir) = env_path("WORKMATE_HOME") {
        return dir;
    }
    if cfg!(target_os = "macos") {
        home_dir().join("Library").join("Application Support").join("Workmate")
    } else if cfg!(target_os = "windows") {
        env_path("APPDATA").unwrap_or_else(|| home_dir().join("AppData").join("Roaming")).join("Workmate")
    } else {
        env_path("XDG_DATA_HOME").unwrap_or_else(|| home_dir().join(".local").join("share")).join("workmate")
    }
}

/// Creates the data directory if needed and returns it.
pub fn ensure_data_dir() -> std::io::Result<PathBuf> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The journal database.
pub fn journal_path() -> PathBuf {
    data_dir().join("journal.sqlite")
}

/// User settings (never holds API keys; those live in the credential store).
pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// Pi's own config, auth and session directory, kept apart from any Pi the user runs in a terminal.
pub fn pi_agent_dir() -> PathBuf {
    data_dir().join("pi")
}

/// Saved conversations, one JSON file per session.
pub fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

/// Meeting transcripts, one Markdown file per meeting.
pub fn meetings_dir() -> PathBuf {
    data_dir().join("meetings")
}

/// Skills installed for Workmate's agent; Pi discovers them automatically at start-up.
pub fn skills_dir() -> PathBuf {
    pi_agent_dir().join("skills")
}

/// Skills shared with any Pi the user runs, at `~/.agents/skills`.
pub fn global_skills_dir() -> PathBuf {
    home_dir().join(".agents").join("skills")
}

/// The folder the agent works in by default: a scratch workspace, not the user's home.
pub fn workspace_dir() -> PathBuf {
    data_dir().join("workspace")
}
