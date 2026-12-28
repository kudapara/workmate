//! Leases: one holder at a time for a shared resource.
//!
//! The single screen, mouse and keyboard cannot be driven by two agents at once without them
//! fighting over clicks. Every computer-use call therefore takes the `screen` lease in the
//! journal (visible to every process), waiting for the current holder to finish if it is busy.
//!
//! A lease is short ([`TTL_MS`]) and kept alive by a heartbeat for as long as the call runs
//! ([`hold`]), so it never runs out under a slow call and a holder that dies frees the screen
//! within seconds, not minutes. When the call ends the holder keeps the lease for a short grace
//! period ([`GRACE_MS`]) and may re-enter it: an agent that reads a window and then clicks in it
//! is not interleaved with another agent between the two calls.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::journal::{Journal, Result};

/// How long a lease lasts without a heartbeat. A holder that dies frees the screen this soon.
pub const TTL_MS: i64 = 15_000;
/// How often a running call renews its lease. Several beats fit in one TTL, so a slow write or
/// a missed beat does not lose it.
pub const BEAT_MS: u64 = 4_000;
/// How long the holder keeps the lease after a call ends, to make its next call in peace.
pub const GRACE_MS: i64 = 10_000;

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

fn locked(store: &Mutex<Journal>) -> std::sync::MutexGuard<'_, Journal> {
    store.lock().unwrap_or_else(|p| p.into_inner())
}

/// Tries to acquire `name` for `holder`, waiting up to `wait` for the current holder to finish.
/// `cancelled` is asked on every round: a call the user stopped must not get the screen later
/// and act on it. On failure returns a sentence for the model explaining why.
#[allow(clippy::too_many_arguments)]
pub fn acquire(store: &Mutex<Journal>, name: &str, holder: &str, space_id: Option<&str>, note: &str, ttl_ms: i64, wait: Duration, cancelled: &dyn Fn() -> bool) -> std::result::Result<(), String> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if cancelled() {
            return Err("Stopped: the user cancelled.".to_owned());
        }
        let now = crate::now_ms();
        // The store is locked per round, not for the whole wait, so other threads can use it.
        let lease = {
            let journal = locked(store);
            match journal.acquire_lease(name, holder, space_id, note, ttl_ms, now) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e) => return Err(format!("Could not reach the lease store, so the screen was left alone: {e}")),
            }
            journal.lease(name, now).map_err(|e| e.to_string())?.map(|lease| (describe_holder(&journal, &lease), lease))
        };
        if let Some((who, lease)) = lease {
            if std::time::Instant::now() >= deadline {
                return Err(format!(
                    "The screen is busy: {who} is using it{} right now. Do not act on the screen at the same time; try again in a little while or do other work first.",
                    if lease.note.trim().is_empty() { String::new() } else { format!(" ({})", lease.note.trim()) }
                ));
            }
        }
        // Either still held, or released between the two reads: look again shortly.
        std::thread::sleep(Duration::from_millis(120));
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

/// The journal at `path` for lease work, opened once per process and shared. `Ok(None)` when
/// there is no journal file at all (a bare server run, with nothing to coordinate through). A
/// journal that exists but cannot be opened is an error: it is most likely busy, which is
/// exactly when another agent may be using the screen.
pub fn store(path: &Path) -> std::result::Result<Option<Arc<Mutex<Journal>>>, String> {
    static STORES: Mutex<Option<HashMap<PathBuf, Arc<Mutex<Journal>>>>> = Mutex::new(None);
    let mut stores = STORES.lock().unwrap_or_else(|p| p.into_inner());
    let stores = stores.get_or_insert_with(HashMap::new);
    if let Some(store) = stores.get(path) {
        return Ok(Some(store.clone()));
    }
    if !path.is_file() {
        return Ok(None);
    }
    let journal = Journal::open(path).map_err(|e| format!("Could not open the journal to check who has the screen, so the screen was left alone: {e}"))?;
    let store = Arc::new(Mutex::new(journal));
    stores.insert(path.to_owned(), store.clone());
    Ok(Some(store))
}

/// A lease held for the length of one call: renewed by a heartbeat thread while the call runs,
/// and handed over to the grace period when it is dropped.
pub struct Held {
    store: Arc<Mutex<Journal>>,
    name: String,
    holder: String,
    grace_ms: i64,
    stop: Arc<AtomicBool>,
    beat: Option<std::thread::JoinHandle<()>>,
}

/// Acquires `name` (see [`acquire`]) and keeps it alive until the returned guard is dropped.
#[allow(clippy::too_many_arguments)]
pub fn hold(store: Arc<Mutex<Journal>>, name: &str, holder: &str, space_id: Option<&str>, note: &str, wait: Duration, cancelled: &dyn Fn() -> bool) -> std::result::Result<Held, String> {
    hold_with(store, name, holder, space_id, note, wait, cancelled, TTL_MS, BEAT_MS, GRACE_MS)
}

#[allow(clippy::too_many_arguments)]
fn hold_with(store: Arc<Mutex<Journal>>, name: &str, holder: &str, space_id: Option<&str>, note: &str, wait: Duration, cancelled: &dyn Fn() -> bool, ttl_ms: i64, beat_ms: u64, grace_ms: i64) -> std::result::Result<Held, String> {
    acquire(&store, name, holder, space_id, note, ttl_ms, wait, cancelled)?;
    let stop = Arc::new(AtomicBool::new(false));
    let beat = {
        let (store, stop) = (store.clone(), stop.clone());
        let (name, holder, space_id, note) = (name.to_owned(), holder.to_owned(), space_id.map(str::to_owned), note.to_owned());
        std::thread::Builder::new().name("lease-heartbeat".into()).spawn(move || {
            let mut since_beat = 0u64;
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
                since_beat += 50;
                if since_beat < beat_ms {
                    continue;
                }
                since_beat = 0;
                // Taken again rather than renewed: if a clock change made it look expired and
                // nobody else took it, it is still this holder's.
                match locked(&store).acquire_lease(&name, &holder, space_id.as_deref(), &note, ttl_ms, crate::now_ms()) {
                    Ok(true) => {}
                    Ok(false) => eprintln!("workmate: the {name} lease was taken by another holder while {holder} was still using it"),
                    Err(e) => eprintln!("workmate: could not renew the {name} lease: {e}"),
                }
            }
        })
    };
    Ok(Held { store, name: name.to_owned(), holder: holder.to_owned(), grace_ms, stop, beat: beat.ok() })
}

impl Drop for Held {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(beat) = self.beat.take() {
            let _ = beat.join();
        }
        // Shortened to the grace period rather than deleted, so this holder's next call finds
        // the screen as it left it. A busy database is tried again; if it stays busy the lease
        // still runs out by itself within its TTL.
        for attempt in 0..3 {
            let outcome = if self.grace_ms > 0 {
                renew(&locked(&self.store), &self.name, &self.holder, self.grace_ms)
            } else {
                release(&locked(&self.store), &self.name, &self.holder)
            };
            match outcome {
                Ok(_) => return,
                Err(e) if attempt == 2 => eprintln!("workmate: could not hand back the {} lease (it expires by itself): {e}", self.name),
                Err(_) => std::thread::sleep(Duration::from_millis(150)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> bool {
        false
    }

    #[test]
    fn a_second_holder_waits_and_is_told_who_has_the_screen() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        let j = Mutex::new(j);
        acquire(&j, SCREEN, "a", Some(&dev.id), "operate", 5_000, Duration::from_millis(0), &never).unwrap();
        let busy = acquire(&j, SCREEN, "b", None, "", 5_000, Duration::from_millis(260), &never).unwrap_err();
        assert!(busy.contains("The screen is busy: Workmate Dev is using it (operate)"), "{busy}");
        // The same holder may re-enter freely.
        acquire(&j, SCREEN, "a", Some(&dev.id), "click", 5_000, Duration::from_millis(0), &never).unwrap();
        assert!(release(&locked(&j), SCREEN, "a").unwrap());
        acquire(&j, SCREEN, "b", None, "", 5_000, Duration::from_millis(0), &never).unwrap();
        let hub = locked(&j).lease(SCREEN, crate::now_ms()).unwrap().unwrap();
        assert_eq!(describe_holder(&locked(&j), &hub), "the hub");
    }

    #[test]
    fn a_queued_holder_gets_the_lease_once_it_is_released() {
        let path = std::env::temp_dir().join(format!("workmate-lease-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let a = Mutex::new(Journal::open(&path).unwrap());
        let b = Mutex::new(Journal::open(&path).unwrap());
        acquire(&a, SCREEN, "a", None, "", 5_000, Duration::from_millis(0), &never).unwrap();
        let releaser = path.clone();
        let t = std::thread::spawn(move || {
            let other = Journal::open(&releaser).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            release(&other, SCREEN, "a").unwrap();
        });
        acquire(&b, SCREEN, "b", None, "", 5_000, Duration::from_millis(2_000), &never).unwrap();
        t.join().unwrap();
        assert_eq!(locked(&b).lease(SCREEN, crate::now_ms()).unwrap().unwrap().holder, "b");
        assert!(renew(&locked(&b), SCREEN, "b", 5_000).unwrap());
        assert!(release(&locked(&b), SCREEN, "b").unwrap());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_cancelled_wait_never_gets_the_screen() {
        let j = Mutex::new(Journal::in_memory().unwrap());
        acquire(&j, SCREEN, "a", None, "operate", 5_000, Duration::from_millis(0), &never).unwrap();
        // The user stops b's call while it waits; a then lets go. b must not take the screen.
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let cancelled = || asked.fetch_add(1, Ordering::SeqCst) >= 2;
        let started = std::time::Instant::now();
        let stopped = acquire(&j, SCREEN, "b", None, "click", 5_000, Duration::from_secs(20), &cancelled).unwrap_err();
        assert!(stopped.contains("cancelled"), "{stopped}");
        assert!(started.elapsed() < Duration::from_secs(5), "the wait ended when it was cancelled");
        assert_eq!(locked(&j).lease(SCREEN, crate::now_ms()).unwrap().unwrap().holder, "a");
    }

    #[test]
    fn a_held_lease_outlives_its_ttl_and_then_keeps_a_grace_period() {
        let j = Arc::new(Mutex::new(Journal::in_memory().unwrap()));
        // A 200 ms lease renewed every 50 ms, held for well over 200 ms.
        let held = hold_with(j.clone(), SCREEN, "a", None, "judge_screen", Duration::from_millis(0), &never, 200, 50, 300).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let busy = acquire(&j, SCREEN, "b", None, "", 200, Duration::from_millis(0), &never).unwrap_err();
        assert!(busy.contains("The screen is busy"), "the heartbeat kept it: {busy}");
        drop(held);
        // During the grace period the same holder re-enters; another holder waits it out.
        assert!(acquire(&j, SCREEN, "b", None, "", 200, Duration::from_millis(0), &never).is_err(), "still a's during the grace period");
        acquire(&j, SCREEN, "a", None, "click", 200, Duration::from_millis(0), &never).unwrap();
        assert!(release(&locked(&j), SCREEN, "a").unwrap());
        // Without a heartbeat (a holder that died) the lease runs out by itself.
        acquire(&j, SCREEN, "a", None, "operate", 200, Duration::from_millis(0), &never).unwrap();
        acquire(&j, SCREEN, "b", None, "", 200, Duration::from_millis(2_000), &never).unwrap();
    }

    #[test]
    fn a_missing_journal_is_no_store_but_a_broken_one_is_an_error() {
        let dir = std::env::temp_dir().join(format!("workmate-lease-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(store(&dir.join("absent.sqlite")).unwrap().is_none());
        let broken = dir.join("broken.sqlite");
        std::fs::write(&broken, "this is not a database, and is long enough to be read as a header").unwrap();
        assert!(store(&broken).is_err(), "a journal that cannot be opened must not read as 'no journal'");
        let good = dir.join("journal.sqlite");
        drop(Journal::open(&good).unwrap());
        let first = store(&good).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &store(&good).unwrap().unwrap()), "opened once and shared");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
