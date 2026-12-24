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

use std::io::{BufRead, Write};
use std::sync::Arc;

use cua_driver_sdk::CuaDriver;
use serde_json::{Value, json};
use workmate_core::approval::{COMPUTER_ACT, COMPUTER_OBSERVE};
use workmate_core::decisions::{self, Judged, Shot};

mod decide;
pub use decide::Decider;

/// The same rules the system prompt carries (see [`workmate_core::session::SCREEN_RULES`]), for
/// clients that do show a server's instructions.
fn instructions(deciding: bool) -> String {
    use workmate_core::session::{DECIDING_RULES, SCREEN_RULES};
    if deciding { format!("{SCREEN_RULES} {DECIDING_RULES}") } else { SCREEN_RULES.to_owned() }
}

/// Good enough to read small text in a window, at about a tenth of the PNG's size.
const JPEG_QUALITY: u32 = 80;
/// Between moves of the operating loop, which looks again anyway if the window is mid-change.
const LOOP_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// How long one `operate` call may run before it hands back, whatever it has reached.
const OPERATE_FOR: std::time::Duration = std::time::Duration::from_secs(240);
/// The single moves the chat model is not offered once a decisions model is attached. It is
/// slow at them (ten seconds a turn before it has thought at all) and, offered them, it plays
/// move by move and never hands the loop over. They stay available as moves inside `operate`.
const THROUGH_OPERATE: &[&str] = &["click", "double_click", "right_click", "drag", "scroll", "type_text", "press_key", "hotkey", "set_value"];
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
    let stops = STOPS.lock().unwrap_or_else(|p| p.into_inner());
    stops.closed || stops.cancelled.contains(&stops.running)
}

/// How long an app is given to react before the window is looked at again.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(700);

fn offered(name: &str) -> bool {
    COMPUTER_OBSERVE.contains(&name) || COMPUTER_ACT.contains(&name)
}

/// The driver and the runtime its calls run on. Created on first use, so a desktop the driver
/// cannot work on still gets an MCP server that answers, with the reason, instead of a dead pipe.
struct Computer {
    runtime: tokio::runtime::Runtime,
    driver: Arc<CuaDriver>,
    /// The decisions model, when the user has chosen one and there is a key for it.
    decider: Option<Decider>,
}

impl Computer {
    fn start() -> Result<Computer, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())?;
        // The driver keeps the handle of the runtime it was created on.
        let driver = {
            let _entered = runtime.enter();
            CuaDriver::create(None).map_err(|e| e.to_string())?
        };
        Ok(Computer { runtime, driver, decider: Decider::from_env() })
    }

    /// The driver's own declarations (name, description, schema, annotations) for the offered tools.
    fn tools(&self) -> Result<Vec<Value>, String> {
        let listed = self.runtime.block_on(self.driver.list_tools_json()).map_err(|e| e.to_string())?;
        let listed: Value = serde_json::from_str(&listed).map_err(|e| e.to_string())?;
        let all = listed.get("tools").unwrap_or(&listed).as_array().cloned().unwrap_or_default();
        let mut tools: Vec<Value> = all.into_iter().filter(|t| t.get("name").and_then(Value::as_str).is_some_and(offered)).collect();
        tools.iter_mut().for_each(decide::describe);
        if self.decider.is_some() {
            tools.retain(|t| !t["name"].as_str().is_some_and(|name| THROUGH_OPERATE.contains(&name)));
            tools.iter_mut().for_each(decide::extend);
            tools.extend(decide::declarations());
            tools.push(decide::operate_declaration());
            tools.push(decide::adjust_declaration());
        }
        Ok(tools)
    }

    /// Reads the window afresh and returns its screenshot. The read belongs to this server's
    /// session, so a position found in the picture is one the next click accepts.
    fn shot(&self, args: &Value) -> Result<Shot, String> {
        // The picture alone: walking the controls is the slow part of a read (seconds in a
        // browser) and would replace the element tokens the model is holding.
        let read = json!({"pid": args["pid"], "window_id": args["window_id"], "include_accessibility_tree": false, "max_image_dimension": decide::LONGEST_SIDE, "screenshot_format": "jpeg", "screenshot_quality": JPEG_QUALITY});
        let result = self.runtime.block_on(self.driver.call_tool_from_trusted_adapter("get_window_state", in_session(&read))).map_err(|e| e.to_string())?;
        if result.is_error {
            return Err(result.text);
        }
        let image = result.images.into_iter().next().ok_or("the window gave no screenshot")?;
        decide::shot(image.mime_type, image.data_base64)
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
                return Err("Stopped: the user cancelled.".into());
            }
            if started.elapsed() >= limit {
                return Ok(format!("Still not so after {:.0} s. {}", started.elapsed().as_secs_f32(), decide::verdict(&statement, likelihood)));
            }
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
    }

    /// What the decisions model takes off the chat model's hands around one of the driver's own
    /// tools: finding the point to click from a description before it, and checking the outcome
    /// after it. Returns the arguments for the driver and the statement to check afterwards.
    fn prepare(&self, name: &str, args: &Value) -> Result<(Value, Option<String>, String), String> {
        let mut args = if args.is_object() { args.clone() } else { json!({}) };
        let object = args.as_object_mut().expect("an object");
        // Workmate's own arguments never reach the driver.
        let target = object.remove("target").and_then(|t| t.as_str().map(str::trim).map(str::to_owned)).filter(|t| !t.is_empty());
        let expect = object.remove("expect").and_then(|t| t.as_str().map(str::trim).map(str::to_owned)).filter(|t| !t.is_empty());
        let mut note = String::new();
        let ends = decide::drag_ends(name, &mut args);
        // One size for every picture of a window. The driver reads x,y in the pixels of the
        // newest picture it took, so a picture taken here at another size would silently move
        // every point the model picks from the one it is looking at.
        if name == "get_window_state" {
            args["max_image_dimension"] = json!(decide::LONGEST_SIDE);
        }
        // Pictures travel as JPEG: a PNG of a full window is about 2 MB, sent again with every
        // request that carries it, and the upload alone was seconds of every step.
        if name == "get_window_state" && args.get("screenshot_format").is_none() && args.get("screenshot_out_file").is_none() {
            args["screenshot_format"] = json!("jpeg");
            args["screenshot_quality"] = json!(JPEG_QUALITY);
        }
        let Some(decider) = &self.decider else { return Ok((args, expect, note)) };
        // With a decisions model to look at the screen, the chat model is not sent a picture on
        // every read: the controls come as text, and it can still ask for the screenshot.
        if name == "get_window_state" && args.get("include_screenshot").is_none() {
            args["include_screenshot"] = json!(false);
            note = "\n(No screenshot attached: use locate, judge_screen or target/expect to work from the screen, or pass include_screenshot: true.)".into();
        }
        if let Some(target) = target.filter(|_| decide::POINT_TOOLS.contains(&name) && args.get("x").is_none() && args.get("element_token").is_none()) {
            let found = self.shot(&args).and_then(|shot| decide::find(decider, &target, &shot))?;
            args["x"] = json!(found.x);
            args["y"] = json!(found.y);
            note = format!("\nFound \"{target}\" at x={} y={}.", found.x, found.y);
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
        Ok((args, expect, note))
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
        let limit = args["max_steps"].as_u64().unwrap_or(16).clamp(1, 40) as usize;
        let choices = motion.choices(&control, &objective);
        let targets: Vec<String> = std::iter::once(control.clone()).chain(around.clone()).collect();
        let unit = if motion == decide::Motion::Turn { "°" } else { " px" };
        let started = std::time::Instant::now();
        let mut made: Vec<String> = Vec::new();
        let mut last: Option<Shot> = None;
        let mut before: Option<String> = None;
        let mut likely = None;
        let ended = loop {
            if stop_requested() {
                break "Stopped: the user cancelled.".to_owned();
            }
            if started.elapsed() > OPERATE_FOR {
                break format!("Handed back after {} s.", OPERATE_FOR.as_secs());
            }
            let shot = match self.shot(args) {
                Ok(shot) => shot,
                Err(why) => break format!("Stopped: the window could not be looked at ({why})."),
            };
            let looked = decide::step(decider, &objective, &choices, &targets, &made, &shot);
            last = Some(shot);
            let decide::Looked { done, chosen, found, .. } = match looked {
                Ok(looked) => looked,
                Err(why) => break format!("Stopped: the decisions model could not choose ({why})."),
            };
            likely = done;
            if done.is_some_and(|p| p >= decide::YES) {
                break format!("Done ({:.0}% sure): {objective}", done.unwrap_or(1.0) * 100.0);
            }
            if made.len() >= limit {
                break format!("Handed back after {limit} nudges.");
            }
            let Some((_, opposite)) = motion.directions().iter().find(|(direction, _)| *direction == chosen) else {
                break "Handed back: the decisions model saw no direction that would help. The objective may not be reachable with this handle alone, or it is not something visible.".to_owned();
            };
            // Coming back the way it went means the best place was passed: look closer.
            if before.as_deref() == Some(*opposite) {
                amount /= 2.0;
                if amount < smallest {
                    break "Settled: it is as close as this handle gets it.".to_owned();
                }
            }
            let point = |index: usize| found.get(index).copied().flatten().map(|(x, y)| (f64::from(x), f64::from(y)));
            let Some(from) = point(0) else {
                break format!("Handed back: could not find the handle ({control}). Describe something visible in the picture.");
            };
            let centre = if motion == decide::Motion::Turn { point(1) } else { None };
            let Some(to) = decide::nudged(motion, &chosen, amount, from, centre) else {
                break format!("Handed back: could not find what the handle turns around ({}).", around.clone().unwrap_or_default());
            };
            let mut drag = json!({"pid": args["pid"], "window_id": args["window_id"], "from_x": from.0, "from_y": from.1, "to_x": to.0, "to_y": to.1, "duration_ms": 250, "steps": 10});
            if let Some(mode) = args["delivery_mode"].as_str() {
                drag["delivery_mode"] = json!(mode);
            }
            match self.runtime.block_on(self.driver.call_tool_from_trusted_adapter("drag", in_session(&drag))) {
                Ok(result) if !result.is_error => {}
                Ok(result) => break format!("Stopped: the drag was refused ({}).", result.text.lines().next().unwrap_or("")),
                Err(e) => break format!("Stopped: the drag failed ({e})."),
            }
            made.push(format!("{}. {chosen} {amount:.0}{unit}", made.len() + 1));
            before = Some(chosen);
            std::thread::sleep(LOOP_SETTLE);
        };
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
        let limit = args["max_steps"].as_u64().unwrap_or(12).clamp(1, 40) as usize;
        let started = std::time::Instant::now();
        let mut made: Vec<String> = Vec::new();
        let mut last: Option<Shot> = None;
        let mut missed = 0;
        let targets = decide::targets(&moves);
        let ended = loop {
            if stop_requested() {
                break "Stopped: the user cancelled.".to_owned();
            }
            if started.elapsed() > OPERATE_FOR {
                break format!("Handed back after {} s without reaching the goal.", OPERATE_FOR.as_secs());
            }
            let shot = match self.shot(args) {
                Ok(shot) => shot,
                Err(why) => break format!("Stopped: the window could not be looked at ({why})."),
            };
            let looked = decide::step(decider, &goal, &moves, &targets, &made, &shot);
            last = Some(shot);
            let decide::Looked { done, chosen, sure, found } = match looked {
                Ok(looked) => looked,
                Err(why) => break format!("Stopped: the decisions model could not choose ({why})."),
            };
            if done.is_some_and(|p| p >= decide::YES) {
                break format!("Done ({:.0}% sure): {goal}", done.unwrap_or(1.0) * 100.0);
            }
            if made.len() >= limit {
                break format!("The {limit} moves allowed were made. The goal is {:.0}% likely to be reached: judge from the picture.", done.unwrap_or(0.0) * 100.0);
            }
            let Some(step) = moves.iter().find(|m| m.name == chosen) else {
                break if made.is_empty() {
                    "Nothing was done: none of the moves fits what the window shows now.".to_owned()
                } else {
                    format!("The moves below were made and no further move fits. The goal is {:.0}% likely to be reached: judge from the picture.", done.unwrap_or(0.0) * 100.0)
                };
            };
            // The most likely move is made however the likelihood is spread: among eight
            // options the best is rarely above a half, and stopping there threw away a loop
            // that was working. "None of these" is its own option, and that one does stop it.
            let _ = sure;
            let mut call = decide::aimed(step, &targets, &found);
            call["pid"] = args["pid"].clone();
            call["window_id"] = args["window_id"].clone();
            let sent = self.prepare(&step.tool, &call).and_then(|(call, _, _)| {
                let result = self.runtime.block_on(self.driver.call_tool_from_trusted_adapter(&step.tool, in_session(&call))).map_err(|e| e.to_string())?;
                if result.is_error { Err(result.text) } else { Ok(()) }
            });
            if let Err(why) = sent {
                // A move that cannot be aimed is a bad option, not the end of the loop: say so
                // in the history the decisions model reads, so it picks another, and hand back
                // only when that keeps happening.
                missed += 1;
                let why = why.lines().next().unwrap_or("").to_owned();
                if missed >= 3 {
                    break format!("Handed back: moves keep failing to find what they point at. Last: \"{chosen}\" ({why}). A target must name a thing that is visible in the picture; for an empty place give x,y from the picture instead.");
                }
                made.push(format!("{}. {chosen} FAILED and must not be chosen again: {why}", made.len() + 1));
                continue;
            }
            made.push(format!("{}. {chosen}", made.len() + 1));
            std::thread::sleep(LOOP_SETTLE);
        };
        // Handing back is the loop working, not an error: the reply to it is better moves and
        // another operate call, not the chat model taking over move by move.
        let next = if !ended.starts_with("Nothing was done") && !ended.starts_with("Handed back") { "" } else { "\nNext: look at the attached picture, change the moves or their targets, and call operate again. Do not take over and make the moves one by one yourself." };
        let ended = format!("{ended}{next}");
        let did = if made.is_empty() { "No moves were made.".to_owned() } else { format!("Moves made: {}.", made.join("; ")) };
        let mut content = vec![json!({"type": "text", "text": format!("{ended}\n{did} Took {:.0} s.{}", started.elapsed().as_secs_f32(), if last.is_some() { "\nAttached: the window as it was last seen." } else { "" })})];
        content.extend(last.map(|shot| json!({"type": "image", "data": shot.base64, "mimeType": shot.mime})));
        json!({"content": content, "isError": false})
    }

    /// What the window became after an action, so the model's next decision needs no second
    /// call: the verdict on `expect` when that is clear, the picture itself otherwise.
    ///
    /// Acting and looking are one step. An action answered only with "sent, not verified" makes
    /// the model spend a whole turn (or three, by way of a file) finding out what it did.
    fn after(&self, name: &str, args: &Value, expect: Option<&str>) -> (String, Option<Shot>) {
        if !COMPUTER_ACT.contains(&name) {
            return (String::new(), None);
        }
        if args.get("pid").is_none() || args.get("window_id").is_none() {
            let unchecked = if expect.is_some() { " expect was not checked." } else { "" };
            return (format!("\nThe result was not looked at: that needs pid and window_id.{unchecked} Read the window to see what happened."), None);
        }
        std::thread::sleep(SETTLE);
        let shot = match self.shot(args) {
            Ok(shot) => shot,
            Err(why) => return (format!("\nThe window could not be looked at afterwards ({why}). Read it to see what happened."), None),
        };
        let mut said = String::new();
        if let (Some(expect), Some(decider)) = (expect, &self.decider) {
            match decide::check(decider, &[expect.to_owned()], &shot) {
                Ok(checked) => {
                    if checked[0].1.is_some_and(|p| p >= decide::YES) {
                        return (format!("\nOutcome: {}", decide::verdict(expect, checked[0].1)), None);
                    }
                    // Anything short of Yes is a reason to look, not a finding: the check says
                    // No to steps that worked whenever the sentence asks for more than one
                    // thing or for an exact number, and a model told "No" undoes good work.
                    let likely = checked[0].1.map(|p| format!(" ({:.0}% likely)", p * 100.0)).unwrap_or_default();
                    said = format!("\nNot confirmed{likely}: {expect} The check is strict and is often wrong about a step that worked, so the attached picture decides, not this line.");
                }
                Err(why) => said = format!("\nexpect was not checked ({why})."),
            }
        }
        said.push_str(&format!("\nAttached: the window after this action, {}x{} px. Give x,y in its pixels.", shot.width, shot.height));
        (said, Some(shot))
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
        let status = self.runtime.block_on(self.driver.call_tool("check_permissions".to_owned(), "{}".to_owned())).ok()?;
        let missing = status.text.contains("Accessibility: NOT granted");
        if missing {
            show_accessibility_settings();
        }
        missing.then(|| NO_ACCESSIBILITY.to_owned())
    }

    /// Runs one tool and returns an MCP `CallToolResult`.
    fn call(&self, name: &str, args: &Value) -> Value {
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
        let (args, expect, note) = match self.prepare(name, args) {
            Ok(prepared) => prepared,
            Err(why) => return failure(why),
        };
        match self.runtime.block_on(self.driver.call_tool_from_trusted_adapter(name, in_session(&args))) {
            Ok(result) => {
                let (seen, shot) = if result.is_error { (String::new(), None) } else { self.after(name, &args, expect.as_deref()) };
                let mut content = vec![json!({"type": "text", "text": format!("{}{note}{seen}", result.text)})];
                content.extend(result.images.into_iter().map(|i| json!({"type": "image", "data": i.data_base64, "mimeType": i.mime_type})));
                content.extend(shot.map(|shot| json!({"type": "image", "data": shot.base64, "mimeType": shot.mime})));
                json!({"content": content, "isError": result.is_error})
            }
            Err(e) => failure(e.to_string()),
        }
    }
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
            Ok(tools) => json!({ "tools": tools }),
            Err(e) => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("computer use is unavailable: {e}")}})),
        },
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !offered(name) {
                failure(format!("unknown tool: {name}"))
            } else {
                match computer.get_or_insert_with(Computer::start) {
                    Ok(computer) => computer.call(name, &args),
                    Err(e) => failure(format!("computer use is unavailable: {e}")),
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
    fn a_cancellation_is_seen_while_a_call_is_running() {
        assert_eq!(cancelled_request(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7,"reason":"aborted"}}"#), Some("7".to_owned()));
        assert_eq!(cancelled_request(r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{}}"#), None);
        let mut stops = STOPS.lock().unwrap();
        stops.running = "7".into();
        stops.cancelled.push("7".into());
        drop(stops);
        assert!(stop_requested());
        STOPS.lock().unwrap().running = "8".into();
        assert!(!stop_requested(), "another call is not stopped by it");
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
        let (said, shot) = computer.after("click", &args, None);
        println!("after: {said} ({} ms)", started.elapsed().as_millis());
        if let Some(shot) = &shot { println!("picture: {} of {} KB", shot.mime, shot.base64.len() * 3 / 4 / 1024); }
        let shot = shot.expect("the picture is attached");
        assert_eq!((shot.width, shot.height), (read_shot.width, read_shot.height), "every picture of a window has one size, so x,y means one thing");
        assert!(shot.width.max(shot.height) <= decide::LONGEST_SIDE && said.contains(&format!("{}x{} px", shot.width, shot.height)), "{said}");
        assert_eq!(computer.after("get_window_state", &args, None).0, "", "only actions are followed by a look");
        assert!(computer.after("hotkey", &json!({"pid": 1}), None).0.contains("needs pid and window_id"));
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
