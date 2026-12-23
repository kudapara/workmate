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
pub const POINT_TOOLS: &[&str] = &["click", "double_click", "right_click"];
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

/// Adds what the decisions model makes possible to one of the driver's own tool declarations:
/// `expect` on anything that acts, and `target` on anything that takes a point.
pub fn extend(tool: &mut Value) {
    let name = tool["name"].as_str().unwrap_or("").to_owned();
    if !workmate_core::approval::COMPUTER_ACT.contains(&name.as_str()) {
        return;
    }
    let Some(properties) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) else { return };
    properties.insert("expect".into(), json!({"type": "string", "description": "What should be true of the window once this has worked, for example: The Save dialog is open. It is checked on a fresh screenshot after the action and the likelihood comes back in the result, so you need not read the window to confirm. Needs pid and window_id."}));
    let mut note = " Pass expect to have the outcome checked for you.".to_owned();
    if POINT_TOOLS.contains(&name.as_str()) {
        properties.insert("target".into(), json!({"type": "string", "description": "Instead of x,y: a description of what to click, precise enough to be the only match, for example: the Add to Render Queue button. It is found on a fresh screenshot and clicked in one step. Needs pid and window_id. Prefer an element_token when the control has one."}));
        note.push_str(" Pass target (with pid and window_id) instead of x,y to click something by description.");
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
        let typing = declared("type_text");
        assert!(typing["inputSchema"]["properties"]["expect"].is_object() && typing["inputSchema"]["properties"].get("target").is_none());
        let looking = declared("list_windows");
        assert!(looking["inputSchema"]["properties"].get("expect").is_none(), "nothing to check after only looking");
    }

    #[test]
    fn the_tools_are_declared_and_known_to_the_policy() {
        let declared: Vec<String> = declarations().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
        assert_eq!(declared, TOOLS);
        assert!(TOOLS.iter().all(|t| workmate_core::approval::COMPUTER_OBSERVE.contains(t)));
    }
}
