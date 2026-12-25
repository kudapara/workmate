//! One device's copy of the state that devices share, in a form that merges.
//!
//! Every device holds a [`Replica`], changes it freely while offline, and swaps updates with the
//! server when it can. Whatever order the updates arrive in, and however often, every replica
//! ends up the same.
//!
//! The merging is done by Loro (see `docs/sync-plan.md` for why Loro). A replica holds:
//!
//! - **Tables of rows**, such as journal entries and spaces. A row is added under an id only its
//!   device could have made. Each field of a row is kept apart: two devices changing different
//!   fields both win; two changing the same field leave one value everywhere. A row that any
//!   device removed stays removed, even when another device edited it meanwhile.
//! - **Conversations**, each a set of lines by id. A line has a place among the others and can
//!   be replaced; every line added on any device is kept.
//!
//! A replica knows nothing of SQLite. [`crate::mirror`] copies between the two.

use std::collections::{BTreeMap, BTreeSet};

use loro::{ExportMode, Frontiers, LoroDoc, LoroMap, LoroValue, VersionVector, event::Diff};
use serde_json::Value;

/// A row's fields. Values are text, whole numbers, true or false, or nothing.
pub type Row = BTreeMap<String, Value>;

/// How far a replica has got, as bytes to hand to another replica: "send me what I lack".
pub type Version = Vec<u8>;

/// What taking in updates changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// Rows that changed, were added or were removed: `(table, id)`.
    pub rows: BTreeSet<(String, String)>,
    /// Lines that were added or replaced: `(conversation, line id)`.
    pub lines: BTreeSet<(String, String)>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.lines.is_empty()
    }
}

/// Between a row's id and a field's name in a key. Ids and field names never hold it.
const SEP: char = '\u{1f}';
/// The field that marks a row as removed.
const GONE: &str = "";
const TABLE: &str = "t:";
const LINES: &str = "lines:";

pub struct Replica {
    doc: LoroDoc,
}

impl Replica {
    /// An empty replica. `device` must differ on every device.
    pub fn new(device: u64) -> Result<Replica, String> {
        let doc = LoroDoc::new();
        doc.set_peer_id(device).map_err(err)?;
        Ok(Replica { doc })
    }

    /// A replica restored from [`Replica::snapshot`] or [`Replica::trimmed`].
    pub fn load(device: u64, snapshot: &[u8]) -> Result<Replica, String> {
        let doc = LoroDoc::from_snapshot(snapshot).map_err(err)?;
        doc.set_peer_id(device).map_err(err)?;
        Ok(Replica { doc })
    }

    /// Make a row hold these fields, adding it if it is new. Fields that already hold the value
    /// given are left alone, so an unchanged field never overrides another device's change to
    /// it. Returns whether anything was written. A removed row is not brought back.
    pub fn put(&self, table: &str, id: &str, row: &Row) -> Result<bool, String> {
        let map = self.table(table, id)?;
        if map.get(&key(id, GONE)).is_some() {
            return Ok(false);
        }
        let mut wrote = false;
        for (field, value) in row {
            let k = key(id, field);
            let new = cell(value)?;
            if map.get(&k).and_then(|v| v.into_value().ok()).as_ref() != Some(&new) {
                map.insert(&k, new).map_err(err)?;
                wrote = true;
            }
        }
        if wrote {
            self.doc.commit();
        }
        Ok(wrote)
    }

    /// Remove a row for good, on every device. Returns whether it was there to remove.
    pub fn remove(&self, table: &str, id: &str) -> Result<bool, String> {
        let map = self.table(table, id)?;
        if map.get(&key(id, GONE)).is_some() {
            return Ok(false);
        }
        let prefix = key(id, "");
        let mut fields = Vec::new();
        map.for_each(|k, _| {
            if k.starts_with(&prefix) {
                fields.push(k.to_owned());
            }
        });
        // The marker stays for ever. The fields go to save room; one that another device writes
        // meanwhile is ignored, because the marker is there.
        map.insert(&key(id, GONE), true).map_err(err)?;
        for field in &fields {
            map.delete(field).map_err(err)?;
        }
        self.doc.commit();
        Ok(!fields.is_empty())
    }

    /// A row's fields, or `None` when the row was never added or has been removed.
    pub fn row(&self, table: &str, id: &str) -> Option<Row> {
        if bad_name(table) || bad_id(id) {
            return None;
        }
        let map = self.doc.get_map(format!("{TABLE}{table}"));
        if map.get(&key(id, GONE)).is_some() {
            return None;
        }
        let prefix = key(id, "");
        let mut row = Row::new();
        map.for_each(|k, v| {
            if let (Some(field), Ok(value)) = (k.strip_prefix(&prefix), v.into_value()) {
                row.insert(field.to_owned(), plain(&value));
            }
        });
        (!row.is_empty()).then_some(row)
    }

    /// Whether a row has been removed, here or on any device this replica has heard from.
    pub fn removed(&self, table: &str, id: &str) -> bool {
        !bad_name(table) && !bad_id(id) && self.doc.get_map(format!("{TABLE}{table}")).get(&key(id, GONE)).is_some()
    }

    /// Every live row of a table, by id.
    pub fn rows(&self, table: &str) -> BTreeMap<String, Row> {
        let mut rows: BTreeMap<String, Row> = BTreeMap::new();
        if bad_name(table) {
            return rows;
        }
        let mut gone = Vec::new();
        self.doc.get_map(format!("{TABLE}{table}")).for_each(|k, v| {
            let Some((id, field)) = k.split_once(SEP) else { return };
            if field == GONE {
                gone.push(id.to_owned());
            } else if let Ok(value) = v.into_value() {
                rows.entry(id.to_owned()).or_default().insert(field.to_owned(), plain(&value));
            }
        });
        for id in gone {
            rows.remove(&id);
        }
        rows
    }

    /// Add a line to a conversation, or replace one already there (its text changed, or it
    /// moved). `ord` places the line among the others, as in the journal's store; lines with the
    /// same `ord` are told apart by id. Returns whether anything was written.
    pub fn put_line(&self, conversation: &str, id: &str, ord: i64, body: &str) -> Result<bool, String> {
        if bad_name(conversation) || bad_id(id) {
            return Err(format!("not a conversation line: {conversation:?} {id:?}"));
        }
        let map = self.doc.get_map(format!("{LINES}{conversation}"));
        let new: LoroValue = serde_json::json!([ord, body]).to_string().into();
        if map.get(id).and_then(|v| v.into_value().ok()).as_ref() == Some(&new) {
            return Ok(false);
        }
        map.insert(id, new).map_err(err)?;
        self.doc.commit();
        Ok(true)
    }

    /// One line of a conversation: its place and its body.
    pub fn line(&self, conversation: &str, id: &str) -> Option<(i64, String)> {
        if bad_name(conversation) || bad_id(id) {
            return None;
        }
        match self.doc.get_map(format!("{LINES}{conversation}")).get(id)?.into_value().ok()? {
            LoroValue::String(text) => serde_json::from_str(&text).ok(),
            _ => None,
        }
    }

    /// A conversation's lines in order: id, place and body.
    pub fn lines(&self, conversation: &str) -> Vec<(String, i64, String)> {
        let mut lines = Vec::new();
        if bad_name(conversation) {
            return lines;
        }
        self.doc.get_map(format!("{LINES}{conversation}")).for_each(|id, v| {
            if let Ok(LoroValue::String(text)) = v.into_value() {
                if let Ok((ord, body)) = serde_json::from_str::<(i64, String)>(&text) {
                    lines.push((id.to_owned(), ord, body));
                }
            }
        });
        lines.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        lines
    }

    /// How far this replica has got.
    pub fn version(&self) -> Version {
        self.doc.oplog_vv().encode()
    }

    /// Whether this replica knows something a replica at `version` does not.
    pub fn ahead_of(&self, version: &[u8]) -> bool {
        match decode(version) {
            Ok(theirs) => !theirs.includes_vv(&self.doc.oplog_vv()),
            Err(_) => true,
        }
    }

    /// Everything this replica knows that a replica at `version` does not. An empty `version`
    /// asks for everything.
    pub fn updates_since(&self, version: &[u8]) -> Result<Vec<u8>, String> {
        self.doc.export(ExportMode::updates(&decode(version)?)).map_err(err)
    }

    /// Take in updates from another replica and say what they changed. Safe to call with the
    /// same updates twice, and with updates that arrive before the ones they build on: those
    /// wait until the gap is filled.
    pub fn receive(&self, updates: &[u8]) -> Result<Changes, String> {
        let before = self.doc.state_frontiers();
        self.doc.import(updates).map_err(err)?;
        self.changes_since(&before)
    }

    fn changes_since(&self, before: &Frontiers) -> Result<Changes, String> {
        let mut changes = Changes::default();
        let after = self.doc.state_frontiers();
        if *before == after {
            return Ok(changes);
        }
        for (container, diff) in self.doc.diff(before, &after).map_err(err)?.iter() {
            let (Diff::Map(delta), Some(name)) = (diff, container.as_root().map(|root| root.0.to_string())) else { continue };
            if let Some(table) = name.strip_prefix(TABLE) {
                changes.rows.extend(delta.updated.keys().filter_map(|k| k.split_once(SEP)).map(|(id, _)| (table.to_owned(), id.to_owned())));
            } else if let Some(conversation) = name.strip_prefix(LINES) {
                changes.lines.extend(delta.updated.keys().map(|id| (conversation.to_owned(), id.to_string())));
            }
        }
        Ok(changes)
    }

    /// The whole replica, history included, for keeping on disk.
    pub fn snapshot(&self) -> Result<Vec<u8>, String> {
        self.doc.export(ExportMode::Snapshot).map_err(err)
    }

    /// The replica as it stands now with the history before this point dropped. Smaller, and
    /// what a new device starts from; a device that has been away since before the trim can no
    /// longer merge into it and must start again from a fresh copy.
    pub fn trimmed(&self) -> Result<Vec<u8>, String> {
        self.doc.export(ExportMode::shallow_snapshot(&self.doc.oplog_frontiers())).map_err(err)
    }

    fn table(&self, table: &str, id: &str) -> Result<LoroMap, String> {
        if bad_name(table) || bad_id(id) {
            return Err(format!("not a row: {table:?} {id:?}"));
        }
        // Every table is its own top-level map, holding plain values only. Top-level maps of the
        // same name are one map on every device; a map made inside another would be a different
        // map on each device that made it, and one device's rows would be lost.
        Ok(self.doc.get_map(format!("{TABLE}{table}")))
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn key(id: &str, field: &str) -> String {
    format!("{id}{SEP}{field}")
}

/// Loro refuses `/` and NUL in a top-level name.
fn bad_name(name: &str) -> bool {
    name.is_empty() || name.contains(['/', '\0', SEP])
}

fn bad_id(id: &str) -> bool {
    id.is_empty() || id.contains(SEP)
}

fn decode(version: &[u8]) -> Result<VersionVector, String> {
    if version.is_empty() { Ok(VersionVector::default()) } else { VersionVector::decode(version).map_err(err) }
}

fn cell(value: &Value) -> Result<LoroValue, String> {
    Ok(match value {
        Value::Null => LoroValue::Null,
        Value::Bool(b) => (*b).into(),
        Value::String(s) => s.as_str().into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or(0.0).into(),
        },
        other => return Err(format!("a row's field cannot hold {other}")),
    })
}

fn plain(value: &LoroValue) -> Value {
    match value {
        LoroValue::Bool(b) => Value::Bool(*b),
        LoroValue::I64(i) => Value::from(*i),
        LoroValue::Double(d) => Value::from(*d),
        LoroValue::String(s) => Value::String(s.to_string()),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn row(fields: Value) -> Row {
        fields.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Both replicas send each other what the other lacks.
    fn meet(a: &Replica, b: &Replica) -> (Changes, Changes) {
        let (to_b, to_a) = (a.updates_since(&b.version()).unwrap(), b.updates_since(&a.version()).unwrap());
        (a.receive(&to_a).unwrap(), b.receive(&to_b).unwrap())
    }

    #[test]
    fn edits_to_different_fields_both_win() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.put("entries", "t1", &row(json!({"kind": "todo", "body": "Send the invoice", "done": 0, "space_id": null}))).unwrap();
        meet(&laptop, &phone);
        assert_eq!(phone.row("entries", "t1").unwrap()["space_id"], Value::Null);

        // Each device writes the whole row as it sees it; only what differs is sent.
        laptop.put("entries", "t1", &row(json!({"kind": "todo", "body": "Send the March invoice", "done": 0}))).unwrap();
        phone.put("entries", "t1", &row(json!({"kind": "todo", "body": "Send the invoice", "done": 1}))).unwrap();
        let (at_laptop, at_phone) = meet(&laptop, &phone);

        let todo = laptop.row("entries", "t1").unwrap();
        assert_eq!((todo["body"].as_str(), todo["done"].as_i64()), (Some("Send the March invoice"), Some(1)));
        assert_eq!(laptop.rows("entries"), phone.rows("entries"));
        assert_eq!(at_laptop.rows, [("entries".to_owned(), "t1".to_owned())].into());
        assert_eq!(at_phone.rows, at_laptop.rows);
        assert!(!laptop.put("entries", "t1", &todo).unwrap(), "nothing differs, nothing is written");
        assert!(!laptop.ahead_of(&phone.version()) && !phone.ahead_of(&laptop.version()));
    }

    #[test]
    fn a_removed_row_stays_removed_when_someone_edited_it_meanwhile() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.put("entries", "n1", &row(json!({"body": "Old idea", "done": 0}))).unwrap();
        meet(&laptop, &phone);

        assert!(laptop.remove("entries", "n1").unwrap());
        assert!(phone.put("entries", "n1", &row(json!({"body": "Old idea, revisited"}))).unwrap());
        assert!(phone.ahead_of(&laptop.version()));
        let (_, at_phone) = meet(&laptop, &phone);

        assert!(at_phone.rows.contains(&("entries".to_owned(), "n1".to_owned())), "the phone is told its row went");
        for device in [&laptop, &phone] {
            assert!(device.rows("entries").is_empty());
            assert!(device.row("entries", "n1").is_none() && device.removed("entries", "n1"));
            assert!(!device.put("entries", "n1", &row(json!({"done": 1}))).unwrap(), "a removed row is not brought back");
        }
    }

    #[test]
    fn a_conversation_started_on_two_devices_keeps_every_line() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.put_line("c1", "l1", 100, "from the laptop").unwrap();
        phone.put_line("c1", "p1", 100, "from the phone").unwrap();
        phone.put_line("c1", "p2", 200, "noted").unwrap();
        meet(&laptop, &phone);
        // The laptop puts a line between two others and rewrites one, as the session does when
        // the sentence summing up a turn arrives.
        laptop.put_line("c1", "l2", 150, "Done in 2s").unwrap();
        laptop.put_line("c1", "p2", 200, "noted, and done").unwrap();
        let (_, at_phone) = meet(&laptop, &phone);

        let texts: Vec<String> = phone.lines("c1").into_iter().map(|(_, _, body)| body).collect();
        assert_eq!(texts, ["from the laptop", "from the phone", "Done in 2s", "noted, and done"]);
        assert_eq!(laptop.lines("c1"), phone.lines("c1"));
        assert_eq!(at_phone.lines, [("c1".to_owned(), "l2".to_owned()), ("c1".to_owned(), "p2".to_owned())].into());
        assert_eq!(phone.line("c1", "l2"), Some((150, "Done in 2s".to_owned())));
        assert!(laptop.put_line("a/b", "x", 1, "").is_err());
    }

    #[test]
    fn a_replica_comes_back_from_disk_and_from_a_trimmed_copy() {
        let laptop = Replica::new(1).unwrap();
        laptop.put("entries", "f1", &row(json!({"body": "Focus", "meta": "{\"minutes\":25}", "done": 0}))).unwrap();
        laptop.put("entries", "old", &row(json!({"body": "gone"}))).unwrap();
        laptop.remove("entries", "old").unwrap();
        laptop.put_line("c1", "l1", 100, "hello").unwrap();

        for (device, trim) in [(2, false), (3, true)] {
            let bytes = if trim { laptop.trimmed() } else { laptop.snapshot() }.unwrap();
            let phone = Replica::load(device, &bytes).unwrap();
            assert_eq!(phone.rows("entries"), laptop.rows("entries"));
            assert!(phone.removed("entries", "old"));
            assert_eq!(phone.lines("c1"), laptop.lines("c1"));
            // And it carries on from there.
            phone.put("entries", "f1", &row(json!({"done": 1}))).unwrap();
            laptop.receive(&phone.updates_since(&laptop.version()).unwrap()).unwrap();
            assert_eq!(laptop.row("entries", "f1").unwrap()["done"], json!(1));
            laptop.put("entries", "f1", &row(json!({"done": 0}))).unwrap();
        }
    }

    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }
    }

    /// Three devices add, edit and remove rows and add lines, going on and offline as they
    /// please. Updates reach the others in any order, some twice, some long after later ones.
    /// Once everything has been delivered the devices must hold the same rows and lines, no row
    /// may have gone missing, and no row anyone removed may be back.
    fn devices_agree(seed: u64) {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let devices: Vec<Replica> = (1..=3).map(|d| Replica::new(d).unwrap()).collect();
        // What each device last sent, so the next send carries only what is new.
        let mut sent: Vec<Version> = vec![Vec::new(); 3];
        let mut in_flight: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut added: Vec<String> = Vec::new();
        let mut removed: BTreeSet<String> = BTreeSet::new();
        let mut lines = 0;

        for step in 0..250_i64 {
            let d = dice.roll(3);
            match dice.roll(10) {
                0..=3 => {
                    let id = format!("e{}", added.len());
                    devices[d].put("entries", &id, &row(json!({"kind": "note", "body": format!("row {id} from device {d}"), "done": 0, "created_at": step}))).unwrap();
                    added.push(id);
                }
                4..=6 if !added.is_empty() => {
                    let id = &added[dice.roll(added.len())];
                    // Only a row this device has can be edited on it.
                    if devices[d].row("entries", id).is_some() {
                        let edit = match dice.roll(3) {
                            0 => json!({"body": format!("edited at {step} on {d}")}),
                            1 => json!({"done": dice.roll(2)}),
                            _ => json!({"space_id": format!("space{}", dice.roll(3)), "updated_at": step}),
                        };
                        devices[d].put("entries", id, &row(edit)).unwrap();
                    }
                }
                7 if !added.is_empty() => {
                    let id = &added[dice.roll(added.len())];
                    if devices[d].row("entries", id).is_some() && devices[d].remove("entries", id).unwrap() {
                        removed.insert(id.clone());
                    }
                }
                // A new line, or now and then a change to one that may exist elsewhere already.
                _ => {
                    let fresh = lines == 0 || dice.roll(4) > 0;
                    let n = if fresh { lines } else { dice.roll(lines) };
                    devices[d].put_line(&format!("c{}", n % 2), &format!("l{n}"), dice.roll(50) as i64, &format!("from {d} at {step}")).unwrap();
                    lines += usize::from(fresh);
                }
            }
            if dice.roll(4) == 0 {
                let updates = devices[d].updates_since(&sent[d]).unwrap();
                sent[d] = devices[d].version();
                for to in (0..3).filter(|to| *to != d) {
                    in_flight.push((to, updates.clone()));
                    if dice.roll(5) == 0 {
                        in_flight.push((to, updates.clone()));
                    }
                }
            }
            for _ in 0..dice.roll(3) {
                if in_flight.is_empty() {
                    break;
                }
                let (to, updates) = in_flight.swap_remove(dice.roll(in_flight.len()));
                devices[to].receive(&updates).unwrap();
            }
        }
        // Everyone comes online. Two rounds, because the first passes on what a device only
        // learnt from another.
        for _ in 0..2 {
            for d in 0..3 {
                let updates = devices[d].updates_since(&sent[d]).unwrap();
                sent[d] = devices[d].version();
                in_flight.extend((0..3).filter(|to| *to != d).map(|to| (to, updates.clone())));
            }
            while !in_flight.is_empty() {
                let (to, updates) = in_flight.swap_remove(dice.roll(in_flight.len()));
                devices[to].receive(&updates).unwrap();
            }
        }

        let rows = devices[0].rows("entries");
        for device in &devices[1..] {
            assert_eq!(device.rows("entries"), rows, "seed {seed}: rows differ");
            for c in ["c0", "c1"] {
                assert_eq!(device.lines(c), devices[0].lines(c), "seed {seed}: lines differ");
            }
        }
        for id in &removed {
            assert!(!rows.contains_key(id), "seed {seed}: removed row {id} came back");
        }
        assert_eq!(rows.len() + removed.len(), added.len(), "seed {seed}: a row went missing");
        assert_eq!(devices[0].lines("c0").len() + devices[0].lines("c1").len(), lines, "seed {seed}: a line went missing");
    }

    #[test]
    fn devices_end_up_the_same_whatever_order_updates_arrive_in() {
        for seed in 1..=60 {
            devices_agree(seed);
        }
    }
}
