#![cfg_attr(not(feature = "driver"), allow(dead_code))]
//! Computer use: lets the agent see windows and act in them.
//!
//! The work is done by the [Cua driver](https://github.com/trycua/cua), the driver Hermes Desktop
//! uses, linked into this process instead of installed as a separate program. It reads windows
//! through the platform accessibility tree (AX on macOS, UI Automation on Windows, AT-SPI on
//! Linux), captures them, and delivers input to one window without taking the user's pointer
//! where the platform allows it.
//!
//! This crate is the thin part: an MCP server (`workmate computer`, JSON-RPC 2.0 over stdio, one
//! message per line) that offers a fixed subset of the driver's tools. Which calls run, ask or
//! are refused is not decided here: every call passes Workmate's approval gate first
//! (`workmate_core::approval`).

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Mutex;

use serde_json::{Value, json};
use workmate_core::approval::{COMPUTER_ACT, COMPUTER_OBSERVE};
use workmate_core::decisions::{self, Judged, Shot};
use workmate_core::presence;
use workmate_core::lease;

#[cfg(test)]
mod cases;
mod controls;
#[cfg(feature = "driver")]
mod cua;
mod decide;
pub mod driver;
mod settle;
mod steps;
pub use decide::Decider;
pub use steps::timings;

use controls::{Expected, Holds};
use driver::{Driver, Effect, Reply};
use steps::{Clock, StepLog};

/// The same rules the system prompt carries (see [`workmate_core::session::SCREEN_RULES`]), for
/// clients that do show a server's instructions.
fn instructions(deciding: bool) -> String {
    use workmate_core::session::{DECIDING_RULES, SCREEN_RULES};
    if deciding { format!("{SCREEN_RULES} {DECIDING_RULES}") } else { SCREEN_RULES.to_owned() }
}

/// Good enough to read small text in a window, at about a tenth of the PNG's size.
const JPEG_QUALITY: u32 = 80;
/// After a nudge of `adjust`, and between moves of the operating loop when the window cannot
/// be watched (see [`settle`]).
const LOOP_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);
/// How long the controls of a window are walked to look a name up. A browser's can take
/// seconds; past this the name is found in the picture instead.
const NAME_LOOKUP_MS: u64 = 800;
/// How long a control is given to read what a single action expects of it.
const CONTROL_WAIT_MS: u64 = 1500;
/// Moves in a row that change nothing in the window before the operating loop hands back.
const IDLE_MOVES: u32 = 3;
/// The actions that take a control: for these a target that is a control's name is looked up
/// in the window's controls before anything is searched for in a picture.
const NAMED_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "type_text",
    "set_value",
];
/// The actions that work on another app or the whole desktop, so the window they are given
/// (if any) says nothing about what they did.
const NOT_IN_THE_WINDOW: &[&str] = &["launch_app", "bring_to_front"];

/// How long one `operate` call may run before it hands back, whatever it has reached.
/// How much the decisions model's likelihood for one unchanged screen wanders between asks
/// (measured: about 0.03 on a still screen, up to 0.08 across two-degree turns).
const SCORE_NOISE: f64 = 0.08;
/// Once round a turning handle: how many places are scored, how far apart, and the score at
/// which a place is plainly the one and the round can stop there.
/// A score this high that no nudge improves is the top of the hill. A decisions model seldom
/// gives a compound objective 90% even when it plainly holds (measured: 81 to 86%).
const SETTLED: f64 = 0.6;
const SWEEP_PLACES: usize = 12;
const SWEEP_STEP: f64 = 30.0;
const SWEEP_CLEAR: f64 = 0.75;
/// Below this everywhere on the round, nowhere is worth refining (an objective that is plainly
/// not met scores 3 to 12%).
const SWEEP_NOWHERE: f64 = 0.2;
const OPERATE_FOR: std::time::Duration = std::time::Duration::from_secs(240);
/// The single moves the chat model is not offered once a decisions model is attached. It is
/// slow at them (ten seconds a turn before it has thought at all) and, offered them, it plays
/// move by move and never hands the loop over. They stay available as moves inside `operate`.
const THROUGH_OPERATE: &[&str] = &["click", "double_click", "right_click", "drag", "scroll", "type_text", "press_key", "hotkey", "set_value"];
const USE_ADJUST: &str = "Nudges are not made one by one: call adjust with the handle (control), what it turns around if it turns (around), and one visible fact that is true when it is right (objective). It tries, looks and homes in by itself. To move a piece a little, adjust it with the piece itself as the control and no around. operate is for placing pieces across the board and for clicks.";
const USE_OPERATE: &str = "With a decisions model attached you do not make single moves: call operate with the goal and this action as one of its moves (one move and max_steps 1 for a single step). It looks, acts and checks faster than a turn of yours.";

/// Calls the client has cancelled, and whether it has gone away. A long call (`operate`,
/// `wait_until`) checks this between steps: nothing else can stop it, because this server
/// answers one message at a time.
#[derive(Default)]
struct Stops {
    running: String,
    cancelled: Vec<String>,
    closed: bool,
}

static STOPS: std::sync::Mutex<Stops> = std::sync::Mutex::new(Stops { running: String::new(), cancelled: Vec::new(), closed: false });

fn stop_requested() -> bool {
    let cancelled = {
        let stops = STOPS.lock().unwrap_or_else(|p| p.into_inner());
        stops.closed || stops.cancelled.contains(&stops.running)
    };
    cancelled || stopped_by_user()
}

/// What a call that was stopped answers with: the user's Esc, or the client's cancellation.
fn why_stopped() -> String {
    if stopped_by_user() { STOPPED.to_owned() } else { "Stopped: the user cancelled.".to_owned() }
}

const STOPPED: &str = "[user_interrupted] The user pressed Esc to stop the screen work. Nothing more was done. Make no further tool calls of any kind: say in one sentence where things stand and wait for the user. The screen tools refuse to act until they write to you again.";
const USER_BUSY: &str = "[user_busy] The user is using that window themselves and did not pause, so nothing was done. Do other work, or tell them you are waiting for the window; do not retry at once.";
/// Input from the user this recent means they are in the middle of something.
const BUSY_WITHIN: f64 = 1.0;
/// A pause this long is an opening.
const QUIET_FOR: f64 = 1.5;
/// How long an action waits for that opening before it gives up.
const GIVE_WAY_FOR: std::time::Duration = std::time::Duration::from_secs(20);
/// After a screen call the agent is still at the screen, thinking about the next one, and Esc
/// still means stop. Later than this, Esc is the user's own business.
const AT_THE_SCREEN_FOR: std::time::Duration = std::time::Duration::from_secs(60);
/// How long after a step is handed over the user's input stops being taken for a reaction to
/// the notification, and how long they must then be still for the step to count as done.
const HANDED_OVER_QUIET: f64 = 4.0;

/// What this server knows about its own part in what happens at the screen, so that the
/// user's input and the user's Esc can be told from the agent's.
#[derive(Default)]
struct AtScreen {
    /// A tool call is running.
    running: bool,
    /// When the last call ended.
    left: Option<std::time::Instant>,
    /// Esc is not the user's brake now: the call presses it itself, or the user is doing a
    /// step of their own and may need the key.
    escape_is_not_a_stop: bool,
    escape_counts_again: Option<std::time::Instant>,
    /// When this server last delivered input, which the desktop may count as the user's.
    acted: Option<std::time::Instant>,
    /// The stop could not be written to disk, so it is kept here for this server's lifetime.
    stopped_here: bool,
}

static AT_SCREEN: std::sync::Mutex<AtScreen> = std::sync::Mutex::new(AtScreen { running: false, left: None, escape_is_not_a_stop: false, escape_counts_again: None, acted: None, stopped_here: false });

fn at_screen() -> std::sync::MutexGuard<'static, AtScreen> {
    AT_SCREEN.lock().unwrap_or_else(|p| p.into_inner())
}

impl AtScreen {
    /// Whether an Esc pressed at `now` is the user stopping the agent.
    fn escape_stops(&self, now: std::time::Instant) -> bool {
        let own = self.escape_is_not_a_stop || self.escape_counts_again.is_some_and(|until| now < until);
        let here = self.running || self.left.is_some_and(|left| now.duration_since(left) < AT_THE_SCREEN_FOR);
        here && !own
    }
}

/// Marks one tool call as running, for as long as it is held.
struct Call;

impl Call {
    fn begin(name: &str, args: &Value) -> Call {
        let mut screen = at_screen();
        screen.running = true;
        screen.escape_is_not_a_stop = name == "wait_for_user" || presses_escape(name, args);
        Call
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut screen = at_screen();
        let now = std::time::Instant::now();
        screen.running = false;
        screen.left = Some(now);
        if std::mem::take(&mut screen.escape_is_not_a_stop) {
            screen.escape_counts_again = Some(now + std::time::Duration::from_millis(500));
        }
    }
}

/// Whether the call may press Esc itself, which must not be read as the user's.
fn presses_escape(name: &str, args: &Value) -> bool {
    matches!(name, "press_key" | "hotkey" | "operate") && args.to_string().to_lowercase().contains("esc")
}

/// Whether the user has stopped the screen work (Esc) and not written since.
fn stopped_by_user() -> bool {
    // Tests never read the stop of whoever is running them.
    at_screen().stopped_here || (!cfg!(test) && presence::stopped(&workmate_core::paths::data_dir()))
}

/// Watches for the user's Esc for as long as this server lives. Esc is the brake: it stops the
/// call that is running and keeps every agent's screen tools from acting until the user writes
/// again. Started once, with the driver; does nothing on a desktop that cannot report the key.
fn watch_for_escape() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if presence::escape_down().is_none() {
            return;
        }
        std::thread::spawn(|| {
            let mut was_down = false;
            loop {
                // Short enough to catch a tap of the key, which holds it for some 50 ms or more.
                std::thread::sleep(std::time::Duration::from_millis(20));
                let down = presence::escape_down().unwrap_or(false);
                if down && !was_down && at_screen().escape_stops(std::time::Instant::now()) && presence::stop(&workmate_core::paths::data_dir()).is_err() {
                    at_screen().stopped_here = true;
                }
                was_down = down;
            }
        });
    });
}

/// How long ago the user last used the keyboard or pointer, leaving out input this server
/// delivered itself. `None` where the desktop cannot say.
fn user_idle() -> Option<f64> {
    let idle = presence::idle_secs()?;
    // Input taken over in the foreground is counted by the desktop as the user's. If the last
    // input was no later than just after this server's own, it says nothing about the user.
    let since_own = at_screen().acted.map(|at| at.elapsed().as_secs_f64());
    Some(if since_own.is_some_and(|since| idle + 0.3 >= since) { f64::INFINITY } else { idle })
}

/// The process whose window is in front, from what `list_windows` reports: the highest
/// z-order among normal windows on screen.
fn frontmost(listed: &Value) -> Option<u64> {
    let windows = listed.get("windows")?.as_array()?;
    let front = windows.iter().filter(|w| w["is_on_screen"].as_bool() != Some(false) && w["layer"].as_i64().unwrap_or(0) == 0).filter_map(|w| Some((w["z_index"].as_i64()?, w["pid"].as_u64()?))).max_by_key(|(z, _)| *z)?;
    Some(front.1)
}

/// How long an app is given to react before the window is looked at again, when the window
/// cannot be watched for when it has stopped changing (see [`settle`]).
const SETTLE: std::time::Duration = std::time::Duration::from_millis(700);

fn offered(name: &str) -> bool {
    COMPUTER_OBSERVE.contains(&name) || COMPUTER_ACT.contains(&name)
}

/// What is remembered of one window between calls.
#[derive(Default)]
struct Seen {
    /// Its controls as last read, for telling which control an element token names.
    tree: Option<controls::Tree>,
    /// Whether that read saw the whole window (not only the rows matching a query) and nothing
    /// has acted on the window since: only then can a name be looked up in it without reading again.
    whole_and_fresh: bool,
    /// Names looked up since the last action, each with the read that answered it.
    looked_up: HashMap<String, controls::Tree>,
    /// The parts of it known to be playing (see [`settle::Playing`]).
    playing: settle::Playing,
}

/// A call made ready for the driver: its arguments with Workmate's own taken out, and what
/// those asked for.
#[derive(Default)]
struct Prepared {
    args: Value,
    /// A sentence to check on a picture afterwards (needs a decisions model).
    expect: Option<String>,
    /// What controls must read afterwards.
    controls: Vec<Expected>,
    note: String,
    /// The control the action goes to, when it was named or its token is known.
    control: Option<controls::Row>,
}

/// What reading a window back after an action found.
#[derive(Default)]
struct ReadBack {
    lines: Vec<String>,
    /// The action visibly did nothing.
    nothing: bool,
    /// Text was typed and the field does not hold it.
    not_landed: bool,
    /// The window was still changing when the wait for it ended.
    unsettled: bool,
}

/// The driver, and what this server adds around it. Created on first use, so a desktop the
/// driver cannot work on still gets an MCP server that answers, with the reason, instead of a
/// dead pipe.
struct Computer {
    driver: Box<dyn Driver>,
    /// The decisions model, when the user has chosen one and there is a key for it.
    decider: Option<Decider>,
    steps: StepLog,
    pace: settle::Pace,
    seen: Mutex<HashMap<(u64, u64), Seen>>,
}

/// The window a call is about.
fn window(args: &Value) -> Option<(u64, u64)> {
    Some((args["pid"].as_u64()?, args["window_id"].as_u64()?))
}

impl Computer {
    #[cfg(feature = "driver")]
    fn start() -> Result<Computer, String> {
        let driver = cua::Cua::start()?;
        watch_for_escape();
        Ok(Computer::around(
            Box::new(driver),
            Decider::from_env(),
            StepLog::from_env(),
        ))
    }

    #[cfg(not(feature = "driver"))]
    fn start() -> Result<Computer, String> {
        Err("this build has no screen driver (the `driver` feature is off)".into())
    }

    fn around(driver: Box<dyn Driver>, decider: Option<Decider>, steps: StepLog) -> Computer {
        Computer {
            driver,
            decider,
            steps,
            pace: settle::Pace::default(),
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// Reads or changes what is remembered of a window.
    fn seen<T>(&self, window: (u64, u64), with: impl FnOnce(&mut Seen) -> T) -> T {
        with(
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entry(window)
                .or_default(),
        )
    }

    /// The driver's own declarations (name, description, schema, annotations) for the offered tools.
    fn tools(&self) -> Result<Vec<Value>, String> {
        let all = self.driver.tools()?;
        let mut tools: Vec<Value> = all
            .into_iter()
            .filter(|t| t.get("name").and_then(Value::as_str).is_some_and(offered))
            .collect();
        tools.iter_mut().for_each(decide::describe);
        tools
            .iter_mut()
            .for_each(|tool| decide::by_control(tool, self.decider.is_some()));
        if self.decider.is_some() {
            tools.retain(|t| !t["name"].as_str().is_some_and(|name| THROUGH_OPERATE.contains(&name)));
            tools.iter_mut().for_each(decide::extend);
            tools.extend(decide::declarations());
            tools.push(decide::operate_declaration());
            tools.push(decide::adjust_declaration());
        }
        tools.push(handover_declaration());
        Ok(tools)
    }

    /// Whether the user is working in the window an action is about to go to: its app is in
    /// front, or the action takes over the pointer and keyboard wherever they are.
    fn in_the_users_way(&self, args: &Value) -> bool {
        if args["delivery_mode"].as_str() == Some("foreground") {
            return true;
        }
        let listed = self
            .driver
            .ask("list_windows", &json!({"on_screen_only": true}))
            .ok();
        let front = listed
            .and_then(|l| l.structured)
            .and_then(|structured| frontmost(&structured));
        front.is_some() && front == args["pid"].as_u64()
    }

    /// Before an action: if the user is typing or pointing in that very window, waits for
    /// them to pause instead of fighting over it, and gives up if they do not.
    fn give_way(&self, args: &Value) -> Result<(), String> {
        if args.get("pid").is_none() || user_idle().is_none_or(|idle| idle >= BUSY_WITHIN) || !self.in_the_users_way(args) {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let mut looks = 0u32;
        loop {
            if stop_requested() {
                return Err(why_stopped());
            }
            if user_idle().is_none_or(|idle| idle >= QUIET_FOR) {
                return Ok(());
            }
            if started.elapsed() >= GIVE_WAY_FOR {
                return Err(USER_BUSY.to_owned());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            looks += 1;
            // They may have moved on to another window, which leaves this one free.
            if looks.is_multiple_of(10) && !self.in_the_users_way(args) {
                return Ok(());
            }
        }
    }

    /// Sends one call to the driver. An action gives way to the user first.
    fn send(&self, name: &str, args: &Value) -> Result<Reply, String> {
        let acts = COMPUTER_ACT.contains(&name);
        if acts {
            self.give_way(args)?;
        }
        let result = self.driver.act(name, &in_session(args));
        if acts {
            at_screen().acted = Some(std::time::Instant::now());
        }
        result
    }

    /// Hands one step to the user (a password, a sign-in code, a permission prompt, a payment)
    /// and waits until they have done it. The app shows them the instruction when the call
    /// starts. Nothing is typed, clicked or read here, and no picture is taken while they type.
    fn wait_for_user(&self, args: &Value) -> Value {
        if args["instruction"].as_str().is_none_or(|text| text.trim().is_empty()) {
            return failure("\"instruction\" is required: what the user should do, in one short sentence they will read as a notification".into());
        }
        let done_when = args["done_when"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let checked = done_when.as_ref().zip(self.decider.as_ref()).filter(|_| args.get("pid").is_some() && args.get("window_id").is_some());
        if presence::idle_secs().is_none() && checked.is_none() {
            return failure("This desktop does not report when the user is at the keyboard, so there is no telling when they have finished. Ask them in your reply to do the step and to tell you when it is done, then end your turn. (With a decisions model set, pass pid, window_id and done_when, a sentence that is visibly true once they have finished, and the wait works here too.)".into());
        }
        let limit = std::time::Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(180).clamp(10, 900));
        let started = std::time::Instant::now();
        let mut looked: Option<std::time::Instant> = None;
        let mut begun = false;
        let said = loop {
            if stop_requested() {
                return failure(why_stopped());
            }
            let waited = started.elapsed();
            let idle = presence::idle_secs();
            // Input since the wait began is the user at work on the step.
            begun |= idle.is_some_and(|idle| idle + 0.5 < waited.as_secs_f64());
            // Still for a while after working: they have finished, or stopped to look. Where
            // the desktop cannot say, the window is simply looked at now and then.
            let paused = match idle {
                Some(idle) => begun && idle >= if checked.is_some() { QUIET_FOR } else { HANDED_OVER_QUIET },
                None => true,
            };
            match checked {
                None if paused => break format!("The user did something and has been still for {:.0} s, after {:.0} s in all. Read the window to see where things stand before going on, and do not ask what they entered.", idle.unwrap_or(0.0), waited.as_secs_f32()),
                Some((statement, decider)) if paused && looked.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(3)) => {
                    looked = Some(std::time::Instant::now());
                    match self.shot(args).and_then(|shot| decide::check(decider, std::slice::from_ref(statement), &shot)) {
                        Ok(checked) if checked[0].1.is_some_and(|p| p >= decide::YES) => break format!("The user has done it, after {:.0} s. {}", waited.as_secs_f32(), decide::verdict(statement, checked[0].1)),
                        Ok(_) => {}
                        Err(why) => return failure(format!("The window could not be checked while waiting for the user ({why}).")),
                    }
                }
                _ => {}
            }
            if waited >= limit {
                break format!("The user has not done it after {:.0} s{}. Say in your reply what you are waiting for and end your turn; do not do the step for them.", waited.as_secs_f32(), if begun { "" } else { " and has not touched the computer" });
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        json!({"content": [{"type": "text", "text": said}], "isError": false})
    }

    /// Looks closely at the part of the window around `at` and finds `targets` there, in the
    /// pixels of the screenshot the close-up was cut from, whose size is `whole`.
    fn close_up(&self, decider: &Decider, args: &Value, at: (f64, f64), reach: f64, whole: (u32, u32), targets: &[String]) -> Result<Vec<Option<[f64; 4]>>, String> {
        let (ask, shown) = decide::zoomed(at, reach, whole.0, whole.1);
        let zoom = json!({"pid": args["pid"], "window_id": args["window_id"], "x1": ask[0], "y1": ask[1], "x2": ask[2], "y2": ask[3]});
        let result = self.driver.act("zoom", &in_session(&zoom))?;
        if result.is_error {
            return Err(result.text);
        }
        let image = result
            .images
            .into_iter()
            .next()
            .ok_or("the close-up gave no picture")?;
        decide::closely(
            decider,
            targets,
            &decide::shot(image.mime, image.base64)?,
            shown,
        )
    }

    /// Reads the window afresh and returns its screenshot. The read belongs to this server's
    /// session, so a position found in the picture is one the next click accepts.
    fn shot(&self, args: &Value) -> Result<Shot, String> {
        // The picture alone: walking the controls is the slow part of a read (seconds in a
        // browser) and would replace the element tokens the model is holding.
        let read = json!({"pid": args["pid"], "window_id": args["window_id"], "include_accessibility_tree": false, "max_image_dimension": decide::LONGEST_SIDE, "screenshot_format": "jpeg", "screenshot_quality": JPEG_QUALITY});
        let result = self.driver.act("get_window_state", &in_session(&read))?;
        if result.is_error {
            return Err(result.text);
        }
        let image = result
            .images
            .into_iter()
            .next()
            .ok_or("the window gave no screenshot")?;
        decide::shot(image.mime, image.base64)
    }

    /// A small picture of the window, for telling whether it has changed. It is for looking
    /// only: the driver does not take it for the picture that clicks are measured on, and the
    /// element tokens the model holds stay as they are.
    fn small(&self, args: &Value) -> Result<settle::Frame, String> {
        let read = json!({"pid": args["pid"], "window_id": args["window_id"], "include_accessibility_tree": false, "display_only": true, "max_image_dimension": settle::SMALL_SIDE});
        let result = self.driver.act("get_window_state", &in_session(&read))?;
        if result.is_error {
            return Err(result.text);
        }
        let image = result
            .images
            .into_iter()
            .next()
            .ok_or("the window gave no picture")?;
        settle::Frame::decode(&image.base64)
    }

    /// Waits for the window to stop changing after an action (see [`settle`]). `before` is how
    /// it looked before the action. Where the window cannot be watched (no picture of it
    /// before, or none now) it is given `otherwise` instead, as it always used to be, and
    /// nothing is known about whether it changed.
    fn watch(
        &self,
        args: &Value,
        before: Option<&settle::Frame>,
        otherwise: std::time::Duration,
        clock: &mut Clock,
    ) -> Option<settle::Settled> {
        let began = std::time::Instant::now();
        let settled = before.zip(window(args)).and_then(|(before, window)| {
            let mut playing = self.seen(window, |seen| std::mem::take(&mut seen.playing));
            let settled = settle::settle(
                before,
                &mut || self.small(args),
                &mut playing,
                self.pace,
                &stop_requested,
            )
            .ok();
            self.seen(window, |seen| seen.playing = playing);
            settled
        });
        if settled.is_none() {
            std::thread::sleep(otherwise.saturating_sub(began.elapsed()));
        }
        clock.add("settle", began.elapsed());
        if let Some(settled) = settled {
            clock.note("changed", settled.changed);
            clock.note("settled", !settled.still_changing);
        }
        settled
    }

    /// Keeps the controls a window read returned, so an element token can be told to be a
    /// field, a button or a password field when it is acted on.
    fn remember(&self, args: &Value, reply: &Reply) {
        let (Some(window), Some(tree)) = (
            window(args),
            reply.structured.as_ref().and_then(controls::tree),
        ) else {
            return;
        };
        let whole = args.get("query").is_none() && args.get("since").is_none() && tree.complete;
        self.seen(window, |seen| {
            seen.tree = Some(tree);
            seen.whole_and_fresh = whole;
            seen.looked_up.clear();
        });
    }

    /// After an action nothing read before it can be relied on to find a control by name.
    fn acted_on(&self, args: &Value) {
        if let Some(window) = window(args) {
            self.seen(window, |seen| {
                seen.whole_and_fresh = false;
                seen.looked_up.clear();
            });
        }
    }

    /// Looks a control up by name in the window's controls: in the last read of the whole
    /// window if nothing has acted since, else in a fresh read narrowed to the name. The read
    /// is the driver's, so this is the accessibility tree of whichever desktop it runs on.
    fn look_up(
        &self,
        args: &Value,
        wanted: &controls::Wanted,
    ) -> Option<(controls::Tree, controls::Found)> {
        let window = window(args)?;
        let name = controls::plain(&wanted.name);
        let known = self.seen(window, |seen| {
            seen.tree
                .clone()
                .filter(|_| seen.whole_and_fresh)
                .or_else(|| seen.looked_up.get(&name).cloned())
        });
        let tree = match known {
            Some(tree) => tree,
            None => {
                let read = json!({"pid": args["pid"], "window_id": args["window_id"], "include_screenshot": false, "tree_format": "elements", "query": wanted.name, "timeout_ms": NAME_LOOKUP_MS});
                let reply = self
                    .driver
                    .act("get_window_state", &in_session(&read))
                    .ok()
                    .filter(|reply| !reply.is_error)?;
                let tree = reply.structured.as_ref().and_then(controls::tree)?;
                // The read replaced the tokens of the one before it, so it is the one kept.
                self.seen(window, |seen| {
                    seen.tree = Some(tree.clone());
                    seen.whole_and_fresh = false;
                    seen.looked_up.insert(name, tree.clone());
                });
                tree
            }
        };
        let found = controls::find(&tree, wanted);
        // A read that was cut off cannot show that only one control has the name.
        let found = if tree.complete || !matches!(found, controls::Found::One(_)) {
            found
        } else {
            controls::Found::None
        };
        Some((tree, found))
    }

    /// Aims an action at a control by its name, when `target` is one and exactly one usable
    /// control has it: the action then goes to that control through accessibility, not to a
    /// point measured in a picture. Leaves the arguments alone and returns `Ok(None)` when the
    /// target is a description or the name settles nothing, so the picture is searched instead.
    fn by_name(
        &self,
        name: &str,
        args: &mut Value,
        note: &mut String,
    ) -> Result<Option<controls::Row>, String> {
        if !NAMED_TOOLS.contains(&name)
            || args.get("x").is_some()
            || args.get("element_token").is_some()
        {
            return Ok(None);
        }
        let Some(target) = args["target"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let Some(wanted) = controls::wanted(&target) else {
            return Ok(None);
        };
        match self.look_up(args, &wanted) {
            Some((tree, controls::Found::One(row))) => {
                let object = args.as_object_mut().expect("an object");
                object.remove("target");
                // The token says which window; the driver wants one way of saying it.
                object.remove("window_id");
                object.insert("element_token".into(), json!(tree.token(&row)));
                note.push_str(&format!(
                    "\nFound \"{}\" among the window's controls ({}, element_token {}).",
                    wanted.name,
                    controls::role(&row.role),
                    tree.token(&row)
                ));
                Ok(Some(row))
            }
            Some((_, controls::Found::Disabled(row))) => Err(format!(
                "\"{}\" is in the window but disabled ({}), so nothing was done. Something else has to happen first: read the window to see what.",
                wanted.name,
                controls::role(&row.role)
            )),
            Some((_, controls::Found::Many(kinds)))
                if self.decider.is_none() || !decide::POINT_TOOLS.contains(&name) =>
            {
                Err(format!(
                    "{} controls are named \"{}\" ({}), so nothing was done. Say which kind (the {} button), or read the window and pass the element_token of the one you mean.",
                    kinds.len(),
                    wanted.name,
                    kinds.join(", "),
                    wanted.name
                ))
            }
            _ => Ok(None),
        }
    }

    /// Checks what controls read, through the driver's deterministic check. `wait_ms` is how
    /// long they are given to read so.
    fn verify(&self, args: &Value, expected: &[Expected], wait_ms: u64) -> controls::Verified {
        let asked = controls::verify_args(&args["pid"], &args["window_id"], expected, wait_ms);
        match self.driver.act("verify_state", &in_session(&asked)) {
            Ok(reply) => match reply.structured.as_ref().filter(|_| !reply.is_error) {
                Some(structured) => controls::verified(structured, expected),
                None => controls::Verified {
                    holds: Holds::Unknown,
                    misses: vec![format!(
                        "The window's controls could not be read ({}).",
                        reply.text.lines().next().unwrap_or("no answer")
                    )],
                },
            },
            Err(why) => controls::Verified {
                holds: Holds::Unknown,
                misses: vec![format!("The window's controls could not be read ({why}).")],
            },
        }
    }

    /// What a field reads now, when it is the only control of its name.
    fn value_of(&self, args: &Value, control: &controls::Row) -> Option<String> {
        if control.secret || control.label.is_empty() {
            return None;
        }
        let field = Expected {
            name: control.label.clone(),
            role: Some(control.role.clone()).filter(|r| !r.is_empty()),
            value: None,
            selected: None,
            enabled: None,
        };
        let asked = controls::verify_args(
            &args["pid"],
            &args["window_id"],
            std::slice::from_ref(&field),
            0,
        );
        let reply = self
            .driver
            .act("verify_state", &in_session(&asked))
            .ok()
            .filter(|reply| !reply.is_error)?;
        let seen: Value = serde_json::from_str(
            reply.structured.as_ref()?["predicates"][0]["observed_json"].as_str()?,
        )
        .ok()?;
        seen["value"].as_str().map(str::to_owned)
    }

    /// Act, then read back. Says what the app itself showed of an action, before anything is
    /// judged from a picture: typed text must be in the field it went to, and an action must
    /// change something. `settled` is what watching the window after the action found.
    fn read_back(
        &self,
        name: &str,
        prepared: &Prepared,
        at: &Value,
        reply: &Reply,
        settled: Option<settle::Settled>,
        clock: &mut Clock,
    ) -> ReadBack {
        let began = std::time::Instant::now();
        let mut back = ReadBack {
            unsettled: settled.is_some_and(|s| s.still_changing),
            ..ReadBack::default()
        };
        if let Some(effect) = reply.effect {
            clock.note("effect", effect.word());
        }
        let mut confirmed = reply.effect == Some(Effect::Confirmed);
        let typed = matches!(name, "type_text" | "set_value")
            .then(|| {
                prepared.args["text"]
                    .as_str()
                    .or(prepared.args["value"].as_str())
            })
            .flatten();
        match (typed, &prepared.control) {
            (Some(_), Some(control)) if control.secret => back
                .lines
                .push("Typed into a password field, which is never read back.".into()),
            (Some(typed), Some(control)) => match self.value_of(at, control) {
                Some(value) if controls::holds_text(&value, typed) => {
                    confirmed = true;
                    back.lines.push(format!(
                        "Read back: \"{}\" now holds the text.",
                        control.label
                    ));
                }
                Some(value) => {
                    back.not_landed = true;
                    let holds = if value.trim().is_empty() {
                        "is empty".to_owned()
                    } else {
                        format!("holds \"{}\"", controls::brief(&value))
                    };
                    back.lines.push(format!("Read back: \"{}\" {holds}, not the text that was typed. It did not land: focus the field (click it) and type again, and do not go on as if it had.", control.label));
                }
                None => {}
            },
            _ => {}
        }
        let nothing_seen = settled.is_some_and(|s| !s.changed && !s.still_changing)
            || reply.effect == Some(Effect::SuspectedNoop);
        if nothing_seen && !confirmed && !back.not_landed && !NOT_IN_THE_WINDOW.contains(&name) {
            back.nothing = true;
            back.lines.push("Nothing in the window changed after this: it reached nothing, or what it reached does not respond. Do not repeat it as it is. Check what it was aimed at, or try another way.".into());
        }
        if back.unsettled {
            back.lines.push(format!("The window was still changing {:.0} s after this (loading, or something playing), so the picture may show it mid-change.", self.pace.limit.as_secs_f32()));
        }
        clock.note("nothing", back.nothing);
        clock.add("check", began.elapsed());
        back
    }

    /// Checks the statement against fresh screenshots until it holds or the time is up.
    fn wait_until(&self, decider: &Decider, args: &Value) -> Result<String, String> {
        let statement = args["statement"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("\"statement\" is required")?.to_owned();
        let limit = std::time::Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(20).clamp(1, 300));
        let started = std::time::Instant::now();
        loop {
            let shot = self.shot(args)?;
            let likelihood = decide::check(decider, std::slice::from_ref(&statement), &shot)?[0].1;
            if likelihood.is_some_and(|p| p >= decide::YES) {
                return Ok(format!("{} After {:.0} s.", decide::verdict(&statement, likelihood), started.elapsed().as_secs_f32()));
            }
            if stop_requested() {
                return Err(why_stopped());
            }
            if started.elapsed() >= limit {
                return Ok(format!("Still not so after {:.0} s. {}", started.elapsed().as_secs_f32(), decide::verdict(&statement, likelihood)));
            }
            // The answer for a window that has not changed is the one just given: the model is
            // asked again when the window looks different, which is noticed within a fifth of
            // a second, or after a few seconds in case the difference is too small to see here.
            let asked = std::time::Instant::now();
            let Ok(then) = self.small(args) else {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                continue;
            };
            loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let same = self
                    .small(args)
                    .ok()
                    .and_then(|now| then.changed(&now))
                    .is_some_and(|cells| !cells.contains(&true));
                if !same
                    || stop_requested()
                    || started.elapsed() >= limit
                    || asked.elapsed() >= std::time::Duration::from_secs(5)
                {
                    break;
                }
            }
        }
    }

    /// Makes a call ready for the driver. Workmate's own arguments are taken out (the driver
    /// refuses arguments it does not know): `target`, a control's name or a description of a
    /// thing, is turned into the control or the point to act on; `expect` and `expect_control`
    /// are kept for checking the outcome afterwards.
    fn prepare(&self, name: &str, args: &Value) -> Result<Prepared, String> {
        let mut args = if args.is_object() {
            args.clone()
        } else {
            json!({})
        };
        let mut note = String::new();
        // Before `target` is taken out: a name goes to the control of that name.
        let mut control = self.by_name(name, &mut args, &mut note)?;
        let object = args.as_object_mut().expect("an object");
        let target = object
            .remove("target")
            .and_then(|t| t.as_str().map(str::trim).map(str::to_owned))
            .filter(|t| !t.is_empty());
        let expect = object
            .remove("expect")
            .and_then(|t| t.as_str().map(str::trim).map(str::to_owned))
            .filter(|t| !t.is_empty());
        let controls = controls::expected(&object.remove("expect_control").unwrap_or(Value::Null))?;
        let ends = decide::drag_ends(name, &mut args);
        // One size for every picture of a window. The driver reads x,y in the pixels of the
        // newest picture it took, so a picture taken here at another size would silently move
        // every point the model picks from the one it is looking at.
        if name == "get_window_state" {
            args["max_image_dimension"] = json!(decide::LONGEST_SIDE);
            // The rows as well as the text the model reads, so the control a token names is
            // known when it is acted on. The text it is sent is the same.
            if args.get("tree_format").is_none()
                && args["include_accessibility_tree"].as_bool() != Some(false)
            {
                args["tree_format"] = json!("both");
            }
        }
        // Pictures travel as JPEG: a PNG of a full window is about 2 MB, sent again with every
        // request that carries it, and the upload alone was seconds of every step.
        if name == "get_window_state" && args.get("screenshot_format").is_none() && args.get("screenshot_out_file").is_none() {
            args["screenshot_format"] = json!("jpeg");
            args["screenshot_quality"] = json!(JPEG_QUALITY);
        }
        // The control an element token names, from the read it came from.
        if control.is_none() {
            control = args["element_token"]
                .as_str()
                .zip(window(&args).or_else(|| self.only_window(&args)))
                .and_then(|(token, window)| {
                    self.seen(window, |seen| {
                        seen.tree
                            .as_ref()
                            .and_then(|tree| tree.named_by(token))
                            .cloned()
                    })
                });
        }
        let Some(decider) = &self.decider else {
            return match target.filter(|_| args.get("x").is_none() && args.get("element_token").is_none()) {
                Some(target) => Err(format!("No control named \"{target}\" was found in the window. Without a decisions model a target must be the name of a control, as the window's controls list it: read the window and use that name, the control's element_token, or x,y from the picture.")),
                None if !ends.is_empty() => Err("from_target and to_target need a decisions model to find them. Give the ends of the drag as x,y from the picture.".into()),
                None => {
                    decide::relative_drag(name, &mut args);
                    Ok(Prepared { args, expect, controls, note, control })
                }
            };
        };
        // With a decisions model to look at the screen, the chat model is not sent a picture on
        // every read: the controls come as text, and it can still ask for the screenshot.
        if name == "get_window_state" && args.get("include_screenshot").is_none() {
            args["include_screenshot"] = json!(false);
            note = "\n(No screenshot attached: use locate, judge_screen or target/expect to work from the screen, or pass include_screenshot: true.)".into();
        }
        // Typing goes to a control, and a control is found by name or not at all: a point in a
        // picture says where to click, not which field then has the keyboard.
        if let Some(target) = target.as_ref().filter(|_| {
            !decide::POINT_TOOLS.contains(&name)
                && NAMED_TOOLS.contains(&name)
                && args.get("element_token").is_none()
        }) {
            return Err(format!(
                "No control named \"{target}\" was found in the window, so nothing was typed. Read the window and use the field's name as its controls list it, or its element_token."
            ));
        }
        if let Some(target) = target.filter(|_| {
            decide::POINT_TOOLS.contains(&name)
                && args.get("x").is_none()
                && args.get("element_token").is_none()
        }) {
            let found = self
                .shot(&args)
                .and_then(|shot| decide::find(decider, &target, &shot))?;
            args["x"] = json!(found.x);
            args["y"] = json!(found.y);
            note.push_str(&format!(
                "\nFound \"{target}\" at x={} y={}.",
                found.x, found.y
            ));
        }
        // A drag has two ends, each of which may be described instead of measured.
        if !ends.is_empty() {
            let shot = self.shot(&args)?;
            for (end, target) in ends {
                let found = decide::find(decider, &target, &shot)?;
                args[format!("{end}_x")] = json!(found.x);
                args[format!("{end}_y")] = json!(found.y);
                note.push_str(&format!("\nFound \"{target}\" at x={} y={}.", found.x, found.y));
            }
        }
        decide::relative_drag(name, &mut args);
        Ok(Prepared {
            args,
            expect,
            controls,
            note,
            control,
        })
    }

    /// The window a call with only a pid is about, when that app has been read in one window.
    fn only_window(&self, args: &Value) -> Option<(u64, u64)> {
        let pid = args["pid"].as_u64()?;
        let seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let mut of_pid = seen.keys().filter(|(owner, _)| *owner == pid);
        of_pid.next().copied().filter(|_| of_pid.next().is_none())
    }

    /// Feedback control with the decisions model as the eye. One handle is dragged a little,
    /// the window is looked at, and the decisions model says which way is better; the nudge
    /// halves whenever that flips, so it closes in the way a hand does. This is the part of
    /// operating a screen that no plan made in advance can do, and that a chat model, at ten
    /// seconds a look, does far too slowly.
    fn adjust(&self, args: &Value) -> Value {
        let Some(decider) = &self.decider else {
            return failure("No decisions model is set, so nothing can watch the adjustment.".into());
        };
        let field = |name: &str| args[name].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let (Some(control), Some(objective)) = (field("control"), field("objective")) else {
            return failure("\"control\" (the handle to drag) and \"objective\" (what is visibly true when it is right) are required".into());
        };
        let around = field("around");
        let motion = if around.is_some() { decide::Motion::Turn } else { decide::Motion::Slide };
        let (first, smallest) = if motion == decide::Motion::Turn { (20.0, 1.5) } else { (40.0, 3.0) };
        let mut amount = args["step"].as_f64().filter(|s| *s > 0.0).unwrap_or(first);
        let limit = args["max_steps"].as_u64().unwrap_or(if motion == decide::Motion::Turn { 30 } else { 16 }).clamp(1, 40) as usize;
        let around = around.map(|thing| decide::named(&thing));
        let targets: Vec<String> = std::iter::once(control.clone()).chain(around.clone()).collect();
        let unit = if motion == decide::Motion::Turn { "°" } else { " px" };
        let directions = motion.directions();
        let started = std::time::Instant::now();
        let apart = |a: (f64, f64), b: (f64, f64)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        let drag = |from: (f64, f64), to: (f64, f64)| -> Result<(), String> {
            let mut drag = json!({"pid": args["pid"], "window_id": args["window_id"], "from_x": from.0, "from_y": from.1, "to_x": to.0, "to_y": to.1, "duration_ms": 250, "steps": 10});
            if let Some(mode) = args["delivery_mode"].as_str() {
                drag["delivery_mode"] = json!(mode);
            }
            match self.send("drag", &drag) {
                Ok(result) if !result.is_error => {
                    std::thread::sleep(LOOP_SETTLE);
                    Ok(())
                }
                Ok(result) => Err(format!("Stopped: the drag was refused ({}).", result.text.lines().next().unwrap_or(""))),
                // The user is in the window, or pressed Esc: said as it is.
                Err(e) if e.starts_with("[user_") => Err(e),
                Err(e) => Err(format!("Stopped: the drag failed ({e}).")),
            }
        };
        let mut sweep: Option<Vec<(f64, (f64, f64))>> = (motion == decide::Motion::Turn && args["step"].is_null()).then(Vec::new);
        let mut made: Vec<String> = Vec::new();
        let mut last: Option<Shot> = None;
        // The search always stands at the best place it has found. `here` is the score there
        // (the decisions model's likelihood that the objective holds) and `before` the picture
        // of it. A nudge that scores better moves the search; one that scores worse is undone
        // by the same drag backwards, which lands exactly where it started.
        let mut here: Option<f64> = None;
        let mut before: Option<Shot> = None;
        let mut judging: Option<(f64, f64)> = None;
        // Where the handle is known to be without looking, and what it turns around.
        let mut knob: Option<(f64, f64)> = None;
        let mut fixed: Option<(f64, f64)> = None;
        let mut grip: Option<(f64, f64)> = None;
        let (mut heading, mut other_way_tried, mut flat, mut undone) = (0usize, false, 0u32, false);
        let ended = loop {
            if stop_requested() {
                break why_stopped();
            }
            if started.elapsed() > OPERATE_FOR {
                break format!("Handed back after {} s.", OPERATE_FOR.as_secs());
            }
            let shot = match self.shot(args) {
                Ok(shot) => shot,
                Err(why) => break format!("Stopped: the window could not be looked at ({why})."),
            };
            let compared = decide::compare(decider, &objective, &targets, before.as_ref().filter(|_| judging.is_some()), &shot);
            last = Some(shot.clone());
            undone = false;
            let decide::Compared { done, nudge, found } = match compared {
                Ok(compared) => compared,
                Err(why) => break format!("Stopped: the decisions model could not compare ({why})."),
            };
            // For working on the loop itself: every look and what was made of it, kept on disk.
            if let Some(folder) = std::env::var_os("WORKMATE_ADJUST_TRACE") {
                use base64::Engine as _;
                let name = format!("{:02}_{}_{:.0}", made.len(), made.last().map(|m| m.replace(['.', ' ', '°'], "")).unwrap_or_default(), done.unwrap_or(0.0) * 100.0);
                let bytes = base64::engine::general_purpose::STANDARD.decode(&shot.base64).unwrap_or_default();
                let _ = std::fs::write(std::path::Path::new(&folder).join(format!("{name}_{nudge:?}.jpg")), bytes);
            }
            if done.is_some_and(|p| p >= decide::YES) {
                here = done;
                break format!("Done ({:.0}% sure): {objective}", done.unwrap_or(1.0) * 100.0);
            }
            let point = |index: usize| found.get(index).copied().flatten().map(|(x, y)| (f64::from(x), f64::from(y)));
            let size = (shot.width, shot.height);
            // Where the handle is, exactly. The whole-window look says roughly, to within a
            // dozen pixels; a handle is smaller than that, and a drag that starts beside it
            // takes hold of whatever is there instead. So every drag starts from a close-up.
            let turning = motion == decide::Motion::Turn;
            let Some(rough) = point(0).or(grip) else {
                break format!("Handed back: could not find the handle ({control}). Describe something visible in the picture.");
            };
            let middle = fixed.or(point(1).filter(|_| turning)).unwrap_or(rough);
            let mut asked = vec![control.clone()];
            if turning {
                asked.push(decide::RING.to_owned());
                asked.extend(around.clone());
            }
            let close = self.close_up(decider, args, middle, 90.0_f64.max(apart(rough, middle) * 1.6), size, &asked).unwrap_or_default();
            let mid = |index: usize| close.get(index).copied().flatten().map(|b: [f64; 4]| ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0));
            let exact = mid(0).unwrap_or(rough);
            grip = Some(exact);
            if turning {
                // A ring is as wide as it is tall; anything else found is not the ring.
                let ring = close.get(1).copied().flatten().filter(|b| {
                    let (w, h) = (b[2] - b[0], b[3] - b[1]);
                    w > 16.0 && h > 16.0 && (w / h - 1.0).abs() < 0.25
                });
                let centre = ring.map(|b| ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)).or(mid(2));
                // Found once and kept: what a handle turns around stays where it is, and two
                // close-ups put it up to a dozen pixels apart, which is no reason to think it moved.
                if fixed.is_none() {
                    fixed = centre.or(point(1));
                }
            }
            match judging.take() {
                None => {
                    here = done;
                    before = Some(shot);
                }
                // Sweeping: each place is only scored, not weighed against the last.
                Some(_) if sweep.is_some() => {
                    here = done;
                    before = Some(shot);
                }
                Some(from) => {
                    // A clear change in the score says what the nudge did. Only when the score
                    // barely moved is the side-by-side comparison believed: it tells large
                    // differences apart well and small ones badly.
                    use workmate_core::decisions::Nudge;
                    let verdict = match (here, done) {
                        (Some(was), Some(now)) if now - was > SCORE_NOISE => Nudge::Better,
                        (Some(was), Some(now)) if was - now > SCORE_NOISE => Nudge::Worse,
                        _ => nudge.unwrap_or(Nudge::Same),
                    };
                    match verdict {
                        Nudge::Better => {
                            here = done.or(here);
                            before = Some(shot);
                            (flat, other_way_tried) = (0, false);
                        }
                        // Nothing to tell apart: keep going the same way, a few times, to find
                        // where the objective starts to respond.
                        Nudge::Same => {
                            here = done.or(here);
                            before = Some(shot);
                            flat += 1;
                            // High and level: this is the top, and walking along it finds
                            // nothing better. Low and level is somewhere it has no effect yet.
                            if flat >= 2 && here.is_some_and(|score| score >= SETTLED) {
                                break "Settled: this is the best place found for this handle.".to_owned();
                            }
                            if flat >= 6 {
                                break "Handed back: six nudges in a row changed nothing visible about the objective. Either the handle did not move (look at the picture: is it the right handle, is the piece selected?) or moving it does not affect this objective.".to_owned();
                            }
                        }
                        // Worse: put it back, then try the other way, and after both ways have
                        // failed from here, the same again with half the nudge.
                        Nudge::Worse => {
                            if let Err(why) = drag(exact, from) {
                                break why;
                            }
                            (knob, undone, flat) = (Some(from), true, 0);
                            let opposite = directions[heading].1;
                            heading = directions.iter().position(|(direction, _)| *direction == opposite).unwrap_or(heading);
                            if other_way_tried {
                                amount /= 2.0;
                                if amount < smallest {
                                    break "Settled: this is the best place found for this handle.".to_owned();
                                }
                            }
                            other_way_tried = !other_way_tried;
                        }
                    }
                }
            }
            if made.len() >= limit {
                break format!("Handed back after {limit} nudges, at the best place found.");
            }
            // Just after an undo the handle is back where the undone drag began.
            let from = knob.take().unwrap_or(exact);
            // A turning handle has only one circle of places to be, and the place where the
            // objective holds can be narrow and far from where it starts, with nothing on the
            // way to say it is getting warmer. So first it is taken once round in large steps
            // and each place scored; the search then starts from the best of them.
            if let Some(samples) = sweep.as_mut() {
                samples.push((done.unwrap_or(0.0), from));
                let top = samples.iter().copied().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, from));
                let round = samples.len() >= SWEEP_PLACES;
                // Once round and nowhere came close: no place on this circle does it, and
                // refining the least bad of them would only spend a minute to say the same.
                if round && top.0 < SWEEP_NOWHERE {
                    break format!("Handed back: this handle was taken once round and nowhere came close (best {:.0}% likely). The objective cannot be reached by turning this handle with the pieces where they are: move a piece, or aim for something else.", top.0 * 100.0);
                }
                if done.is_some_and(|p| p >= SWEEP_CLEAR) || round {
                    sweep = None;
                    amount = SWEEP_STEP / 2.0;
                    if round && apart(top.1, from) > 2.0 {
                        if let Err(why) = drag(from, top.1) {
                            break why;
                        }
                        made.push(format!("{}. back to the best place of the round", made.len() + 1));
                        continue;
                    }
                } else {
                    let Some(to) = decide::nudged(motion, "clockwise", SWEEP_STEP, from, fixed) else {
                        break format!("Handed back: could not find what the handle turns around ({}).", around.clone().unwrap_or_default());
                    };
                    if let Err(why) = drag(from, to) {
                        break why;
                    }
                    judging = Some(from);
                    made.push(format!("{}. round clockwise {SWEEP_STEP:.0}°", made.len() + 1));
                    continue;
                }
            }
            let chosen = directions[heading].0;
            let Some(to) = decide::nudged(motion, chosen, amount, from, fixed) else {
                break format!("Handed back: could not find what the handle turns around ({}).", around.clone().unwrap_or_default());
            };
            if let Err(why) = drag(from, to) {
                break why;
            }
            judging = Some(from);
            undone = false;
            made.push(format!("{}. {chosen} {amount:.0}{unit}", made.len() + 1));
        };
        // After an undo the last picture taken shows the place that was left, not this one.
        if undone {
            last = self.shot(args).ok().or(last);
        }
        let likely = here;
        let finished = ended.starts_with("Done");
        let sure = if finished { String::new() } else { format!(" The objective is {:.0}% likely to be true now.", likely.unwrap_or(0.0) * 100.0) };
        let did = if made.is_empty() { "No nudges were made.".to_owned() } else { format!("Nudges: {}.", made.join("; ")) };
        let mut content = vec![json!({"type": "text", "text": format!("{ended}{sure}\n{did} Took {:.0} s.{}", started.elapsed().as_secs_f32(), if last.is_some() { "\nAttached: the window as it was last seen. Judge from it." } else { "" })})];
        content.extend(last.map(|shot| json!({"type": "image", "data": shot.base64, "mimeType": shot.mime})));
        json!({"content": content, "isError": false})
    }

    /// The operating loop: the chat model has said what done looks like and which moves there
    /// are; the decisions model looks, picks one and makes it, again and again, with no chat
    /// turn in between. A chat model takes tens of seconds to choose one move and a decisions
    /// model about one, so the choosing belongs here and only the planning belongs there. It
    /// hands back as soon as the goal is reached, no move fits, it is unsure, or it is stopped.
    fn operate(&self, args: &Value) -> Value {
        let Some(decider) = &self.decider else {
            return failure("No decisions model is set, so there is nothing to run the loop. Make the moves yourself, one at a time.".into());
        };
        let goal = match args["goal"].as_str().map(str::trim).filter(|g| !g.is_empty()) {
            Some(goal) => goal.to_owned(),
            None => return failure("\"goal\" is required: one sentence that is true of the window when the work is finished".into()),
        };
        let moves = match decide::moves(args) {
            Ok(moves) => moves,
            Err(why) => return failure(why),
        };
        let proof = match controls::expected(&args["expect_control"]) {
            Ok(proof) => proof,
            Err(why) => return failure(why),
        };
        let proved = || {
            proof
                .iter()
                .map(Expected::sentence)
                .collect::<Vec<_>>()
                .join("; ")
        };
        let limit = args["max_steps"].as_u64().unwrap_or(12).clamp(1, 40) as usize;
        let started = std::time::Instant::now();
        let mut made: Vec<String> = Vec::new();
        let mut last: Option<Shot> = None;
        let mut missed = 0;
        // What the controls said when last read; `None` once a move has changed the window.
        let mut read: Option<controls::Verified> = None;
        // Moves in a row that changed nothing, and times the picture said done against the controls.
        let (mut idle, mut denied) = (0u32, 0u32);
        // Whether the window was still changing when it was last waited for, and whether a
        // "done" seen in that state has already been looked at a second time.
        let (mut unsettled, mut looked_again) = (false, false);
        let targets = decide::targets(&moves);
        let ended = loop {
            let mut clock = Clock::start("operate");
            if stop_requested() {
                break why_stopped();
            }
            if started.elapsed() > OPERATE_FOR {
                break format!("Handed back after {} s without reaching the goal.", OPERATE_FOR.as_secs());
            }
            // Where the goal was given as what controls must read, they decide: a picture of a
            // settings pane is judged finished one step early often enough to matter, and the
            // control's own value is not a matter of judgement.
            if !proof.is_empty() && read.is_none() {
                let verified = clock.time("check", || self.verify(args, &proof, 0));
                if verified.holds == Holds::Yes {
                    clock.finish(&self.steps, "ok");
                    break format!("Done, confirmed by the window's controls: {}.", proved());
                }
                read = Some(verified);
            }
            let shot = match clock.time("look", || self.shot(args)) {
                Ok(shot) => shot,
                Err(why) => break format!("Stopped: the window could not be looked at ({why})."),
            };
            let looked = clock.time("decide", || {
                decide::step(decider, &goal, &moves, &targets, &made, &shot)
            });
            last = Some(shot);
            let decide::Looked { done, chosen, sure, found } = match looked {
                Ok(looked) => looked,
                Err(why) => break format!("Stopped: the decisions model could not choose ({why})."),
            };
            let unread = read
                .as_ref()
                .filter(|verified| verified.holds == Holds::Unknown)
                .map(|verified| {
                    format!(
                        " The controls could not confirm it: {}",
                        verified.misses.join(" ")
                    )
                })
                .unwrap_or_default();
            if done.is_some_and(|p| p >= decide::YES) {
                if let Some(verified) = read.as_ref().filter(|verified| verified.holds == Holds::No)
                {
                    // The picture says done and the controls say not: the controls are right.
                    denied += 1;
                    let misses = verified.misses.join(" ");
                    if denied >= 2 {
                        break format!(
                            "Handed back: the picture looks finished to the decisions model, but the window's controls say it is not. {misses} Go by the controls: change the moves so that one of them sets this, or correct expect_control if it names the wrong control or value."
                        );
                    }
                    made.push(format!(
                        "{}. It looked finished but is not: {misses}",
                        made.len() + 1
                    ));
                } else if unsettled && !looked_again {
                    // Done, on a picture of a window that was still changing: that picture may
                    // be of a moment that passes. Wait for the window and look once more.
                    looked_again = true;
                    let before = self.small(args).ok();
                    unsettled = self
                        .watch(args, before.as_ref(), LOOP_SETTLE, &mut clock)
                        .is_some_and(|settled| settled.still_changing);
                    clock.finish(&self.steps, "ok");
                    continue;
                } else {
                    clock.finish(&self.steps, "ok");
                    break format!(
                        "Done ({:.0}% sure): {goal}{unread}",
                        done.unwrap_or(1.0) * 100.0
                    );
                }
            }
            if made.len() >= limit {
                break format!(
                    "The {limit} moves allowed were made. The goal is {:.0}% likely to be reached: judge from the picture.{unread}",
                    done.unwrap_or(0.0) * 100.0
                );
            }
            let Some(step) = moves.iter().find(|m| m.name == chosen) else {
                break if made.is_empty() {
                    "Nothing was done: none of the moves fits what the window shows now.".to_owned()
                } else {
                    format!(
                        "The moves below were made and no further move fits. The goal is {:.0}% likely to be reached: judge from the picture.{unread}",
                        done.unwrap_or(0.0) * 100.0
                    )
                };
            };
            // The most likely move is made however the likelihood is spread: among eight
            // options the best is rarely above a half, and stopping there threw away a loop
            // that was working. "None of these" is its own option, and that one does stop it.
            let _ = sure;
            let before = clock.time("look", || self.small(args).ok());
            let prepared = clock.time("find", || {
                let mut call = step.args.clone();
                call["pid"] = args["pid"].clone();
                call["window_id"] = args["window_id"].clone();
                // A target that is a control's name goes to that control; anything else to
                // where the decisions model saw it in the picture it has just looked at.
                if self
                    .by_name(&step.tool, &mut call.clone(), &mut String::new())?
                    .is_none()
                {
                    call = decide::aimed(step, &targets, &found);
                    call["pid"] = args["pid"].clone();
                    call["window_id"] = args["window_id"].clone();
                }
                self.prepare(&step.tool, &call)
            });
            let sent = prepared.and_then(|prepared| {
                if decide::is_nudge(&step.tool, &prepared.args) {
                    return Err(USE_ADJUST.to_owned());
                }
                let reply = clock.time("act", || self.send(&step.tool, &prepared.args))?;
                if reply.is_error {
                    Err(reply.text)
                } else {
                    Ok((prepared, reply))
                }
            });
            let (prepared, reply) = match sent {
                Ok(sent) => sent,
                Err(why) => {
                    // The user is in the window, or pressed Esc: that ends the loop, it is not a
                    // move that missed.
                    if why.starts_with("[user_") {
                        break why;
                    }
                    // A move that cannot be aimed is a bad option, not the end of the loop: say so
                    // in the history the decisions model reads, so it picks another, and hand back
                    // only when that keeps happening.
                    if why == USE_ADJUST {
                        break format!(
                            "Handed back: \"{chosen}\" is a short drag, which is a nudge. {USE_ADJUST}"
                        );
                    }
                    missed += 1;
                    let why = why.lines().next().unwrap_or("").to_owned();
                    clock.finish(&self.steps, "failed");
                    if missed >= 3 {
                        break format!(
                            "Handed back: moves keep failing to find what they point at. Last: \"{chosen}\" ({why}). A target must name a thing that is visible in the picture; for an empty place give x,y from the picture instead."
                        );
                    }
                    made.push(format!(
                        "{}. {chosen} FAILED and must not be chosen again: {why}",
                        made.len() + 1
                    ));
                    continue;
                }
            };
            // Act, then read back: what the app showed of the move goes into the history the
            // next choice is made from, so a move that did nothing is not made again and again.
            self.acted_on(args);
            let settled = self.watch(args, before.as_ref(), LOOP_SETTLE, &mut clock);
            let back = self.read_back(&step.tool, &prepared, args, &reply, settled, &mut clock);
            (unsettled, looked_again) = (back.unsettled, false);
            clock.finish(&self.steps, "ok");
            if back.nothing {
                idle += 1;
                made.push(format!("{}. {chosen} DID NOTHING (the window did not change) and must not be chosen again while the window looks the same", made.len() + 1));
                if idle >= IDLE_MOVES {
                    break format!(
                        "Handed back: {IDLE_MOVES} moves in a row changed nothing in the window. Last: \"{chosen}\". Either they are aimed at the wrong thing, or the window does not take input this way: look at the picture, read the window, and change the moves."
                    );
                }
                continue;
            }
            // The window changed, so what the controls read before says nothing now.
            (idle, read) = (0, None);
            let landed = if back.not_landed {
                " (the text did not land in the field)"
            } else {
                ""
            };
            made.push(format!("{}. {chosen}{landed}", made.len() + 1));
        };
        // Handing back is the loop working, not an error: the reply to it is better moves and
        // another operate call, not the chat model taking over move by move.
        let next = if ended.contains(USE_ADJUST) || !ended.starts_with("Nothing was done") && !ended.starts_with("Handed back") { "" } else { "\nNext: look at the attached picture, change the moves or their targets, and call operate again. Do not take over and make the moves one by one yourself." };
        let ended = format!("{ended}{next}");
        let did = if made.is_empty() { "No moves were made.".to_owned() } else { format!("Moves made: {}.", made.join("; ")) };
        let mut content = vec![json!({"type": "text", "text": format!("{ended}\n{did} Took {:.0} s.{}", started.elapsed().as_secs_f32(), if last.is_some() { "\nAttached: the window as it was last seen." } else { "" })})];
        content.extend(last.map(|shot| json!({"type": "image", "data": shot.base64, "mimeType": shot.mime})));
        json!({"content": content, "isError": false})
    }

    /// What the window became after an action, so the model's next decision needs no second
    /// call: what the app itself showed of it, the verdict on what was expected when that is
    /// clear, and the picture otherwise.
    ///
    /// Acting and looking are one step. An action answered only with "sent, not verified" makes
    /// the model spend a whole turn (or three, by way of a file) finding out what it did.
    /// `at` is the window; `before` is a small picture of it from before the action.
    fn after(
        &self,
        name: &str,
        at: &Value,
        prepared: &Prepared,
        reply: &Reply,
        before: Option<&settle::Frame>,
        clock: &mut Clock,
    ) -> (String, Option<Shot>) {
        if !COMPUTER_ACT.contains(&name) {
            return (String::new(), None);
        }
        if window(at).is_none() {
            let unchecked = if prepared.expect.is_some() || !prepared.controls.is_empty() {
                " What was expected was not checked."
            } else {
                ""
            };
            return (
                format!(
                    "\nThe result was not looked at: that needs pid and window_id.{unchecked} Read the window to see what happened."
                ),
                None,
            );
        }
        self.acted_on(at);
        let settled = self.watch(at, before, SETTLE, clock);
        let back = self.read_back(name, prepared, at, reply, settled, clock);
        let mut said: String = back.lines.iter().map(|line| format!("\n{line}")).collect();
        if !prepared.controls.is_empty() {
            let verified = clock.time("check", || {
                self.verify(at, &prepared.controls, CONTROL_WAIT_MS)
            });
            if verified.holds == Holds::Yes {
                said.push_str(&format!(
                    "\nConfirmed by the window's controls: {}.",
                    prepared
                        .controls
                        .iter()
                        .map(Expected::sentence)
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
                // Proof from the app itself: no picture is needed to believe it.
                if prepared.expect.is_none() {
                    return (said, None);
                }
            }
            said.extend(verified.misses.iter().map(|miss| format!("\n{miss}")));
        }
        let shot = match clock.time("look", || self.shot(at)) {
            Ok(shot) => shot,
            Err(why) => {
                return (
                    format!(
                        "{said}\nThe window could not be looked at afterwards ({why}). Read it to see what happened."
                    ),
                    None,
                );
            }
        };
        if let (Some(expect), Some(decider)) = (prepared.expect.as_deref(), &self.decider) {
            match clock.time("check", || {
                decide::check(decider, &[expect.to_owned()], &shot)
            }) {
                Ok(checked) => {
                    // A yes about a window that visibly did nothing is a yes about how it
                    // already was, which may be right; it is said together with that line.
                    if checked[0].1.is_some_and(|p| p >= decide::YES) {
                        return (
                            format!("{said}\nOutcome: {}", decide::verdict(expect, checked[0].1)),
                            None,
                        );
                    }
                    // Anything short of Yes is a reason to look, not a finding: the check says
                    // No to steps that worked whenever the sentence asks for more than one
                    // thing or for an exact number, and a model told "No" undoes good work.
                    let likely = checked[0]
                        .1
                        .map(|p| format!(" ({:.0}% likely)", p * 100.0))
                        .unwrap_or_default();
                    said.push_str(&format!("\nNot confirmed{likely}: {expect} The check is strict and is often wrong about a step that worked, so the attached picture decides, not this line."));
                }
                Err(why) => said.push_str(&format!("\nexpect was not checked ({why}).")),
            }
        }
        said.push_str(&format!("\nAttached: the window after this action, {}x{} px. Give x,y in its pixels.", shot.width, shot.height));
        (said, Some(shot))
    }

    /// The call's window, with the window filled in when only the app was given and one of its
    /// windows has been read: an action on an element token carries no window of its own.
    fn located(&self, args: &Value) -> Value {
        let mut at = json!({"pid": args["pid"], "window_id": args["window_id"]});
        if let (None, Some((_, id))) = (window(&at), self.only_window(args)) {
            at["window_id"] = json!(id);
        }
        at
    }

    /// `locate` and `judge_screen`: a fresh screenshot of the window, put to the decisions model.
    fn decide(&self, name: &str, args: &Value) -> Value {
        let Some(decider) = &self.decider else {
            return failure("No decisions model is set. Read the window with get_window_state and decide from its screenshot yourself.".into());
        };
        let outcome = match name {
            "wait_until" => self.wait_until(decider, args),
            "locate" => self.shot(args).and_then(|shot| decide::locate(decider, args, &shot)),
            _ => self.shot(args).and_then(|shot| decide::judge(decider, args, &shot)),
        };
        match outcome {
            Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
            Err(why) => failure(why),
        }
    }

    /// Why the driver cannot work on this desktop right now, if it cannot.
    ///
    /// On macOS, without the Accessibility permission the driver sees no controls in any window
    /// and refuses to click inside one, so an agent can only poke at the whole screen with the
    /// user's real pointer. Saying so at once beats letting it try: the user has to grant it.
    fn missing_permission(&self) -> Option<String> {
        let status = self.driver.ask("check_permissions", &json!({})).ok()?;
        let missing = status.text.contains("Accessibility: NOT granted");
        if missing {
            show_accessibility_settings();
        }
        missing.then(|| NO_ACCESSIBILITY.to_owned())
    }

    /// Runs one tool and returns an MCP `CallToolResult`.
    fn call(&self, name: &str, args: &Value) -> Value {
        // Stopped with Esc: looking is still allowed, acting is not, until the user writes again.
        if (COMPUTER_ACT.contains(&name) || name == "wait_for_user") && stopped_by_user() {
            return failure(STOPPED.into());
        }
        let _call = Call::begin(name, args);
        if name == "wait_for_user" {
            return self.wait_for_user(args);
        }
        if !WORKS_WITHOUT_ACCESSIBILITY.contains(&name) {
            if let Some(why) = self.missing_permission() {
                return failure(why);
            }
        }
        if decide::TOOLS.contains(&name) {
            return self.decide(name, args);
        }
        if name == "operate" {
            return self.operate(args);
        }
        if name == "adjust" {
            return self.adjust(args);
        }
        if self.decider.is_some() && THROUGH_OPERATE.contains(&name) {
            return failure(USE_OPERATE.into());
        }
        let mut clock = Clock::start(name);
        let acts = COMPUTER_ACT.contains(&name);
        let prepared = match clock.time("find", || self.prepare(name, args)) {
            Ok(prepared) => prepared,
            Err(why) => {
                clock.finish(&self.steps, "failed");
                return failure(why);
            }
        };
        let at = self.located(args);
        // How the window looks before the action, to tell afterwards whether it did anything
        // and when the window has stopped changing.
        let before = if acts && window(&at).is_some() && !NOT_IN_THE_WINDOW.contains(&name) {
            clock.time("look", || self.small(&at).ok())
        } else {
            None
        };
        match clock.time(if acts { "act" } else { "look" }, || {
            self.send(name, &prepared.args)
        }) {
            Ok(result) => {
                if name == "get_window_state" && !result.is_error {
                    self.remember(&prepared.args, &result);
                }
                let (seen, shot) = if result.is_error {
                    (String::new(), None)
                } else {
                    self.after(name, &at, &prepared, &result, before.as_ref(), &mut clock)
                };
                clock.finish(&self.steps, if result.is_error { "failed" } else { "ok" });
                let mut content = vec![
                    json!({"type": "text", "text": format!("{}{}{seen}", result.text, prepared.note)}),
                ];
                content.extend(
                    result
                        .images
                        .into_iter()
                        .map(|i| json!({"type": "image", "data": i.base64, "mimeType": i.mime})),
                );
                content.extend(shot.map(
                    |shot| json!({"type": "image", "data": shot.base64, "mimeType": shot.mime}),
                ));
                json!({"content": content, "isError": result.is_error})
            }
            Err(e) => {
                clock.finish(&self.steps, "failed");
                failure(e)
            }
        }
    }
}

/// `wait_for_user`, offered with or without a decisions model.
fn handover_declaration() -> Value {
    json!({
        "name": "wait_for_user",
        "description": "Hands one step to the user and waits until they have done it. Use it for everything that is theirs to do: typing a password or other secret, a sign-in or 2FA code, a permission prompt, a payment, a captcha. The user is shown your instruction as a notification and in the conversation, so make it one short sentence that says exactly what to do and where. It returns when they have done something and then paused (or, with done_when, when that has become true), or when the time is up. Nothing is typed, clicked or captured while they work. Afterwards read the window to see where things stand; never ask what they entered.",
        "inputSchema": {"type": "object", "properties": {
            "instruction": {"type": "string", "description": "What the user should do, for example: Enter your password in the Safari sign-in page, then press Sign In."},
            "pid": {"type": "integer", "description": "The app's process id, from list_windows. Needed for done_when."},
            "window_id": {"type": "integer", "description": "The window, from list_windows. Needed for done_when."},
            "done_when": {"type": "string", "description": "Optional, and used only when a decisions model is set: one sentence that is visibly true of the window once the user has finished, for example: The inbox is showing. It is checked on a screenshot only after the user has paused."},
            "timeout_seconds": {"type": "integer", "description": "How long to wait, 10 to 900. Default 180."}
        }, "required": ["instruction"]},
        "annotations": {"readOnlyHint": true}
    })
}

/// Opens System Settings at the Accessibility list, once per run of this server, so the user is
/// looking at the switch the refusal talks about. macOS only; elsewhere there is nothing to grant.
fn show_accessibility_settings() {
    static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if cfg!(target_os = "macos") && !cfg!(test) && !SHOWN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        std::process::Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility").spawn().ok();
    }
}

/// Tools that are still useful, or harmless, before the user has granted Accessibility.
const WORKS_WITHOUT_ACCESSIBILITY: &[&str] = &["check_permissions", "list_apps", "list_windows", "get_screen_size"];

const NO_ACCESSIBILITY: &str = "Computer use is not ready: macOS has not granted Accessibility to Workmate, so windows cannot be read or clicked. \
Do not try other ways to control the screen. System Settings has just been opened at Privacy & Security > Accessibility. Tell the user to switch on Workmate there \
(if it is not in the list: press +, and add the Workmate app; if Workmate was run from a terminal, switch on that terminal instead), \
then quit and reopen Workmate and ask again.";

/// The one driver session every call from this server belongs to.
const SESSION: &str = "workmate";

/// Binds a call's arguments to this server's session.
///
/// The driver keeps what it has seen (a window's screenshot and controls) per session, and a
/// click at x,y or on an element is only accepted in the session that read the window. A call
/// that arrives without the adapter's session evidence is anonymous: its session ends with the
/// call, so a read followed by a click never works. This server is one agent's connection, so
/// everything it sends is one session, whatever label the model passes.
fn in_session(args: &Value) -> Value {
    let mut args = if args.is_object() { args.clone() } else { json!({}) };
    if let Some(object) = args.as_object_mut() {
        // Underscore-prefixed arguments are the adapter's to set, never the model's.
        object.retain(|key, _| !key.starts_with('_'));
        object.insert("session".into(), json!(SESSION));
        object.insert("_session_id".into(), json!(SESSION));
        object.insert("_transport_session_id".into(), json!(SESSION));
    }
    args
}

fn failure(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// Serves until `input` closes.
///
/// Messages are read on their own thread, so a cancellation (or the client going away) is seen
/// while a long call is still running and stops it at its next step.
pub fn serve(input: impl BufRead + Send, mut output: impl Write) -> std::io::Result<()> {
    let (lines, queued) = std::sync::mpsc::channel::<std::io::Result<String>>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for line in input.lines() {
                if let Ok(text) = &line {
                    if let Some(id) = cancelled_request(text) {
                        STOPS.lock().unwrap_or_else(|p| p.into_inner()).cancelled.push(id);
                        continue;
                    }
                }
                if lines.send(line).is_err() {
                    break;
                }
            }
            STOPS.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        });
        let mut computer: Option<Result<Computer, String>> = None;
        for line in queued {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(message) => {
                    if let Some(id) = message.get("id") {
                        let mut stops = STOPS.lock().unwrap_or_else(|p| p.into_inner());
                        stops.running = id.to_string();
                    }
                    handle(&mut computer, &message)
                }
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
            };
            if let Some(reply) = reply {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    })
}

/// The id of the request a `notifications/cancelled` message cancels, as [`Stops`] keeps ids.
fn cancelled_request(line: &str) -> Option<String> {
    let message: Value = serde_json::from_str(line).ok()?;
    (message["method"] == "notifications/cancelled").then(|| message["params"]["requestId"].to_string())
}

/// Takes the screen lease before a call that reads or acts on the screen, waiting a little for
/// whoever holds it, and keeps it alive until the returned guard is dropped at the end of the
/// call. Calls that touch nothing on the screen (listing windows, permissions) do not take it.
/// When there is no journal file to coordinate through (a bare server run), the call is allowed:
/// the lease is a coordination aid, not an approval gate. A journal that is there but cannot be
/// read refuses the call instead, since that is when another agent may well hold the screen.
fn take_screen_lease(tool: &str) -> Result<Option<lease::Held>, String> {
    if WORKS_WITHOUT_ACCESSIBILITY.contains(&tool) {
        return Ok(None);
    }
    let Some(store) = lease::store(&workmate_core::paths::journal_path())? else {
        return Ok(None);
    };
    let holder = lease::holder_from_env();
    let space = lease::space_from_env();
    let wait_secs = std::env::var("WORKMATE_SCREEN_WAIT_SECS").ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(20).min(300);
    let held = lease::hold(store, lease::SCREEN, &holder, space.as_deref(), tool, std::time::Duration::from_secs(wait_secs), &stop_requested)?;
    // Cancelled in the moment the screen came free: a click must not land now, on whatever is
    // on screen some seconds after the user stopped it.
    if stop_requested() {
        return Err("Stopped: the user cancelled.".into());
    }
    Ok(Some(held))
}

/// Handles one JSON-RPC message. Notifications produce no reply.
fn handle(computer: &mut Option<Result<Computer, String>>, message: &Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "computer", "version": env!("CARGO_PKG_VERSION") },
            "instructions": instructions(Decider::from_env().is_some())
        }),
        "ping" => json!({}),
        "tools/list" => match computer.get_or_insert_with(Computer::start).as_ref().map_err(String::clone).and_then(Computer::tools) {
            Ok(mut tools) => {
                // A space's tool allowlist hides the rest, as it does in Workmate's own server.
                let allowed = workmate_core::mcp::env_tools();
                tools.retain(|t| workmate_core::mcp::tool_allowed(allowed.as_deref(), t["name"].as_str().unwrap_or("")));
                json!({ "tools": tools })
            }
            Err(e) => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("computer use is unavailable: {e}")}})),
        },
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !offered(name) {
                failure(format!("unknown tool: {name}"))
            } else if !workmate_core::mcp::tool_allowed(workmate_core::mcp::env_tools().as_deref(), name) {
                failure(format!("{name} is not available in this space."))
            } else {
                match take_screen_lease(name) {
                    Err(busy) => failure(busy),
                    Ok(_lease) => match computer.get_or_insert_with(Computer::start) {
                        Ok(computer) => computer.call(name, &args),
                        Err(e) => failure(format!("computer use is unavailable: {e}")),
                    },
                }
            }
        }
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_joins_the_one_session_and_cannot_forge_evidence() {
        let sent = in_session(&json!({"pid": 7, "session": "k3", "_session_id": "other", "_input_origin": "user"}));
        assert_eq!(sent, json!({"pid": 7, "session": "workmate", "_session_id": "workmate", "_transport_session_id": "workmate"}));
        assert_eq!(in_session(&Value::Null)["_session_id"], "workmate");
    }

    #[test]
    fn the_window_in_front_is_the_highest_one_on_screen() {
        let listed = json!({"windows": [
            {"pid": 10, "z_index": 3, "layer": 0, "is_on_screen": true},
            {"pid": 20, "z_index": 7, "layer": 0, "is_on_screen": true},
            {"pid": 30, "z_index": 9, "layer": 0, "is_on_screen": false},
            {"pid": 40, "z_index": 12, "layer": 8, "is_on_screen": true},
            {"pid": 50, "z_index": null, "layer": 0, "is_on_screen": true}
        ]});
        assert_eq!(frontmost(&listed), Some(20));
        // A driver that reports no stacking order gives no answer, and nobody is waited for.
        assert_eq!(
            frontmost(&json!({"windows": [{"pid": 10, "z_index": null}]})),
            None
        );
        assert_eq!(frontmost(&json!("not a list")), None);
    }

    #[test]
    fn escape_stops_the_agent_only_while_it_is_at_the_screen_and_not_pressing_it_itself() {
        let now = std::time::Instant::now();
        let ago = |secs| now.checked_sub(std::time::Duration::from_secs(secs));
        assert!(!AtScreen::default().escape_stops(now), "an agent that never touched the screen is not stopped by the user's own Esc");
        assert!(AtScreen { running: true, ..Default::default() }.escape_stops(now));
        assert!(AtScreen { left: ago(5), ..Default::default() }.escape_stops(now), "between two calls it is still at the screen");
        assert!(!AtScreen { left: ago(300), ..Default::default() }.escape_stops(now));
        assert!(!AtScreen { running: true, escape_is_not_a_stop: true, ..Default::default() }.escape_stops(now));
        assert!(!AtScreen { left: ago(0), escape_counts_again: Some(now + std::time::Duration::from_millis(400)), ..Default::default() }.escape_stops(now));
        assert!(presses_escape("press_key", &json!({"key": "Escape"})) && presses_escape("hotkey", &json!({"keys": ["cmd", "esc"]})));
        assert!(presses_escape("operate", &json!({"moves": [{"tool": "press_key", "args": {"key": "escape"}}]})));
        assert!(!presses_escape("press_key", &json!({"key": "Return"})) && !presses_escape("type_text", &json!({"text": "escape"})));
    }

    #[test]
    fn the_hand_over_is_offered_and_asks_for_an_instruction() {
        assert!(offered("wait_for_user"));
        let declared = handover_declaration();
        assert_eq!((declared["name"].as_str(), declared["inputSchema"]["required"][0].as_str()), (Some("wait_for_user"), Some("instruction")));
    }

    #[test]
    fn a_cancellation_is_seen_while_a_call_is_running() {
        let _turn = cases::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            cancelled_request(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7,"reason":"aborted"}}"#
            ),
            Some("7".to_owned())
        );
        assert_eq!(
            cancelled_request(r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{}}"#),
            None
        );
        let mut stops = STOPS.lock().unwrap();
        stops.running = "7".into();
        stops.cancelled.push("7".into());
        drop(stops);
        assert!(stop_requested());
        STOPS.lock().unwrap().running = "8".into();
        assert!(!stop_requested(), "another call is not stopped by it");
        *STOPS.lock().unwrap() = Stops::default();
    }

    #[test]
    fn handshake_needs_no_driver_and_unoffered_tools_never_reach_it() {
        let mut computer = None;
        let init = handle(&mut computer, &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "computer");
        assert_eq!(handle(&mut computer, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})), None);
        for tool in ["run_script", "clipboard_read", "start_session", ""] {
            let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": {}}});
            assert_eq!(handle(&mut computer, &call).unwrap()["result"]["isError"], true, "{tool}");
        }
        assert!(computer.is_none(), "the driver starts only for an offered tool");
        assert!(offered("get_window_state") && offered("click"));
    }

    /// Starts the real driver. Run with a display: `cargo test -p workmate-computer -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a desktop session"]
    fn the_driver_offers_the_tools_the_policy_knows() {
        let mut computer = None;
        let list = handle(&mut computer, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().expect("a tool list").iter().map(|t| t["name"].as_str().unwrap()).collect();
        println!("offered: {names:?}");
        for needed in ["list_windows", "get_window_state", "click", "type_text", "press_key", "hotkey", "scroll"] {
            assert!(names.contains(&needed), "{needed} is missing from {names:?}");
        }
        let missing: Vec<&&str> = COMPUTER_OBSERVE.iter().chain(COMPUTER_ACT).filter(|n| !names.contains(n)).collect();
        println!("in the policy but not offered by this driver: {missing:?}");
        let windows = handle(&mut computer, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "list_windows", "arguments": {}}})).unwrap();
        println!("list_windows: {}", windows["result"]);
        assert!(windows["result"]["content"][0]["text"].is_string());
    }

    /// Reads a window and then aims a click outside it: the click must not be refused because
    /// the read was forgotten. Needs Accessibility granted to whatever runs the test.
    #[test]
    #[ignore = "needs a desktop session with Accessibility granted"]
    fn a_read_is_remembered_by_the_next_call() {
        let computer = Computer::start().expect("the driver starts");
        if let Some(why) = computer.missing_permission() {
            println!("skipped: {why}");
            return;
        }
        let windows = computer.call("list_windows", &json!({}));
        let text = windows["content"][0]["text"].as_str().unwrap().to_owned();
        let line = text.lines().find(|l| l.contains("window_id") && !l.contains("off-screen")).expect("a window on screen");
        let number = |after: &str| line.split(after).nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u64>().unwrap();
        let (pid, window) = (number("(pid "), number("window_id: "));
        let read = computer.call("get_window_state", &json!({"pid": pid, "window_id": window, "session": "a"}));
        println!("read: {}", read["content"][0]["text"]);
        let click = computer.call("click", &json!({"pid": pid, "window_id": window, "session": "b", "x": -50, "y": -50}));
        let said = click["content"][0]["text"].as_str().unwrap_or("").to_owned();
        println!("click: {said}");
        assert!(!said.contains("has not been read yet"), "the session forgot the read: {said}");
    }

    /// What an action answers with: a picture of the window, taken without walking its controls,
    /// at the one size every picture has. Nothing is clicked: this only looks.
    #[test]
    #[ignore = "needs a desktop session with Accessibility and Screen Recording granted"]
    fn an_action_answers_with_the_window_as_it_is_afterwards() {
        let computer = Computer::start().expect("the driver starts");
        if let Some(why) = computer.missing_permission() {
            println!("skipped: {why}");
            return;
        }
        let windows = computer.call("list_windows", &json!({}));
        let text = windows["content"][0]["text"].as_str().unwrap().to_owned();
        let line = text.lines().find(|l| l.contains("window_id") && !l.contains("off-screen") && !l.contains("(no title)")).expect("a window on screen");
        println!("window: {line}");
        let number = |after: &str| line.split(after).nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u64>().unwrap();
        let args = json!({"pid": number("(pid "), "window_id": number("window_id: ")});
        let read = computer.call("get_window_state", &args);
        let read_shot = read["content"].as_array().unwrap().iter().find(|c| c["type"] == "image").expect("a read carries the picture");
        let read_shot = decide::shot(read_shot["mimeType"].as_str().unwrap().to_owned(), read_shot["data"].as_str().unwrap().to_owned()).unwrap();
        let started = std::time::Instant::now();
        let look = |name: &str, at: &Value| {
            computer.after(
                name,
                at,
                &Prepared::default(),
                &Reply::default(),
                None,
                &mut Clock::start(name),
            )
        };
        let (said, shot) = look("click", &args);
        println!("after: {said} ({} ms)", started.elapsed().as_millis());
        if let Some(shot) = &shot { println!("picture: {} of {} KB", shot.mime, shot.base64.len() * 3 / 4 / 1024); }
        let shot = shot.expect("the picture is attached");
        assert_eq!(
            (shot.width, shot.height),
            (read_shot.width, read_shot.height),
            "every picture of a window has one size, so x,y means one thing"
        );
        assert!(
            shot.width.max(shot.height) <= decide::LONGEST_SIDE
                && said.contains(&format!("{}x{} px", shot.width, shot.height)),
            "{said}"
        );
        assert_eq!(
            look("get_window_state", &args).0,
            "",
            "only actions are followed by a look"
        );
        assert!(
            look("hotkey", &json!({"pid": 1}))
                .0
                .contains("needs pid and window_id")
        );
    }

    /// Watching a real window: the small pictures the wait is built on come back from this
    /// driver, a still window is found to be still well inside the limit, and taking them does
    /// not disturb the picture that clicks are measured on. Nothing is clicked.
    #[test]
    #[ignore = "needs a desktop session with a window on screen (and Screen Recording on macOS)"]
    fn a_real_window_is_watched_through_small_pictures() {
        let computer = Computer::start().expect("the driver starts");
        if let Some(why) = computer.missing_permission() {
            println!("skipped: {why}");
            return;
        }
        let windows = computer.call("list_windows", &json!({}));
        let text = windows["content"][0]["text"].as_str().unwrap().to_owned();
        let line = text
            .lines()
            .find(|l| {
                l.contains("window_id") && !l.contains("off-screen") && !l.contains("(no title)")
            })
            .expect("a window on screen");
        println!("window: {line}");
        let number = |after: &str| {
            line.split(after)
                .nth(1)
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let args = json!({"pid": number("(pid "), "window_id": number("window_id: ")});
        let full = computer.shot(&args).expect("the window gives a screenshot");
        let started = std::time::Instant::now();
        let small = computer
            .small(&args)
            .expect("the window gives a small picture");
        println!(
            "small picture: {}x{} in {} ms (full: {}x{})",
            small.width,
            small.height,
            started.elapsed().as_millis(),
            full.width,
            full.height
        );
        assert!(small.width.max(small.height) <= settle::SMALL_SIDE && small.width > 0);
        let mut clock = Clock::start("watch");
        let settled = computer
            .watch(&args, Some(&small), SETTLE, &mut clock)
            .expect("the window can be watched");
        println!("settled: {settled:?}");
        assert!(
            !settled.still_changing && settled.waited < computer.pace.limit,
            "a window nobody touches settles: {settled:?}"
        );
        let again = computer.shot(&args).unwrap();
        assert_eq!(
            (again.width, again.height),
            (full.width, full.height),
            "small pictures do not change the size x,y is measured in"
        );
        // The controls, where this desktop publishes them: read with rows, and checked.
        let read = computer.driver.act("get_window_state", &in_session(&json!({"pid": args["pid"], "window_id": args["window_id"], "include_screenshot": false, "tree_format": "both"}))).unwrap();
        let tree = read.structured.as_ref().and_then(controls::tree);
        println!(
            "controls: {:?} rows, text starts: {:?}",
            tree.as_ref().map(|t| t.rows.len()),
            read.text.lines().take(3).collect::<Vec<_>>()
        );
        if let Some(row) = tree.as_ref().and_then(|t| {
            t.rows
                .iter()
                .find(|row| !row.label.is_empty() && row.index > 0)
        }) {
            let asked = [Expected {
                name: row.label.clone(),
                role: None,
                value: None,
                selected: None,
                enabled: None,
            }];
            println!(
                "verify \"{}\": {:?}",
                row.label,
                computer.verify(&args, &asked, 0)
            );
        }
    }

    /// The operating loop against the real driver and a stand-in decisions endpoint that says
    /// the goal is already reached: it looks once, asks once, makes no move and hands back the
    /// picture. Nothing is clicked.
    #[test]
    #[ignore = "needs a desktop session with Accessibility and Screen Recording granted"]
    fn the_loop_looks_asks_and_stops_when_the_goal_is_reached() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/api/v1/decisions", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut sent = vec![0; length];
            reader.read_exact(&mut sent).unwrap();
            let body = json!({"answers": {"done": {"type": "noul", "noul": 0.97}, "move": {"type": "choice", "choice": "stuck"}}}).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            serde_json::from_slice::<Value>(&sent).unwrap()
        });
        let mut computer = Computer::start().expect("the driver starts");
        if let Some(why) = computer.missing_permission() {
            println!("skipped: {why}");
            return;
        }
        computer.decider = Some(Decider { model: "typesafe/jev-1.14".into(), key: "sk-test".into(), endpoint });
        let windows = computer.call("list_windows", &json!({}));
        let text = windows["content"][0]["text"].as_str().unwrap().to_owned();
        let line = text.lines().find(|l| l.contains("window_id") && !l.contains("off-screen") && !l.contains("(no title)")).expect("a window on screen");
        let number = |after: &str| line.split(after).nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u64>().unwrap();
        let result = computer.call(
            "operate",
            &json!({"pid": number("(pid "), "window_id": number("window_id: "), "goal": "A window is showing.",
                "moves": [{"name": "press", "when": "A button is showing.", "tool": "click", "args": {"target": "the button"}}]}),
        );
        let said = result["content"][0]["text"].as_str().unwrap();
        println!("operate: {said}");
        assert!(said.starts_with("Done (97% sure): A window is showing.") && said.contains("No moves were made."), "{said}");
        assert_eq!((result["isError"].as_bool(), result["content"][1]["type"].as_str()), (Some(false), Some("image")));
        let asked = served.join().unwrap();
        assert!(asked["questions"]["move"]["criteria"]["press"].is_string() && asked["state"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/"));
    }

    /// Without Accessibility, acting tools say what the user must do instead of failing oddly.
    #[test]
    #[ignore = "needs a desktop session"]
    fn without_accessibility_the_tools_say_so() {
        let computer = Computer::start().expect("the driver starts");
        let Some(why) = computer.missing_permission() else {
            println!("skipped: Accessibility is granted here");
            return;
        };
        assert!(why.contains("Privacy & Security"));
        let read = computer.call("get_window_state", &json!({"pid": 1, "window_id": 1}));
        assert_eq!((read["isError"].as_bool(), read["content"][0]["text"].as_str()), (Some(true), Some(NO_ACCESSIBILITY)));
        assert_eq!(computer.call("list_windows", &json!({}))["isError"], false, "looking at what is open still works");
    }
}
