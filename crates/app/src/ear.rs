//! Voice input for the hub: hold the talk key, speak, let go.
//!
//! Built only with the `voice` feature. Without it every entry point explains that this build
//! cannot listen, so the rest of the app never needs to know which build it is in.

use std::sync::Arc;

use workmate_core::voice::Ear;

use crate::hub::Hub;

pub const BUILT: bool = cfg!(feature = "voice");

#[cfg(feature = "voice")]
mod built {
    use std::sync::{Arc, Mutex};

    use workmate_voice::{Listener, Recording};

    /// The open microphone while the key is held, and Whisper once it has been loaded.
    #[derive(Default)]
    pub struct State {
        pub recording: Mutex<Option<Recording>>,
        pub listener: Mutex<Option<Arc<Listener>>>,
        pub downloading: std::sync::atomic::AtomicBool,
    }
}

#[cfg(not(feature = "voice"))]
mod built {
    #[derive(Default)]
    pub struct State;
}

pub use built::State;

#[cfg(not(feature = "voice"))]
const NOT_BUILT: &str = "This build cannot listen. Rebuild with: cargo build --release -p workmate --features voice";

/// The talk key went down (`true`) or came up (`false`).
pub fn talk(hub: &Arc<Hub>, pressed: bool) {
    if pressed { start(hub) } else { finish(hub) }
    hub.nudge();
}

#[cfg(not(feature = "voice"))]
fn start(hub: &Arc<Hub>) {
    hub.note(NOT_BUILT);
}

#[cfg(not(feature = "voice"))]
fn finish(_: &Arc<Hub>) {}

#[cfg(not(feature = "voice"))]
pub fn download(hub: &Arc<Hub>) {
    hub.note(NOT_BUILT);
}

#[cfg(feature = "voice")]
fn start(hub: &Arc<Hub>) {
    use rune::privacy::{Permission, PermissionStatus, request, status};
    // Talking over the pet stops it: an interruption is part of a conversation.
    hub.hush();
    if !workmate_core::voice::model_ready(&model()) {
        return hub.note(format!(
            "I can't hear you yet: the speech model is not downloaded (about {} MB, once). Open the console, then Setup, then Voice.",
            workmate_core::voice::MODEL_MEGABYTES
        ));
    }
    match status(Permission::Microphone) {
        PermissionStatus::Granted | PermissionStatus::Unsupported => {}
        PermissionStatus::NotDetermined => {
            request(Permission::Microphone, |_| {});
            return hub.note("Allow the microphone when macOS asks, then hold the key again.");
        }
        _ => return hub.note("Workmate is not allowed to use the microphone. Switch it on under System Settings, Privacy & Security, Microphone."),
    }
    let mut recording = lock(&hub.ear.recording);
    if recording.is_some() {
        return;
    }
    match workmate_voice::Recording::start() {
        Ok(started) => {
            *recording = Some(started);
            hub.session().ear = Ear::Listening;
        }
        Err(why) => hub.note(format!("I can't hear you: {why}.")),
    }
}

#[cfg(feature = "voice")]
fn finish(hub: &Arc<Hub>) {
    let Some(recording) = lock(&hub.ear.recording).take() else { return };
    hub.session().ear = Ear::Transcribing;
    let hub = hub.clone();
    std::thread::Builder::new()
        .name("listener".into())
        .spawn(move || {
            let heard = recording.finish().and_then(|samples| match workmate_core::voice::unusable(&samples) {
                Some(why) => Err(why.to_owned()),
                None => listener(&hub)?.transcribe(&samples),
            });
            hub.session().ear = Ear::Idle;
            match heard {
                Ok(Some(text)) => hub.submit_spoken(&text),
                Ok(None) => hub.note("I didn't catch any words."),
                Err(why) => hub.note(why),
            }
            hub.nudge();
        })
        .ok();
}

/// Whisper, loaded on first use and kept.
#[cfg(feature = "voice")]
pub(crate) fn listener(hub: &Hub) -> Result<Arc<workmate_voice::Listener>, String> {
    let mut kept = lock(&hub.ear.listener);
    if let Some(listener) = kept.as_ref() {
        return Ok(listener.clone());
    }
    let listener = Arc::new(workmate_voice::Listener::load(&model())?);
    *kept = Some(listener.clone());
    Ok(listener)
}

/// Fetches the speech model in the background, showing progress in the status line.
#[cfg(feature = "voice")]
pub fn download(hub: &Arc<Hub>) {
    use std::sync::atomic::Ordering;
    if workmate_core::voice::model_ready(&model()) {
        return hub.note("The speech model is already here.");
    }
    if hub.ear.downloading.swap(true, Ordering::SeqCst) {
        return;
    }
    hub.session().ear = Ear::Downloading(0);
    hub.nudge();
    let hub = hub.clone();
    std::thread::Builder::new()
        .name("voice-model".into())
        .spawn(move || {
            let progress = hub.clone();
            let outcome = workmate_voice::download_model(&model(), move |megabytes| {
                progress.session().ear = Ear::Downloading(megabytes);
                progress.nudge();
            });
            hub.ear.downloading.store(false, Ordering::SeqCst);
            hub.session().ear = Ear::Idle;
            match outcome {
                Ok(()) => hub.note("The speech model is ready. Hold the talk key and speak."),
                Err(why) => hub.note(format!("The speech model could not be downloaded: {why}")),
            }
            hub.nudge();
        })
        .ok();
}

pub fn model() -> std::path::PathBuf {
    workmate_core::voice::model_path(&workmate_core::paths::data_dir())
}

#[cfg(feature = "voice")]
fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The words for the status line while the ear is busy.
pub fn status(ear: &Ear) -> Option<String> {
    match ear {
        Ear::Idle => None,
        Ear::Listening => Some("LISTENING".into()),
        Ear::Transcribing => Some("HEARD YOU".into()),
        Ear::Downloading(megabytes) => Some(format!("VOICE MODEL {megabytes}/{} MB", workmate_core::voice::MODEL_MEGABYTES)),
    }
}
