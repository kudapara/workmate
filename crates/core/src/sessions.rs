//! Saved Workmate conversations and the Pi sessions behind them.
//!
//! Every conversation is saved in the journal's store, line by line, so it can be listed, reopened
//! and continued: a save writes only the lines that are new or have changed, and the store keeps
//! the whole conversation even though only its most recent lines are held in memory. The agent's
//! own context lives in Pi's session files
//! (`<agent-dir>/sessions/**/*.jsonl`); each saved conversation remembers which Pi session file
//! belongs to it, and Pi sessions not yet saved by Workmate are listed too so older work can be
//! picked up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::journal::Journal;
use crate::session::{Line, MAX_LINES, Role};

/// One saved Workmate conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredSession {
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Path to the Pi JSONL session that carries the agent's context for this conversation.
    #[serde(default)]
    pub pi_session: Option<String>,
    /// Set on conversations that were started as delegated worker agents: the parent session id.
    #[serde(default)]
    pub parent_id: Option<String>,
    /// The worker's role label, when it was a delegated worker.
    #[serde(default)]
    pub role: String,
    /// The space the conversation was started in; `None` is the main hub.
    #[serde(default)]
    pub space_id: Option<String>,
    /// The device whose agent runs this conversation. `None` until the conversation has been
    /// shared, which means it was made here.
    #[serde(default)]
    pub home: Option<String>,
    #[serde(default)]
    pub lines: Vec<Line>,
}

/// A row in the sessions list, whether saved by Workmate or only found in Pi's session folder.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: usize,
    pub pi_session: Option<String>,
    /// Set on delegated worker conversations: the parent session id.
    pub parent_id: Option<String>,
    /// The space the conversation belongs to; `None` is the main hub.
    pub space_id: Option<String>,
    /// The device whose agent runs it, once it has been shared.
    pub home: Option<String>,
    /// True when this row only exists in Pi's session folder and is imported when opened.
    pub imported: bool,
}

/// Details read from one Pi session file.
#[derive(Clone, Debug, PartialEq)]
pub struct PiSessionInfo {
    pub path: PathBuf,
    pub id: String,
    pub cwd: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub title: String,
    pub message_count: usize,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A new unique session id.
pub fn new_id(now_ms: i64) -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:012x}{:08x}", now_ms.max(0), (std::process::id().wrapping_mul(0x9E37_79B9)) ^ (n as u32))
}

/// A new unique id for one line of a conversation.
pub fn new_line_id() -> String {
    new_id(crate::now_ms())
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id != "."
        && id != ".."
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The room left between two lines when they are stored, so a line can later be put between
/// them without renumbering the rest.
const GAP: i64 = 1 << 20;

/// Saves a conversation: its details, and each line that is new or has changed.
///
/// `stored.lines` is the part of the conversation held in memory, which is its most recent
/// lines. Lines already in the store and no longer in memory are left as they are: the store
/// keeps the whole conversation however long it grows.
pub fn save(journal: &Journal, stored: &StoredSession) -> Result<(), String> {
    if !safe_id(&stored.id) {
        return Err(format!("Invalid session id \"{}\".", stored.id));
    }
    let conn = journal.conn();
    let failed = |e: rusqlite::Error| format!("could not save session: {e}");
    let tx = conn.unchecked_transaction().map_err(failed)?;
    tx.execute(
        "INSERT INTO conversations (id, title, created_at, updated_at, pi_session, parent_id, role, space_id, home) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET title = ?2, created_at = ?3, updated_at = ?4, pi_session = ?5, parent_id = ?6, role = ?7, space_id = ?8",
        rusqlite::params![stored.id, stored.title, stored.created_at, stored.updated_at, stored.pi_session, stored.parent_id, stored.role, stored.space_id, stored.home],
    )
    .map_err(failed)?;

    // Where each line in memory sits in the store, and what was stored for it.
    let mut known: HashMap<String, (i64, String)> = HashMap::new();
    let mut end: i64 = 0;
    {
        let mut read = tx.prepare("SELECT id, ord, body FROM conversation_lines WHERE conversation_id = ?1 ORDER BY ord DESC LIMIT ?2").map_err(failed)?;
        let rows = read.query_map(rusqlite::params![stored.id, 2 * MAX_LINES as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))).map_err(failed)?;
        for row in rows {
            let (id, ord, body) = row.map_err(failed)?;
            end = end.max(ord);
            known.insert(id, (ord, body));
        }
    }
    let places: Vec<Option<i64>> = stored.lines.iter().map(|line| known.get(&line.id).map(|(ord, _)| *ord)).collect();
    // With nothing in memory that is in the store, the lines in memory come after all of it.
    let mut last = if places.iter().any(Option::is_some) { i64::MIN } else { end };
    let mut write = tx.prepare("INSERT INTO conversation_lines (conversation_id, id, ord, body) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(conversation_id, id) DO UPDATE SET ord = ?3, body = ?4").map_err(failed)?;
    for (i, line) in stored.lines.iter().enumerate() {
        let ord = match places[i] {
            // A stored line keeps its place as long as it still comes after the line before it.
            Some(ord) if ord > last => ord,
            _ => {
                let next = places[i + 1..].iter().flatten().next().copied().filter(|next| *next > last);
                match next {
                    // The first line in memory is new and sits before a stored one.
                    Some(next) if last == i64::MIN => next - GAP,
                    Some(next) if next - last >= 2 => last + (next - last) / 2,
                    // No room, or nothing stored after it. Stored lines it overtakes are moved
                    // along in their turn, by the check above.
                    _ if last == i64::MIN => GAP,
                    _ => last + GAP,
                }
            }
        };
        last = ord;
        let body = serde_json::to_string(line).map_err(|e| e.to_string())?;
        if known.get(&line.id).is_none_or(|(was, old)| *was != ord || *old != body) {
            write.execute(rusqlite::params![stored.id, line.id, ord, body]).map_err(failed)?;
        }
    }
    drop(write);
    tx.commit().map_err(failed)
}

fn head(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSession> {
    Ok(StoredSession {
        id: row.get(0)?,
        title: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        pi_session: row.get(4)?,
        parent_id: row.get(5)?,
        role: row.get(6)?,
        space_id: row.get(7)?,
        home: row.get(8)?,
        lines: Vec::new(),
    })
}

const HEAD: &str = "id, title, created_at, updated_at, pi_session, parent_id, role, space_id, home";

/// Loads one saved session by id, with its most recent lines.
pub fn load(journal: &Journal, id: &str) -> Option<StoredSession> {
    let conn = journal.conn();
    let mut stored = conn.query_row(&format!("SELECT {HEAD} FROM conversations WHERE id = ?1"), [id], head).ok()?;
    let mut read = conn.prepare("SELECT body FROM conversation_lines WHERE conversation_id = ?1 ORDER BY ord DESC LIMIT ?2").ok()?;
    let bodies = read.query_map(rusqlite::params![id, MAX_LINES as i64], |r| r.get::<_, String>(0)).ok()?;
    stored.lines = bodies.filter_map(Result::ok).filter_map(|body| serde_json::from_str(&body).ok()).collect();
    stored.lines.reverse();
    Some(stored)
}

/// How many lines a saved conversation has in all, however many are in memory.
pub fn line_count(journal: &Journal, id: &str) -> usize {
    journal.conn().query_row("SELECT COUNT(*) FROM conversation_lines WHERE conversation_id = ?1", [id], |r| r.get::<_, i64>(0)).map_or(0, |n| n as usize)
}

/// Every saved session, newest first, without its lines but with how many it has.
pub fn list(journal: &Journal) -> Vec<(StoredSession, usize)> {
    let sql = format!(
        "SELECT {HEAD}, (SELECT COUNT(*) FROM conversation_lines l WHERE l.conversation_id = c.id) FROM conversations c ORDER BY updated_at DESC, created_at DESC, id DESC"
    );
    let Ok(mut read) = journal.conn().prepare(&sql) else { return Vec::new() };
    let Ok(rows) = read.query_map([], |r| Ok((head(r)?, r.get::<_, i64>(9)? as usize))) else { return Vec::new() };
    rows.filter_map(Result::ok).collect()
}

/// Brings conversations saved by earlier versions, one JSON file each in `root`, into the store.
/// A file that was brought in is renamed to end in `.moved` rather than deleted. Returns how
/// many were brought in.
pub fn adopt_files(journal: &Journal, root: &Path) -> Result<usize, String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Ok(0) };
    let mut moved = 0;
    for path in entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|ext| ext == "json")) {
        let Some(stored) = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<StoredSession>(&text).ok()) else { continue };
        // One already in the store is the newer copy: leave it be.
        if load(journal, &stored.id).is_none() {
            save(journal, &stored)?;
        }
        let mut done = path.clone().into_os_string();
        done.push(".moved");
        std::fs::rename(&path, done).map_err(|e| format!("could not rename {}: {e}", path.display()))?;
        moved += 1;
    }
    Ok(moved)
}

/// A title for a conversation: the first thing the user asked, or "New session".
pub fn title_from(lines: &[Line]) -> String {
    let first = lines
        .iter()
        .find(|l| l.role == Role::User)
        .or_else(|| lines.iter().find(|l| l.role == Role::Pet && !l.text.trim().is_empty()));
    match first {
        Some(line) => {
            let title = line.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() { "New session".to_owned() } else { title }
        }
        None => "New session".to_owned(),
    }
}

/// A summary row for a saved session.
pub fn summary_of(stored: &StoredSession) -> SessionSummary {
    SessionSummary {
        id: stored.id.clone(),
        title: if stored.title.trim().is_empty() { title_from(&stored.lines) } else { stored.title.clone() },
        created_at: stored.created_at,
        updated_at: stored.updated_at,
        message_count: stored.lines.len(),
        pi_session: stored.pi_session.clone(),
        parent_id: stored.parent_id.clone(),
        space_id: stored.space_id.clone(),
        home: stored.home.clone(),
        imported: false,
    }
}

/// Parses an ISO 8601 timestamp such as `2026-12-23T10:22:31.848Z` or `+02:00` into epoch ms.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once(['T', ' '])?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    let (time, offset_secs) = if let Some(stripped) = rest.strip_suffix('Z') {
        (stripped, 0i64)
    } else if let Some((time, offset)) = rest.split_once('+') {
        (time, parse_offset(offset)?)
    } else if let Some((time, offset)) = rest.rfind('-').and_then(|i| Some((&rest[..i], &rest[i + 1..]))) {
        (time, -parse_offset(offset)?)
    } else {
        (rest, 0i64)
    };
    let (time, frac) = match time.split_once('.') {
        Some((time, frac)) => (time, frac),
        None => (time, ""),
    };
    let mut clock = time.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next().unwrap_or("0").parse().ok()?;
    let second: i64 = clock.next().unwrap_or("0").parse().ok()?;
    let millis: i64 = if frac.is_empty() { 0 } else { format!("{frac:0<3}")[..3].parse().ok()? };
    let days = days_from_civil(year, month, day);
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs) * 1_000 + millis)
}

fn parse_offset(text: &str) -> Option<i64> {
    let (h, m) = text.split_once(':').unwrap_or((text, "0"));
    Some(h.parse::<i64>().ok()? * 3_600 + m.parse::<i64>().ok()? * 60)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Text of a Pi message's content: a string, or the text blocks of an array.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.trim().to_owned(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")
            .trim()
            .to_owned(),
        _ => String::new(),
    }
}

fn file_mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn message_ms(entry: &Value, message: &Value) -> Option<i64> {
    message
        .get("timestamp")
        .and_then(Value::as_i64)
        .or_else(|| entry.get("timestamp").and_then(Value::as_str).and_then(parse_iso_ms))
}

fn session_time(stamp: Option<&Value>, fallback: i64) -> i64 {
    stamp.and_then(|v| match v {
        Value::String(s) => parse_iso_ms(s),
        Value::Number(n) => n.as_i64(),
        _ => None,
    })
    .unwrap_or(fallback)
}

/// Reads one Pi session JSONL file: its details, and a Workmate conversation made from its user
/// and assistant text messages.
pub fn read_pi_session(path: &Path) -> Result<(PiSessionInfo, StoredSession), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let mtime = file_mtime_ms(path);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("session").to_owned();
    // File names look like `<timestamp>_<id>.jsonl`; the id after the last underscore is the session id.
    let file_id = stem.rsplit_once('_').map(|(_, id)| id.to_owned()).unwrap_or_else(|| stem.clone());
    let mut id = file_id;
    let mut cwd = String::new();
    let mut created_at = mtime;
    let mut lines: Vec<Line> = Vec::new();
    let mut last_at = 0i64;
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(raw) else { continue };
        match entry.get("type").and_then(Value::as_str) {
            Some("session") => {
                if let Some(header_id) = entry.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    id = header_id.to_owned();
                }
                cwd = entry.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                created_at = session_time(entry.get("timestamp"), mtime);
            }
            Some("message") => {
                let Some(message) = entry.get("message") else { continue };
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                let at = message_ms(&entry, message).unwrap_or(created_at);
                match role {
                    "user" => {
                        let body = text_of(message.get("content").unwrap_or(&Value::Null));
                        if !body.is_empty() {
                            lines.push(Line::new(Role::User, body, at));
                            last_at = last_at.max(at);
                        }
                    }
                    "assistant" => {
                        let body = text_of(message.get("content").unwrap_or(&Value::Null));
                        if !body.is_empty() {
                            lines.push(Line::new(Role::Pet, body, at));
                            last_at = last_at.max(at);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let updated_at = last_at.max(created_at);
    let title = title_from(&lines);
    let pi = PiSessionInfo {
        path: path.to_path_buf(),
        id: id.clone(),
        cwd,
        created_at,
        updated_at,
        title: title.clone(),
        message_count: lines.len(),
    };
    let stored = StoredSession {
        id,
        title,
        created_at,
        updated_at,
        pi_session: Some(path.to_string_lossy().into_owned()),
        parent_id: None,
        role: String::new(),
        space_id: None,
        home: None,
        lines,
    };
    Ok((pi, stored))
}

/// Collects `.jsonl` files under `root`, up to three levels deep, sorted.
fn session_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 3 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    walk(&path, depth + 1, out);
                }
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    out.sort();
    out
}

/// Every Pi session found under the agent directory, newest activity first.
pub fn pi_sessions(agent_dir: &Path) -> Vec<PiSessionInfo> {
    let mut out: Vec<PiSessionInfo> = session_files(&agent_dir.join("sessions"))
        .iter()
        .filter_map(|path| read_pi_session(path).ok().map(|(info, _)| info))
        .collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.created_at.cmp(&a.created_at)));
    out
}

/// All sessions to show: saved conversations plus Pi sessions Workmate has not saved yet.
pub fn summaries(journal: &Journal, agent_dir: &Path) -> Vec<SessionSummary> {
    let stored = list(journal);
    let mut out: Vec<SessionSummary> = stored.iter().map(|(head, lines)| SessionSummary { message_count: *lines, ..summary_of(head) }).collect();
    let known_paths: Vec<String> = stored.iter().filter_map(|(s, _)| s.pi_session.clone()).collect();
    let known_ids: Vec<String> = stored.iter().map(|(s, _)| s.id.clone()).collect();
    // A file a saved conversation already points at is not read at all: these files hold every
    // screenshot of a computer-use session and run to tens of megabytes, and this list is drawn often.
    let unknown = session_files(&agent_dir.join("sessions")).into_iter().filter(|path| !known_paths.iter().any(|p| Path::new(p) == path));
    for info in unknown.filter_map(|path| read_pi_session(&path).ok().map(|(info, _)| info)) {
        let path = info.path.to_string_lossy().into_owned();
        if known_ids.iter().any(|id| id == &info.id) {
            continue;
        }
        out.push(SessionSummary {
            id: info.id,
            title: info.title,
            created_at: info.created_at,
            updated_at: info.updated_at,
            message_count: info.message_count,
            pi_session: Some(path),
            parent_id: None,
            space_id: None,
            home: None,
            imported: true,
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.created_at.cmp(&a.created_at)).then(b.id.cmp(&a.id)));
    out
}

/// Finds and loads a session by id, number in the list, id prefix or part of its title.
/// A Pi session that Workmate has not saved yet is imported and saved on the spot.
pub fn open(journal: &Journal, agent_dir: &Path, query: &str) -> Result<StoredSession, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Say which session to open, for example: open session 1".into());
    }
    if let Some(stored) = load(journal, query) {
        return Ok(stored);
    }
    let all = summaries(journal, agent_dir);
    let wanted: Option<SessionSummary> = if let Ok(index) = query.parse::<usize>() {
        index.checked_sub(1).and_then(|i| all.get(i).cloned())
    } else if let Some(found) = all.iter().find(|s| s.id == query) {
        Some(found.clone())
    } else if let Some(found) = all.iter().find(|s| s.id.starts_with(query)) {
        Some(found.clone())
    } else {
        let needle = query.to_lowercase();
        all.iter().find(|s| s.title.to_lowercase().contains(&needle)).cloned()
    };
    let Some(summary) = wanted else {
        return Err(format!("No session matches \"{query}\". Type \"sessions\" to see them."));
    };
    if let Some(stored) = load(journal, &summary.id) {
        return Ok(stored);
    }
    let path = summary.pi_session.ok_or_else(|| format!("The session \"{}\" has no file to open.", summary.title))?;
    let (_, stored) = read_pi_session(Path::new(&path))?;
    save(journal, &stored)?;
    Ok(stored)
}

/// The most recently active session, imported from Pi's folder if Workmate has not saved it yet.
pub fn most_recent(journal: &Journal, agent_dir: &Path) -> Option<StoredSession> {
    // A worker's conversation is never adopted as the user's main conversation on launch.
    let first = summaries(journal, agent_dir).into_iter().find(|s| s.parent_id.is_none())?;
    open(journal, agent_dir, &first.id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("workmate-sessions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn iso_timestamps_parse_to_epoch_ms() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(parse_iso_ms("2026-12-31T23:59:59Z"), Some(1_798_761_599_000));
        assert_eq!(parse_iso_ms("2027-01-01T01:59:00+02:00"), Some(1_798_761_540_000));
        assert_eq!(parse_iso_ms("2026-12-31T18:59:59-05:00"), Some(1_798_761_599_000));
        assert_eq!(parse_iso_ms("not a date"), None);
    }

    fn talk(id: &str, at: i64, lines: Vec<Line>) -> StoredSession {
        StoredSession { id: id.into(), title: String::new(), created_at: at, updated_at: at, pi_session: None, parent_id: None, role: String::new(), space_id: None, home: None, lines }
    }

    fn texts(journal: &Journal, id: &str) -> Vec<String> {
        let mut read = journal.conn().prepare("SELECT body FROM conversation_lines WHERE conversation_id = ?1 ORDER BY ord").unwrap();
        let bodies: Vec<String> = read.query_map([id], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        bodies.iter().map(|body| serde_json::from_str::<Line>(body).unwrap().text).collect()
    }

    #[test]
    fn saves_lists_and_reopens_conversations() {
        let journal = Journal::in_memory().unwrap();
        let mut a = StoredSession {
            pi_session: Some("/pi/a.jsonl".into()),
            updated_at: 2_000,
            ..talk(&new_id(1_000), 1_000, vec![Line::new(Role::Pet, "Hello.", 1_000), Line::new(Role::User, "Book flights for the trip", 1_200)])
        };
        let b = StoredSession { title: "Newer".into(), updated_at: 4_000, space_id: Some("shop".into()), ..talk(&new_id(3_000), 3_000, vec![]) };
        save(&journal, &a).unwrap();
        save(&journal, &b).unwrap();
        let listed = list(&journal);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, b, "newest first, with its details");
        assert_eq!(listed[1].1, 2, "and how many lines each has");
        assert_eq!(title_from(&a.lines), "Book flights for the trip");
        assert_eq!(load(&journal, &a.id).unwrap(), a);
        a.id = "../settings".into();
        assert!(save(&journal, &a).is_err());
        // The most recent top-level conversation is reopened, never a newer worker conversation.
        let worker = StoredSession { title: "Worker".into(), updated_at: 6_000, parent_id: Some(b.id.clone()), role: "coder".into(), ..talk(&new_id(5_000), 5_000, vec![]) };
        save(&journal, &worker).unwrap();
        assert_eq!(most_recent(&journal, Path::new("/no/agent/here")).unwrap().id, b.id);
        assert_eq!(summary_of(&worker).parent_id.as_deref(), Some(b.id.as_str()));
    }

    #[test]
    fn a_save_writes_only_what_changed_and_keeps_lines_in_order() {
        let journal = Journal::in_memory().unwrap();
        let mut c = talk("c1", 1_000, vec![Line::new(Role::User, "tidy the repo", 1_000), Line::new(Role::Pet, "Done.", 1_300)]);
        save(&journal, &c).unwrap();
        // The store notes every line written, for sending to other devices: count those.
        let written = |j: &Journal, save: &dyn Fn()| {
            j.conn().execute("DELETE FROM sync_outbox", []).unwrap();
            save();
            j.conn().query_row("SELECT COUNT(*) FROM sync_outbox WHERE kind = 'conversation_lines'", [], |r| r.get::<_, i64>(0)).unwrap()
        };

        // Saving again with nothing new writes no line.
        assert_eq!(written(&journal, &|| save(&journal, &c).unwrap()), 0);

        // A line put between two others (the sentence summing up the work goes before the
        // reply), a line whose text changed, and a line added at the end: three lines written.
        c.lines.insert(1, Line::new(Role::Tool, "Done in 4s · 2 commands", 1_400));
        c.lines[2].text = "Done. Two files changed.".into();
        c.lines.push(Line::new(Role::User, "thanks", 1_500));
        assert_eq!(written(&journal, &|| save(&journal, &c).unwrap()), 3);
        assert_eq!(texts(&journal, "c1"), ["tidy the repo", "Done in 4s · 2 commands", "Done. Two files changed.", "thanks"]);
        assert_eq!(load(&journal, "c1").unwrap().lines, c.lines);

        // Lines keep going in between the same two until there is no room left, and still
        // come out in order.
        for n in 0..30 {
            c.lines.insert(1, Line::new(Role::Tool, format!("step {n}"), 2_000 + n));
            save(&journal, &c).unwrap();
        }
        assert_eq!(load(&journal, "c1").unwrap().lines, c.lines);
        assert_eq!(line_count(&journal, "c1"), 34);
    }

    #[test]
    fn the_store_keeps_a_whole_conversation_when_memory_keeps_only_the_end() {
        let journal = Journal::in_memory().unwrap();
        let mut c = talk("long", 1_000, Vec::new());
        // Said five lines at a time, with memory dropping all but the last MAX_LINES, as the
        // session does.
        for n in 0..500 {
            c.lines.push(Line::new(if n % 2 == 0 { Role::User } else { Role::Pet }, format!("line {n}"), 1_000 + n));
            if c.lines.len() > MAX_LINES {
                c.lines.remove(0);
            }
            if n % 5 == 4 {
                save(&journal, &c).unwrap();
            }
        }
        assert_eq!(line_count(&journal, "long"), 500);
        let all = texts(&journal, "long");
        assert_eq!((all[0].as_str(), all[499].as_str()), ("line 0", "line 499"));
        assert!(all.windows(2).all(|w| w[0][5..].parse::<u32>().unwrap() + 1 == w[1][5..].parse::<u32>().unwrap()), "every line, in order");
        // Reopened, it comes back as its last MAX_LINES, and carries on from there.
        let mut reopened = load(&journal, "long").unwrap();
        assert_eq!(reopened.lines, c.lines);
        assert_eq!(summaries(&journal, Path::new("/no/agent/here"))[0].message_count, 500);
        reopened.lines.push(Line::new(Role::User, "line 500", 2_000));
        save(&journal, &reopened).unwrap();
        assert_eq!(texts(&journal, "long").last().unwrap(), "line 500");
        assert_eq!(line_count(&journal, "long"), 501);
    }

    #[test]
    fn conversations_saved_as_files_are_brought_into_the_store() {
        let root = temp_dir("adopt");
        let journal = Journal::in_memory().unwrap();
        // As earlier versions wrote them: no ids on the lines.
        let old = r#"{"id":"0001","title":"Trip","created_at":1000,"updated_at":2000,"pi_session":"/pi/a.jsonl","space_id":"shop",
            "lines":[{"role":"user","text":"Book flights","at":1000},{"role":"pet","text":"Booked.","at":1500}]}"#;
        std::fs::write(root.join("0001.json"), old).unwrap();
        std::fs::write(root.join("broken.json"), "{ not json").unwrap();

        assert_eq!(adopt_files(&journal, &root).unwrap(), 1);
        let trip = load(&journal, "0001").unwrap();
        assert_eq!((trip.title.as_str(), trip.space_id.as_deref(), trip.pi_session.as_deref()), ("Trip", Some("shop"), Some("/pi/a.jsonl")));
        assert_eq!(trip.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Book flights", "Booked."]);
        assert_ne!(trip.lines[0].id, trip.lines[1].id, "each line was given an id");
        // The file is kept under another name, the unreadable one is left alone, and a second
        // run finds nothing to do.
        assert!(root.join("0001.json.moved").exists() && !root.join("0001.json").exists());
        assert!(root.join("broken.json").exists());
        assert_eq!(adopt_files(&journal, &root).unwrap(), 0);
        assert_eq!(line_count(&journal, "0001"), 2);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn pi_session_files_become_workmate_conversations() {
        let root = temp_dir("pi");
        let sessions = root.join("agent/sessions/--work--");
        std::fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join("2026-12-23T10-22-31-848Z_sess-1.jsonl");
        let jsonl = [
            r#"{"type":"session","version":3,"id":"sess-1","timestamp":"2026-12-23T10:22:31.848Z","cwd":"/work"}"#,
            r#"{"type":"model_change","id":"m1","parentId":null,"timestamp":"2026-12-23T10:22:31.906Z","provider":"openrouter","modelId":"m"}"#,
            r#"{"type":"message","id":"u1","parentId":"m1","timestamp":"2026-12-23T10:22:50.000Z","message":{"role":"user","content":"What did we decide about the trip?","timestamp":1798021370000}}"#,
            r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-12-23T10:22:55.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"We booked "},{"type":"text","text":"the 30th."}],"stopReason":"stop","timestamp":1798021375000}}"#,
            r#"{"type":"message","id":"t1","parentId":"a1","timestamp":"2026-12-23T10:22:56.000Z","message":{"role":"toolResult","toolName":"bash","content":[{"type":"text","text":"noise"}],"timestamp":1798021376000}}"#,
        ]
        .join("\n");
        std::fs::write(&path, jsonl).unwrap();
        let (info, stored) = read_pi_session(&path).unwrap();
        assert_eq!(info.id, "sess-1");
        assert_eq!(info.cwd, "/work");
        assert_eq!(info.title, "What did we decide about the trip?");
        assert_eq!(info.message_count, 2);
        assert_eq!(stored.pi_session.as_deref(), Some(path.to_string_lossy().as_ref()));
        let roles: Vec<Role> = stored.lines.iter().map(|l| l.role).collect();
        assert_eq!(roles, vec![Role::User, Role::Pet]);
        assert_eq!(stored.lines[1].text, "We booked the 30th.");
        assert_eq!(stored.lines[0].at, 1798021370000);
        // Listed as an import before saving, then imported by opening it, and not listed twice.
        let journal = Journal::in_memory().unwrap();
        let listed = summaries(&journal, &root.join("agent"));
        assert!(listed.iter().any(|s| s.id == "sess-1" && s.imported && s.message_count == 2));
        let opened = open(&journal, &root.join("agent"), "1").unwrap();
        assert_eq!(opened.id, "sess-1");
        let listed = summaries(&journal, &root.join("agent"));
        assert_eq!(listed.iter().filter(|s| s.id == "sess-1").count(), 1);
        assert!(!listed[0].imported);
        // Once saved, the agent's file is no longer read to list it: unreadable, and still listed.
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(summaries(&journal, &root.join("agent")).len(), 1);
        std::fs::remove_dir_all(root).ok();
    }
}

#[cfg(test)]
mod timing {
    /// How long listing takes against a real agent folder: `WORKMATE_AGENT_DIR=… cargo test … -- --ignored`.
    #[test]
    #[ignore = "reads a real agent folder named by WORKMATE_AGENT_DIR"]
    fn listing_a_real_agent_folder_is_quick() {
        let Ok(dir) = std::env::var("WORKMATE_AGENT_DIR") else { return };
        let empty = crate::journal::Journal::in_memory().unwrap();
        for round in 0..2 {
            let started = std::time::Instant::now();
            let found = super::summaries(&empty, std::path::Path::new(&dir));
            println!("TIMING round {round}: {} sessions, {} lines in the first, {:?}", found.len(), found.first().map_or(0, |s| s.message_count), started.elapsed());
        }
    }
}
