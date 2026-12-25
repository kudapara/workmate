//! Leases: one holder at a time for a shared resource.
//!
//! The single screen, mouse and keyboard cannot be driven by two agents at once without them
//! fighting over clicks. Every computer-use call therefore takes the `screen` lease in the
//! journal (visible to every process, expired automatically if a process dies), waits for the
//! current holder to finish if it is busy, and releases it when the call ends.

use std::path::Path;

use crate::journal::{Journal, Result};

/// The lease every computer-use tool call takes.
pub const SCREEN: &str = "screen";
/// The space of the main (hub) agent when it is not in a space.
pub const HUB_SPACE: &str = "hub";

/// One held lease, as stored in the journal.
#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub name: String,
    pub holder: String,
    pub space_id: Option<String>,
    pub note: String,
    pub acquired_at: i64,
    pub expires_at: i64,
}

/// Who is calling, from the agent's environment: its session id plus this process, so two agent
/// processes with the same env value never look like one holder.
pub fn holder_from_env() -> String {
    let session = std::env::var("WORKMATE_AGENT_SESSION").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "primary".to_owned());
    format!("{}-{}", session.trim(), std::process::id())
}

/// The space the calling agent runs in, from `WORKMATE_SPACE`.
pub fn space_from_env() -> Option<String> {
    std::env::var("WORKMATE_SPACE").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// A human label for who holds a lease, e.g. "Workmate Dev" or "the hub".
pub fn describe_holder(journal: &Journal, lease: &Lease) -> String {
    match lease.space_id.as_deref() {
        None | Some("") | Some(HUB_SPACE) => "the hub".to_owned(),
        Some(id) => journal.space(id).ok().flatten().map(|s| s.name).unwrap_or_else(|| "another space".to_owned()),
    }
}

/// Tries to acquire `name` for `holder`, waiting up to `wait` for the current holder to finish.
/// On success the caller owns it and must call [`release`] or [`renew`] before the TTL. On
/// failure returns a sentence for the model explaining who has it.
pub fn acquire(journal: &Journal, name: &str, holder: &str, space_id: Option<&str>, note: &str, ttl_ms: i64, wait: std::time::Duration) -> std::result::Result<(), String> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let now = crate::now_ms();
        match journal.acquire_lease(name, holder, space_id, note, ttl_ms, now) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) => return Err(format!("could not reach the lease store: {e}")),
        }
        let Some(lease) = journal.lease(name, now).map_err(|e| e.to_string())? else {
            continue; // it was just released
        };
        if std::time::Instant::now() >= deadline {
            let who = describe_holder(journal, &lease);
            return Err(format!(
                "The screen is busy: {who} is using it{} right now. Do not act on the screen at the same time; try again in a little while or do other work first.",
                if lease.note.trim().is_empty() { String::new() } else { format!(" ({})", lease.note.trim()) }
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Extends a lease this holder still owns.
pub fn renew(journal: &Journal, name: &str, holder: &str, ttl_ms: i64) -> Result<bool> {
    journal.renew_lease(name, holder, ttl_ms, crate::now_ms())
}

/// Releases a lease if this holder owns it.
pub fn release(journal: &Journal, name: &str, holder: &str) -> Result<bool> {
    journal.release_lease(name, holder)
}

/// Opens the journal at `path` for lease work, if it exists.
pub fn open_store(path: &Path) -> Option<Journal> {
    Journal::open(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_second_holder_waits_and_is_told_who_has_the_screen() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        acquire(&j, SCREEN, "a", Some(&dev.id), "operate", 5_000, Duration::from_millis(0)).unwrap();
        let busy = acquire(&j, SCREEN, "b", None, "", 5_000, Duration::from_millis(260)).unwrap_err();
        assert!(busy.contains("The screen is busy: Workmate Dev is using it (operate)"), "{busy}");
        // The same holder may re-enter freely.
        acquire(&j, SCREEN, "a", Some(&dev.id), "click", 5_000, Duration::from_millis(0)).unwrap();
        assert!(release(&j, SCREEN, "a").unwrap());
        acquire(&j, SCREEN, "b", None, "", 5_000, Duration::from_millis(0)).unwrap();
        let hub = j.lease(SCREEN, crate::now_ms()).unwrap().unwrap();
        assert_eq!(describe_holder(&j, &hub), "the hub");
    }

    #[test]
    fn a_queued_holder_gets_the_lease_once_it_is_released() {
        let path = std::env::temp_dir().join(format!("workmate-lease-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let a = Journal::open(&path).unwrap();
        let b = Journal::open(&path).unwrap();
        acquire(&a, SCREEN, "a", None, "", 5_000, Duration::from_millis(0)).unwrap();
        let releaser = path.clone();
        let t = std::thread::spawn(move || {
            let other = Journal::open(&releaser).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            release(&other, SCREEN, "a").unwrap();
        });
        acquire(&b, SCREEN, "b", None, "", 5_000, Duration::from_millis(2_000)).unwrap();
        t.join().unwrap();
        assert_eq!(b.lease(SCREEN, crate::now_ms()).unwrap().unwrap().holder, "b");
        assert!(renew(&b, SCREEN, "b", 5_000).unwrap());
        assert!(release(&b, SCREEN, "b").unwrap());
        let _ = std::fs::remove_file(&path);
    }

}
