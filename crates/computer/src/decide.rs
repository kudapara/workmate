//! `locate` and `judge_screen`: the two computer-use tools Workmate adds to the driver's own.
//!
//! Both put a fresh screenshot of one window to the decisions model (see
//! [`workmate_core::decisions`]), which is reached over its own endpoint and never through the
//! chat model's. The chat model stays in charge of what to do; this answers only "where is it"
//! and "is it so", with numbers the chat model can act on or doubt.

use base64::Engine;
use serde_json::{Value, json};

use super::{Judged, Shot, decisions};

pub const TOOLS: &[&str] = &["locate", "judge_screen", "wait_until"];
/// The driver's tools that take a point, and so can take a description of one instead.
pub const POINT_TOOLS: &[&str] = &["click", "double_click", "right_click", "scroll"];
/// At or above this a statement counts as true, at or below [`NO`] as false; between, unsure.
pub const YES: f64 = 0.9;
pub const NO: f64 = 0.1;

/// Screenshots are asked for no larger than this: the decisions model refuses bigger sides.
pub const LONGEST_SIDE: u32 = 1568;
/// Below this likelihood that the thing is on screen at all, its position is not handed over.
const SHOWN_AT_LEAST: f64 = 0.5;

/// A decisions model and the key to reach it.
pub struct Decider {
    pub model: String,
    pub key: String,
    pub endpoint: String,
}

impl Decider {
    /// From the environment `workmate computer` was started with; `None` when either is missing.
    pub fn from_env() -> Option<Decider> {
        let var = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty() && !v.starts_with("${"));
        Some(Decider { model: var(decisions::MODEL_ENV)?, key: var(decisions::KEY_ENV)?, endpoint: decisions::ENDPOINT.to_owned() })
    }

    /// Sends one decisions request and returns the parsed answer body.
    pub fn ask(&self, body: &Value) -> Result<Value, String> {
        let request = ureq::post(&self.endpoint)
            .timeout(std::time::Duration::from_secs(60))
            .set("Authorization", &format!("Bearer {}", self.key))
            .set("Content-Type", "application/json");
        match request.send_string(&body.to_string()) {
            Ok(response) => response.into_string().map_err(|e| e.to_string()).and_then(|text| serde_json::from_str(&text).map_err(|e| format!("the decisions endpoint sent something unreadable: {e}"))),
            Err(ureq::Error::Status(status, response)) => {
                let body: Value = response.into_string().ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
                Err(decisions::error_text(status, &body))
            }
            Err(e) => Err(format!("could not reach the decisions endpoint: {e}")),
        }
    }
}

/// One move the chat model offers the operating loop: an action, and when it is the right one.
pub struct Move {
    pub name: String,
    pub when: String,
    pub tool: String,
    pub args: Value,
}

/// Reads `operate`'s moves, refusing anything that is not one of the driver's own actions.
pub fn moves(args: &Value) -> Result<Vec<Move>, String> {
    let listed = args["moves"].as_array().filter(|m| !m.is_empty()).ok_or("\"moves\" is required: the actions to choose between")?;
    if listed.len() > 8 {
        return Err("Give at most 8 moves: a choice between a few clear options is what the decisions model is good at.".into());
    }
    let mut moves: Vec<Move> = Vec::new();
    for step in listed {
        let field = |name: &str| step[name].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned).ok_or_else(|| format!("every move needs \"{name}\""));
        let (name, tool) = (field("name")?, field("tool")?);
        if tool == "operate" || !workmate_core::approval::COMPUTER_ACT.contains(&tool.as_str()) {
            return Err(format!("\"{tool}\" is not an action a move can make."));
        }
        if name == decisions::STUCK || moves.iter().any(|m| m.name == name) {
            return Err(format!("Move names must differ, and \"{}\" is taken: {name}", decisions::STUCK));
        }
        moves.push(Move { name, when: field("when")?, tool, args: if step["args"].is_object() { step["args"].clone() } else { json!({}) } });
    }
    Ok(moves)
}

/// The arguments that name a thing to find, and the coordinates each stands in for.
const AIMS: &[(&str, &str, &str)] = &[("target", "x", "y"), ("from_target", "from_x", "from_y"), ("to_target", "to_x", "to_y")];

/// Every distinct thing the moves point at.
pub fn targets(moves: &[Move]) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for step in moves {
        for (aim, _, _) in AIMS {
            if let Some(target) = step.args[*aim].as_str().map(str::trim).filter(|t| !t.is_empty() && !targets.iter().any(|known| known == t)) {
                targets.push(target.to_owned());
            }
        }
    }
    targets
}

/// One look by the decisions model.
pub struct Looked {
    /// How likely the goal is reached.
    pub done: Option<f64>,
    /// The move it picks, and how sure it is of it.
    pub chosen: String,
    pub sure: Option<f64>,
    /// Where each of [`targets`] is, in the same order, when it was found.
    pub found: Vec<Option<(u32, u32)>>,
}

/// One look: is it done, which move, and where everything the moves point at is, in a single
/// request.
pub fn step(decider: &Decider, goal: &str, moves: &[Move], targets: &[String], made: &[String], shot: &Shot) -> Result<Looked, String> {
    let offered: Vec<(String, String)> = moves.iter().map(|m| (m.name.clone(), m.when.clone())).collect();
    let answer = decider.ask(&decisions::step_request(&decider.model, goal, &offered, targets, made, shot))?;
    let (done, chosen, sure) = decisions::read_step(&answer)?;
    Ok(Looked { done, chosen, sure, found: (0..targets.len()).map(|i| decisions::read_step_target(&answer, i, shot)).collect() })
}

/// A move's arguments with every described thing that was found replaced by its position, so
/// making the move needs no further look.
pub fn aimed(step: &Move, targets: &[String], found: &[Option<(u32, u32)>]) -> Value {
    let mut args = step.args.clone();
    let Some(object) = args.as_object_mut() else { return args };
    for (aim, x, y) in AIMS {
        let at = object.get(*aim).and_then(Value::as_str).map(str::trim).and_then(|t| targets.iter().position(|known| known == t)).and_then(|i| found.get(i).copied().flatten());
        if let Some((px, py)) = at.filter(|_| !object.contains_key(*x)) {
            object.remove(*aim);
            object.insert((*x).into(), json!(px));
            object.insert((*y).into(), json!(py));
        }
    }
    args
}

/// For a drag given as a start and a distance: turns `by_x`, `by_y` into the end point. They are
/// Workmate's arguments and are always taken out before the driver sees the call.
pub fn relative_drag(name: &str, args: &mut Value) {
    let Some(object) = args.as_object_mut() else { return };
    let by = [object.remove("by_x"), object.remove("by_y")].map(|v| v.and_then(|v| v.as_f64()));
    if name != "drag" || by == [None, None] || object.contains_key("to_x") {
        return;
    }
    if let (Some(x), Some(y)) = (object.get("from_x").and_then(Value::as_f64), object.get("from_y").and_then(Value::as_f64)) {
        object.insert("to_x".into(), json!(x + by[0].unwrap_or(0.0)));
        object.insert("to_y".into(), json!(y + by[1].unwrap_or(0.0)));
    }
}

/// How a handle is moved by `adjust`: around a centre, or along the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    Turn,
    Slide,
}

impl Motion {
    /// The directions the decisions model chooses between, each with its opposite.
    pub fn directions(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Motion::Turn => &[("clockwise", "anticlockwise"), ("anticlockwise", "clockwise")],
            Motion::Slide => &[("left", "right"), ("right", "left"), ("up", "down"), ("down", "up")],
        }
    }

    /// The choices put to the decisions model: one per direction, each true when moving the
    /// handle that way would bring the objective closer.
    pub fn choices(self, control: &str, objective: &str) -> Vec<Move> {
        let verb = if self == Motion::Turn { "Turning" } else { "Moving" };
        self.directions()
            .iter()
            .map(|(direction, _)| Move {
                name: (*direction).to_owned(),
                when: format!("{verb} {control} {direction} from where it is now would bring this closer to being true: {objective}"),
                tool: "drag".into(),
                args: json!({}),
            })
            .collect()
    }
}

/// Where a handle at `from` ends up after one nudge: `amount` degrees around `centre` for a
/// turn, `amount` pixels for a slide. Screen coordinates, y downwards, so a positive angle is
/// clockwise as the user sees it.
pub fn nudged(motion: Motion, direction: &str, amount: f64, from: (f64, f64), centre: Option<(f64, f64)>) -> Option<(f64, f64)> {
    match (motion, direction) {
        (Motion::Turn, "clockwise" | "anticlockwise") => {
            let (cx, cy) = centre?;
            let angle = if direction == "clockwise" { amount } else { -amount }.to_radians();
            let (dx, dy) = (from.0 - cx, from.1 - cy);
            Some((cx + dx * angle.cos() - dy * angle.sin(), cy + dx * angle.sin() + dy * angle.cos()))
        }
        (Motion::Slide, "left") => Some((from.0 - amount, from.1)),
        (Motion::Slide, "right") => Some((from.0 + amount, from.1)),
        (Motion::Slide, "up") => Some((from.0, from.1 - amount)),
        (Motion::Slide, "down") => Some((from.0, from.1 + amount)),
        _ => None,
    }
}

/// `adjust`, declared only when there is a decisions model to run it.
pub fn adjust_declaration() -> Value {
    json!({
        "name": "adjust",
        "description": "Gets one thing into position by feel, the way a hand does: it drags a handle a little, looks at the window, asks the decisions model which way is better, and homes in, about two seconds a nudge, with no turn of yours in between. Use it whenever something must be turned or slid until the window looks right: a mirror turned until its beam reaches a target, a slider moved until a value shows, a piece moved until it sits on a line. Starts with large nudges and halves them each time the better direction flips. Stops when the objective is visibly true, when the nudges have become too small to matter, or after max_steps; it returns what it did with a picture.",
        "inputSchema": {"type": "object", "required": ["pid", "window_id", "control", "objective"], "properties": {
            "pid": {"type": "integer"}, "window_id": {"type": "integer"},
            "control": {"type": "string", "description": "The handle to drag, described so it is the only match in the window, for example: the small orange knob on the ring around the mirror at the bottom left."},
            "around": {"type": "string", "description": "For turning: the thing the handle turns around, for example: the mirror at the bottom left. Give this and the handle is moved along a circle around it. Leave it out to slide the handle left, right, up or down."},
            "objective": {"type": "string", "description": "One visible fact that is true when the handle is in the right place, for example: The beam reflected off the bottom-left mirror passes through the yellow flower pot."},
            "step": {"type": "number", "description": "The first nudge: degrees for a turn (default 20), pixels for a slide (default 40)."},
            "max_steps": {"type": "integer", "minimum": 1, "maximum": 40, "description": "How many nudges at most. Default 16."},
            "delivery_mode": {"type": "string", "enum": ["background", "foreground"], "description": "Leave out for background. Foreground takes over the user's mouse: only after a background try visibly did nothing, and only with their say-so."}
        }},
        "annotations": {"readOnlyHint": false}
    })
}

/// `operate`, declared only when there is a decisions model to run it.
pub fn operate_declaration() -> Value {
    let actions: Vec<&str> = workmate_core::approval::COMPUTER_ACT.iter().copied().filter(|t| *t != "operate").collect();
    json!({
        "name": "operate",
        "description": "Hands a window to the decisions model to operate until a goal is reached. You give the goal and the moves to choose between; it looks at the window, picks the move that fits, makes it, and looks again, several times a second faster than you could, and returns what it did with a picture of the window. Use it for anything that takes repeated looking and adjusting: a game, a puzzle, lining something up, working down a list. It hands back early, with the picture, when no move fits or it is unsure: answer that with better moves and another operate call. Write moves from what you can see: one move per piece to put it where you want it (to_x,to_y), and a pair of small opposite nudges for everything that needs adjusting, each with a when that says what on screen calls for it. Each when must describe something visible in the window that calls for that move (The rainbow passes to the left of the red pot), never an intention (The beam should swing clockwise): the decisions model sees the picture, not your plan. Do not offer a restart or reset as a move.",
        "inputSchema": {"type": "object", "required": ["pid", "window_id", "goal", "moves"], "properties": {
            "pid": {"type": "integer"}, "window_id": {"type": "integer"},
            "goal": {"type": "string", "description": "One sentence that is visibly true of the window when the work is finished, for example: Every flower pot is glowing and in bloom."},
            "moves": {"type": "array", "minItems": 1, "maxItems": 8, "description": "The actions to choose between. Offer small, repeatable moves whose effect shows on screen, in both directions where there are two (turn a little clockwise, turn a little anticlockwise), so it can steer by watching.", "items": {"type": "object", "required": ["name", "when", "tool"], "properties": {
                "name": {"type": "string", "description": "A short name, for example: turn_grater_clockwise."},
                "when": {"type": "string", "description": "What the window shows when this is the right move, for example: The rainbow fan passes to the left of the red pot."},
                "tool": {"type": "string", "enum": actions, "description": "The action to make."},
                "args": {"type": "object", "description": "That action's arguments, without pid and window_id. Aim at things with target (or from_target, to_target): each must name one thing that is visible in the window and could not be mistaken for another, such as the orange knob on the mirror's ring. An empty place is not a thing and cannot be found: give it as x,y (or to_x,to_y) read from the picture you were sent. For steering, drag from_target with by_x, by_y: a distance in pixels from where the drag starts."}
            }}},
            "max_steps": {"type": "integer", "minimum": 1, "maximum": 40, "description": "How many moves it may make before handing back. Default 12."}
        }},
        "annotations": {"readOnlyHint": false}
    })
}

pub fn declarations() -> Vec<Value> {
    let window = json!({
        "pid": {"type": "integer", "description": "The app's process id, from list_windows."},
        "window_id": {"type": "integer", "description": "The window, from list_windows."}
    });
    let mut locate = window.clone();
    locate["target"] = json!({"type": "string", "description": "What to find, described so it cannot be confused with anything else on screen, for example: the blue Skip button at the bottom of the welcome dialog."});
    let mut judge = window;
    judge["question"] = json!({"type": "string", "description": "A statement that is either true or false of the window, for example: A dialog is covering the note editor. With options, a question instead."});
    judge["statements"] = json!({"type": "array", "items": {"type": "string"}, "description": "Instead of question: several statements to check in one go. Each comes back as Yes, No or Unsure."});
    judge["options"] = json!({"type": "object", "additionalProperties": {"type": "string"}, "description": "Optional. Possible answers, each with a sentence saying when it applies. Give this to be told which one holds instead of true or false."});
    vec![
        json!({
            "name": "locate",
            "description": "Finds something in a window by description and returns the x,y to click, measured on a fresh screenshot by a model built for it. Use it whenever a control has no element token, instead of estimating pixels from a screenshot yourself. It reads the window, so pass the returned x,y straight to click with the same pid and window_id.",
            "inputSchema": {"type": "object", "properties": locate, "required": ["pid", "window_id", "target"]},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "judge_screen",
            "description": "Checks a window against a statement and returns how likely it is true, or which of your options holds, from a fresh screenshot. Use it to confirm an action worked or to tell which screen you are on without reading the screenshot yourself.",
            "inputSchema": {"type": "object", "properties": judge, "required": ["pid", "window_id"]},
            "annotations": {"readOnlyHint": true}
        }),
        json!({
            "name": "wait_until",
            "description": "Waits for a window to reach a state: checks a statement against fresh screenshots until it is true or the time is up. Use it instead of sleeping and reading the window again, for a dialog to open, a page to switch, or a render or download to finish.",
            "inputSchema": {"type": "object", "properties": {
                "pid": {"type": "integer"}, "window_id": {"type": "integer"},
                "statement": {"type": "string", "description": "What will be true of the window when the wait is over, for example: The render queue shows the job as Completed."},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 300, "description": "How long to wait at most. Default 20."}
            }, "required": ["pid", "window_id", "statement"]},
            "annotations": {"readOnlyHint": true}
        }),
    ]
}

/// Says, on each of the driver's tools that act, what Workmate adds to its answer. Without this
/// the driver's own wording ("not verified, confirm via screenshot") sends the model off to read
/// the window again after every step.
pub fn describe(tool: &mut Value) {
    let acts = tool["name"].as_str().is_some_and(|name| workmate_core::approval::COMPUTER_ACT.contains(&name));
    if let Some(description) = tool["description"].as_str().filter(|_| acts).map(str::to_owned) {
        tool["description"] = json!(description + " With pid and window_id, the answer carries a picture of the window taken after the action: decide the next step from it and do not read the window again.");
    }
}

/// Takes `from_target` and `to_target` out of a drag's arguments (they are Workmate's, and the
/// driver refuses arguments it does not know) and returns the ends still to be found: those
/// described and not already given as x,y.
pub fn drag_ends(name: &str, args: &mut Value) -> Vec<(&'static str, String)> {
    let mut ends = Vec::new();
    let Some(object) = args.as_object_mut() else { return ends };
    for end in ["from", "to"] {
        let described = object.remove(&format!("{end}_target")).and_then(|t| t.as_str().map(str::trim).map(str::to_owned)).filter(|t| !t.is_empty());
        if let Some(target) = described.filter(|_| name == "drag" && !object.contains_key(&format!("{end}_x"))) {
            ends.push((end, target));
        }
    }
    ends
}

/// Adds what the decisions model makes possible to one of the driver's own tool declarations:
/// `expect` on anything that acts, and `target` on anything that takes a point.
pub fn extend(tool: &mut Value) {
    let name = tool["name"].as_str().unwrap_or("").to_owned();
    if !workmate_core::approval::COMPUTER_ACT.contains(&name.as_str()) {
        return;
    }
    let Some(properties) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) else { return };
    properties.insert("expect".into(), json!({"type": "string", "description": "What should be true of the window once this has worked, for example: The Save dialog is open. It is checked on a fresh screenshot after the action. A clear Yes comes back as text; anything else comes back with the picture. Needs pid and window_id."}));
    let mut note = " Pass expect to have the outcome checked for you.".to_owned();
    if POINT_TOOLS.contains(&name.as_str()) {
        properties.insert("target".into(), json!({"type": "string", "description": "Instead of x,y: a description of the thing to act on, precise enough to be the only match, for example: the Add to Render Queue button. It is found on a fresh screenshot and acted on in one step. Needs pid and window_id. Prefer an element_token when the control has one."}));
        note.push_str(" Pass target (with pid and window_id) instead of x,y to act on something by description.");
    }
    if name == "drag" {
        for (end, what) in [("from", "the thing to pick up, for example: the mirror in the parts tray"), ("to", "where to let go, for example: the empty slot under the lamp")] {
            properties.insert(format!("{end}_target"), json!({"type": "string", "description": format!("Instead of {end}_x,{end}_y: a description of {what}. It is found on a fresh screenshot. Needs pid and window_id.")}));
        }
        for axis in ["x", "y"] {
            properties.insert(format!("by_{axis}"), json!({"type": "number", "description": format!("Instead of to_{axis}: how far to drag along {axis} from where the drag starts, in pixels (negative is left or up).")}));
        }
        note.push_str(" Pass from_target and to_target instead of coordinates to drag between things by description, or by_x and by_y to drag a distance from the start.");
    }
    if let Some(description) = tool["description"].as_str().map(str::to_owned) {
        tool["description"] = json!(description + &note);
    }
}

/// Builds a [`Shot`] from what the driver returned, reading the picture's size from its bytes.
pub fn shot(mime: String, data_base64: String) -> Result<Shot, String> {
    if !matches!(mime.as_str(), "image/png" | "image/jpeg") {
        return Err(format!("the decisions model cannot read a {mime} screenshot"));
    }
    // The size is in the first bytes of a PNG; a JPEG keeps it a few segments in.
    let head = &data_base64.as_bytes()[..data_base64.len().min(87_380) / 4 * 4];
    let bytes = base64::engine::general_purpose::STANDARD.decode(head).map_err(|e| format!("the screenshot is not valid base64: {e}"))?;
    let (width, height) = decisions::image_size(&bytes).ok_or("the screenshot's size could not be read")?;
    Ok(Shot { mime, base64: data_base64, width, height })
}

fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args[name].as_str().map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| format!("\"{name}\" is required"))
}

/// Finds `target` in the screenshot, or says why there is no position to act on.
pub fn find(decider: &Decider, target: &str, shot: &Shot) -> Result<decisions::Located, String> {
    let answer = decider.ask(&decisions::locate_request(&decider.model, target, shot))?;
    let found = decisions::read_located(&answer, shot)?;
    if let Some(shown) = found.shown.filter(|p| *p < SHOWN_AT_LEAST) {
        return Err(format!(
            "Probably not on screen ({:.0}% likely to be showing): {target}. Nothing was located or clicked. Read the window with get_window_state to see what is there.",
            shown * 100.0
        ));
    }
    Ok(found)
}

/// How likely each statement is true of the screenshot, as one line each.
pub fn check(decider: &Decider, statements: &[String], shot: &Shot) -> Result<Vec<(String, Option<f64>)>, String> {
    let answer = decider.ask(&decisions::check_request(&decider.model, statements, shot))?;
    Ok(statements.iter().cloned().zip(decisions::read_checked(&answer, statements.len())).collect())
}

pub fn verdict(statement: &str, likelihood: Option<f64>) -> String {
    match likelihood {
        Some(p) if p >= YES => format!("Yes ({:.0}%): {statement}", p * 100.0),
        Some(p) if p <= NO => format!("No ({:.0}%): {statement}", p * 100.0),
        Some(p) => format!("Unsure ({:.0}%): {statement} Look at the window yourself before relying on this.", p * 100.0),
        None => format!("Not answered: {statement} Look at the window yourself."),
    }
}

pub fn locate(decider: &Decider, args: &Value, shot: &Shot) -> Result<String, String> {
    let target = text(args, "target")?;
    let found = find(decider, target, shot)?;
    let [left, top, right, bottom] = found.edges;
    let sure = match (found.shown, found.confidence) {
        (Some(shown), _) => format!(" It is {:.0}% likely to be on screen.", shown * 100.0),
        (None, Some(confidence)) => format!(" Confidence {:.0}%; whether it is on screen at all was not answered.", confidence * 100.0),
        (None, None) => " Whether it is on screen at all was not answered: check before relying on this.".to_owned(),
    };
    Ok(format!(
        "x={} y={} in this window's {}x{} screenshot, taken just now (box {left},{top} to {right},{bottom}).{sure} Click it with click(pid, window_id, x, y).",
        found.x, found.y, shot.width, shot.height
    ))
}

pub fn judge(decider: &Decider, args: &Value, shot: &Shot) -> Result<String, String> {
    // Several statements at once: one request, one line back for each.
    let statements: Vec<String> = args["statements"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if !statements.is_empty() {
        return Ok(check(decider, &statements, shot)?.iter().map(|(s, p)| verdict(s, *p)).collect::<Vec<_>>().join("\n"));
    }
    let question = text(args, "question")?;
    let options: Vec<(String, String)> =
        args["options"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned())).collect()).unwrap_or_default();
    let answer = decider.ask(&decisions::judge_request(&decider.model, question, &options, shot))?;
    Ok(match decisions::read_judged(&answer, !options.is_empty())? {
        Judged::Likelihood(p) => format!("{:.0}% likely true: {question}", p * 100.0),
        Judged::Choice { chosen, probabilities } => {
            let spread: Vec<String> = probabilities.iter().map(|(k, p)| format!("{k} {:.0}%", p * 100.0)).collect();
            if spread.is_empty() { format!("{chosen}.") } else { format!("{chosen} ({}).", spread.join(", ")) }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// A PNG header saying 1000x500, as base64, standing in for a screenshot.
    fn picture() -> Shot {
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        png.extend([0, 0, 3, 232, 0, 0, 1, 244, 8, 6, 0, 0, 0, 0]);
        let shot = shot("image/png".into(), base64::engine::general_purpose::STANDARD.encode(png)).unwrap();
        assert_eq!((shot.width, shot.height), (1000, 500));
        shot
    }

    /// Answers one HTTP request with `status` and `body`, and hands back what was asked.
    fn endpoint(status: u16, body: Value) -> (String, std::thread::JoinHandle<(String, Value)>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/v1/decisions", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut sent = vec![0; length];
            reader.read_exact(&mut sent).unwrap();
            let body = body.to_string();
            write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            (head, serde_json::from_slice(&sent).unwrap())
        });
        (url, served)
    }

    fn decider(endpoint: String) -> Decider {
        Decider { model: "typesafe/jev-1.14".into(), key: "sk-test".into(), endpoint }
    }

    #[test]
    fn locating_asks_the_decisions_endpoint_and_returns_pixels() {
        let (url, served) = endpoint(200, json!({"answers": {
            "where": {"type": "box", "box": {"left": 0.4, "right": 0.6, "top": 0.8, "bottom": 0.9}},
            "shown": {"type": "noul", "noul": 0.98}
        }}));
        let said = locate(&decider(url), &json!({"target": "the Skip button"}), &picture()).unwrap();
        assert!(said.starts_with("x=500 y=425 in this window's 1000x500 screenshot"), "{said}");
        assert!(said.contains("98% likely to be on screen"), "{said}");
        let (head, asked) = served.join().unwrap();
        assert!(head.starts_with("POST /api/v1/decisions ") && head.contains("Bearer sk-test"), "{head}");
        assert_eq!((asked["model"].as_str(), asked["questions"]["where"]["type"].as_str()), (Some("typesafe/jev-1.14"), Some("box")));
        assert!(asked["state"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
    }

    #[test]
    fn something_not_on_screen_is_not_given_a_position() {
        let (url, served) = endpoint(200, json!({"answers": {
            "where": {"type": "box", "box": {"left": 0.4, "right": 0.6, "top": 0.8, "bottom": 0.9}},
            "shown": {"type": "noul", "noul": 0.03}
        }}));
        let said = locate(&decider(url), &json!({"target": "the Export menu"}), &picture()).unwrap_err();
        assert!(said.starts_with("Probably not on screen (3% likely") && !said.contains("x="), "{said}");
        served.join().unwrap();
    }

    #[test]
    fn a_model_that_cannot_locate_says_what_it_can_do() {
        let (url, served) = endpoint(400, json!({"error": {"code": 400, "message": "box is not served", "metadata": {"accepted_question_types": ["noul", "choice", "score"]}}}));
        let said = locate(&decider(url), &json!({"target": "the Skip button"}), &picture()).unwrap_err();
        assert_eq!(said, "the decisions endpoint answered 400: box is not served. This decisions model answers only: noul, choice, score.");
        served.join().unwrap();
        assert_eq!(locate(&decider("http://127.0.0.1:1".into()), &json!({}), &picture()).unwrap_err(), "\"target\" is required");
    }

    #[test]
    fn judging_returns_a_likelihood_or_the_option_that_holds() {
        let (url, served) = endpoint(200, json!({"answers": {"ask": {"type": "noul", "noul": 0.91}}}));
        assert_eq!(judge(&decider(url), &json!({"question": "A dialog covers the editor."}), &picture()).unwrap(), "91% likely true: A dialog covers the editor.");
        assert_eq!(served.join().unwrap().1["questions"]["ask"]["type"], "noul");

        let (url, served) = endpoint(200, json!({"answers": {"ask": {"type": "choice", "choice": "editor", "probabilities": {"editor": 0.8, "welcome": 0.2}}}}));
        let args = json!({"question": "Which screen is this?", "options": {"editor": "A note is open.", "welcome": "The welcome tour."}});
        assert_eq!(judge(&decider(url), &args, &picture()).unwrap(), "editor (editor 80%, welcome 20%).");
        assert_eq!(served.join().unwrap().1["questions"]["ask"]["criteria"]["welcome"], "The welcome tour.");
    }

    #[test]
    fn several_statements_are_checked_in_one_request_and_graded() {
        let (url, served) = endpoint(200, json!({"answers": {"s1": {"type": "noul", "noul": 0.97}, "s2": {"type": "noul", "noul": 0.02}, "s3": {"type": "noul", "noul": 0.5}}}));
        let args = json!({"statements": ["The Deliver page is showing.", "A dialog is open.", "The clip is selected."]});
        let said = judge(&decider(url), &args, &picture()).unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines[0], "Yes (97%): The Deliver page is showing.");
        assert_eq!(lines[1], "No (2%): A dialog is open.");
        assert!(lines[2].starts_with("Unsure (50%): The clip is selected."), "{said}");
        assert_eq!(served.join().unwrap().1["questions"].as_object().unwrap().len(), 3);
    }

    #[test]
    fn acting_tools_gain_expect_and_pointing_tools_gain_target() {
        let declared = |name: &str| {
            let mut tool = json!({"name": name, "description": "Does it.", "inputSchema": {"type": "object", "properties": {"pid": {"type": "integer"}}}});
            extend(&mut tool);
            tool
        };
        let click = declared("click");
        assert!(click["inputSchema"]["properties"]["target"].is_object() && click["inputSchema"]["properties"]["expect"].is_object());
        assert!(click["description"].as_str().unwrap().starts_with("Does it. Pass expect"));
        let drag = declared("drag");
        assert!(drag["inputSchema"]["properties"]["from_target"].is_object() && drag["inputSchema"]["properties"]["to_target"].is_object());
        assert!(declared("scroll")["inputSchema"]["properties"]["target"].is_object());
        let typing = declared("type_text");
        assert!(typing["inputSchema"]["properties"]["expect"].is_object() && typing["inputSchema"]["properties"].get("target").is_none());
        let looking = declared("list_windows");
        assert!(looking["inputSchema"]["properties"].get("expect").is_none(), "nothing to check after only looking");
    }

    #[test]
    fn a_drag_takes_described_ends_and_they_never_reach_the_driver() {
        let mut args = json!({"pid": 1, "window_id": 2, "from_target": " the mirror in the tray ", "to_target": "the empty slot", "to_x": 40, "to_y": 50});
        assert_eq!(drag_ends("drag", &mut args), [("from", "the mirror in the tray".to_owned())], "an end given as x,y is not looked for");
        assert_eq!(args, json!({"pid": 1, "window_id": 2, "to_x": 40, "to_y": 50}));
        let mut click = json!({"from_target": "x"});
        assert!(drag_ends("click", &mut click).is_empty() && click == json!({}), "stripped from any tool");
    }

    #[test]
    fn a_drag_can_be_a_start_and_a_distance() {
        let mut args = json!({"from_x": 100, "from_y": 50, "by_x": -20});
        relative_drag("drag", &mut args);
        assert_eq!(args, json!({"from_x": 100, "from_y": 50, "to_x": 80.0, "to_y": 50.0}));
        let mut given = json!({"from_x": 1, "from_y": 1, "to_x": 9, "to_y": 9, "by_x": 5});
        relative_drag("drag", &mut given);
        assert_eq!(given, json!({"from_x": 1, "from_y": 1, "to_x": 9, "to_y": 9}), "an end point given outright wins");
        let mut click = json!({"x": 1, "by_y": 5});
        relative_drag("click", &mut click);
        assert_eq!(click, json!({"x": 1}));
    }

    #[test]
    fn a_nudge_turns_around_the_centre_or_slides() {
        let round = |p: Option<(f64, f64)>| p.map(|(x, y)| (x.round(), y.round()));
        // A knob at 3 o'clock, turned a quarter clockwise, is at 6 o'clock on a screen (y is down).
        assert_eq!(round(nudged(Motion::Turn, "clockwise", 90.0, (150.0, 100.0), Some((100.0, 100.0)))), Some((100.0, 150.0)));
        assert_eq!(round(nudged(Motion::Turn, "anticlockwise", 90.0, (150.0, 100.0), Some((100.0, 100.0)))), Some((100.0, 50.0)));
        assert_eq!(nudged(Motion::Turn, "clockwise", 10.0, (1.0, 1.0), None), None, "a turn needs its centre");
        assert_eq!(nudged(Motion::Slide, "up", 8.0, (10.0, 10.0), None), Some((10.0, 2.0)));
        assert_eq!(nudged(Motion::Slide, "clockwise", 8.0, (10.0, 10.0), None), None);
        let offered = Motion::Turn.choices("the knob", "The beam hits the pot.");
        assert_eq!(offered.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["clockwise", "anticlockwise"]);
        assert!(offered[0].when.contains("Turning the knob clockwise") && offered[0].when.ends_with("The beam hits the pot."));
        assert!(workmate_core::approval::COMPUTER_ACT.contains(&"adjust") && adjust_declaration()["name"] == "adjust");
    }

    #[test]
    fn only_real_actions_can_be_moves() {
        let ok = moves(&json!({"moves": [{"name": "turn", "when": "The fan misses the pot.", "tool": "drag", "args": {"from_target": "the knob", "by_x": 8}}]})).unwrap();
        assert_eq!((ok[0].name.as_str(), ok[0].tool.as_str(), &ok[0].args["by_x"]), ("turn", "drag", &json!(8)));
        for bad in [json!([]), json!([{"name": "a", "when": "w", "tool": "operate"}]), json!([{"name": "a", "when": "w", "tool": "get_window_state"}]), json!([{"name": "stuck", "when": "w", "tool": "click"}]), json!([{"name": "a", "tool": "click"}])] {
            assert!(moves(&json!({"moves": bad})).is_err(), "{bad}");
        }
        let declared = operate_declaration();
        let offered = declared["inputSchema"]["properties"]["moves"]["items"]["properties"]["tool"]["enum"].as_array().unwrap();
        assert!(offered.contains(&json!("drag")) && !offered.contains(&json!("operate")));
        assert!(workmate_core::approval::COMPUTER_ACT.contains(&"operate"), "the loop is approved as an action");
    }

    #[test]
    fn a_step_returns_the_move_the_decisions_model_picks() {
        let (url, served) = endpoint(200, json!({"answers": {"done": {"type": "noul", "noul": 0.1}, "move": {"type": "choice", "choice": "turn", "probabilities": {"turn": 0.9, "stuck": 0.1}}}}));
        let offered = moves(&json!({"moves": [{"name": "turn", "when": "The fan misses the pot.", "tool": "drag"}]})).unwrap();
        let looked = step(&decider(url), "Every pot is lit.", &offered, &[], &[], &picture()).unwrap();
        assert_eq!((looked.done, looked.chosen.as_str(), looked.sure), (Some(0.1), "turn", Some(0.9)));
        assert_eq!(served.join().unwrap().1["questions"]["move"]["criteria"]["turn"], "The fan misses the pot.");
    }

    #[test]
    fn the_picked_move_is_aimed_from_the_same_look() {
        let offered = moves(&json!({"moves": [
            {"name": "turn", "when": "w", "tool": "drag", "args": {"from_target": "the knob", "by_x": 8}},
            {"name": "place", "when": "w", "tool": "drag", "args": {"from_target": "the mirror in the tray", "to_x": 500, "to_y": 400}},
            {"name": "press", "when": "w", "tool": "click", "args": {"target": "the knob"}}
        ]})).unwrap();
        let things = targets(&offered);
        assert_eq!(things, ["the knob", "the mirror in the tray"]);
        assert_eq!(aimed(&offered[0], &things, &[Some((10, 20)), None]), json!({"from_x": 10, "from_y": 20, "by_x": 8}));
        assert_eq!(aimed(&offered[1], &things, &[Some((10, 20)), None]), json!({"from_target": "the mirror in the tray", "to_x": 500, "to_y": 400}), "not found: left for a look of its own");
        assert_eq!(aimed(&offered[2], &things, &[Some((10, 20)), None]), json!({"x": 10, "y": 20}));
    }

    #[test]
    fn acting_tools_say_their_answer_shows_the_window() {
        let mut click = json!({"name": "click", "description": "Clicks."});
        describe(&mut click);
        assert!(click["description"].as_str().unwrap().contains("picture of the window taken after the action"));
        let mut read = json!({"name": "get_window_state", "description": "Reads."});
        describe(&mut read);
        assert_eq!(read["description"], "Reads.");
    }

    #[test]
    fn the_tools_are_declared_and_known_to_the_policy() {
        let declared: Vec<String> = declarations().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
        assert_eq!(declared, TOOLS);
        assert!(TOOLS.iter().all(|t| workmate_core::approval::COMPUTER_OBSERVE.contains(t)));
    }
}
