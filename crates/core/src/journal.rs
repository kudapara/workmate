//! The journal: one local SQLite timeline for everything Workmate knows.
//!
//! Every entry has a globally unique, time-sortable id plus created/updated/deleted timestamps, so
//! a later sync layer can merge two machines' journals without a schema migration. Deletes are
//! soft (`deleted_at`) for the same reason.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, OptionalExtension, params};

/// What an entry is. Stored as its lowercase name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A quick thought to keep.
    Note,
    /// A note pinned on screen until dismissed.
    Sticky,
    /// Something to do; `done` tracks completion.
    Todo,
    /// A finished or abandoned focus session; `meta` holds minutes and outcome.
    Focus,
    /// Something the user asked the pet (text or voice).
    Ask,
    /// What the pet answered.
    Reply,
    /// A tool the agent ran on the machine; `meta` holds the tool name and verdict.
    Action,
    /// A piece of work an agent finished: a turn that used tools, or a delegated worker's task.
    /// `body` is one line on what was done; `meta` holds the rest (see [`crate::worklog`]).
    Work,
}

impl Kind {
    pub const ALL: [Kind; 8] = [Kind::Note, Kind::Sticky, Kind::Todo, Kind::Focus, Kind::Ask, Kind::Reply, Kind::Action, Kind::Work];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Note => "note",
            Kind::Sticky => "sticky",
            Kind::Todo => "todo",
            Kind::Focus => "focus",
            Kind::Ask => "ask",
            Kind::Reply => "reply",
            Kind::Action => "action",
            Kind::Work => "work",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// One row of the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub body: String,
    /// Free-form JSON for kind-specific details.
    pub meta: serde_json::Value,
    pub done: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A request left for the running app by another process (the MCP server the agent talks to).
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: i64,
    pub action: String,
    pub payload: serde_json::Value,
}

/// A delegated task: asked for by an agent's MCP tool, picked up and run by the app as a child
/// agent, and completed with the child's final report and receipt. Stored in the journal so the
/// agent process and the app can hand work between them durably.
#[derive(Clone, Debug, PartialEq)]
pub struct Delegation {
    pub id: String,
    pub parent_id: String,
    pub goal: String,
    pub context: String,
    pub role: String,
    /// Path of the isolated git worktree, when one was made for this child.
    pub worktree: Option<String>,
    /// `requested`, `running`, `done`, `failed` or `cancelled`.
    pub status: String,
    pub result: String,
    pub error: String,
    /// Runtime-built receipt of the child's tool calls.
    pub receipt: String,
    pub child_session: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug)]
pub struct JournalError(pub String);

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "journal: {}", self.0)
    }
}
impl std::error::Error for JournalError {}
impl From<rusqlite::Error> for JournalError {
    fn from(e: rusqlite::Error) -> Self {
        JournalError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, JournalError>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entries (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    body       TEXT NOT NULL,
    meta       TEXT NOT NULL DEFAULT '{}',
    done       INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS entries_created ON entries(created_at);
CREATE INDEX IF NOT EXISTS entries_kind ON entries(kind, created_at);
CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(body, content='entries', content_rowid='rowid');
CREATE TRIGGER IF NOT EXISTS entries_ai AFTER INSERT ON entries BEGIN
    INSERT INTO entries_fts(rowid, body) VALUES (new.rowid, new.body);
END;
CREATE TRIGGER IF NOT EXISTS entries_ad AFTER DELETE ON entries BEGIN
    INSERT INTO entries_fts(entries_fts, rowid, body) VALUES ('delete', old.rowid, old.body);
END;
CREATE TRIGGER IF NOT EXISTS entries_au AFTER UPDATE OF body ON entries BEGIN
    INSERT INTO entries_fts(entries_fts, rowid, body) VALUES ('delete', old.rowid, old.body);
    INSERT INTO entries_fts(rowid, body) VALUES (new.rowid, new.body);
END;
CREATE TABLE IF NOT EXISTS requests (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    action     TEXT NOT NULL,
    payload    TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS delegations (
    id            TEXT PRIMARY KEY,
    parent_id     TEXT NOT NULL,
    goal          TEXT NOT NULL,
    context       TEXT NOT NULL DEFAULT '',
    role          TEXT NOT NULL DEFAULT '',
    worktree      TEXT,
    status        TEXT NOT NULL DEFAULT 'requested',
    result        TEXT NOT NULL DEFAULT '',
    error         TEXT NOT NULL DEFAULT '',
    receipt       TEXT NOT NULL DEFAULT '',
    child_session TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS delegations_status ON delegations(status, created_at);
";

/// A time-sortable unique id: 12 hex digits of milliseconds, then 16 of per-process randomness.
fn new_id(now_ms: i64) -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    format!("{:012x}{:016x}", now_ms.max(0), hasher.finish())
}

/// Turns free text into a safe FTS5 query: each word quoted, the last one a prefix match.
fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    let last = words.len().checked_sub(1)?;
    Some(
        words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == last { format!("\"{w}\"*") } else { format!("\"{w}\"") })
            .collect::<Vec<_>>()
            .join(" "),
    )
}

pub struct Journal {
    conn: Connection,
}

const COLUMNS: &str = "id, kind, body, meta, done, created_at, updated_at";

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let kind: String = row.get(1)?;
    let meta: String = row.get(3)?;
    Ok(Entry {
        id: row.get(0)?,
        kind: Kind::parse(&kind).unwrap_or(Kind::Note),
        body: row.get(2)?,
        meta: serde_json::from_str(&meta).unwrap_or(serde_json::Value::Null),
        done: row.get::<_, i64>(4)? != 0,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

impl Journal {
    /// Opens (creating if needed) the journal at `path`.
    pub fn open(path: &Path) -> Result<Journal> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| JournalError(e.to_string()))?;
        }
        Self::init(Connection::open(path)?)
    }

    /// An in-memory journal, for tests and previews.
    pub fn in_memory() -> Result<Journal> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Journal> {
        // WAL lets the app and the agent's MCP process read and write the same file safely.
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Journal { conn })
    }

    /// Appends an entry stamped `now_ms` and returns it.
    pub fn add(&self, kind: Kind, body: &str, meta: serde_json::Value, now_ms: i64) -> Result<Entry> {
        let entry = Entry {
            id: new_id(now_ms),
            kind,
            body: body.trim().to_owned(),
            meta,
            done: false,
            created_at: now_ms,
            updated_at: now_ms,
        };
        self.conn.execute(
            "INSERT INTO entries (id, kind, body, meta, done, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)",
            params![entry.id, kind.as_str(), entry.body, entry.meta.to_string(), now_ms],
        )?;
        Ok(entry)
    }

    pub fn get(&self, id: &str) -> Result<Option<Entry>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {COLUMNS} FROM entries WHERE id = ?1 AND deleted_at IS NULL"), [id], row_to_entry)
            .optional()?)
    }

    /// Marks an entry done or not done. Returns whether it existed.
    pub fn set_done(&self, id: &str, done: bool, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE entries SET done = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, done as i64, now_ms],
        )? > 0)
    }

    /// Replaces an entry's words and details, keeping its place in the timeline. Returns whether
    /// it existed.
    pub fn rewrite(&self, id: &str, body: &str, meta: serde_json::Value, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE entries SET body = ?2, meta = ?3, updated_at = ?4 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, body.trim(), meta.to_string(), now_ms],
        )? > 0)
    }

    /// How many entries of one kind were created after `after_ms`.
    pub fn count_since(&self, kind: Kind, after_ms: i64) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE deleted_at IS NULL AND kind = ?1 AND created_at > ?2",
            params![kind.as_str(), after_ms],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Soft-deletes an entry. Returns whether it existed.
    pub fn delete(&self, id: &str, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE entries SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now_ms],
        )? > 0)
    }

    fn query(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(args, row_to_entry)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The newest `limit` entries, newest first.
    pub fn recent(&self, limit: usize) -> Result<Vec<Entry>> {
        self.query(
            &format!("SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT ?1"),
            [limit as i64],
        )
    }

    /// Entries created in `[from_ms, to_ms)`, oldest first.
    pub fn between(&self, from_ms: i64, to_ms: i64) -> Result<Vec<Entry>> {
        self.query(
            &format!(
                "SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL AND created_at >= ?1 AND created_at < ?2 \
                 ORDER BY created_at, id"
            ),
            [from_ms, to_ms],
        )
    }

    /// Entries of one kind, newest first. `open_only` keeps just the ones not marked done.
    pub fn of_kind(&self, kind: Kind, open_only: bool, limit: usize) -> Result<Vec<Entry>> {
        self.query(
            &format!(
                "SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL AND kind = ?1 AND (?2 = 0 OR done = 0) \
                 ORDER BY created_at DESC, id DESC LIMIT ?3"
            ),
            params![kind.as_str(), open_only as i64, limit as i64],
        )
    }

    /// Full-text search over entry bodies, best match first. Empty text returns nothing.
    pub fn search(&self, text: &str, limit: usize) -> Result<Vec<Entry>> {
        let Some(query) = fts_query(text) else { return Ok(Vec::new()) };
        self.query(
            "SELECT e.id, e.kind, e.body, e.meta, e.done, e.created_at, e.updated_at \
             FROM entries_fts f JOIN entries e ON e.rowid = f.rowid \
             WHERE entries_fts MATCH ?1 AND e.deleted_at IS NULL ORDER BY bm25(entries_fts), e.created_at DESC LIMIT ?2",
            params![query, limit as i64],
        )
    }

    /// Leaves a request for the running app (used by the MCP process).
    pub fn push_request(&self, action: &str, payload: serde_json::Value, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO requests (action, payload, created_at) VALUES (?1, ?2, ?3)",
            params![action, payload.to_string(), now_ms],
        )?;
        Ok(())
    }

    /// Takes every pending request, oldest first, removing them.
    pub fn take_requests(&self) -> Result<Vec<Request>> {
        let mut stmt = self.conn.prepare("DELETE FROM requests RETURNING id, action, payload")?;
        let rows = stmt.query_map([], |row| {
            let payload: String = row.get(2)?;
            Ok(Request {
                id: row.get(0)?,
                action: row.get(1)?,
                payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
            })
        })?;
        let mut requests = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        requests.sort_by_key(|r| r.id);
        Ok(requests)
    }

    /// Records a delegated task for the running app to pick up. `worktree` asks for an isolated
    /// git worktree for the worker. Returns its id.
    pub fn add_delegation(&self, parent_id: &str, goal: &str, context: &str, role: &str, worktree: bool, now_ms: i64) -> Result<String> {
        let id = new_id(now_ms);
        self.conn.execute(
            "INSERT INTO delegations (id, parent_id, goal, context, role, worktree, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'requested', ?7, ?7)",
            params![id, parent_id, goal.trim(), context.trim(), role.trim(), if worktree { Some("requested") } else { None }, now_ms],
        )?;
        Ok(id)
    }

    fn row_to_delegation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Delegation> {
        Ok(Delegation {
            id: row.get(0)?,
            parent_id: row.get(1)?,
            goal: row.get(2)?,
            context: row.get(3)?,
            role: row.get(4)?,
            worktree: row.get(5)?,
            status: row.get(6)?,
            result: row.get(7)?,
            error: row.get(8)?,
            receipt: row.get(9)?,
            child_session: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        })
    }

    const DELEGATION_COLUMNS: &'static str = "id, parent_id, goal, context, role, worktree, status, result, error, receipt, child_session, created_at, updated_at";

    /// Gets a delegation by id.
    pub fn get_delegation(&self, id: &str) -> Result<Option<Delegation>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {} FROM delegations WHERE id = ?1", Self::DELEGATION_COLUMNS), [id], Self::row_to_delegation)
            .optional()?)
    }

    /// Delegations still waiting for the app to start them, oldest first.
    pub fn requested_delegations(&self) -> Result<Vec<Delegation>> {
        let mut stmt = self.conn.prepare(&format!("SELECT {} FROM delegations WHERE status = 'requested' ORDER BY created_at, id", Self::DELEGATION_COLUMNS))?;
        let rows = stmt.query_map([], Self::row_to_delegation)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Claims a requested delegation so only one worker starts it. False if it was already taken.
    pub fn claim_delegation(&self, id: &str, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute("UPDATE delegations SET status = 'running', updated_at = ?2 WHERE id = ?1 AND status = 'requested'", params![id, now_ms])? > 0)
    }

    /// Records the isolated worktree made for a child, if any.
    pub fn set_delegation_worktree(&self, id: &str, worktree: &str, now_ms: i64) -> Result<()> {
        self.conn.execute("UPDATE delegations SET worktree = ?2, updated_at = ?3 WHERE id = ?1", params![id, worktree, now_ms])?;
        Ok(())
    }

    /// Finishes a delegation with its final report or error.
    pub fn finish_delegation(&self, id: &str, status: &str, result: &str, error: &str, receipt: &str, child_session: Option<&str>, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE delegations SET status = ?2, result = ?3, error = ?4, receipt = ?5, child_session = COALESCE(?6, child_session), updated_at = ?7 WHERE id = ?1",
            params![id, status, result, error, receipt, child_session, now_ms],
        )?;
        Ok(())
    }

    /// Closes every delegation still requested or running, as cancelled with `why`. Their
    /// workers live in the app's memory, so none survives a restart: left open they would count
    /// against the limit for ever, and a waiting request would start unasked at the next launch.
    /// Returns how many were closed.
    pub fn abandon_delegations(&self, why: &str, now_ms: i64) -> Result<usize> {
        Ok(self.conn.execute("UPDATE delegations SET status = 'cancelled', error = ?1, updated_at = ?2 WHERE status IN ('requested', 'running')", params![why, now_ms])?)
    }

    /// How many delegations are requested or running right now.
    pub fn active_delegations(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM delegations WHERE status IN ('requested', 'running')", [], |row| row.get(0))?;
        Ok(count as usize)
    }
}

/// A short plain-text digest of entries, for the pet to say or the agent to read.
pub fn digest(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return "Nothing logged yet.".to_owned();
    }
    let count = |k: Kind| entries.iter().filter(|e| e.kind == k).count();
    let focus_minutes: i64 = entries
        .iter()
        .filter(|e| e.kind == Kind::Focus)
        .filter_map(|e| e.meta.get("minutes").and_then(|m| m.as_i64()))
        .sum();
    let mut parts = Vec::new();
    if count(Kind::Focus) > 0 {
        parts.push(format!("{} focus session(s), {} min", count(Kind::Focus), focus_minutes));
    }
    for (kind, label) in [(Kind::Note, "note(s)"), (Kind::Todo, "todo(s)"), (Kind::Sticky, "sticky(ies)"), (Kind::Ask, "question(s)"), (Kind::Action, "agent action(s)"), (Kind::Work, "piece(s) of work")] {
        if count(kind) > 0 {
            parts.push(format!("{} {label}", count(kind)));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entries_round_trip_and_sort_newest_first() {
        let j = Journal::in_memory().unwrap();
        let a = j.add(Kind::Note, "  API key rotates Friday ", json!({}), 1_000).unwrap();
        let b = j.add(Kind::Todo, "call Sam", json!({"due": "15:00"}), 2_000).unwrap();
        assert_eq!(a.body, "API key rotates Friday");
        let recent = j.recent(10).unwrap();
        assert_eq!(recent.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec![b.id.as_str(), a.id.as_str()]);
        assert_eq!(recent[0].meta["due"], "15:00");
        assert_eq!(j.get(&a.id).unwrap().unwrap(), a);
    }

    #[test]
    fn search_matches_words_and_prefixes_and_ignores_punctuation() {
        let j = Journal::in_memory().unwrap();
        j.add(Kind::Note, "API key rotates Friday", json!({}), 1).unwrap();
        j.add(Kind::Note, "Lunch with the auth team", json!({}), 2).unwrap();
        assert_eq!(j.search("api key", 5).unwrap().len(), 1);
        assert_eq!(j.search("rotat", 5).unwrap().len(), 1, "last word is a prefix");
        assert_eq!(j.search("\"auth\" OR (", 5).unwrap().len(), 0, "quotes and operators are plain text");
        assert_eq!(j.search("auth", 5).unwrap()[0].body, "Lunch with the auth team");
        assert!(j.search("   ", 5).unwrap().is_empty());
    }

    #[test]
    fn deleted_entries_disappear_from_every_read() {
        let j = Journal::in_memory().unwrap();
        let e = j.add(Kind::Sticky, "stand up at ten", json!({}), 5).unwrap();
        assert!(j.delete(&e.id, 6).unwrap());
        assert!(!j.delete(&e.id, 7).unwrap());
        assert!(j.recent(5).unwrap().is_empty());
        assert!(j.search("stand", 5).unwrap().is_empty());
        assert!(j.get(&e.id).unwrap().is_none());
    }

    #[test]
    fn open_todos_exclude_done_ones() {
        let j = Journal::in_memory().unwrap();
        let a = j.add(Kind::Todo, "one", json!({}), 1).unwrap();
        j.add(Kind::Todo, "two", json!({}), 2).unwrap();
        assert!(j.set_done(&a.id, true, 3).unwrap());
        assert_eq!(j.of_kind(Kind::Todo, true, 10).unwrap().len(), 1);
        assert_eq!(j.of_kind(Kind::Todo, false, 10).unwrap().len(), 2);
    }

    #[test]
    fn between_is_half_open_and_oldest_first() {
        let j = Journal::in_memory().unwrap();
        for t in [10, 20, 30] {
            j.add(Kind::Note, &format!("n{t}"), json!({}), t).unwrap();
        }
        let got: Vec<String> = j.between(10, 30).unwrap().into_iter().map(|e| e.body).collect();
        assert_eq!(got, vec!["n10", "n20"]);
    }

    #[test]
    fn requests_are_taken_once_in_order() {
        let j = Journal::in_memory().unwrap();
        j.push_request("pomodoro_start", json!({"minutes": 25}), 1).unwrap();
        j.push_request("sticky_add", json!({"text": "x"}), 2).unwrap();
        let taken = j.take_requests().unwrap();
        assert_eq!(taken.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(), vec!["pomodoro_start", "sticky_add"]);
        assert_eq!(taken[0].payload["minutes"], 25);
        assert!(j.take_requests().unwrap().is_empty());
    }

    #[test]
    fn delegations_move_from_requested_to_finished_once() {
        let j = Journal::in_memory().unwrap();
        let a = j.add_delegation("parent-1", "  Fix the build ", "error in main.rs", "coder", false, 100).unwrap();
        let b = j.add_delegation("parent-1", "Review the PR", "", "", false, 200).unwrap();
        let requested = j.requested_delegations().unwrap();
        assert_eq!(requested.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec![a.as_str(), b.as_str()]);
        assert_eq!(requested[0].goal, "Fix the build");
        assert_eq!(requested[0].context, "error in main.rs");
        assert_eq!(j.active_delegations().unwrap(), 2);
        assert!(j.claim_delegation(&a, 300).unwrap());
        assert!(!j.claim_delegation(&a, 301).unwrap(), "claimed once");
        assert_eq!(j.requested_delegations().unwrap().len(), 1);
        assert_eq!(j.get_delegation(&a).unwrap().unwrap().status, "running");
        j.set_delegation_worktree(&a, "/tmp/wt/a", 310).unwrap();
        j.finish_delegation(&a, "done", "Fixed the build.", "", "Receipt: 1 command", Some("child-a"), 400).unwrap();
        let got = j.get_delegation(&a).unwrap().unwrap();
        assert_eq!(got.status, "done");
        assert_eq!(got.result, "Fixed the build.");
        assert_eq!(got.receipt, "Receipt: 1 command");
        assert_eq!(got.child_session.as_deref(), Some("child-a"));
        assert_eq!(got.worktree.as_deref(), Some("/tmp/wt/a"));
        assert_eq!(j.active_delegations().unwrap(), 1);
        j.finish_delegation(&b, "failed", "", "no model", "", None, 500).unwrap();
        assert_eq!(j.get_delegation(&b).unwrap().unwrap().error, "no model");
        assert_eq!(j.active_delegations().unwrap(), 0);
        assert_eq!(j.get_delegation("missing").unwrap(), None);
        // What is still open when the app stops or starts is closed, and finished work is left alone.
        let open = j.add_delegation("parent-1", "Left running", "", "", false, 550).unwrap();
        j.claim_delegation(&open, 551).unwrap();
        let waiting = j.add_delegation("parent-1", "Never started", "", "", false, 552).unwrap();
        assert_eq!(j.abandon_delegations("Workmate was restarted.", 560).unwrap(), 2);
        assert_eq!(j.active_delegations().unwrap(), 0);
        assert!(j.requested_delegations().unwrap().is_empty());
        let closed = j.get_delegation(&waiting).unwrap().unwrap();
        assert_eq!((closed.status.as_str(), closed.error.as_str()), ("cancelled", "Workmate was restarted."));
        assert_eq!(j.get_delegation(&a).unwrap().unwrap().status, "done");
        let c = j.add_delegation("parent-1", "Isolate me", "", "", true, 600).unwrap();
        assert_eq!(j.get_delegation(&c).unwrap().unwrap().worktree.as_deref(), Some("requested"));
        assert_eq!(j.get_delegation(&c).unwrap().unwrap().status, "requested");
    }

    #[test]
    fn ids_are_unique_and_time_ordered() {
        let a = new_id(1_000);
        let b = new_id(1_000);
        let c = new_id(2_000);
        assert_ne!(a, b);
        assert!(a < c && b < c);
    }

    #[test]
    fn digest_summarises_the_day() {
        let j = Journal::in_memory().unwrap();
        j.add(Kind::Focus, "auth bug", json!({"minutes": 25}), 1).unwrap();
        j.add(Kind::Focus, "auth bug", json!({"minutes": 25}), 2).unwrap();
        j.add(Kind::Note, "n", json!({}), 3).unwrap();
        assert_eq!(digest(&j.recent(10).unwrap()), "2 focus session(s), 50 min · 1 note(s)");
        assert_eq!(digest(&[]), "Nothing logged yet.");
    }
}
