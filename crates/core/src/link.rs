//! What devices say to each other.
//!
//! One protocol, whatever carries it: a stream (an SSH session's standard input and output, or
//! a local socket) or WebSocket messages. A [`Frame`] is a small JSON message and, for some
//! messages, bytes after it. A [`Node`] is one device's end of every connection it has: it
//! decides what to send and to whom, and hands the rest to the app as [`Event`]s. It opens no
//! sockets and touches no clock, so the whole exchange can be run in a test.
//!
//! A desktop has one connection, to the server. The server has one per device and passes
//! messages between them: a device never needs to reach another directly.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use crate::journal::Journal;
use crate::replica::{Replica, Version};
use crate::session::{RemoteAsk, RemoteStatus};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Msg {
    /// The first thing a device says. Bytes: how far its replica has got.
    Hello {
        device: String,
        name: String,
        /// What lets this device in, over a connection that is not trusted by itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        /// An invitation, the first time: traded for a token.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
    },
    /// The server's answer. Bytes: how far its replica has got.
    Welcome {
        device: String,
        name: String,
        /// The token an invitation was traded for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    Refused { why: String },
    /// Bytes: the sender's version, then the updates the receiver lacks.
    Updates,
    /// Something asked of the device a conversation is at home on.
    Ask { from: String, to: String, conversation: String, ask: RemoteAsk },
    /// Whether a message was taken by the device it was for.
    Said {
        to: String,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// How a device's open conversation is going.
    Status { from: String, status: RemoteStatus },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub msg: Msg,
    pub bytes: Vec<u8>,
}

/// Nothing sent is larger than this; a longer frame is a broken or hostile peer.
const MAX_FRAME: usize = 256 << 20;

impl Frame {
    pub fn new(msg: Msg) -> Frame {
        Frame { msg, bytes: Vec::new() }
    }

    /// The frame as one message: the JSON's length, the JSON, then the bytes.
    pub fn encode(&self) -> Vec<u8> {
        let json = serde_json::to_vec(&self.msg).unwrap_or_default();
        let mut out = Vec::with_capacity(4 + json.len() + self.bytes.len());
        out.extend((json.len() as u32).to_be_bytes());
        out.extend(json);
        out.extend(&self.bytes);
        out
    }

    pub fn decode(message: &[u8]) -> Result<Frame, String> {
        let length = message.get(..4).map(|l| u32::from_be_bytes([l[0], l[1], l[2], l[3]]) as usize).ok_or("a frame too short to read")?;
        let json = message.get(4..4 + length).ok_or("a frame cut short")?;
        Ok(Frame { msg: serde_json::from_slice(json).map_err(|e| format!("a frame that cannot be read: {e}"))?, bytes: message[4 + length..].to_vec() })
    }

    /// Writes the frame to a stream, with its length in front.
    pub fn write(&self, to: &mut impl Write) -> std::io::Result<()> {
        let message = self.encode();
        to.write_all(&(message.len() as u32).to_be_bytes())?;
        to.write_all(&message)?;
        to.flush()
    }

    /// Reads one frame from a stream. `Ok(None)` when the stream ended between frames.
    pub fn read(from: &mut impl Read) -> std::io::Result<Option<Frame>> {
        let mut length = [0u8; 4];
        match from.read_exact(&mut length) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let length = u32::from_be_bytes(length) as usize;
        if length > MAX_FRAME {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
        }
        let mut message = vec![0u8; length];
        from.read_exact(&mut message)?;
        Frame::decode(&message).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

fn updates(replica: &Replica, since: &[u8]) -> Result<Frame, String> {
    let version = replica.version();
    let mut bytes = Vec::new();
    bytes.extend((version.len() as u32).to_be_bytes());
    bytes.extend(&version);
    bytes.extend(replica.updates_since(since)?);
    Ok(Frame { msg: Msg::Updates, bytes })
}

/// Names one connection. The app makes these up; a node only tells them apart.
pub type Conn = u64;

struct Peer {
    device: String,
    name: String,
    /// How far the other end's replica is known to have got.
    known: Version,
    /// Whether this end may be sent to: it has said hello and been let in.
    ready: bool,
    /// Whether the connection lets anyone in who can open it (a local socket, an SSH session).
    trusted: bool,
}

/// Something for the app to act on.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A connection is up and both ends know each other. `token` is one to keep for next time.
    Linked { conn: Conn, device: String, name: String, token: Option<String> },
    /// The other end would not let this device in.
    Refused { conn: Conn, why: String },
    /// Another device asks something of a conversation at home here.
    Ask { from: String, conversation: String, ask: RemoteAsk },
    /// The answer to a message this device sent.
    Said { id: String, refused: Option<String> },
    Status { from: String, status: RemoteStatus },
}

/// What a node wants done after a frame arrives.
#[derive(Default)]
pub struct Reaction {
    pub send: Vec<(Conn, Frame)>,
    /// Updates to hand to [`crate::mirror::Mirror::step`].
    pub updates: Vec<Vec<u8>>,
    pub events: Vec<Event>,
    /// Connections to close.
    pub close: Vec<Conn>,
}

pub struct Node {
    pub device: String,
    pub name: String,
    /// Whether this device is the server: it lets others in and passes messages between them.
    pub serving: bool,
    peers: BTreeMap<Conn, Peer>,
}

impl Node {
    pub fn new(device: &str, name: &str, serving: bool) -> Node {
        Node { device: device.to_owned(), name: name.to_owned(), serving, peers: BTreeMap::new() }
    }

    /// A connection opened. On a desktop, returns the hello to send over it.
    pub fn opened(&mut self, conn: Conn, trusted: bool, replica: &Replica, token: Option<String>, invite: Option<String>) -> Option<Frame> {
        self.peers.insert(conn, Peer { device: String::new(), name: String::new(), known: Vec::new(), ready: false, trusted });
        (!self.serving).then(|| Frame { msg: Msg::Hello { device: self.device.clone(), name: self.name.clone(), token, invite }, bytes: replica.version() })
    }

    pub fn closed(&mut self, conn: Conn) {
        self.peers.remove(&conn);
    }

    /// The devices connected right now: id and name.
    pub fn linked(&self) -> Vec<(String, String)> {
        self.peers.values().filter(|p| p.ready).map(|p| (p.device.clone(), p.name.clone())).collect()
    }

    fn conn_of(&self, device: &str) -> Option<Conn> {
        self.peers.iter().find(|(_, p)| p.ready && p.device == device).map(|(conn, _)| *conn)
    }

    /// A frame arrived. `journal` is where the server looks up who may connect.
    pub fn received(&mut self, conn: Conn, frame: Frame, replica: &Replica, journal: &Journal, now_ms: i64) -> Reaction {
        let mut out = Reaction::default();
        let Some(peer) = self.peers.get(&conn) else { return out };
        let (ready, trusted) = (peer.ready, peer.trusted);
        match frame.msg {
            Msg::Hello { device, name, token, invite } if self.serving && !ready => {
                let admitted = if device.parse::<u64>().is_err() || device == self.device {
                    Err("That is not a device id.".to_owned())
                } else if trusted {
                    Ok(None)
                } else if let Some(code) = invite {
                    redeem(journal, &code, &device, now_ms).map(Some)
                } else if token.is_some_and(|token| admits(journal, &token, &device)) {
                    Ok(None)
                } else {
                    Err("This device has not been invited, or its access was taken away.".to_owned())
                };
                match admitted {
                    Ok(token) => {
                        // One connection per device: a second replaces the first.
                        if let Some(old) = self.conn_of(&device) {
                            self.peers.remove(&old);
                            out.close.push(old);
                        }
                        let peer = self.peers.get_mut(&conn).expect("checked above");
                        (peer.device, peer.name, peer.known, peer.ready) = (device.clone(), name.clone(), frame.bytes, true);
                        out.send.push((conn, Frame { msg: Msg::Welcome { device: self.device.clone(), name: self.name.clone(), token: token.clone() }, bytes: replica.version() }));
                        out.events.push(Event::Linked { conn, device, name, token: None });
                    }
                    Err(why) => {
                        out.send.push((conn, Frame::new(Msg::Refused { why })));
                        out.close.push(conn);
                    }
                }
            }
            Msg::Welcome { device, name, token } if !self.serving && !ready => {
                let peer = self.peers.get_mut(&conn).expect("checked above");
                (peer.device, peer.name, peer.known, peer.ready) = (device.clone(), name.clone(), frame.bytes, true);
                out.events.push(Event::Linked { conn, device, name, token });
            }
            Msg::Refused { why } => {
                out.events.push(Event::Refused { conn, why });
                out.close.push(conn);
            }
            // Nothing else is heard from an end that has not been let in.
            _ if !ready => out.close.push(conn),
            Msg::Updates => {
                let length = frame.bytes.get(..4).map(|l| u32::from_be_bytes([l[0], l[1], l[2], l[3]]) as usize);
                if let Some((version, updates)) = length.and_then(|n| Some((frame.bytes.get(4..4 + n)?, frame.bytes.get(4 + n..)?))) {
                    self.peers.get_mut(&conn).expect("checked above").known = version.to_vec();
                    out.updates.push(updates.to_vec());
                }
            }
            Msg::Ask { from, to, conversation, ask } => {
                // A device speaks for itself only.
                let from = if self.serving { self.peers[&conn].device.clone() } else { from };
                if to == self.device {
                    out.events.push(Event::Ask { from, conversation, ask });
                } else if let Some(home) = self.conn_of(&to).filter(|_| self.serving) {
                    out.send.push((home, Frame::new(Msg::Ask { from, to, conversation, ask })));
                } else if let RemoteAsk::Say { id, .. } = ask {
                    out.send.push((conn, Frame::new(Msg::Said { to: from, id, refused: Some("The device this conversation lives on is not connected.".into()) })));
                }
            }
            Msg::Said { to, id, refused } => {
                if to == self.device {
                    out.events.push(Event::Said { id, refused });
                } else if let Some(asker) = self.conn_of(&to).filter(|_| self.serving) {
                    out.send.push((asker, Frame::new(Msg::Said { to, id, refused })));
                }
            }
            Msg::Status { from, status } => {
                let from = if self.serving { self.peers[&conn].device.clone() } else { from };
                if self.serving {
                    let others = self.peers.iter().filter(|(other, p)| **other != conn && p.ready).map(|(other, _)| *other);
                    out.send.extend(others.map(|other| (other, Frame::new(Msg::Status { from: from.clone(), status: status.clone() }))));
                }
                out.events.push(Event::Status { from, status });
            }
            _ => {}
        }
        out
    }

    /// Updates for every connected device that lacks something this replica has. Call after
    /// every [`crate::mirror::Mirror::step`].
    pub fn flush(&mut self, replica: &Replica) -> Vec<(Conn, Frame)> {
        let mut send = Vec::new();
        for (conn, peer) in self.peers.iter_mut().filter(|(_, p)| p.ready) {
            if replica.ahead_of(&peer.known) {
                if let Ok(frame) = updates(replica, &peer.known) {
                    send.push((*conn, frame));
                    peer.known = replica.version();
                }
            }
        }
        send
    }

    /// Asks something of the device a conversation is at home on. `None` when there is no way
    /// to reach it from here right now.
    pub fn ask(&self, to: &str, conversation: &str, ask: RemoteAsk) -> Option<(Conn, Frame)> {
        // The server reaches the device itself; a desktop reaches everything through the server.
        let conn = if self.serving { self.conn_of(to)? } else { *self.peers.iter().find(|(_, p)| p.ready)?.0 };
        Some((conn, Frame::new(Msg::Ask { from: self.device.clone(), to: to.to_owned(), conversation: conversation.to_owned(), ask })))
    }

    /// Answers a message another device sent.
    pub fn said(&self, to: &str, id: &str, refused: Option<String>) -> Option<(Conn, Frame)> {
        let conn = if self.serving { self.conn_of(to)? } else { *self.peers.iter().find(|(_, p)| p.ready)?.0 };
        Some((conn, Frame::new(Msg::Said { to: to.to_owned(), id: id.to_owned(), refused })))
    }

    /// Tells every connected device how this device's open conversation is going.
    pub fn status(&self, status: &RemoteStatus) -> Vec<(Conn, Frame)> {
        self.peers.iter().filter(|(_, p)| p.ready).map(|(conn, _)| (*conn, Frame::new(Msg::Status { from: self.device.clone(), status: status.clone() }))).collect()
    }
}

// ------------------------------------------------------------------ who may connect

fn secret() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 20];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| "could not make a random code".to_owned())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Only a code's hash is kept, so reading the database does not let anyone in.
fn hash(secret: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, secret.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// How long an invitation can be used for.
pub const INVITE_FOR_MS: i64 = 24 * 60 * 60 * 1000;

/// Makes an invitation: a code that lets one device in, once, within a day.
pub fn invite(journal: &Journal, now_ms: i64) -> Result<String, String> {
    let code = secret()?;
    journal.conn().execute("INSERT INTO sync_invites (hash, expires_at) VALUES (?1, ?2)", rusqlite::params![hash(&code), now_ms + INVITE_FOR_MS]).map_err(|e| e.to_string())?;
    Ok(code)
}

/// Trades an invitation for a token that lets `device` in from now on.
fn redeem(journal: &Journal, code: &str, device: &str, now_ms: i64) -> Result<String, String> {
    let conn = journal.conn();
    let used = conn.execute("DELETE FROM sync_invites WHERE hash = ?1 AND expires_at > ?2", rusqlite::params![hash(code), now_ms]).map_err(|e| e.to_string())?;
    if used == 0 {
        return Err("That invitation is not valid: it was used already, or it is more than a day old.".into());
    }
    let token = secret()?;
    conn.execute("INSERT INTO sync_tokens (hash, device, created_at) VALUES (?1, ?2, ?3)", rusqlite::params![hash(&token), device, now_ms]).map_err(|e| e.to_string())?;
    Ok(token)
}

fn admits(journal: &Journal, token: &str, device: &str) -> bool {
    journal.conn().query_row("SELECT EXISTS (SELECT 1 FROM sync_tokens WHERE hash = ?1 AND device = ?2)", [hash(token).as_str(), device], |r| r.get(0)).unwrap_or(false)
}

/// Takes a device's access away. Returns whether it had any.
pub fn revoke(journal: &Journal, device: &str) -> Result<bool, String> {
    journal.conn().execute("DELETE FROM sync_tokens WHERE device = ?1", [device]).map(|n| n > 0).map_err(|e| e.to_string())
}

/// Whether a message with this id is new here. A message sent twice, because the connection
/// dropped before its answer came back, is taken once.
pub fn first_time(journal: &Journal, id: &str, now_ms: i64) -> bool {
    let conn = journal.conn();
    // Ids older than a week are forgotten: no retry waits that long.
    conn.execute("DELETE FROM sync_said WHERE at < ?1", [now_ms - 7 * 24 * 60 * 60 * 1000]).ok();
    conn.execute("INSERT OR IGNORE INTO sync_said (id, at) VALUES (?1, ?2)", rusqlite::params![id, now_ms]).map(|n| n > 0).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::journal::Kind;
    use crate::mirror::Mirror;

    struct Device {
        journal: Journal,
        mirror: Mirror,
        node: Node,
        events: Vec<Event>,
    }

    fn device(name: &str, serving: bool) -> Device {
        let journal = Journal::in_memory().unwrap();
        let mirror = Mirror::open(&journal).unwrap();
        let node = Node::new(mirror.device(), name, serving);
        Device { journal, mirror, node, events: Vec::new() }
    }

    /// Three devices and the wires between them: frames in flight as (to, connection, frame).
    /// A desktop's connection to the server is 0; the server's to desktop `n` is `n`.
    struct Net {
        devices: Vec<Device>,
        wire: Vec<(usize, Conn, Frame)>,
        cut: Vec<usize>,
    }

    impl Net {
        fn send(&mut self, from: usize, frames: Vec<(Conn, Frame)>) {
            for (conn, frame) in frames {
                let (to, at) = if from == 0 { (conn as usize, 0) } else { (0, from as Conn) };
                if !self.cut.contains(&from) && !self.cut.contains(&to) {
                    // Through the encoding, as over a real wire.
                    self.wire.push((to, at, Frame::decode(&frame.encode()).unwrap()));
                }
            }
        }

        /// Every device notices what its app changed and sends on what others lack, until
        /// nothing is in flight.
        fn settle(&mut self) {
            for round in 0..50 {
                for d in 0..self.devices.len() {
                    let device = &mut self.devices[d];
                    device.mirror.step(&device.journal, &[], 1_000).unwrap();
                    let frames = device.node.flush(device.mirror.replica());
                    self.send(d, frames);
                }
                if self.wire.is_empty() {
                    return;
                }
                assert!(round < 49, "never settled");
                for (to, conn, frame) in std::mem::take(&mut self.wire) {
                    let device = &mut self.devices[to];
                    let reaction = device.node.received(conn, frame, device.mirror.replica(), &device.journal, 1_000);
                    device.mirror.step(&device.journal, &reaction.updates, 1_000).unwrap();
                    device.events.extend(reaction.events);
                    assert!(reaction.close.is_empty() || matches!(device.events.last(), Some(Event::Refused { .. })) || to == 0);
                    self.send(to, reaction.send);
                }
            }
        }

        fn connect(&mut self, desktop: usize, trusted: bool, token: Option<String>, invite: Option<String>) {
            let server = &mut self.devices[0];
            server.node.opened(desktop as Conn, trusted, server.mirror.replica(), None, None);
            let device = &mut self.devices[desktop];
            let hello = device.node.opened(0, true, device.mirror.replica(), token, invite).unwrap();
            self.send(desktop, vec![(0, hello)]);
            self.settle();
        }
    }

    fn net() -> Net {
        Net { devices: vec![device("vps", true), device("laptop", false), device("studio", false)], wire: Vec::new(), cut: Vec::new() }
    }

    fn bodies(d: &Device) -> Vec<String> {
        let mut all: Vec<String> = d.journal.recent(100).unwrap().into_iter().map(|e| e.body).collect();
        all.sort();
        all
    }

    #[test]
    fn frames_survive_a_stream() {
        let frames = [
            Frame { msg: Msg::Hello { device: "7".into(), name: "laptop".into(), token: Some("t".into()), invite: None }, bytes: vec![1, 2, 3] },
            Frame::new(Msg::Ask { from: "7".into(), to: "9".into(), conversation: "c1".into(), ask: RemoteAsk::Say { id: "m1".into(), text: "hello".into(), fresh: true } }),
            Frame { msg: Msg::Updates, bytes: vec![0; 70_000] },
        ];
        let mut stream = Vec::new();
        for frame in &frames {
            frame.write(&mut stream).unwrap();
        }
        let mut read = stream.as_slice();
        for frame in &frames {
            assert_eq!(Frame::read(&mut read).unwrap().as_ref(), Some(frame));
        }
        assert_eq!(Frame::read(&mut read).unwrap(), None, "the stream ended between frames");
        assert!(Frame::read(&mut &stream[..10]).is_err(), "a frame cut short is an error");
        assert!(Frame::decode(&[0, 0, 0, 9, b'{']).is_err());
    }

    #[test]
    fn a_note_written_on_one_desktop_reaches_the_other_through_the_server() {
        let mut net = net();
        net.devices[1].journal.add(Kind::Note, "written before connecting", json!({}), 10).unwrap();
        net.connect(1, true, None, None);
        net.connect(2, true, None, None);
        assert!(matches!(&net.devices[1].events[0], Event::Linked { name, .. } if name == "vps"));
        assert_eq!(net.devices[0].node.linked().len(), 2);
        assert_eq!(bodies(&net.devices[2]), ["written before connecting"]);

        net.devices[2].journal.add(Kind::Todo, "Send the invoice", json!({}), 20).unwrap();
        net.settle();
        for d in &net.devices {
            assert_eq!(bodies(d), ["Send the invoice", "written before connecting"]);
        }

        // The laptop goes offline for a day, both sides carry on, and it comes back.
        net.cut.push(1);
        net.devices[0].node.closed(1);
        net.devices[1].node.closed(0);
        net.devices[1].journal.add(Kind::Note, "on the train", json!({}), 30).unwrap();
        net.devices[2].journal.add(Kind::Note, "at the desk", json!({}), 40).unwrap();
        net.settle();
        assert_eq!(bodies(&net.devices[1]).len(), 3);
        assert_eq!(bodies(&net.devices[0]).len(), 3);
        net.cut.clear();
        net.connect(1, true, None, None);
        for d in &net.devices {
            assert_eq!(bodies(d), ["Send the invoice", "at the desk", "on the train", "written before connecting"]);
        }
    }

    #[test]
    fn a_message_for_another_device_is_passed_on_by_the_server() {
        let mut net = net();
        net.connect(1, true, None, None);
        net.connect(2, true, None, None);
        let (laptop, studio, server) = (net.devices[1].node.device.clone(), net.devices[2].node.device.clone(), net.devices[0].node.device.clone());
        let say = |id: &str| RemoteAsk::Say { id: id.into(), text: "carry on".into(), fresh: false };

        // To the server itself.
        let frame = net.devices[1].node.ask(&server, "c1", say("m1")).unwrap();
        net.send(1, vec![frame]);
        net.settle();
        assert_eq!(net.devices[0].events.last(), Some(&Event::Ask { from: laptop.clone(), conversation: "c1".into(), ask: say("m1") }));
        let frame = net.devices[0].node.said(&laptop, "m1", None).unwrap();
        net.send(0, vec![frame]);
        net.settle();
        assert_eq!(net.devices[1].events.last(), Some(&Event::Said { id: "m1".into(), refused: None }));

        // To the other desktop, by way of the server, and the answer back the same way.
        let frame = net.devices[1].node.ask(&studio, "c2", say("m2")).unwrap();
        net.send(1, vec![frame]);
        net.settle();
        assert_eq!(net.devices[2].events.last(), Some(&Event::Ask { from: laptop.clone(), conversation: "c2".into(), ask: say("m2") }));
        let frame = net.devices[2].node.said(&laptop, "m2", Some("busy".into())).unwrap();
        net.send(2, vec![frame]);
        net.settle();
        assert_eq!(net.devices[1].events.last(), Some(&Event::Said { id: "m2".into(), refused: Some("busy".into()) }));

        // To a device that is not connected: the server says so.
        net.devices[0].node.closed(2);
        let frame = net.devices[1].node.ask(&studio, "c2", say("m3")).unwrap();
        net.send(1, vec![frame]);
        net.settle();
        assert!(matches!(net.devices[1].events.last(), Some(Event::Said { id, refused: Some(why) }) if id == "m3" && why.contains("not connected")));

        // How a conversation is going reaches every other device.
        net.connect(2, true, None, None);
        let status = RemoteStatus { conversation: "c1".into(), busy: true, status: "THINKING".into(), gate: None, streaming: "So far".into() };
        let frames = net.devices[0].node.status(&status);
        net.send(0, frames);
        net.settle();
        for d in [1, 2] {
            assert_eq!(net.devices[d].events.last(), Some(&Event::Status { from: server.clone(), status: status.clone() }));
        }
        // And a message is taken once however often it arrives.
        assert!(first_time(&net.devices[0].journal, "m1", 1_000));
        assert!(!first_time(&net.devices[0].journal, "m1", 2_000));
    }

    #[test]
    fn a_device_needs_an_invitation_then_its_token() {
        let mut net = net();
        // No invitation, over a connection anyone could open: refused, and told why.
        net.connect(1, false, None, None);
        assert!(matches!(net.devices[1].events.last(), Some(Event::Refused { why, .. }) if why.contains("not been invited")));
        assert!(net.devices[0].node.linked().is_empty());
        net.devices[0].node.closed(1);
        net.devices[1].node.closed(0);

        let code = invite(&net.devices[0].journal, 0).unwrap();
        net.connect(1, false, None, Some(code.clone()));
        let Some(Event::Linked { token: Some(token), .. }) = net.devices[1].events.last().cloned() else { panic!("not let in: {:?}", net.devices[1].events) };
        assert_eq!(net.devices[0].node.linked().len(), 1);

        // The invitation is spent; the token works from now on, for this device only.
        net.connect(2, false, None, Some(code));
        assert!(matches!(net.devices[2].events.last(), Some(Event::Refused { why, .. }) if why.contains("used already")));
        net.devices[0].node.closed(2);
        net.devices[2].node.closed(0);
        net.connect(2, false, Some(token.clone()), None);
        assert!(matches!(net.devices[2].events.last(), Some(Event::Refused { .. })), "a token is no use on another device");
        net.devices[0].node.closed(1);
        net.devices[1].node.closed(0);
        net.connect(1, false, Some(token.clone()), None);
        assert!(matches!(net.devices[1].events.last(), Some(Event::Linked { token: None, .. })));

        // An invitation more than a day old is refused, and access can be taken away.
        let stale = invite(&net.devices[0].journal, -INVITE_FOR_MS - 1).unwrap();
        assert!(redeem(&net.devices[0].journal, &stale, "5", 1_000).is_err());
        let laptop = net.devices[1].node.device.clone();
        assert!(revoke(&net.devices[0].journal, &laptop).unwrap());
        assert!(!admits(&net.devices[0].journal, &token, &laptop));
    }
}
