//! One device's copy of a stream of shared state, in a form that merges.
//!
//! A stream is the journal rows and conversations of one space (or of one person). Every device
//! holds a [`Replica`] of each stream it follows, changes it freely while offline, and swaps
//! updates with the server when it can. Whatever order the updates arrive in, and however often,
//! every replica ends up the same.
//!
//! The merging is done by Loro (see `docs/sync-plan.md` for why Loro), and the rules are:
//!
//! - A journal row is added once, under an id only its device could have made.
//! - Each editable field of a row (`body`, `meta`, `done`, `space_id`) is kept apart: two devices
//!   changing different fields both win; two changing the same field leave one value everywhere.
//! - A row that any device removed stays removed, even when another device edited it meanwhile.
//! - A conversation keeps every line added on any device, in the order their places give. A
//!   line changed on two devices at once ends up as one of the two everywhere.
//!
//! Nothing here touches the SQLite journal yet: the client engine that copies between the two is
//! a later step of the plan.

use std::collections::BTreeMap;

use loro::{ExportMode, LoroDoc, LoroMap, LoroValue, ValueOrContainer, VersionVector};
use serde_json::Value;

use crate::journal::{Entry, Kind};

/// The root map holding one child map per journal row, keyed by row id.
const ENTRIES: &str = "entries";

/// A change to one field of a journal row.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Body(String),
    Meta(Value),
    Done(bool),
    Space(String),
}

/// How far a replica has got, as bytes to hand to another replica: "send me what I lack".
pub type Version = Vec<u8>;

pub struct Replica {
    doc: LoroDoc,
}

impl Replica {
    /// An empty replica. `device` must differ on every device that writes to the stream.
    pub fn new(device: u64) -> Result<Replica, String> {
        let doc = LoroDoc::new();
        doc.set_peer_id(device).map_err(|e| e.to_string())?;
        Ok(Replica { doc })
    }

    /// A replica restored from [`Replica::snapshot`] or [`Replica::trimmed`].
    pub fn load(device: u64, snapshot: &[u8]) -> Result<Replica, String> {
        let doc = LoroDoc::from_snapshot(snapshot).map_err(|e| e.to_string())?;
        doc.set_peer_id(device).map_err(|e| e.to_string())?;
        Ok(Replica { doc })
    }

    /// Add a journal row. The id must be new to the whole stream.
    pub fn add(&self, entry: &Entry) -> Result<(), String> {
        let row = self.doc.get_map(ENTRIES).insert_container(&entry.id, LoroMap::new()).map_err(|e| e.to_string())?;
        let put = |key: &str, value: LoroValue| row.insert(key, value).map_err(|e| e.to_string());
        put("kind", entry.kind.as_str().into())?;
        put("body", entry.body.as_str().into())?;
        put("meta", entry.meta.to_string().into())?;
        put("done", entry.done.into())?;
        put("space_id", entry.space_id.as_str().into())?;
        put("created_at", entry.created_at.into())?;
        put("updated_at", entry.updated_at.into())?;
        self.doc.commit();
        Ok(())
    }

    /// Change one field of a row. `Ok(false)` when this replica has no such row (never added
    /// here, or removed).
    pub fn edit(&self, id: &str, edit: Edit, now_ms: i64) -> Result<bool, String> {
        let Some(row) = self.row(id) else { return Ok(false) };
        let (key, value): (&str, LoroValue) = match edit {
            Edit::Body(body) => ("body", body.into()),
            Edit::Meta(meta) => ("meta", meta.to_string().into()),
            Edit::Done(done) => ("done", done.into()),
            Edit::Space(space) => ("space_id", space.into()),
        };
        row.insert(key, value).map_err(|e| e.to_string())?;
        row.insert("updated_at", now_ms).map_err(|e| e.to_string())?;
        self.doc.commit();
        Ok(true)
    }

    /// Remove a row for good, on every device. `Ok(false)` when this replica has no such row.
    pub fn remove(&self, id: &str) -> Result<bool, String> {
        if self.row(id).is_none() {
            return Ok(false);
        }
        self.doc.get_map(ENTRIES).delete(id).map_err(|e| e.to_string())?;
        self.doc.commit();
        Ok(true)
    }

    /// Add a line to a conversation, or replace one already there (its text changed, or it moved).
    /// `ord` places the line among the others, as in the journal's store; lines with the same
    /// `ord` are told apart by id.
    pub fn put_line(&self, conversation: &str, id: &str, ord: i64, line: &Value) -> Result<(), String> {
        // Loro refuses these in a top-level name.
        if conversation.is_empty() || conversation.contains(['/', '\0']) {
            return Err(format!("not a conversation id: {conversation:?}"));
        }
        self.doc.get_map(lines_of(conversation)).insert(id, serde_json::json!([ord, line]).to_string()).map_err(|e| e.to_string())?;
        self.doc.commit();
        Ok(())
    }

    /// The live rows, by id.
    pub fn entries(&self) -> BTreeMap<String, Entry> {
        let LoroValue::Map(rows) = self.doc.get_map(ENTRIES).get_deep_value() else { return BTreeMap::new() };
        rows.iter().filter_map(|(id, row)| Some((id.to_string(), entry(id, row)?))).collect()
    }

    /// A conversation's lines in order, each with its id and `ord`.
    pub fn lines(&self, conversation: &str) -> Vec<(String, i64, Value)> {
        if conversation.is_empty() || conversation.contains(['/', '\0']) {
            return Vec::new();
        }
        let LoroValue::Map(stored) = self.doc.get_map(lines_of(conversation)).get_value() else { return Vec::new() };
        let mut lines: Vec<(String, i64, Value)> = stored
            .iter()
            .filter_map(|(id, value)| {
                let LoroValue::String(text) = value else { return None };
                let (ord, line): (i64, Value) = serde_json::from_str(text).ok()?;
                Some((id.to_string(), ord, line))
            })
            .collect();
        lines.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        lines
    }

    /// How far this replica has got.
    pub fn version(&self) -> Version {
        self.doc.oplog_vv().encode()
    }

    /// Everything this replica knows that a replica at `version` does not. An empty `version`
    /// asks for everything.
    pub fn updates_since(&self, version: &[u8]) -> Result<Vec<u8>, String> {
        let from = if version.is_empty() { VersionVector::default() } else { VersionVector::decode(version).map_err(|e| e.to_string())? };
        self.doc.export(ExportMode::updates(&from)).map_err(|e| e.to_string())
    }

    /// Take in updates from another replica. Safe to call with the same updates twice, and with
    /// updates that arrive before the ones they build on: those wait until the gap is filled.
    pub fn receive(&self, updates: &[u8]) -> Result<(), String> {
        self.doc.import(updates).map(|_| ()).map_err(|e| e.to_string())
    }

    /// The whole replica, history included, for keeping on disk.
    pub fn snapshot(&self) -> Result<Vec<u8>, String> {
        self.doc.export(ExportMode::Snapshot).map_err(|e| e.to_string())
    }

    /// The replica as it stands now with the history before this point dropped. Smaller, and
    /// what a new device starts from; a device that has been away since before the trim can no
    /// longer merge into it and must start again from a fresh copy.
    pub fn trimmed(&self) -> Result<Vec<u8>, String> {
        self.doc.export(ExportMode::shallow_snapshot(&self.doc.oplog_frontiers())).map_err(|e| e.to_string())
    }

    fn row(&self, id: &str) -> Option<LoroMap> {
        match self.doc.get_map(ENTRIES).get(id)? {
            ValueOrContainer::Container(row) => row.into_map().ok(),
            ValueOrContainer::Value(_) => None,
        }
    }
}

/// Each conversation is its own top-level map of lines by id. Were they kept inside one shared
/// map, two devices that each started the same conversation offline would each make a child
/// under the same key and one device's lines would be lost; top-level maps of the same name are
/// one map. A line is one value, so a change to it replaces it whole.
fn lines_of(conversation: &str) -> String {
    format!("lines:{conversation}")
}

fn entry(id: &str, row: &LoroValue) -> Option<Entry> {
    let LoroValue::Map(row) = row else { return None };
    let text = |key: &str| match row.get(key) {
        Some(LoroValue::String(s)) => Some(s.to_string()),
        _ => None,
    };
    let number = |key: &str| match row.get(key) {
        Some(LoroValue::I64(n)) => Some(*n),
        _ => None,
    };
    Some(Entry {
        id: id.to_owned(),
        kind: Kind::parse(&text("kind")?)?,
        body: text("body")?,
        meta: serde_json::from_str(&text("meta")?).unwrap_or(Value::Null),
        done: matches!(row.get("done"), Some(LoroValue::Bool(true))),
        created_at: number("created_at")?,
        updated_at: number("updated_at")?,
        space_id: text("space_id")?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;

    fn note(id: &str, body: &str, at: i64) -> Entry {
        Entry { id: id.into(), kind: Kind::Note, body: body.into(), meta: json!({}), done: false, created_at: at, updated_at: at, space_id: "inbox".into() }
    }

    /// Both replicas send each other what the other lacks.
    fn meet(a: &Replica, b: &Replica) {
        let (to_b, to_a) = (a.updates_since(&b.version()).unwrap(), b.updates_since(&a.version()).unwrap());
        b.receive(&to_b).unwrap();
        a.receive(&to_a).unwrap();
    }

    #[test]
    fn edits_to_different_fields_both_win() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.add(&Entry { kind: Kind::Todo, ..note("t1", "Send the invoice", 10) }).unwrap();
        meet(&laptop, &phone);

        laptop.edit("t1", Edit::Body("Send the March invoice".into()), 20).unwrap();
        phone.edit("t1", Edit::Done(true), 30).unwrap();
        meet(&laptop, &phone);

        let todo = &laptop.entries()["t1"];
        assert_eq!((todo.body.as_str(), todo.done), ("Send the March invoice", true));
        assert_eq!(laptop.entries(), phone.entries());
    }

    #[test]
    fn a_removed_row_stays_removed_when_someone_edited_it_meanwhile() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.add(&note("n1", "Old idea", 10)).unwrap();
        meet(&laptop, &phone);

        laptop.remove("n1").unwrap();
        assert!(phone.edit("n1", Edit::Body("Old idea, revisited".into()), 20).unwrap());
        meet(&laptop, &phone);

        assert!(laptop.entries().is_empty());
        assert!(phone.entries().is_empty());
        assert!(!phone.edit("n1", Edit::Done(true), 30).unwrap(), "a removed row is not there to edit");
    }

    #[test]
    fn a_conversation_started_on_two_devices_keeps_every_line() {
        let (laptop, phone) = (Replica::new(1).unwrap(), Replica::new(2).unwrap());
        laptop.put_line("c1", "l1", 100, &json!({"who": "you", "text": "from the laptop"})).unwrap();
        phone.put_line("c1", "p1", 100, &json!({"who": "you", "text": "from the phone"})).unwrap();
        phone.put_line("c1", "p2", 200, &json!({"who": "mate", "text": "noted"})).unwrap();
        meet(&laptop, &phone);
        // The laptop puts a line between two others and rewrites one, as the session does when
        // the sentence summing up a turn arrives.
        laptop.put_line("c1", "l2", 150, &json!({"who": "tool", "text": "Done in 2s"})).unwrap();
        laptop.put_line("c1", "p2", 200, &json!({"who": "mate", "text": "noted, and done"})).unwrap();
        meet(&laptop, &phone);

        let texts: Vec<String> = phone.lines("c1").into_iter().map(|(_, _, line)| line["text"].as_str().unwrap().to_owned()).collect();
        assert_eq!(texts, ["from the laptop", "from the phone", "Done in 2s", "noted, and done"]);
        assert_eq!(laptop.lines("c1"), phone.lines("c1"));
        assert!(laptop.put_line("a/b", "x", 1, &json!({})).is_err());
    }

    #[test]
    fn a_replica_comes_back_from_disk_and_from_a_trimmed_copy() {
        let laptop = Replica::new(1).unwrap();
        laptop.add(&Entry { meta: json!({"minutes": 25}), ..note("f1", "Focus", 10) }).unwrap();
        laptop.edit("f1", Edit::Space("shop".into()), 20).unwrap();
        laptop.put_line("c1", "l1", 100, &json!({"text": "hello"})).unwrap();

        for (device, trim) in [(2, false), (3, true)] {
            let bytes = if trim { laptop.trimmed() } else { laptop.snapshot() }.unwrap();
            let phone = Replica::load(device, &bytes).unwrap();
            assert_eq!(phone.entries(), laptop.entries());
            assert_eq!(phone.entries()["f1"].meta, json!({"minutes": 25}));
            assert_eq!(phone.lines("c1"), laptop.lines("c1"));
            // And it carries on from there.
            phone.edit("f1", Edit::Done(true), 30).unwrap();
            laptop.receive(&phone.updates_since(&laptop.version()).unwrap()).unwrap();
            assert!(laptop.entries()["f1"].done);
            laptop.edit("f1", Edit::Done(false), 40).unwrap();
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
                    devices[d].add(&note(&id, &format!("row {id} from device {d}"), step)).unwrap();
                    added.push(id);
                }
                4..=6 if !added.is_empty() => {
                    let id = &added[dice.roll(added.len())];
                    let edit = match dice.roll(4) {
                        0 => Edit::Body(format!("edited at {step} on {d}")),
                        1 => Edit::Meta(json!({ "step": step })),
                        2 => Edit::Done(dice.roll(2) == 0),
                        _ => Edit::Space(format!("space{}", dice.roll(3))),
                    };
                    devices[d].edit(id, edit, step).unwrap();
                }
                7 if !added.is_empty() => {
                    let id = &added[dice.roll(added.len())];
                    if devices[d].remove(id).unwrap() {
                        removed.insert(id.clone());
                    }
                }
                // A new line, or now and then a change to one that may exist elsewhere already.
                _ => {
                    let fresh = lines == 0 || dice.roll(4) > 0;
                    let n = if fresh { lines } else { dice.roll(lines) };
                    devices[d].put_line(&format!("c{}", n % 2), &format!("l{n}"), dice.roll(50) as i64, &json!({ "from": d, "step": step })).unwrap();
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

        let rows = devices[0].entries();
        for device in &devices[1..] {
            assert_eq!(device.entries(), rows, "seed {seed}: rows differ");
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
