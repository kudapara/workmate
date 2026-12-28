//! The link between this device and the others.
//!
//! A desktop keeps one connection, to the server named in its settings. The server (`workmate
//! serve`) keeps one per device. Either way the same thing runs over it (see
//! [`workmate_core::link`]): shared state is swapped as it changes, and what is typed into a
//! conversation that lives on another device is sent there.
//!
//! Two ways in, one protocol:
//!
//! - **SSH**, for machines that have access to the server. The desktop runs `ssh <host> workmate
//!   sync`, which joins the session to the running server through a socket in its data folder.
//!   Whoever can open that socket is let in: SSH has already decided who that is.
//! - **WebSocket**, for the rest. The server listens on an address (put TLS in front of it); a
//!   device is let in with an invitation the first time and the token it is given from then on.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use workmate_core::link::{Conn, Event, Frame, Node};
use workmate_core::mirror::{self, Mirror};
use workmate_core::replica::Changes;
use workmate_core::session::{Effect, RemoteAsk, RemoteStatus, Role};
use workmate_core::{now_ms, paths, sessions};

use crate::hub::Hub;

/// The name the server's token is kept under in the key store.
const TOKEN_KEY: &str = "workmate-server";

struct Wire {
    send: mpsc::Sender<Frame>,
    /// Ends the connection from this side.
    close: Box<dyn Fn() + Send>,
}

pub struct Link {
    pub mirror: Mirror,
    pub node: Node,
    wires: HashMap<Conn, Wire>,
    /// What was last told to the other devices about the open conversation.
    told: Option<RemoteStatus>,
    /// For Setup: what the connection to the server is doing, in words.
    pub state: String,
}

impl Link {
    /// Opens this device's side of the link. `None` when the journal cannot hold one (it is
    /// in memory because the real one would not open).
    pub fn open(journal: &workmate_core::journal::Journal, serving: bool) -> Option<Link> {
        let mirror = match Mirror::open(journal) {
            Ok(mirror) => mirror,
            Err(e) => {
                eprintln!("workmate: this device cannot share its journal: {e}");
                return None;
            }
        };
        let name = device_name();
        if let Err(e) = mirror.announce(journal, &name, if serving { "server" } else { "desktop" }, now_ms()) {
            eprintln!("workmate: {e}");
        }
        let node = Node::new(mirror.device(), &name, serving);
        Some(Link { mirror, node, wires: HashMap::new(), told: None, state: String::new() })
    }
}

fn device_name() -> String {
    let asked = std::process::Command::new("hostname").output().ok().and_then(|out| String::from_utf8(out.stdout).ok());
    let name = asked.map(|name| name.trim().trim_end_matches(".local").to_owned()).filter(|name| !name.is_empty());
    name.unwrap_or_else(|| "this device".into())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

impl Hub {
    fn post(&self, frames: Vec<(Conn, Frame)>) {
        let link = lock(&self.link);
        let Some(link) = link.as_ref() else { return };
        for (conn, frame) in frames {
            if let Some(wire) = link.wires.get(&conn) {
                wire.send.send(frame).ok();
            }
        }
    }

    /// Copies what changed here into the shared state, takes in `incoming` from other devices,
    /// and sends on what each connected device lacks.
    pub(crate) fn sync(self: &Arc<Self>, incoming: Vec<Vec<u8>>) {
        let now = now_ms();
        let (changes, frames) = {
            // The session first, then the link: the same order everywhere.
            let mut session = self.session();
            // A device with no server keeps no second copy of its journal. What it writes is
            // still noted, and is copied the day it is linked.
            if !self.serving && session.settings.sync_server.trim().is_empty() {
                return;
            }
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            let changes = match link.mirror.step(&session.journal, &incoming, now) {
                Ok(changes) => changes,
                Err(e) => {
                    eprintln!("workmate: could not share the journal: {e}");
                    Changes::default()
                }
            };
            let frames = link.node.flush(link.mirror.replica());
            // The open conversation was written to by its home device: show it as it stands.
            let open = session.session_id.clone();
            if changes.lines.iter().any(|(conversation, _)| *conversation == open) || changes.rows.contains(&("conversations".to_owned(), open)) {
                session.refresh_remote();
            }
            (changes, frames)
        };
        self.post(frames);
        if !changes.is_empty() {
            self.forget_history();
            self.nudge();
        }
    }

    /// Run by the clock: shares what changed, and tells the other devices how the open
    /// conversation is going when that has changed.
    pub(crate) fn sync_tick(self: &Arc<Self>) {
        self.sync(Vec::new());
        let frames = {
            let session = self.session();
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            // Only the device a conversation is at home on speaks for it.
            if session.remote_home().is_some() {
                return;
            }
            let status = session.remote_status_now(now_ms());
            if link.told.as_ref() == Some(&status) {
                return;
            }
            let frames = link.node.status(&status);
            link.told = Some(status);
            frames
        };
        self.post(frames);
    }

    fn received(self: &Arc<Self>, conn: Conn, frame: Frame) {
        let reaction = {
            let session = self.session();
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            link.node.received(conn, frame, link.mirror.replica(), &session.journal, now_ms())
        };
        self.post(reaction.send);
        for conn in reaction.close {
            self.hang_up(conn);
        }
        if !reaction.updates.is_empty() {
            self.sync(reaction.updates);
        }
        for event in reaction.events {
            self.on_link(event);
        }
    }

    fn hang_up(&self, conn: Conn) {
        let wire = {
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            link.node.closed(conn);
            link.wires.remove(&conn)
        };
        if let Some(wire) = wire {
            // Sent frames (a refusal, say) get a moment to leave before the line is cut.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                (wire.close)();
            });
        }
    }

    fn on_link(self: &Arc<Self>, event: Event) {
        let now = now_ms();
        match event {
            Event::Linked { device, name, token, .. } => {
                if self.serving {
                    eprintln!("workmate: {name} connected");
                    // A device that just arrived is told how things stand, not only what changes.
                    if let Some(link) = lock(&self.link).as_mut() {
                        link.told = None;
                    }
                } else {
                    if let Some(token) = token {
                        // In the key store where there is one. A machine with no keychain keeps
                        // it in its own journal file instead, or it would need a new invitation
                        // every time it started.
                        let kept = crate::hub::store_named_key(TOKEN_KEY, &token).is_ok() && crate::hub::stored_named_key(TOKEN_KEY).as_deref() == Some(token.as_str());
                        let session = self.session();
                        let _ = mirror::set_note(&session.journal, "token", if kept { "" } else { &token });
                        // The invitation is spent.
                        let _ = mirror::set_note(&session.journal, "invite", "");
                    }
                    let unsent = {
                        let session = self.session();
                        let _ = mirror::set_note(&session.journal, "server", &device);
                        // Anything typed while the line was down, or sent and never answered,
                        // goes again under the same id: the home device takes it once.
                        match session.remote_home() {
                            Some(home) => {
                                let mut unsent: Vec<Effect> = session.remote_sent.iter().filter(|(_, _, taken)| !taken).map(|(id, text, _)| Effect::Remote { home: home.clone(), conversation: session.session_id.clone(), ask: RemoteAsk::Say { id: id.clone(), text: text.clone(), fresh: session.remote_fresh() } }).collect();
                                // Auto-approval turned on while the line was down reaches it now.
                                if session.policy.yolo {
                                    unsent.push(Effect::Remote { home, conversation: session.session_id.clone(), ask: RemoteAsk::Yolo { on: true } });
                                }
                                unsent
                            }
                            None => Vec::new(),
                        }
                    };
                    self.set_link_state(format!("Connected to {name}."));
                    self.run(unsent);
                }
                self.sync(Vec::new());
            }
            Event::Refused { why, .. } => self.set_link_state(format!("The server refused this device: {why}")),
            Event::Ask { from, conversation, ask } => self.asked(&from, &conversation, ask),
            Event::Said { id, refused } => {
                self.session().remote_said(&id, refused.as_deref(), now);
                self.nudge();
            }
            Event::Status { from, status } => {
                let changed = {
                    let mut session = self.session();
                    session.remote_home().as_deref() == Some(from.as_str()) && session.remote_status(status)
                };
                if changed {
                    self.nudge();
                }
            }
        }
    }

    /// Another device asks something of a conversation that lives here.
    pub(crate) fn asked(self: &Arc<Self>, from: &str, conversation: &str, ask: RemoteAsk) {
        let now = now_ms();
        match ask {
            RemoteAsk::Say { id, text, fresh } => {
                // A message sent twice was taken the first time: it is answered, not asked again.
                let first = workmate_core::link::first_time(&self.session().journal, &id, now);
                let refused = if first { self.take_up(conversation, fresh).err() } else { None };
                if first && refused.is_none() {
                    self.submit(&text);
                }
                let frame = lock(&self.link).as_ref().and_then(|link| link.node.said(from, &id, refused));
                self.post(frame.into_iter().collect());
                // What was said is shared at once, not at the clock's next turn.
                self.sync(Vec::new());
            }
            RemoteAsk::Stop if self.session().session_id == conversation => self.cancel(),
            RemoteAsk::Gate { allow } if self.session().session_id == conversation => self.resolve_gate_for(None, allow, false),
            // Told twice is told once: a desktop repeats it with what it sends.
            RemoteAsk::Yolo { on } if self.session().session_id == conversation && self.session().policy.yolo != on => {
                self.set_yolo(on);
                self.sync(Vec::new());
            }
            _ => {}
        }
    }

    /// Makes `conversation` the one this device's agent is in, if it can be.
    fn take_up(self: &Arc<Self>, conversation: &str, fresh: bool) -> Result<(), String> {
        let (open, busy, device) = {
            let session = self.session();
            (session.session_id == conversation && session.remote_home().is_none(), session.is_busy(), session.device.clone())
        };
        if open {
            return Ok(());
        }
        // A device with someone at it keeps the conversation they have open.
        if !self.serving {
            return Err("That conversation is not the one open on its device. Open it there first.".into());
        }
        if busy {
            return Err("The server is in the middle of another conversation. Try again when it is done.".into());
        }
        let stored = sessions::load(&self.session().journal, conversation);
        match stored {
            Some(stored) if stored.home.as_deref().is_none_or(|home| home == device) => {
                self.open_session(conversation);
                Ok(())
            }
            Some(_) => Err("That conversation lives on another device.".into()),
            None if fresh => {
                let effects = {
                    let mut session = self.session();
                    session.start_session_named(conversation, now_ms());
                    vec![Effect::RestartAgent]
                };
                self.run(effects);
                Ok(())
            }
            None => Err("The server has no such conversation.".into()),
        }
    }

    /// Sends something to the device a conversation is at home on.
    pub(crate) fn ask_remote(self: &Arc<Self>, home: &str, conversation: &str, ask: RemoteAsk) {
        let frame = lock(&self.link).as_ref().and_then(|link| link.node.ask(home, conversation, ask.clone()));
        match frame {
            Some(frame) => self.post(vec![frame]),
            // Kept, and sent when the connection is back (see `Event::Linked`).
            None => {
                if let RemoteAsk::Say { .. } | RemoteAsk::Yolo { .. } = ask {
                    let mut session = self.session();
                    let name = session.device_name(home);
                    session.note_once(Role::System, format!("Not connected to {name}. This will be sent when the connection is back."), now_ms());
                }
                self.nudge();
            }
        }
    }

    fn set_link_state(&self, state: String) {
        if let Some(link) = lock(&self.link).as_mut() {
            if link.state != state {
                eprintln!("workmate: {state}");
                link.state = state;
            }
        }
        self.nudge();
    }

    /// What the connection to the server is doing, for Setup. Empty when no server is set.
    pub fn link_state(&self) -> String {
        lock(&self.link).as_ref().map(|link| link.state.clone()).unwrap_or_default()
    }

    /// Whether the server is connected right now, and its id and name.
    pub fn server(&self) -> Option<(String, String)> {
        lock(&self.link).as_ref().and_then(|link| link.node.linked().into_iter().next()).filter(|_| !self.serving)
    }

    /// Names the server this device links to, from what was typed in Setup, and connects to it
    /// now. `invite` is the code a WebSocket server gave for this device; blank keeps the one
    /// already held. Returns the address as it was kept.
    pub fn link_server(self: &Arc<Self>, typed: &str, invite: &str) -> Result<String, String> {
        let address = read_address(typed)?;
        let moved = self.session().settings.sync_server.trim() != address;
        if moved || !invite.trim().is_empty() {
            mirror::set_note(&self.session().journal, "invite", invite.trim()).map_err(|e| e.to_string())?;
        }
        self.update_settings(|s| s.sync_server = address.clone());
        self.redial("Connecting.");
        Ok(address)
    }

    /// Stops linking to a server. What was shared so far stays on this device.
    pub fn unlink_server(self: &Arc<Self>) {
        self.update_settings(|s| s.sync_server.clear());
        self.redial("");
    }

    /// Drops the line to the server, so the one in the settings now is dialled afresh.
    fn redial(self: &Arc<Self>, state: &str) {
        let open: Vec<Conn> = lock(&self.link).as_ref().map(|link| link.wires.keys().copied().collect()).unwrap_or_default();
        for conn in open {
            self.hang_up(conn);
        }
        if let Some(link) = lock(&self.link).as_mut() {
            link.state = state.to_owned();
        }
        self.nudge();
    }

    /// Starts a conversation that lives on the server.
    pub fn new_session_on_server(self: &Arc<Self>) {
        let now = now_ms();
        // The same as typing it.
        let effects = self.session().submit("new server session", now);
        self.run(effects);
        self.nudge();
    }

    /// Runs a connection over a stream until it ends. `token` and `invite` are sent by a
    /// desktop that needs them to be let in.
    fn carry<R: Read + Send + 'static, W: Write + Send + 'static>(self: &Arc<Self>, mut from: R, mut to: W, trusted: bool, token: Option<String>, invite: Option<String>, close: Box<dyn Fn() + Send>) {
        let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
        let (send, outgoing) = mpsc::channel::<Frame>();
        {
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            if let Some(hello) = link.node.opened(conn, trusted, link.mirror.replica(), token, invite) {
                send.send(hello).ok();
            }
            link.wires.insert(conn, Wire { send, close });
        }
        let writer = std::thread::spawn(move || {
            for frame in outgoing {
                if frame.write(&mut to).is_err() {
                    break;
                }
            }
        });
        while let Ok(Some(frame)) = Frame::read(&mut from) {
            self.received(conn, frame);
        }
        self.hang_up(conn);
        writer.join().ok();
    }

    /// Runs a connection over a WebSocket until it ends.
    fn carry_ws<S: Read + Write>(self: &Arc<Self>, mut socket: tungstenite::WebSocket<S>, trusted: bool, token: Option<String>, invite: Option<String>) {
        use tungstenite::{Error, Message};
        let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
        let (send, outgoing) = mpsc::channel::<Frame>();
        let closed = Arc::new(AtomicBool::new(false));
        {
            let mut guard = lock(&self.link);
            let Some(link) = guard.as_mut() else { return };
            if let Some(hello) = link.node.opened(conn, trusted, link.mirror.replica(), token, invite) {
                send.send(hello).ok();
            }
            let closed = closed.clone();
            link.wires.insert(conn, Wire { send, close: Box::new(move || closed.store(true, Ordering::SeqCst)) });
        }
        // One thread does both directions: the socket's reads give up every few milliseconds
        // (its stream has a read timeout) so that what is waiting to go out can be written.
        let mut pinged = Instant::now();
        'up: while !closed.load(Ordering::SeqCst) {
            loop {
                match outgoing.try_recv() {
                    Ok(frame) => {
                        if socket.send(Message::Binary(frame.encode().into())).is_err() {
                            break 'up;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => break 'up,
                }
            }
            // Proxies drop a line that says nothing for a minute.
            if pinged.elapsed() > Duration::from_secs(20) {
                pinged = Instant::now();
                if socket.send(Message::Ping(Vec::new().into())).is_err() {
                    break;
                }
            }
            match socket.read() {
                Ok(Message::Binary(bytes)) => match Frame::decode(&bytes) {
                    Ok(frame) => self.received(conn, frame),
                    Err(_) => break,
                },
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => break,
            }
        }
        // Let what is queued (a refusal) leave, then say goodbye.
        while let Ok(frame) = outgoing.try_recv() {
            socket.send(Message::Binary(frame.encode().into())).ok();
        }
        socket.close(None).ok();
        socket.flush().ok();
        self.hang_up(conn);
    }
}

/// How often a WebSocket's read gives way to its writes.
const WS_TURN: Duration = Duration::from_millis(40);

// ------------------------------------------------------------------ the server

/// The socket a server listens on for SSH sessions, in its data folder.
pub fn socket_path() -> std::path::PathBuf {
    paths::data_dir().join("link").join("sync.sock")
}

/// Listens for devices: on the local socket always, and on `listen` (an address such as
/// `127.0.0.1:8787`) for WebSocket connections when one is given.
pub fn serve(hub: &Arc<Hub>, listen: Option<&str>) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = socket_path();
        // Only this user may open the socket: SSH decides who can become this user. It sits in
        // a folder closed to everyone else before it exists, so there is no moment when another
        // user of the machine could reach it.
        let folder = path.parent().expect("the socket is in a folder");
        std::fs::create_dir_all(folder).and_then(|()| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))).map_err(|e| format!("could not prepare {}: {e}", folder.display()))?;
        // A socket left by an earlier run cannot be bound again.
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).map_err(|e| format!("could not listen on {}: {e}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        let hub = hub.clone();
        std::thread::Builder::new()
            .name("link-socket".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (hub, Ok(read), Ok(shut)) = (hub.clone(), stream.try_clone(), stream.try_clone()) else { continue };
                    std::thread::spawn(move || hub.carry(read, stream, true, None, None, Box::new(move || drop(shut.shutdown(std::net::Shutdown::Both)))));
                }
            })
            .map_err(|e| e.to_string())?;
    }
    if let Some(address) = listen {
        let listener = std::net::TcpListener::bind(address).map_err(|e| format!("could not listen on {address}: {e}"))?;
        let hub = hub.clone();
        std::thread::Builder::new()
            .name("link-websocket".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let hub = hub.clone();
                    std::thread::spawn(move || {
                        // A caller that never finishes the handshake is dropped.
                        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
                        let Ok(socket) = tungstenite::accept(stream) else { return };
                        socket.get_ref().set_read_timeout(Some(WS_TURN)).ok();
                        hub.carry_ws(socket, false, None, None);
                    });
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `workmate sync`: joins this process's input and output to the server running on this
/// machine. It is what a desktop's SSH session runs.
#[cfg(unix)]
pub fn bridge() -> Result<(), String> {
    let path = socket_path();
    let stream = std::os::unix::net::UnixStream::connect(&path).map_err(|e| format!("no server is running here ({}: {e}). Start one with: workmate serve", path.display()))?;
    let mut to_server = stream.try_clone().map_err(|e| e.to_string())?;
    let shut = stream.try_clone().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        std::io::copy(&mut std::io::stdin().lock(), &mut to_server).ok();
        // The desktop went away: let the server see the line close.
        shut.shutdown(std::net::Shutdown::Both).ok();
    });
    let mut from_server = stream;
    let mut out = std::io::stdout().lock();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match from_server.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(n) => {
                if out.write_all(&buffer[..n]).and_then(|()| out.flush()).is_err() {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(not(unix))]
pub fn bridge() -> Result<(), String> {
    Err("workmate sync runs on the server, which needs macOS or Linux.".into())
}

// ------------------------------------------------------------------ the desktop

/// Where a server address leads.
#[derive(Clone, Debug, PartialEq)]
pub enum Address {
    /// `ssh://[user@]host[:port]`: run `workmate sync` there over SSH.
    Ssh { target: String, port: Option<String> },
    /// `ws://…` or `wss://…`.
    WebSocket(String),
    /// `unix:///path/to/sync.sock`: a server on this machine.
    Socket(std::path::PathBuf),
}

pub fn parse_address(address: &str) -> Result<Address, String> {
    let address = address.trim();
    if let Some(rest) = address.strip_prefix("ssh://") {
        let rest = rest.trim_end_matches('/');
        let (target, port) = match rest.rsplit_once(':') {
            Some((target, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (target, Some(port.to_owned())),
            _ => (rest, None),
        };
        // Nothing that ssh would read as an option, and nothing a shell would.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@' | '[' | ']' | ':');
        if target.is_empty() || target.starts_with('-') || !target.chars().all(plain) {
            return Err(format!("\"{address}\" is not an SSH address. It should look like ssh://you@your-server"));
        }
        Ok(Address::Ssh { target: target.to_owned(), port })
    } else if address.starts_with("ws://") || address.starts_with("wss://") {
        Ok(Address::WebSocket(address.to_owned()))
    } else if let Some(path) = address.strip_prefix("unix://") {
        Ok(Address::Socket(path.into()))
    } else {
        Err(format!("\"{address}\" is not a server address. Use ssh://you@your-server or wss://your-server/path"))
    }
}

/// What someone typed for a server, as an address. `you@your-server`, the way it is written
/// for SSH, means SSH; so does a pasted `ssh you@your-server`.
pub fn read_address(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Type the server's address first. It looks like you@your-server.".into());
    }
    let address = if typed.contains("://") { typed.to_owned() } else { format!("ssh://{}", typed.strip_prefix("ssh ").unwrap_or(typed).trim()) };
    parse_address(&address).map_err(|_| format!("\"{typed}\" does not look like a server address. It should look like you@your-server."))?;
    Ok(address)
}

/// What ssh or the far end complained of, in words for someone who does not use a terminal.
/// A complaint that is not recognised is shown as it came.
fn plain_ssh_error(line: &str) -> String {
    let lower = line.to_lowercase();
    let said = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let plain = if said(&["permission denied", "too many authentication failures"]) {
        "The server did not let this computer in. It has to know this computer's SSH key first: ask whoever looks after the server to add it."
    } else if said(&["could not resolve hostname", "name or service not known"]) {
        "No machine was found at that address. Check the spelling."
    } else if said(&["connection refused", "timed out", "no route to host", "network is unreachable"]) {
        "The server could not be reached. Check that it is switched on and that this computer is online."
    } else if said(&["host key verification failed", "remote host identification has changed"]) {
        "The machine at that address is not the one this computer connected to before. Check with whoever looks after the server before going on."
    } else if said(&["no server is running here"]) {
        "Workmate is on that machine but is not running. Start it there with: workmate serve"
    } else if said(&["command not found", "not recognized"]) {
        "Workmate is not installed on that machine."
    } else {
        return line.to_owned();
    };
    plain.to_owned()
}

/// Connects to `address` and carries the link until it drops.
fn connect(hub: &Arc<Hub>, address: &Address) -> Result<(), String> {
    match address {
        Address::Ssh { target, port } => {
            let mut command = std::process::Command::new("ssh");
            // Never a prompt: there is nobody at this pipe to answer one.
            // A server seen for the first time is taken at its word and remembered, since there
            // is nobody to ask; one whose identity has changed since is still refused.
            command.args(["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=20", "-o", "ServerAliveCountMax=3"]);
            if let Some(port) = port {
                command.args(["-p", port]);
            }
            command.arg("--").arg(target).arg("workmate sync");
            command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            let mut child = command.spawn().map_err(|e| format!("could not run ssh: {e}"))?;
            let (Some(to), Some(from), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else { return Err("could not talk to ssh".into()) };
            let said = Arc::new(Mutex::new(String::new()));
            let heard = said.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                errors.read_to_string(&mut text).ok();
                *lock(&heard) = text;
            });
            let child = Arc::new(Mutex::new(child));
            let killer = child.clone();
            hub.carry(from, to, true, None, None, Box::new(move || drop(lock(&killer).kill())));
            lock(&child).wait().ok();
            // What ssh or the far end complained of, if anything: the last line says it best.
            std::thread::sleep(Duration::from_millis(50));
            match lock(&said).lines().rev().find(|l| !l.trim().is_empty()) {
                Some(line) => Err(plain_ssh_error(line.trim())),
                None => Ok(()),
            }
        }
        Address::WebSocket(url) => {
            // TLS has to be told which crypto library to use, once, before its first use.
            rustls::crypto::ring::default_provider().install_default().ok();
            let (socket, _) = tungstenite::connect(url.as_str()).map_err(|e| format!("could not connect to {url}: {e}"))?;
            match socket.get_ref() {
                tungstenite::stream::MaybeTlsStream::Plain(stream) => stream.set_read_timeout(Some(WS_TURN)).ok(),
                tungstenite::stream::MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(Some(WS_TURN)).ok(),
                _ => None,
            };
            let invite = mirror::note(&hub.session().journal, "invite").filter(|code| !code.is_empty());
            let token = mirror::note(&hub.session().journal, "token").filter(|token| !token.is_empty()).or_else(|| crate::hub::stored_named_key(TOKEN_KEY));
            if invite.is_none() && token.is_none() {
                return Err("This device has no invitation. On the server run \"workmate invite\", then type the code it gives under Setup, Server.".into());
            }
            hub.carry_ws(socket, true, token.filter(|_| invite.is_none()), invite);
            Ok(())
        }
        #[cfg(unix)]
        Address::Socket(path) => {
            let stream = std::os::unix::net::UnixStream::connect(path).map_err(|e| format!("could not connect to {}: {e}", path.display()))?;
            let (Ok(read), Ok(shut)) = (stream.try_clone(), stream.try_clone()) else { return Err("could not use the socket".into()) };
            hub.carry(read, stream, true, None, None, Box::new(move || drop(shut.shutdown(std::net::Shutdown::Both))));
            Ok(())
        }
        #[cfg(not(unix))]
        Address::Socket(_) => Err("A local socket needs macOS or Linux.".into()),
    }
}

/// Keeps this desktop connected to the server in its settings, for as long as the app runs.
/// Does nothing while no server is set, and notices when one is.
pub fn stay_connected(hub: &Arc<Hub>) {
    let hub = hub.clone();
    std::thread::Builder::new()
        .name("link".into())
        .spawn(move || {
            let mut wait = Duration::from_secs(1);
            loop {
                let named = || hub.session().settings.sync_server.trim().to_owned();
                let address = named();
                if address.is_empty() {
                    hub.set_link_state(String::new());
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                let started = Instant::now();
                let ended = parse_address(&address).and_then(|address| connect(&hub, &address));
                // A connection that held is retried at once; one that keeps failing, less often.
                wait = if started.elapsed() > Duration::from_secs(30) { Duration::from_secs(1) } else { (wait * 2).min(Duration::from_secs(30)) };
                // A refusal says more than "the line dropped": keep it on show.
                // Another server was named in Setup meanwhile: that one is dialled at once.
                if named() != address {
                    wait = Duration::from_secs(1);
                    continue;
                }
                if !hub.link_state().starts_with("The server refused") {
                    hub.set_link_state(match ended {
                        Ok(()) => format!("Not connected to the server. Trying again in {}s.", wait.as_secs()),
                        Err(e) => format!("Not connected to the server: {e}"),
                    });
                }
                let until = Instant::now() + wait;
                while Instant::now() < until && named() == address {
                    std::thread::sleep(Duration::from_millis(250));
                }
                if named() != address {
                    wait = Duration::from_secs(1);
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_are_read_and_bad_ones_refused() {
        assert_eq!(parse_address("ssh://kuda@vps.example.com"), Ok(Address::Ssh { target: "kuda@vps.example.com".into(), port: None }));
        assert_eq!(parse_address(" ssh://vps:2222/ "), Ok(Address::Ssh { target: "vps".into(), port: Some("2222".into()) }));
        assert_eq!(parse_address("wss://mate.example.com/link"), Ok(Address::WebSocket("wss://mate.example.com/link".into())));
        assert_eq!(parse_address("unix:///tmp/sync.sock"), Ok(Address::Socket("/tmp/sync.sock".into())));
        // Nothing that ssh would take for an option or a shell for a command.
        assert!(parse_address("ssh://-oProxyCommand=evil").is_err());
        assert!(parse_address("ssh://host;rm -rf ~").is_err());
        assert!(parse_address("ssh://").is_err());
        assert!(parse_address("vps.example.com").is_err());
    }

    #[test]
    fn what_is_typed_in_setup_becomes_an_address() {
        assert_eq!(read_address(" kuda@203.0.113.7 "), Ok("ssh://kuda@203.0.113.7".into()));
        assert_eq!(read_address("ssh kuda@vps:2222"), Ok("ssh://kuda@vps:2222".into()));
        assert_eq!(read_address("ssh://kuda@vps"), Ok("ssh://kuda@vps".into()));
        assert_eq!(read_address("wss://mate.example.com/link"), Ok("wss://mate.example.com/link".into()));
        assert!(read_address("").unwrap_err().contains("you@your-server"));
        assert!(read_address("my server; rm -rf ~").is_err());
        assert!(read_address("-oProxyCommand=evil").is_err());
    }

    #[test]
    fn ssh_complaints_are_put_plainly() {
        assert!(plain_ssh_error("kuda@vps: Permission denied (publickey,password).").contains("SSH key"));
        assert!(plain_ssh_error("ssh: connect to host vps port 22: Operation timed out").contains("could not be reached"));
        assert!(plain_ssh_error("bash: line 1: workmate: command not found").contains("not installed"));
        assert_eq!(plain_ssh_error("something new"), "something new");
    }
}

#[cfg(test)]
mod tls {
    /// TLS is the proxy's job on the server, but a desktop has to speak it: checks that this
    /// build can, against a public echo server. `cargo test -- --ignored a_desktop_can_speak_tls`.
    #[test]
    #[ignore = "reaches a public server"]
    fn a_desktop_can_speak_tls() {
        rustls::crypto::ring::default_provider().install_default().ok();
        let (mut socket, _) = tungstenite::connect("wss://ws.postman-echo.com/raw").expect("a TLS WebSocket connects");
        socket.send(tungstenite::Message::Binary(vec![1, 2, 3].into())).unwrap();
        let echoed = socket.read().unwrap();
        assert_eq!(echoed.into_data().as_ref(), [1, 2, 3]);
    }
}
