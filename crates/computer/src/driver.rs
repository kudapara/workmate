//! The seam between Workmate's screen logic and whatever reads and operates the screen.
//!
//! Everything this crate does to a window goes through [`Driver`]: the tools of the Cua driver,
//! which are the same on macOS, Windows and Linux. Nothing here or above it calls a platform's
//! accessibility or capture API, so the logic (settling, read-back, finding controls, the
//! operating loop) is one piece of code for all three, and runs in tests against a made-up app
//! with no desktop at all.

use serde_json::Value;

/// A picture as the driver returns it.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub mime: String,
    pub base64: String,
}

/// What the driver itself observed of an action, when it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The app showed the effect: a value read back, a window that changed.
    Confirmed,
    Partial,
    /// Sent, and the driver could not tell what came of it.
    Unverifiable,
    /// Sent, and the driver saw nothing come of it.
    SuspectedNoop,
    /// Not sent.
    Refused,
}

impl Effect {
    pub fn word(self) -> &'static str {
        match self {
            Effect::Confirmed => "confirmed",
            Effect::Partial => "partial",
            Effect::Unverifiable => "unverifiable",
            Effect::SuspectedNoop => "suspected_noop",
            Effect::Refused => "refused",
        }
    }

    pub fn from_word(word: &str) -> Option<Effect> {
        [
            Effect::Confirmed,
            Effect::Partial,
            Effect::Unverifiable,
            Effect::SuspectedNoop,
            Effect::Refused,
        ]
        .into_iter()
        .find(|effect| effect.word() == word)
    }
}

/// One answer from the driver.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub images: Vec<Picture>,
    /// The structured part of the answer, when there is one.
    pub structured: Option<Value>,
    pub is_error: bool,
    pub effect: Option<Effect>,
    /// What the driver's own evidence for the effect says, in its words.
    pub evidence: Vec<String>,
}

impl Reply {
    pub fn said(text: impl Into<String>) -> Reply {
        Reply {
            text: text.into(),
            ..Reply::default()
        }
    }

    pub fn refused(text: impl Into<String>) -> Reply {
        Reply {
            text: text.into(),
            is_error: true,
            ..Reply::default()
        }
    }
}

pub trait Driver: Send + Sync {
    /// The driver's own declarations of its tools (name, description, schema, annotations).
    fn tools(&self) -> Result<Vec<Value>, String>;
    /// A call that belongs to no session: listing windows, checking permissions.
    fn ask(&self, name: &str, args: &Value) -> Result<Reply, String>;
    /// A call in this server's session (see `in_session`): reading a window and acting in it.
    fn act(&self, name: &str, args: &Value) -> Result<Reply, String>;
}
