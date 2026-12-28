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
    /// The space this entry belongs to. Always set; Inbox for unfiled entries.
    pub space_id: String,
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
    /// The space the requesting agent ran in; workers inherit it. Empty for the hub.
    pub space_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A durable background job: a task run in a space by its own agent session, independent of the
/// main conversation. Stored in the journal so queued work survives a restart and running work
/// is marked interrupted rather than silently lost.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub space_id: String,
    pub title: String,
    pub prompt: String,
    /// `queued`, `running`, `done`, `failed`, `cancelled` or `interrupted`.
    pub status: String,
    pub result: String,
    pub error: String,
    pub receipt: String,
    pub session_id: Option<String>,
    /// Last progress line, for picking the work back up or showing it in the list.
    pub checkpoint: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Job {
    /// The short id shown in lists and typed to stop a job. It comes from the random part of
    /// the id: the leading digits are the creation time, which jobs queued together share.
    pub fn short_id(&self) -> &str {
        let start = 12.min(self.id.len());
        &self.id[start..(start + 8).min(self.id.len())]
    }

    /// Whether the job is still queued, running or interrupted, and so can be stopped.
    pub fn is_open(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "running" | "interrupted")
    }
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
    deleted_at INTEGER,
    space_id   TEXT NOT NULL DEFAULT 'inbox'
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
    space_id      TEXT NOT NULL DEFAULT '',
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS delegations_status ON delegations(status, created_at);
CREATE TABLE IF NOT EXISTS spaces (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    handle     TEXT NOT NULL,
    purpose    TEXT NOT NULL DEFAULT '',
    brief      TEXT NOT NULL DEFAULT '',
    persona    TEXT NOT NULL DEFAULT '{}',
    overrides  TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    version    INTEGER NOT NULL DEFAULT 1,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS spaces_live ON spaces(deleted_at, handle);
CREATE TABLE IF NOT EXISTS usage (
    id          TEXT PRIMARY KEY,
    space_id    TEXT NOT NULL DEFAULT 'inbox',
    session_id  TEXT,
    provider    TEXT NOT NULL DEFAULT '',
    model       TEXT NOT NULL DEFAULT '',
    input       INTEGER NOT NULL DEFAULT 0,
    output      INTEGER NOT NULL DEFAULT 0,
    cache_read  INTEGER NOT NULL DEFAULT 0,
    cache_write INTEGER NOT NULL DEFAULT 0,
    cost_usd    REAL NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_space ON usage(space_id, created_at);
CREATE TABLE IF NOT EXISTS conversations (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    pi_session TEXT,
    parent_id  TEXT,
    role       TEXT NOT NULL DEFAULT '',
    space_id   TEXT,
    home       TEXT
);
CREATE INDEX IF NOT EXISTS conversations_recent ON conversations(updated_at);
CREATE TABLE IF NOT EXISTS conversation_lines (
    conversation_id TEXT NOT NULL,
    id              TEXT NOT NULL,
    ord             INTEGER NOT NULL,
    body            TEXT NOT NULL,
    PRIMARY KEY (conversation_id, id)
);
CREATE INDEX IF NOT EXISTS conversation_lines_order ON conversation_lines(conversation_id, ord);
CREATE TABLE IF NOT EXISTS devices (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS sync_outbox (
    kind TEXT NOT NULL,
    id   TEXT NOT NULL,
    PRIMARY KEY (kind, id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_doc (
    seq   INTEGER PRIMARY KEY AUTOINCREMENT,
    bytes BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_invites (
    hash       TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_tokens (
    hash       TEXT PRIMARY KEY,
    device     TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_said (
    id TEXT PRIMARY KEY,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS jobs (
    id         TEXT PRIMARY KEY,
    space_id   TEXT NOT NULL DEFAULT 'inbox',
    title      TEXT NOT NULL,
    prompt     TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'queued',
    result     TEXT NOT NULL DEFAULT '',
    error      TEXT NOT NULL DEFAULT '',
    receipt    TEXT NOT NULL DEFAULT '',
    session_id TEXT,
    checkpoint TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS jobs_space ON jobs(space_id, status, created_at);
CREATE TABLE IF NOT EXISTS leases (
    name        TEXT PRIMARY KEY,
    holder      TEXT NOT NULL,
    space_id    TEXT,
    note        TEXT NOT NULL DEFAULT '',
    acquired_at INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL
);
";

/// A time-sortable unique id: 12 hex digits of milliseconds, then 16 of per-process randomness.
pub fn new_id(now_ms: i64) -> String {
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

/// SQL fragment and arguments restricting a query to a set of spaces. An empty set means the
/// whole journal (the hub view), and yields an empty filter.
fn scope_filter(space_ids: &[String]) -> (String, Vec<String>) {
    if space_ids.is_empty() {
        return (String::new(), Vec::new());
    }
    let marks = vec!["?"; space_ids.len()].join(", ");
    (format!(" AND space_id IN ({marks})"), space_ids.to_vec())
}

pub struct Journal {
    conn: Connection,
}

const COLUMNS: &str = "id, kind, body, meta, done, created_at, updated_at, space_id";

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
        space_id: row.get(7)?,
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

    /// The connection, for the modules of this crate that keep their own tables in the store.
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Runs one statement on the store: for the app's demo scenes, which stage rows that no
    /// part of the app would write by hand.
    pub fn conn_for_demo(&self, sql: &str) {
        self.conn.execute(sql, []).ok();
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
        // Migrate journals created before spaces existed: entries and delegations gain a space.
        for table in ["entries", "delegations"] {
            let has: bool = conn
                .prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |row| row.get::<_, String>(1))?
                .filter_map(std::result::Result::ok)
                .any(|c| c == "space_id");
            if !has {
                // Old entries are filed in the Inbox; old delegations came from the hub.
                let default = if table == "entries" { crate::spaces::INBOX_ID } else { "" };
                conn.execute(&format!("ALTER TABLE {table} ADD COLUMN space_id TEXT NOT NULL DEFAULT '{default}'"), [])?;
            }
        }
        conn.execute_batch("CREATE INDEX IF NOT EXISTS entries_space ON entries(space_id, created_at); CREATE INDEX IF NOT EXISTS delegations_space ON delegations(space_id, status, created_at);")?;
        // Conversations made before they named their home device.
        let has_home = conn.prepare("PRAGMA table_info(conversations)")?.query_map([], |row| row.get::<_, String>(1))?.filter_map(std::result::Result::ok).any(|c| c == "home");
        if !has_home {
            conn.execute("ALTER TABLE conversations ADD COLUMN home TEXT", [])?;
        }
        crate::mirror::prepare(&conn)?;
        // The Inbox always exists, so every entry has a real space to point at.
        let inbox = crate::spaces::inbox(0);
        conn.execute(
            "INSERT OR IGNORE INTO spaces (id, name, handle, purpose, brief, persona, overrides, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, '{}', '{}', 0, 0, 1)",
            params![inbox.id, inbox.name, inbox.handle, inbox.purpose, inbox.brief],
        )?;
        Ok(Journal { conn })
    }

    /// Appends an entry stamped `now_ms` and returns it.
    pub fn add(&self, kind: Kind, body: &str, meta: serde_json::Value, now_ms: i64) -> Result<Entry> {
        self.add_in(crate::spaces::INBOX_ID, kind, body, meta, now_ms)
    }

    /// Appends an entry to one space. Unknown spaces fall back to Inbox so a stale id never
    /// loses a note.
    pub fn add_in(&self, space_id: &str, kind: Kind, body: &str, meta: serde_json::Value, now_ms: i64) -> Result<Entry> {
        let space_id = self.live_space_id(space_id).unwrap_or_else(|| crate::spaces::INBOX_ID.to_owned());
        let entry = Entry {
            id: new_id(now_ms),
            kind,
            body: body.trim().to_owned(),
            meta,
            done: false,
            created_at: now_ms,
            updated_at: now_ms,
            space_id,
        };
        self.conn.execute(
            "INSERT INTO entries (id, kind, body, meta, done, created_at, updated_at, space_id) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5, ?6)",
            params![entry.id, kind.as_str(), entry.body, entry.meta.to_string(), now_ms, entry.space_id],
        )?;
        Ok(entry)
    }

    fn live_space_id(&self, id: &str) -> Option<String> {
        self.conn.query_row("SELECT id FROM spaces WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0)).optional().ok().flatten()
    }

    /// Moves an entry to another (live) space. Returns false if either side is missing.
    pub fn move_entry(&self, id: &str, space_id: &str, now_ms: i64) -> Result<bool> {
        let Some(space_id) = self.live_space_id(space_id) else { return Ok(false) };
        Ok(self.conn.execute(
            "UPDATE entries SET space_id = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, space_id, now_ms],
        )? > 0)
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

    /// The newest `limit` entries across every space, newest first.
    pub fn recent(&self, limit: usize) -> Result<Vec<Entry>> {
        self.recent_any(&[], limit)
    }

    /// The newest `limit` entries in one space, newest first.
    pub fn recent_in(&self, space_id: &str, limit: usize) -> Result<Vec<Entry>> {
        self.recent_any(&[space_id.to_owned()], limit)
    }

    /// The newest `limit` entries in any of `space_ids`, newest first. An empty list means all
    /// spaces (the hub view).
    pub fn recent_any(&self, space_ids: &[String], limit: usize) -> Result<Vec<Entry>> {
        let (filter, args) = scope_filter(space_ids);
        let mut params: Vec<rusqlite::types::Value> = args.into_iter().map(Into::into).collect();
        params.push((limit as i64).into());
        self.query(
            &format!("SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL{filter} ORDER BY created_at DESC, id DESC LIMIT ?"),
            rusqlite::params_from_iter(params),
        )
    }

    /// Entries created in `[from_ms, to_ms)`, oldest first, across every space.
    pub fn between(&self, from_ms: i64, to_ms: i64) -> Result<Vec<Entry>> {
        self.between_any(&[], from_ms, to_ms)
    }

    /// Entries created in `[from_ms, to_ms)` within `space_ids` (empty = all), oldest first.
    pub fn between_any(&self, space_ids: &[String], from_ms: i64, to_ms: i64) -> Result<Vec<Entry>> {
        let (filter, args) = scope_filter(space_ids);
        let mut params: Vec<rusqlite::types::Value> = vec![from_ms.into(), to_ms.into()];
        params.extend(args.into_iter().map(Into::into));
        self.query(
            &format!(
                "SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL AND created_at >= ?1 AND created_at < ?2{filter} \
                 ORDER BY created_at, id"
            ),
            rusqlite::params_from_iter(params),
        )
    }

    /// Entries of one kind, newest first. `open_only` keeps just the ones not marked done.
    pub fn of_kind(&self, kind: Kind, open_only: bool, limit: usize) -> Result<Vec<Entry>> {
        self.of_kind_any(&[], kind, open_only, limit)
    }

    /// Entries of one kind within `space_ids` (empty = all), newest first.
    pub fn of_kind_any(&self, space_ids: &[String], kind: Kind, open_only: bool, limit: usize) -> Result<Vec<Entry>> {
        let (filter, args) = scope_filter(space_ids);
        let mut params: Vec<rusqlite::types::Value> = vec![kind.as_str().to_owned().into(), (open_only as i64).into()];
        params.extend(args.into_iter().map(Into::into));
        params.push((limit as i64).into());
        self.query(
            &format!(
                "SELECT {COLUMNS} FROM entries WHERE deleted_at IS NULL AND kind = ?1 AND (?2 = 0 OR done = 0){filter} \
                 ORDER BY created_at DESC, id DESC LIMIT ?"
            ),
            rusqlite::params_from_iter(params),
        )
    }

    /// Full-text search over entry bodies in every space, best match first. Empty text returns nothing.
    pub fn search(&self, text: &str, limit: usize) -> Result<Vec<Entry>> {
        self.search_any(&[], text, limit)
    }

    /// Full-text search within `space_ids` (empty = all), best match first.
    pub fn search_any(&self, space_ids: &[String], text: &str, limit: usize) -> Result<Vec<Entry>> {
        let Some(query) = fts_query(text) else { return Ok(Vec::new()) };
        let (filter, args) = scope_filter(space_ids);
        let filter = filter.replace("space_id", "e.space_id");
        let mut params: Vec<rusqlite::types::Value> = vec![query.into()];
        params.extend(args.into_iter().map(Into::into));
        params.push((limit as i64).into());
        self.query(
            &format!(
                "SELECT {} FROM entries_fts f JOIN entries e ON e.rowid = f.rowid \
                 WHERE entries_fts MATCH ?1 AND e.deleted_at IS NULL{filter} ORDER BY bm25(entries_fts), e.created_at DESC LIMIT ?",
                COLUMNS.split(", ").map(|c| format!("e.{c}")).collect::<Vec<_>>().join(", ")
            ),
            rusqlite::params_from_iter(params),
        )
    }


    /// Records what one model call cost, under the space it was spent in. Unknown spaces fall
    /// back to Inbox. Returns the row's id.
    pub fn record_usage(&self, space_id: &str, session_id: Option<&str>, usage: &crate::budget::Usage, now_ms: i64) -> Result<String> {
        let space_id = self.live_space_id(space_id).unwrap_or_else(|| crate::spaces::INBOX_ID.to_owned());
        let id = new_id(now_ms);
        self.conn.execute(
            "INSERT INTO usage (id, space_id, session_id, provider, model, input, output, cache_read, cache_write, cost_usd, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![id, space_id, session_id, usage.provider, usage.model, usage.input as i64, usage.output as i64, usage.cache_read as i64, usage.cache_write as i64, usage.cost_usd, now_ms],
        )?;
        Ok(id)
    }

    /// Total spend in USD for entries created in `[from_ms, to_ms)`, restricted to `space_ids`
    /// (empty means every space).
    pub fn spend_any(&self, space_ids: &[String], from_ms: i64, to_ms: i64) -> Result<f64> {
        let (filter, args) = scope_filter(space_ids);
        let mut params: Vec<rusqlite::types::Value> = vec![from_ms.into(), to_ms.into()];
        params.extend(args.into_iter().map(Into::into));
        let total: f64 = self.conn.query_row(
            &format!("SELECT COALESCE(SUM(cost_usd), 0.0) FROM usage WHERE created_at >= ?1 AND created_at < ?2{filter}"),
            rusqlite::params_from_iter(params),
            |row| row.get(0),
        )?;
        Ok(total)
    }

    /// How many usage rows exist for one space (for tests and the console).
    pub fn usage_count(&self, space_id: &str) -> Result<usize> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM usage WHERE space_id = ?1", [space_id], |row| row.get(0))?;
        Ok(n as usize)
    }

    // ----- Leases: one holder at a time for a shared resource (the screen, a browser profile) -----

    /// Tries to take the lease `name` for `holder`. Succeeds when it is free, already held by
    /// the same holder, or expired; fails while another live holder owns it. Space is recorded
    /// so a waiting agent can be told who has it.
    pub fn acquire_lease(&self, name: &str, holder: &str, space_id: Option<&str>, note: &str, ttl_ms: i64, now_ms: i64) -> Result<bool> {
        // Expired, or dated further ahead than any holder using this TTL could have written:
        // the clock was set back since, and the lease would otherwise outlive its holder by as
        // much. A live holder's heartbeat takes it again.
        self.conn.execute("DELETE FROM leases WHERE name = ?1 AND (expires_at <= ?2 OR expires_at > ?2 + ?3)", params![name, now_ms, ttl_ms.max(1).saturating_mul(4)])?;
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO leases (name, holder, space_id, note, acquired_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![name, holder, space_id, note, now_ms, now_ms + ttl_ms.max(1)],
        )?;
        if changed > 0 {
            return Ok(true);
        }
        // Already held by this holder: renew rather than fail.
        Ok(self.conn.execute(
            "UPDATE leases SET expires_at = ?3, space_id = COALESCE(?4, space_id), note = ?5 WHERE name = ?1 AND holder = ?2 AND expires_at > ?6",
            params![name, holder, now_ms + ttl_ms.max(1), space_id, note, now_ms],
        )? > 0)
    }

    /// Extends a lease this holder still owns. False if it expired or was lost.
    pub fn renew_lease(&self, name: &str, holder: &str, ttl_ms: i64, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE leases SET expires_at = ?3 WHERE name = ?1 AND holder = ?2 AND expires_at > ?4",
            params![name, holder, now_ms + ttl_ms.max(1), now_ms],
        )? > 0)
    }

    /// Releases a lease if this holder owns it. False if it was free or held by someone else.
    pub fn release_lease(&self, name: &str, holder: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM leases WHERE name = ?1 AND holder = ?2", params![name, holder])? > 0)
    }

    /// The live lease on `name` at `now_ms`, if any.
    pub fn lease(&self, name: &str, now_ms: i64) -> Result<Option<crate::lease::Lease>> {
        Ok(self
            .conn
            .query_row(
                "SELECT name, holder, space_id, note, acquired_at, expires_at FROM leases WHERE name = ?1 AND expires_at > ?2",
                params![name, now_ms],
                |row| {
                    Ok(crate::lease::Lease {
                        name: row.get(0)?,
                        holder: row.get(1)?,
                        space_id: row.get(2)?,
                        note: row.get(3)?,
                        acquired_at: row.get(4)?,
                        expires_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    // ----- Background jobs -----

    fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
        Ok(Job {
            id: row.get(0)?,
            space_id: row.get(1)?,
            title: row.get(2)?,
            prompt: row.get(3)?,
            status: row.get(4)?,
            result: row.get(5)?,
            error: row.get(6)?,
            receipt: row.get(7)?,
            session_id: row.get(8)?,
            checkpoint: row.get(9)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
        })
    }

    const JOB_COLUMNS: &'static str = "id, space_id, title, prompt, status, result, error, receipt, session_id, checkpoint, created_at, updated_at";

    /// Queues a background job in a space. Unknown spaces fall back to Inbox. Returns its id.
    pub fn add_job(&self, space_id: &str, prompt: &str, now_ms: i64) -> Result<String> {
        let space_id = self.live_space_id(space_id).unwrap_or_else(|| crate::spaces::INBOX_ID.to_owned());
        let prompt = prompt.trim();
        let title: String = prompt.chars().take(64).collect();
        let id = new_id(now_ms);
        self.conn.execute(
            "INSERT INTO jobs (id, space_id, title, prompt, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
            params![id, space_id, title, prompt, now_ms],
        )?;
        Ok(id)
    }

    pub fn get_job(&self, id: &str) -> Result<Option<Job>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {} FROM jobs WHERE id = ?1", Self::JOB_COLUMNS), [id], Self::row_to_job)
            .optional()?)
    }

    /// Every job, newest first; optionally only one space's. `finished` false keeps only queued,
    /// running and interrupted jobs.
    pub fn jobs(&self, space_id: Option<&str>, include_finished: bool) -> Result<Vec<Job>> {
        let mut sql = format!("SELECT {} FROM jobs WHERE 1 = 1", Self::JOB_COLUMNS);
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(space) = space_id {
            sql.push_str(" AND space_id = ?");
            params.push(space.to_owned().into());
        }
        if !include_finished {
            sql.push_str(" AND status IN ('queued', 'running', 'interrupted')");
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), Self::row_to_job)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Jobs waiting for the app to start them, oldest first.
    pub fn requested_jobs(&self) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare(&format!("SELECT {} FROM jobs WHERE status = 'queued' ORDER BY created_at, id", Self::JOB_COLUMNS))?;
        let rows = stmt.query_map([], Self::row_to_job)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Claims a queued job so only one runner starts it. False if it was already taken or cancelled.
    pub fn claim_job(&self, id: &str, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute("UPDATE jobs SET status = 'running', updated_at = ?2 WHERE id = ?1 AND status = 'queued'", params![id, now_ms])? > 0)
    }

    /// Records where a running job has got to, for recovery and the job list.
    pub fn progress_job(&self, id: &str, checkpoint: &str, now_ms: i64) -> Result<()> {
        self.conn.execute("UPDATE jobs SET checkpoint = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'running'", params![id, checkpoint, now_ms])?;
        Ok(())
    }

    /// Finishes a job with its report or failure. A finished job is not changed again unless the
    /// same terminal status is written (idempotent for racing aborts).
    pub fn finish_job(&self, id: &str, status: &str, result: &str, error: &str, receipt: &str, session_id: Option<&str>, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET status = ?2, result = ?3, error = ?4, receipt = ?5, session_id = COALESCE(?6, session_id), updated_at = ?7 WHERE id = ?1 AND status IN ('queued', 'running', 'interrupted')",
            params![id, status, result, error, receipt, session_id, now_ms],
        )?;
        Ok(())
    }

    /// Cancels a job that has not finished. Returns whether it changed.
    pub fn cancel_job(&self, id: &str, why: &str, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE jobs SET status = 'cancelled', error = ?2, updated_at = ?3 WHERE id = ?1 AND status IN ('queued', 'running', 'interrupted')",
            params![id, why, now_ms],
        )? > 0)
    }

    /// Marks every running job as interrupted, with `why`. Called at start-up: queued jobs stay
    /// queued and run once the app is back; a job that was mid-flight reports cleanly.
    pub fn interrupt_jobs(&self, why: &str, now_ms: i64) -> Result<usize> {
        Ok(self.conn.execute("UPDATE jobs SET status = 'interrupted', error = ?1, updated_at = ?2 WHERE status = 'running'", params![why, now_ms])?)
    }

    /// How many jobs are queued or running right now.
    pub fn active_jobs(&self) -> Result<usize> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM jobs WHERE status IN ('queued', 'running')", [], |row| row.get(0))?;
        Ok(count as usize)
    }

    // ----- Spaces -----

    fn row_to_space(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::spaces::Space> {
        let persona: String = row.get(5)?;
        let overrides: String = row.get(6)?;
        Ok(crate::spaces::Space {
            id: row.get(0)?,
            name: row.get(1)?,
            handle: row.get(2)?,
            purpose: row.get(3)?,
            brief: row.get(4)?,
            persona: serde_json::from_str(&persona).unwrap_or_default(),
            overrides: serde_json::from_str(&overrides).unwrap_or_default(),
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            version: row.get(9)?,
            deleted_at: row.get(10)?,
        })
    }

    const SPACE_COLUMNS: &'static str = "id, name, handle, purpose, brief, persona, overrides, created_at, updated_at, version, deleted_at";

    /// Every space, newest first. Archived (soft-deleted) spaces are left out unless asked for.
    pub fn spaces(&self, include_archived: bool) -> Result<Vec<crate::spaces::Space>> {
        let sql = format!(
            "SELECT {} FROM spaces{} ORDER BY created_at DESC, id DESC",
            Self::SPACE_COLUMNS,
            if include_archived { "" } else { " WHERE deleted_at IS NULL" }
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::row_to_space)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// One space by id (including archived ones, for history).
    pub fn space(&self, id: &str) -> Result<Option<crate::spaces::Space>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {} FROM spaces WHERE id = ?1", Self::SPACE_COLUMNS), [id], Self::row_to_space)
            .optional()?)
    }

    /// Finds a live space by id, handle, name or unique prefix. See [`crate::spaces::find`].
    pub fn find_space(&self, query: &str) -> std::result::Result<Option<crate::spaces::Space>, String> {
        let all = self.spaces(false).map_err(|e| e.to_string())?;
        crate::spaces::find(&all, query).map(|s| s.cloned())
    }

    /// Creates a space. The name must not be empty and must not clash with a live space's name or
    /// handle; the handle is derived from the name.
    pub fn create_space(&self, name: &str, purpose: &str, now_ms: i64) -> Result<crate::spaces::Space> {
        let name = name.trim();
        if name.is_empty() {
            return Err(JournalError("a space needs a name".into()));
        }
        let handle = crate::spaces::handle_for(name);
        if handle.is_empty() {
            return Err(JournalError(format!("\"{name}\" has no letters or digits to make a handle from")));
        }
        let existing = self.spaces(false)?;
        if let Some(clash) = existing.iter().find(|s| s.handle == handle || s.name.eq_ignore_ascii_case(name)) {
            return Err(JournalError(format!("there is already a space called {} (handle `{}`)", clash.name, clash.handle)));
        }
        let space = crate::spaces::Space {
            id: new_id(now_ms),
            name: name.to_owned(),
            handle,
            purpose: purpose.trim().to_owned(),
            brief: String::new(),
            persona: Default::default(),
            overrides: Default::default(),
            created_at: now_ms,
            updated_at: now_ms,
            version: 1,
            deleted_at: None,
        };
        self.conn.execute(
            "INSERT INTO spaces (id, name, handle, purpose, brief, persona, overrides, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, 1)",
            params![space.id, space.name, space.handle, space.purpose, space.brief, serde_json::to_string(&space.persona).unwrap_or_default(), serde_json::to_string(&space.overrides).unwrap_or_default(), now_ms],
        )?;
        Ok(space)
    }

    /// Writes a changed space back, bumping its version and updated_at. Refuses to rename it into
    /// another live space's name or handle, or to edit the Inbox's identity.
    pub fn save_space(&self, mut space: crate::spaces::Space, now_ms: i64) -> Result<crate::spaces::Space> {
        let existing = self.spaces(true)?;
        let Some(old) = existing.iter().find(|s| s.id == space.id) else {
            return Err(JournalError(format!("no space with id {}", space.id)));
        };
        let name = if space.id == crate::spaces::INBOX_ID { old.name.clone() } else { space.name.trim().to_owned() };
        if name.is_empty() {
            return Err(JournalError("a space needs a name".into()));
        }
        let handle = if space.id == crate::spaces::INBOX_ID { crate::spaces::INBOX_HANDLE.to_owned() } else { crate::spaces::handle_for(&name) };
        if handle.is_empty() {
            return Err(JournalError(format!("\"{name}\" has no letters or digits to make a handle from")));
        }
        if let Some(clash) = existing.iter().find(|s| s.id != space.id && s.deleted_at.is_none() && (s.handle == handle || s.name.eq_ignore_ascii_case(&name))) {
            return Err(JournalError(format!("there is already a space called {} (handle `{}`)", clash.name, clash.handle)));
        }
        space.name = name;
        space.handle = handle;
        space.purpose = space.purpose.trim().to_owned();
        if space.id == crate::spaces::INBOX_ID {
            // The Inbox may change its brief, persona and overrides, but keeps its name and purpose.
            space.name = old.name.clone();
            space.purpose = old.purpose.clone();
        }
        space.updated_at = now_ms.max(old.updated_at);
        space.version = old.version + 1;
        space.created_at = old.created_at;
        space.deleted_at = old.deleted_at;
        self.conn.execute(
            "UPDATE spaces SET name = ?2, handle = ?3, purpose = ?4, brief = ?5, persona = ?6, overrides = ?7, updated_at = ?8, version = ?9 WHERE id = ?1",
            params![space.id, space.name, space.handle, space.purpose, space.brief, serde_json::to_string(&space.persona).unwrap_or_default(), serde_json::to_string(&space.overrides).unwrap_or_default(), space.updated_at, space.version],
        )?;
        Ok(space)
    }

    /// Archives a space (tombstone). Its entries stay in the journal and remain visible from the
    /// hub, and the space no longer matches commands. The Inbox cannot be archived.
    pub fn archive_space(&self, id: &str, now_ms: i64) -> Result<bool> {
        if id == crate::spaces::INBOX_ID {
            return Err(JournalError("the Inbox cannot be archived".into()));
        }
        Ok(self.conn.execute(
            "UPDATE spaces SET deleted_at = ?2, updated_at = ?2, version = version + 1 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now_ms],
        )? > 0)
    }

    /// Brings an archived space back. True when there was one to bring back.
    pub fn restore_space(&self, id: &str, now_ms: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE spaces SET deleted_at = NULL, updated_at = ?2, version = version + 1 WHERE id = ?1 AND deleted_at IS NOT NULL",
            params![id, now_ms],
        )? > 0)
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
        self.add_delegation_in("", parent_id, goal, context, role, worktree, now_ms)
    }

    /// Records a delegated task in a space, so a worker inherits its parent's scope. An empty id
    /// is the hub (no space), which is not the same as the Inbox space; a space that is unknown
    /// or archived also falls back to the hub.
    pub fn add_delegation_in(&self, space_id: &str, parent_id: &str, goal: &str, context: &str, role: &str, worktree: bool, now_ms: i64) -> Result<String> {
        let space_id = self.live_space_id(space_id).unwrap_or_default();
        let id = new_id(now_ms);
        self.conn.execute(
            "INSERT INTO delegations (id, parent_id, goal, context, role, worktree, status, space_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'requested', ?7, ?8, ?8)",
            params![id, parent_id, goal.trim(), context.trim(), role.trim(), if worktree { Some("requested") } else { None }, space_id, now_ms],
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
            space_id: row.get(11)?,
            created_at: row.get(12)?,
            updated_at: row.get(13)?,
        })
    }

    const DELEGATION_COLUMNS: &'static str = "id, parent_id, goal, context, role, worktree, status, result, error, receipt, child_session, space_id, created_at, updated_at";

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
    #[test]
    fn spaces_round_trip_and_queries_are_scoped() {
        let j = Journal::in_memory().unwrap();
        let inbox = j.space(crate::spaces::INBOX_ID).unwrap().unwrap();
        assert_eq!((inbox.name.as_str(), inbox.handle.as_str()), ("Inbox", "inbox"));
        let dev = j.create_space("Workmate Dev", "the repo", 10).unwrap();
        let life = j.create_space("Life", "", 20).unwrap();
        assert!(j.create_space("workmate dev", "", 30).is_err(), "names and handles are unique");
        assert!(j.create_space("  ", "", 31).is_err());
        assert_eq!(j.spaces(false).unwrap().len(), 3);

        let a = j.add(Kind::Note, "unfiled thought", json!({}), 100).unwrap();
        let b = j.add_in(&dev.id, Kind::Note, "fix the gate", json!({}), 101).unwrap();
        let c = j.add_in(&life.id, Kind::Todo, "fix the bike", json!({}), 102).unwrap();
        assert_eq!((a.space_id.as_str(), b.space_id.as_str(), c.space_id.as_str()), ("inbox", dev.id.as_str(), life.id.as_str()));
        assert_eq!(j.add_in("missing-space", Kind::Note, "stray", json!({}), 103).unwrap().space_id, "inbox", "unknown space falls back to Inbox");

        assert_eq!(j.recent_in(&dev.id, 10).unwrap().iter().map(|e| e.body.as_str()).collect::<Vec<_>>(), ["fix the gate"]);
        assert_eq!(j.recent_any(&[dev.id.clone(), life.id.clone()], 10).unwrap().len(), 2);
        assert_eq!(j.recent(10).unwrap().len(), 4, "hub sees every space");
        assert_eq!(j.search("fix", 10).unwrap().len(), 2);
        assert_eq!(j.search_any(&[dev.id.clone()], "fix", 10).unwrap().iter().map(|e| e.body.as_str()).collect::<Vec<_>>(), ["fix the gate"]);
        assert!(j.search_any(&[life.id.clone()], "gate", 10).unwrap().is_empty());
        assert_eq!(j.of_kind_any(&[life.id.clone()], Kind::Todo, true, 10).unwrap().len(), 1);
        assert!(j.of_kind_any(&[dev.id.clone()], Kind::Todo, true, 10).unwrap().is_empty());
        assert_eq!(j.between_any(&[dev.id.clone()], 100, 200).unwrap().len(), 1);
        assert_eq!(j.between(0, 200).unwrap().len(), 4);

        // Moving an entry files it under another space; moving to a missing one changes nothing.
        assert!(j.move_entry(&a.id, &dev.id, 110).unwrap());
        assert_eq!(j.get(&a.id).unwrap().unwrap().space_id, dev.id);
        assert!(!j.move_entry(&a.id, "missing", 111).unwrap());
        assert_eq!(j.get(&a.id).unwrap().unwrap().space_id, dev.id);

        // Editing a space bumps its version and updates its handle with its name.
        let mut edited = dev.clone();
        edited.name = "Workmate Core".into();
        edited.purpose = "the core crate".into();
        edited.overrides.model = Some("savant".into());
        edited.persona.totem = Some("nzou".into());
        let saved = j.save_space(edited, 120).unwrap();
        assert_eq!((saved.handle.as_str(), saved.version, saved.overrides.model.as_deref()), ("workmate-core", 2, Some("savant")));
        assert_eq!(j.space(&dev.id).unwrap().unwrap().persona.totem.as_deref(), Some("nzou"));
        assert!(j.find_space("workmate").unwrap().unwrap().id == dev.id, "prefix finds the renamed space");
        assert_eq!(j.find_space("@workmate").unwrap().unwrap().id, dev.id);

        // Archiving hides the space from commands and lists but keeps its entries from the hub.
        assert!(j.archive_space(&life.id, 130).unwrap());
        assert!(j.archive_space(&life.id, 131).unwrap() == false);
        assert!(j.archive_space(crate::spaces::INBOX_ID, 132).is_err());
        assert!(j.find_space("life").unwrap().is_none());
        assert_eq!(j.spaces(false).unwrap().len(), 2);
        assert_eq!(j.spaces(true).unwrap().len(), 3);
        assert_eq!(j.recent(10).unwrap().len(), 4, "archived entries still visible from the hub");
        assert_eq!(j.add_in(&life.id, Kind::Note, "after archive", json!({}), 140).unwrap().space_id, "inbox");

        // The Inbox keeps its name and purpose whatever is saved over it, but takes a brief.
        let mut inbox = j.space(crate::spaces::INBOX_ID).unwrap().unwrap();
        let purpose = inbox.purpose.clone();
        inbox.name = "Renamed".into();
        inbox.purpose = "something else".into();
        inbox.brief = "unfiled things".into();
        let saved = j.save_space(inbox, 150).unwrap();
        assert_eq!((saved.name.as_str(), saved.handle.as_str(), saved.purpose.as_str(), saved.brief.as_str()), ("Inbox", "inbox", purpose.as_str(), "unfiled things"));
    }

    #[test]
    fn old_journals_gain_spaces_without_losing_entries() {
        let dir = std::env::temp_dir().join(format!("workmate-journal-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE entries (id TEXT PRIMARY KEY, kind TEXT NOT NULL, body TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', done INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, deleted_at INTEGER);
                 CREATE TABLE delegations (id TEXT PRIMARY KEY, parent_id TEXT NOT NULL, goal TEXT NOT NULL, context TEXT NOT NULL DEFAULT '', role TEXT NOT NULL DEFAULT '', worktree TEXT, status TEXT NOT NULL DEFAULT 'requested', result TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '', receipt TEXT NOT NULL DEFAULT '', child_session TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO entries (id, kind, body, created_at, updated_at) VALUES ('old-1', 'note', 'from before spaces', 1, 1);",
            )
            .unwrap();
        }
        let j = Journal::open(&path).unwrap();
        let old = j.get("old-1").unwrap().unwrap();
        assert_eq!((old.body.as_str(), old.space_id.as_str()), ("from before spaces", "inbox"));
        let dev = j.create_space("Dev", "", 2).unwrap();
        let new = j.add_in(&dev.id, Kind::Note, "new world", json!({}), 3).unwrap();
        assert_eq!(new.space_id, dev.id);
        let d = j.add_delegation_in(&dev.id, "p", "goal", "", "", false, 4).unwrap();
        assert_eq!(j.get_delegation(&d).unwrap().unwrap().space_id, dev.id);
        assert_eq!(j.add_delegation("p", "goal", "", "", false, 5).map(|id| j.get_delegation(&id).unwrap().unwrap().space_id).unwrap(), "", "a hub delegation has no space");
        let inbox_d = j.add_delegation_in(crate::spaces::INBOX_ID, "p", "goal", "", "", false, 6).unwrap();
        assert_eq!(j.get_delegation(&inbox_d).unwrap().unwrap().space_id, "inbox", "the Inbox space is kept apart from the hub");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn usage_is_recorded_and_summed_per_space_and_window() {
        use crate::budget::Usage;
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        let u = |cost: f64| Usage { provider: "openrouter".into(), model: "savant".into(), input: 100, output: 20, cache_read: 5, cache_write: 0, cost_usd: cost };
        let a = j.record_usage(&dev.id, Some("s1"), &u(0.25), 100).unwrap();
        j.record_usage(&dev.id, Some("s1"), &u(0.50), 200).unwrap();
        j.record_usage("inbox", Some("s2"), &u(0.10), 150).unwrap();
        assert!(!a.is_empty());
        assert_eq!(j.usage_count(&dev.id).unwrap(), 2);
        assert_eq!(j.spend_any(&[dev.id.clone()], 0, 1_000).unwrap(), 0.75);
        assert!((j.spend_any(&[], 0, 1_000).unwrap() - 0.85).abs() < 1e-9, "hub sums every space");
        assert!((j.spend_any(&[], 0, 150).unwrap() - 0.25).abs() < 1e-9, "half-open window: the entry at 150 is left out");
        assert!(j.spend_any(&[dev.id.clone()], 500, 1_000).unwrap().abs() < 1e-9);
        // Usage for an unknown or archived space falls back to Inbox rather than being lost.
        assert_eq!(j.record_usage("nope", None, &u(0.01), 300).unwrap().len(), 28);
        assert!((j.spend_any(&[crate::spaces::INBOX_ID.to_owned()], 0, 1_000).unwrap() - 0.11).abs() < 1e-9);
    }

    #[test]
    fn jobs_queue_run_checkpoint_finish_cancel_and_interrupt() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        let a = j.add_job(&dev.id, "  fix the failing gate test and open a PR  ", 100).unwrap();
        let b = j.add_job("inbox", "tidy the notes", 110).unwrap();
        assert_eq!(j.active_jobs().unwrap(), 2);
        let requested = j.requested_jobs().unwrap();
        assert_eq!(requested.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), vec![a.as_str(), b.as_str()]);
        assert_eq!(requested[0].space_id, dev.id);
        assert_eq!(requested[0].title, "fix the failing gate test and open a PR");
        assert_eq!(requested[0].status, "queued");
        assert!(j.claim_job(&a, 120).unwrap());
        assert!(!j.claim_job(&a, 121).unwrap(), "claimed once");
        assert_eq!(j.requested_jobs().unwrap().len(), 1);
        j.progress_job(&a, "bash: cargo test", 130).unwrap();
        assert_eq!(j.get_job(&a).unwrap().unwrap().checkpoint, "bash: cargo test");
        assert_eq!(j.jobs(Some(&dev.id), true).unwrap().len(), 1);
        assert_eq!(j.jobs(None, true).unwrap().len(), 2);
        // A running job interrupted by a restart reports cleanly; queued work survives.
        assert_eq!(j.interrupt_jobs("Workmate restarted before the job finished.", 140).unwrap(), 1);
        let got = j.get_job(&a).unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.error.as_str()), ("interrupted", "Workmate restarted before the job finished."));
        assert_eq!(j.jobs(None, false).unwrap().iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), vec![b.as_str(), a.as_str()], "newest first");
        // An interrupted job can be queued again by hand? No: finish_job closes it.
        j.finish_job(&a, "done", "Tests pass; PR opened.", "", "Receipt: 3 commands", Some("child-9"), 150).unwrap();
        let got = j.get_job(&a).unwrap().unwrap();
        assert_eq!((got.status.as_str(), got.result.as_str(), got.session_id.as_deref()), ("done", "Tests pass; PR opened.", Some("child-9")));
        j.finish_job(&a, "failed", "changed?", "late error", "", None, 151).unwrap();
        assert_eq!(j.get_job(&a).unwrap().unwrap().status, "done", "a finished job is not rewritten");
        assert!(j.cancel_job(&b, "Stopped by the user.", 160).unwrap());
        assert!(!j.cancel_job(&b, "again", 161).unwrap());
        assert_eq!(j.get_job(&b).unwrap().unwrap().status, "cancelled");
        assert_eq!(j.active_jobs().unwrap(), 0);
        // A job for a missing or archived space lands in Inbox.
        assert_eq!(j.add_job("missing", "x", 170).map(|id| j.get_job(&id).unwrap().unwrap().space_id).unwrap(), "inbox");
    }

    #[test]
    fn leases_are_exclusive_renewable_expiring_and_releasable() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        assert!(j.acquire_lease("screen", "a", Some(&dev.id), "click", 1_000, 100).unwrap());
        assert!(!j.acquire_lease("screen", "b", None, "", 1_000, 150).unwrap(), "b cannot take a live lease");
        let held = j.lease("screen", 150).unwrap().unwrap();
        assert_eq!((held.holder.as_str(), held.space_id.as_deref()), ("a", Some(dev.id.as_str())));
        assert!(j.renew_lease("screen", "a", 1_000, 900).unwrap());
        assert_eq!(j.lease("screen", 900).unwrap().unwrap().expires_at, 1_900);
        assert!(!j.renew_lease("screen", "b", 1_000, 900).unwrap(), "only the holder renews");
        assert!(!j.release_lease("screen", "b").unwrap(), "only the holder releases");
        // Expiry frees it for the next holder, even without a release.
        assert!(j.acquire_lease("screen", "b", None, "", 500, 1_900).unwrap());
        assert_eq!(j.lease("screen", 1_900).unwrap().unwrap().holder, "b");
        // Same holder re-acquiring renews instead of being refused.
        assert!(j.acquire_lease("screen", "b", None, "", 500, 2_000).unwrap());
        assert_eq!(j.lease("screen", 2_000).unwrap().unwrap().expires_at, 2_500);
        assert!(j.release_lease("screen", "b").unwrap());
        assert!(j.lease("screen", 2_000).unwrap().is_none());
        // A lease dated far past its TTL (the clock was set back) does not lock the screen.
        assert!(j.acquire_lease("screen", "a", None, "", 500, 1_000_000).unwrap());
        assert!(!j.acquire_lease("screen", "b", None, "", 500, 1_000_100).unwrap());
        assert!(j.acquire_lease("screen", "b", None, "", 500, 900_000).unwrap(), "30 minutes earlier by the clock");
        assert!(j.release_lease("screen", "b").unwrap());
        // Different resources have independent leases.
        assert!(j.acquire_lease("browser", "c", None, "", 500, 2_000).unwrap());
        assert!(j.acquire_lease("screen", "d", None, "", 500, 2_000).unwrap());
    }

}
