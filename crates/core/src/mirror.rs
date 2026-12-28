//! Keeps the journal and this device's [`Replica`] the same.
//!
//! The app reads and writes the journal's SQLite tables as it always has. Triggers note every
//! row it touches in an outbox. [`Mirror::step`] then does three things in one transaction:
//! copies the noted rows into the replica, takes in updates from other devices, and writes what
//! those changed back into the tables. The replica's own bytes are kept in the same database,
//! in the same transaction, so the two cannot drift apart across a crash.
//!
//! What is shared: journal entries, spaces (but not their settings overrides, which hold paths
//! and keys' names that belong to one machine), conversations and their lines, and the list of
//! devices. The path to a conversation's agent session stays on the device that runs it.

use rusqlite::{Connection, Transaction, TransactionBehavior, types::ValueRef};
use serde_json::Value;

use crate::journal::{Journal, JournalError};
use crate::replica::{Changes, Replica, Row};

struct Table {
    name: &'static str,
    /// The columns that are shared. Any other column of the table stays local.
    columns: &'static [&'static str],
    /// Columns a row cannot be written without.
    needed: &'static [&'static str],
    /// The column that marks a row as removed for good, if the table has one.
    removed_at: Option<&'static str>,
}

const TABLES: [Table; 4] = [
    Table { name: "entries", columns: &["kind", "body", "meta", "done", "created_at", "updated_at", "space_id"], needed: &["kind", "body", "created_at", "updated_at"], removed_at: Some("deleted_at") },
    // Archiving a space can be undone, so it is a field like any other, not a removal.
    Table { name: "spaces", columns: &["name", "handle", "purpose", "brief", "persona", "created_at", "updated_at", "deleted_at"], needed: &["name", "handle", "created_at", "updated_at"], removed_at: None },
    Table { name: "conversations", columns: &["title", "created_at", "updated_at", "parent_id", "role", "space_id", "home"], needed: &["created_at", "updated_at"], removed_at: None },
    Table { name: "devices", columns: &["name", "kind", "created_at", "updated_at"], needed: &[], removed_at: None },
];

/// The outbox name for conversation lines, whose key is the conversation and the line.
const LINES: &str = "conversation_lines";
const SEP: char = '\u{1f}';
/// Past this many saved pieces the replica is written out whole and the pieces dropped.
const COMPACT_AFTER: i64 = 64;

/// Sets up the outbox: called whenever a journal is opened.
pub(crate) fn prepare(conn: &Connection) -> Result<(), JournalError> {
    let mut sql = String::new();
    for table in &TABLES {
        for (event, tag) in [("INSERT", "i"), ("UPDATE", "u")] {
            sql.push_str(&format!(
                "CREATE TRIGGER IF NOT EXISTS sync_{0}_{tag} AFTER {event} ON {0} BEGIN INSERT INTO sync_outbox (kind, id) SELECT '{0}', new.id WHERE NOT EXISTS (SELECT 1 FROM sync_outbox WHERE kind = '{0}' AND id = new.id); END;",
                table.name
            ));
        }
    }
    for (event, tag) in [("INSERT", "i"), ("UPDATE", "u")] {
        sql.push_str(&format!(
            "CREATE TRIGGER IF NOT EXISTS sync_{LINES}_{tag} AFTER {event} ON {LINES} BEGIN INSERT INTO sync_outbox (kind, id) SELECT '{LINES}', new.conversation_id || char(31) || new.id WHERE NOT EXISTS (SELECT 1 FROM sync_outbox WHERE kind = '{LINES}' AND id = new.conversation_id || char(31) || new.id); END;"
        ));
    }
    conn.execute_batch(&sql)?;
    // (Not INSERT OR IGNORE: inside a trigger, the statement that fired it decides what a
    // conflict does, and an upsert's answer is to fail.)
    // Rows written before the outbox existed are noted once.
    if meta(conn, "noted")?.is_none() {
        for table in &TABLES {
            conn.execute(&format!("INSERT OR IGNORE INTO sync_outbox (kind, id) SELECT '{0}', id FROM {0}", table.name), [])?;
        }
        conn.execute(&format!("INSERT OR IGNORE INTO sync_outbox (kind, id) SELECT '{LINES}', conversation_id || char(31) || id FROM {LINES}"), [])?;
        set_meta(conn, "noted", "1")?;
    }
    Ok(())
}

fn meta(conn: &Connection, key: &str) -> Result<Option<String>, JournalError> {
    let mut read = conn.prepare("SELECT value FROM sync_meta WHERE key = ?1")?;
    let mut rows = read.query([key])?;
    Ok(match rows.next()? {
        Some(row) => Some(row.get(0)?),
        None => None,
    })
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), JournalError> {
    conn.execute("INSERT INTO sync_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", [key, value])?;
    Ok(())
}

/// A value kept for this device alone, beside the shared state: the server's address, say.
pub fn note(journal: &Journal, key: &str) -> Option<String> {
    meta(journal.conn(), &format!("note:{key}")).ok().flatten()
}

pub fn set_note(journal: &Journal, key: &str, value: &str) -> Result<(), String> {
    set_meta(journal.conn(), &format!("note:{key}"), value).map_err(|e| e.to_string())
}

/// This device's id, made the first time it is asked for.
pub fn device_id(journal: &Journal) -> Result<String, String> {
    let conn = journal.conn();
    if let Some(id) = meta(conn, "device").map_err(|e| e.to_string())? {
        return Ok(id);
    }
    // A random 63-bit number: it is also the device's name inside the replica.
    let id: i64 = conn.query_row("SELECT abs(random() % 9223372036854775807) + 1", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    set_meta(conn, "device", &id.to_string()).map_err(|e| e.to_string())?;
    Ok(id.to_string())
}

/// Every device this one knows of: id, name and kind.
pub fn devices(journal: &Journal) -> Vec<(String, String, String)> {
    let Ok(mut read) = journal.conn().prepare("SELECT id, name, kind FROM devices ORDER BY created_at, id") else { return Vec::new() };
    let Ok(rows) = read.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) else { return Vec::new() };
    rows.filter_map(Result::ok).collect()
}

pub struct Mirror {
    replica: Replica,
    device: String,
}

impl Mirror {
    /// Opens this device's replica from the journal it is kept in.
    pub fn open(journal: &Journal) -> Result<Mirror, String> {
        let device = device_id(journal)?;
        let replica = load(journal.conn(), &device)?;
        Ok(Mirror { replica, device })
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    /// Says who this device is, for the others to show.
    pub fn announce(&self, journal: &Journal, name: &str, kind: &str, now_ms: i64) -> Result<(), String> {
        journal
            .conn()
            .execute(
                "INSERT INTO devices (id, name, kind, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET name = ?2, kind = ?3, updated_at = ?4 WHERE name <> ?2 OR kind <> ?3",
                rusqlite::params![self.device, name, kind, now_ms],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Copies what the app changed into the replica, takes in `incoming` updates from other
    /// devices, and writes what those changed into the journal. Returns what other devices
    /// changed here. After it, [`Replica::updates_since`] has everything to send on.
    pub fn step(&mut self, journal: &Journal, incoming: &[Vec<u8>], now_ms: i64) -> Result<Changes, String> {
        // Nothing noted and nothing arriving is the usual case, and costs one small read.
        if incoming.is_empty() && !journal.conn().query_row("SELECT EXISTS (SELECT 1 FROM sync_outbox)", [], |r| r.get::<_, bool>(0)).map_err(sql)? {
            return Ok(Changes::default());
        }
        match self.step_in(journal.conn(), incoming, now_ms) {
            Ok(changes) => Ok(changes),
            Err(e) => {
                // The transaction was undone; the replica in memory may be ahead of it. Go back
                // to what the database holds.
                self.replica = load(journal.conn(), &self.device)?;
                Err(e)
            }
        }
    }

    fn step_in(&mut self, conn: &Connection, incoming: &[Vec<u8>], now_ms: i64) -> Result<Changes, String> {
        // Taken at once, so the agent's own process cannot write between the steps.
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(sql)?;
        let before = self.replica.version();

        let noted: Vec<(String, String)> = {
            let mut read = tx.prepare("SELECT kind, id FROM sync_outbox").map_err(sql)?;
            let rows = read.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for (kind, id) in &noted {
            if kind == LINES {
                if let Some((conversation, line)) = id.split_once(SEP) {
                    self.send_line(&tx, conversation, line)?;
                }
            } else if let Some(table) = TABLES.iter().find(|t| t.name == kind) {
                self.send_row(&tx, table, id)?;
            }
        }

        let mut changes = Changes::default();
        for updates in incoming {
            let changed = self.replica.receive(updates)?;
            changes.rows.extend(changed.rows);
            changes.lines.extend(changed.lines);
        }
        for (name, id) in &changes.rows {
            if let Some(table) = TABLES.iter().find(|t| t.name == name) {
                self.take_row(&tx, table, id, now_ms)?;
            }
        }
        for (conversation, line) in &changes.lines {
            if let Some((ord, body)) = self.replica.line(conversation, line) {
                tx.execute(
                    &format!("INSERT INTO {LINES} (conversation_id, id, ord, body) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(conversation_id, id) DO UPDATE SET ord = ?3, body = ?4"),
                    rusqlite::params![conversation, line, ord, body],
                )
                .map_err(sql)?;
            }
        }

        if self.replica.ahead_of(&before) {
            tx.execute("INSERT INTO sync_doc (bytes) VALUES (?1)", [self.replica.updates_since(&before)?]).map_err(sql)?;
            if tx.query_row("SELECT COUNT(*) FROM sync_doc", [], |r| r.get::<_, i64>(0)).map_err(sql)? > COMPACT_AFTER {
                tx.execute("DELETE FROM sync_doc", []).map_err(sql)?;
                tx.execute("INSERT INTO sync_doc (bytes) VALUES (?1)", [self.replica.snapshot()?]).map_err(sql)?;
            }
        }
        // Everything noted has been sent, and what this step wrote came from the replica.
        tx.execute("DELETE FROM sync_outbox", []).map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(changes)
    }

    /// A row the app touched goes into the replica.
    fn send_row(&self, tx: &Transaction<'_>, table: &Table, id: &str) -> Result<(), String> {
        // A conversation made here is at home here.
        if table.name == "conversations" {
            tx.execute("UPDATE conversations SET home = ?1 WHERE id = ?2 AND home IS NULL", [self.device.as_str(), id]).map_err(sql)?;
        }
        let gone = table.removed_at.map(|c| format!(", {c} IS NOT NULL")).unwrap_or_default();
        let mut read = tx.prepare(&format!("SELECT {}{gone} FROM {} WHERE id = ?1", table.columns.join(", "), table.name)).map_err(sql)?;
        let mut rows = read.query([id]).map_err(sql)?;
        let Some(found) = rows.next().map_err(sql)? else { return Ok(()) };
        if table.removed_at.is_some() && found.get::<_, bool>(table.columns.len()).map_err(sql)? {
            self.replica.remove(table.name, id)?;
            return Ok(());
        }
        let mut row = Row::new();
        for (i, column) in table.columns.iter().enumerate() {
            let value = match found.get_ref(i).map_err(sql)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => Value::from(n),
                ValueRef::Real(n) => Value::from(n),
                ValueRef::Text(text) => Value::String(String::from_utf8_lossy(text).into_owned()),
                ValueRef::Blob(_) => continue,
            };
            row.insert((*column).to_owned(), value);
        }
        self.replica.put(table.name, id, &row)?;
        Ok(())
    }

    fn send_line(&self, tx: &Transaction<'_>, conversation: &str, line: &str) -> Result<(), String> {
        let mut read = tx.prepare(&format!("SELECT ord, body FROM {LINES} WHERE conversation_id = ?1 AND id = ?2")).map_err(sql)?;
        let mut rows = read.query([conversation, line]).map_err(sql)?;
        if let Some(found) = rows.next().map_err(sql)? {
            self.replica.put_line(conversation, line, found.get(0).map_err(sql)?, &found.get::<_, String>(1).map_err(sql)?)?;
        }
        Ok(())
    }

    /// A row another device changed goes into the journal.
    fn take_row(&self, tx: &Transaction<'_>, table: &Table, id: &str, now_ms: i64) -> Result<(), String> {
        if self.replica.removed(table.name, id) {
            if let Some(column) = table.removed_at {
                tx.execute(&format!("UPDATE {} SET {column} = ?1 WHERE id = ?2 AND {column} IS NULL", table.name), rusqlite::params![now_ms, id]).map_err(sql)?;
            }
            return Ok(());
        }
        let Some(row) = self.replica.row(table.name, id) else { return Ok(()) };
        // A row can arrive in parts when its updates do; it is written once it is whole.
        if table.needed.iter().any(|c| row.get(*c).is_none_or(Value::is_null)) {
            return Ok(());
        }
        let columns: Vec<&str> = table.columns.iter().copied().filter(|c| row.contains_key(*c)).collect();
        let places: Vec<String> = (0..columns.len()).map(|i| format!("?{}", i + 2)).collect();
        let sets: Vec<String> = columns.iter().map(|c| format!("{c} = excluded.{c}")).collect();
        let statement = if columns.is_empty() {
            format!("INSERT OR IGNORE INTO {} (id) VALUES (?1)", table.name)
        } else {
            format!("INSERT INTO {} (id, {}) VALUES (?1, {}) ON CONFLICT(id) DO UPDATE SET {}", table.name, columns.join(", "), places.join(", "), sets.join(", "))
        };
        let mut values: Vec<rusqlite::types::Value> = vec![id.to_owned().into()];
        for column in &columns {
            values.push(match &row[*column] {
                Value::Null => rusqlite::types::Value::Null,
                Value::Bool(b) => i64::from(*b).into(),
                Value::Number(n) => n.as_i64().map(Into::into).unwrap_or_else(|| n.as_f64().unwrap_or(0.0).into()),
                Value::String(s) => s.clone().into(),
                other => other.to_string().into(),
            });
        }
        tx.execute(&statement, rusqlite::params_from_iter(values)).map_err(sql)?;
        Ok(())
    }
}

fn sql(e: rusqlite::Error) -> String {
    format!("journal: {e}")
}

fn load(conn: &Connection, device: &str) -> Result<Replica, String> {
    let replica = Replica::new(device.parse().map_err(|_| format!("not a device id: {device}"))?)?;
    let mut read = conn.prepare("SELECT bytes FROM sync_doc ORDER BY seq").map_err(sql)?;
    let pieces = read.query_map([], |r| r.get::<_, Vec<u8>>(0)).map_err(sql)?;
    for piece in pieces {
        replica.receive(&piece.map_err(sql)?)?;
    }
    Ok(replica)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::journal::Kind;
    use crate::session::{Line, Role};
    use crate::sessions::{self, StoredSession};

    struct Device {
        journal: Journal,
        mirror: Mirror,
    }

    fn device() -> Device {
        let journal = Journal::in_memory().unwrap();
        let mirror = Mirror::open(&journal).unwrap();
        Device { journal, mirror }
    }

    /// The two devices reach each other: each sends what the other lacks.
    fn meet(a: &mut Device, b: &mut Device) -> (Changes, Changes) {
        a.mirror.step(&a.journal, &[], 1).unwrap();
        b.mirror.step(&b.journal, &[], 1).unwrap();
        let to_b = a.mirror.replica().updates_since(&b.mirror.replica().version()).unwrap();
        let to_a = b.mirror.replica().updates_since(&a.mirror.replica().version()).unwrap();
        (a.mirror.step(&a.journal, &[to_a], 2).unwrap(), b.mirror.step(&b.journal, &[to_b], 2).unwrap())
    }

    fn bodies(d: &Device) -> Vec<String> {
        let mut all: Vec<String> = d.journal.recent(100).unwrap().into_iter().map(|e| e.body).collect();
        all.sort();
        all
    }

    #[test]
    fn what_is_written_on_one_device_shows_on_the_other() {
        let (mut laptop, mut desk) = (device(), device());
        assert_ne!(laptop.mirror.device(), desk.mirror.device());
        let todo = laptop.journal.add(Kind::Todo, "Send the invoice", json!({"due": "Friday"}), 100).unwrap();
        desk.journal.add(Kind::Note, "API key rotates Friday", json!({}), 110).unwrap();
        meet(&mut laptop, &mut desk);
        assert_eq!(bodies(&laptop), ["API key rotates Friday", "Send the invoice"]);
        assert_eq!(bodies(&desk), bodies(&laptop));
        assert_eq!(desk.journal.get(&todo.id).unwrap().unwrap(), todo, "kind, details and times arrive whole");
        assert_eq!(desk.journal.search("invoice", 5).unwrap().len(), 1, "and can be searched for");

        // Ticked on one, moved to a space on the other, both offline: both stick.
        let shop = laptop.journal.create_space("Shop", "The web shop", 200).unwrap();
        meet(&mut laptop, &mut desk);
        assert_eq!(desk.journal.space(&shop.id).unwrap().unwrap().name, "Shop");
        laptop.journal.move_entry(&todo.id, &shop.id, 300).unwrap();
        desk.journal.set_done(&todo.id, true, 310).unwrap();
        let (at_laptop, _) = meet(&mut laptop, &mut desk);
        assert!(at_laptop.rows.contains(&("entries".to_owned(), todo.id.clone())));
        for d in [&laptop, &desk] {
            let merged = d.journal.get(&todo.id).unwrap().unwrap();
            assert_eq!((merged.done, merged.space_id.as_str()), (true, shop.id.as_str()));
        }
        // With nothing new, meeting changes nothing and notes nothing to send.
        let (a, b) = meet(&mut laptop, &mut desk);
        assert!(a.is_empty() && b.is_empty());
        assert!(!laptop.mirror.replica().ahead_of(&desk.mirror.replica().version()));
    }

    #[test]
    fn a_note_deleted_on_one_device_stays_deleted() {
        let (mut laptop, mut desk) = (device(), device());
        let note = laptop.journal.add(Kind::Note, "Old idea", json!({}), 100).unwrap();
        meet(&mut laptop, &mut desk);
        laptop.journal.delete(&note.id, 200).unwrap();
        desk.journal.rewrite(&note.id, "Old idea, revisited", json!({}), 210).unwrap();
        meet(&mut laptop, &mut desk);
        meet(&mut laptop, &mut desk);
        assert!(bodies(&laptop).is_empty() && bodies(&desk).is_empty());
        assert!(desk.journal.get(&note.id).unwrap().is_none());
    }

    #[test]
    fn a_conversation_shows_on_the_other_device_and_stays_at_home_on_the_first() {
        let (mut server, mut desk) = (device(), device());
        let mut talk = StoredSession {
            id: "c1".into(),
            title: "Tidy the repo".into(),
            created_at: 100,
            updated_at: 200,
            pi_session: Some("/srv/pi/c1.jsonl".into()),
            parent_id: None,
            role: String::new(),
            space_id: None,
            home: None,
            lines: vec![Line::new(Role::User, "tidy the repo", 100), Line::new(Role::Pet, "Done.", 200)],
        };
        sessions::save(&server.journal, &talk).unwrap();
        meet(&mut server, &mut desk);

        let seen = sessions::load(&desk.journal, "c1").unwrap();
        assert_eq!(seen.lines, talk.lines);
        assert_eq!(seen.title, "Tidy the repo");
        assert_eq!(seen.home.as_deref(), Some(server.mirror.device()), "it names the device its agent runs on");
        assert_eq!(seen.pi_session, None, "the path to the agent's session means nothing elsewhere and is not sent");
        assert_eq!(sessions::load(&server.journal, "c1").unwrap().pi_session.as_deref(), Some("/srv/pi/c1.jsonl"));

        // The home device carries on: a line goes in before the reply, the reply changes.
        talk.lines.insert(1, Line::new(Role::Tool, "Done in 4s · 2 commands", 150));
        talk.lines[2].text = "Done. Two files changed.".into();
        talk.home = Some(server.mirror.device().to_owned());
        sessions::save(&server.journal, &talk).unwrap();
        let (_, at_desk) = meet(&mut server, &mut desk);
        assert_eq!(at_desk.lines.len(), 2, "only the two lines that changed are sent");
        assert_eq!(sessions::load(&desk.journal, "c1").unwrap().lines, talk.lines);
    }

    #[test]
    fn a_device_picks_up_where_it_left_off_and_brings_what_it_had_before() {
        let dir = std::env::temp_dir().join(format!("workmate-mirror-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("journal.db");
        let mut desk = device();
        let (device, version) = {
            let journal = Journal::open(&path).unwrap();
            // Written before this device ever synced.
            journal.add(Kind::Note, "from before", json!({}), 50).unwrap();
            let mut laptop = Device { mirror: Mirror::open(&journal).unwrap(), journal };
            meet(&mut laptop, &mut desk);
            assert_eq!(bodies(&desk), ["from before"]);
            // Enough steps that the saved pieces are folded into one.
            for n in 0..(COMPACT_AFTER + 10) {
                laptop.journal.add(Kind::Note, &format!("note {n}"), json!({}), 100 + n).unwrap();
                laptop.mirror.step(&laptop.journal, &[], 100 + n).unwrap();
            }
            assert!(laptop.journal.conn().query_row("SELECT COUNT(*) FROM sync_doc", [], |r| r.get::<_, i64>(0)).unwrap() <= COMPACT_AFTER);
            (laptop.mirror.device().to_owned(), laptop.mirror.replica().version())
        };
        // Quit and started again: the same device, at the same point, with nothing to resend.
        let journal = Journal::open(&path).unwrap();
        let mut laptop = Device { mirror: Mirror::open(&journal).unwrap(), journal };
        assert_eq!(laptop.mirror.device(), device);
        assert!(!laptop.mirror.replica().ahead_of(&version) && laptop.mirror.replica().updates_since(&version).is_ok());
        assert_eq!(bodies(&laptop).len(), COMPACT_AFTER as usize + 11);
        meet(&mut laptop, &mut desk);
        assert_eq!(bodies(&desk).len(), COMPACT_AFTER as usize + 11);
        assert_eq!(bodies(&desk), bodies(&laptop));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn devices_learn_each_others_names() {
        let (mut server, mut desk) = (device(), device());
        server.mirror.announce(&server.journal, "vps", "server", 10).unwrap();
        desk.mirror.announce(&desk.journal, "studio", "desktop", 10).unwrap();
        meet(&mut server, &mut desk);
        let name: String = desk.journal.conn().query_row("SELECT name || ' ' || kind FROM devices WHERE id = ?1", [server.mirror.device()], |r| r.get(0)).unwrap();
        assert_eq!(name, "vps server");
        assert_eq!(server.journal.conn().query_row("SELECT COUNT(*) FROM devices", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(note(&desk.journal, "server"), None);
        set_note(&desk.journal, "server", "ssh://vps").unwrap();
        assert_eq!(note(&desk.journal, "server").as_deref(), Some("ssh://vps"));
    }
}
