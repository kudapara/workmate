//! The test set for working on a screen: whole calls, run against a made-up app, each ending
//! on a check of **what the app's state became**, never on what a tool or a model said about it.
//!
//! The app (`App`) is a small window with a search field, buttons, a switch and a password
//! field. It answers the same driver tools the real desktops do (`get_window_state` with its
//! rows and pictures, `verify_state`, `click`, `type_text`), so everything above the driver
//! runs as it does for real, on any system, with no desktop and no network. The decisions
//! model is a stand-in on a local port that answers from a script, so a case can have it say
//! "done" when it is not and check that the app's state, not its word, ends the work.
//!
//! What the cases guard, each written from a way a screen agent goes wrong:
//!
//! - text that never landed, reported as typed;
//! - a press that did nothing, taken for a step forward and repeated;
//! - a point guessed in a picture when the control has a name;
//! - a name two controls share, guessed between;
//! - a goal judged done from a picture one step early (a false done);
//! - a fixed wait that is too short for a page that loads and too long for a button.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::*;
use crate::driver::Picture;

const PID: u64 = 4242;
const WINDOW: u64 = 7;
const SIZE: (u32, u32) = (800, 400);

/// One control of the app: index, role (spelled the way one of the three desktops spells it),
/// label, and where it is in the window.
const CONTROLS: &[(u64, &str, &str, [u32; 4])] = &[
    (1, "AXTextField", "Search", [20, 20, 300, 30]),
    (2, "push button", "Search", [340, 20, 100, 30]),
    (3, "Text", "Results", [20, 80, 400, 30]),
    (4, "AXSwitch", "Dark mode", [20, 140, 60, 30]),
    (5, "Button", "Archive", [20, 200, 100, 30]),
    (6, "Button", "Archive", [140, 200, 100, 30]),
    (7, "AXButton", "Delete…", [260, 200, 100, 30]),
    (8, "AXButton", "Dead", [380, 200, 100, 30]),
    (9, "AXSecureTextField", "Password", [20, 260, 200, 30]),
];

#[derive(Default)]
struct State {
    query: String,
    password: String,
    focus: Option<u64>,
    /// The results line, and when it shows (a page that takes time to load).
    results: Option<(String, Instant)>,
    dark: bool,
    archived: u32,
    /// The newest read of the controls: tokens of older reads are refused, as the driver does.
    snapshot: u32,
    /// Every call the driver was sent, in order.
    calls: Vec<(String, Value)>,
    // How this app misbehaves, set by a case.
    /// Typing is accepted and goes nowhere.
    typing_is_lost: bool,
    /// How long a search takes to show its results.
    loads_for: Duration,
    /// A spinner that never stops.
    spinner: bool,
    /// Until then, something moves across the window on every look.
    restless_until: Option<Instant>,
}

struct App {
    state: Mutex<State>,
    /// Pictures taken so far: what plays in the window moves on with every look, so two looks
    /// in a row never show it the same.
    looks: AtomicUsize,
}

impl App {
    fn new(set: impl FnOnce(&mut State)) -> Arc<App> {
        let mut state = State::default();
        set(&mut state);
        Arc::new(App {
            state: Mutex::new(state),
            looks: AtomicUsize::new(0),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn calls(&self, name: &str) -> Vec<Value> {
        self.state()
            .calls
            .iter()
            .filter(|(called, _)| called == name)
            .map(|(_, args)| args.clone())
            .collect()
    }

    fn value(state: &State, index: u64) -> Option<String> {
        match index {
            1 => Some(state.query.clone()),
            3 => Some(
                state
                    .results
                    .as_ref()
                    .filter(|(_, at)| Instant::now() >= *at)
                    .map(|(text, _)| text.clone())
                    .unwrap_or_default(),
            ),
            4 => Some(u8::from(state.dark).to_string()),
            _ => None,
        }
    }

    fn rows(state: &State) -> Vec<Value> {
        let mut rows =
            vec![json!({"element_index": 0, "role": "AXWindow", "label": "Directory", "depth": 0})];
        for (index, role, label, frame) in CONTROLS {
            let mut row = json!({"element_index": index, "role": role, "label": label, "depth": 1, "parent_index": 0,
                "screenshot_frame": {"x": frame[0], "y": frame[1], "w": frame[2], "h": frame[3]}});
            if *index == 7 {
                row["enabled"] = json!(false);
            }
            // A password field's value is never published, as on the real desktops.
            if let Some(value) = App::value(state, *index) {
                row["value"] = json!(value);
            }
            rows.push(row);
        }
        rows
    }

    /// The window as a picture, `side` pixels on its longest side (or full size).
    fn picture(&self, state: &State, side: Option<u64>) -> Picture {
        let scale = side
            .filter(|side| *side > 0 && *side < u64::from(SIZE.0))
            .map(|side| side as f64 / f64::from(SIZE.0))
            .unwrap_or(1.0);
        let (w, h) = (
            (f64::from(SIZE.0) * scale) as u32,
            (f64::from(SIZE.1) * scale) as u32,
        );
        let mut picture =
            image::GrayImage::from_pixel(w, h, image::Luma([if state.dark { 40 } else { 235 }]));
        let mut fill = |rect: [u32; 4], level: u8| {
            let px = |v: u32| (f64::from(v) * scale) as u32;
            for y in px(rect[1])..px(rect[1] + rect[3]).min(h) {
                for x in px(rect[0])..px(rect[0] + rect[2]).min(w) {
                    picture.put_pixel(x, y, image::Luma([level]));
                }
            }
        };
        let text = |text: &str| 200 - (text.len() as u8 % 8) * 14;
        for (index, _, _, rect) in CONTROLS {
            let level = match index {
                1 => text(&state.query) - if state.focus == Some(1) { 20 } else { 0 },
                3 => match App::value(state, 3).filter(|v| !v.is_empty()) {
                    Some(_) => 90,
                    None => continue,
                },
                4 => {
                    if state.dark {
                        70
                    } else {
                        180
                    }
                }
                9 => text(&state.password) - if state.focus == Some(9) { 20 } else { 0 },
                7 => 210,
                _ => 150,
            };
            fill(*rect, level);
        }
        let look = self.looks.fetch_add(1, Ordering::SeqCst) as u32;
        if state.spinner {
            fill([700, 300, 40, 40], if look % 2 == 0 { 60 } else { 200 });
        }
        if state
            .restless_until
            .is_some_and(|until| Instant::now() < until)
        {
            fill([40 + (look % 18) * 40, 330, 30, 30], 100);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageLuma8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        Picture {
            mime: "image/png".into(),
            base64: base64::engine::general_purpose::STANDARD.encode(png),
        }
    }

    /// The control a call is aimed at: by token (of the newest read only) or by point.
    fn aimed_at(state: &State, args: &Value) -> Result<Option<u64>, String> {
        if let Some(token) = args["element_token"].as_str() {
            let (snapshot, index) = token.split_once(':').ok_or("malformed element_token")?;
            if snapshot != format!("s{}", state.snapshot) {
                return Err(format!(
                    "stale element_token {token}: read the window again"
                ));
            }
            return Ok(index.parse().ok());
        }
        let (Some(x), Some(y)) = (args["x"].as_f64(), args["y"].as_f64()) else {
            return Ok(None);
        };
        Ok(CONTROLS
            .iter()
            .find(|(_, _, _, r)| {
                x >= f64::from(r[0])
                    && x < f64::from(r[0] + r[2])
                    && y >= f64::from(r[1])
                    && y < f64::from(r[1] + r[3])
            })
            .map(|(index, ..)| *index))
    }

    fn press(state: &mut State, index: Option<u64>) {
        match index {
            Some(1) => state.focus = Some(1),
            Some(9) => state.focus = Some(9),
            Some(2) => {
                state.results = Some((
                    format!("Results for {}", state.query),
                    Instant::now() + state.loads_for,
                ))
            }
            Some(4) => state.dark = !state.dark,
            Some(5 | 6) => state.archived += 1,
            // Disabled, dead, or nothing there.
            _ => {}
        }
    }

    fn verify(state: &State, args: &Value) -> Value {
        let plain_role = |raw: &str| controls::role(raw);
        let rows = App::rows(state);
        let outcomes: Vec<Value> = args["expect"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, predicate)| {
                let element = &predicate["element"];
                let matches: Vec<&Value> = rows
                    .iter()
                    .filter(|row| element["selector"]["label_contains"].as_str().is_none_or(|part| row["label"].as_str().unwrap().to_lowercase().contains(&part.to_lowercase())))
                    .filter(|row| element["selector"]["role"].as_str().is_none_or(|role| plain_role(row["role"].as_str().unwrap()) == plain_role(role)))
                    .collect();
                let (status, reason, seen) = match matches.as_slice() {
                    [] => ("unknown", Some("observation_unavailable"), None),
                    [row] => {
                        let enabled = row["enabled"].as_bool() != Some(false);
                        let holds = element["value_equals"].as_str().is_none_or(|value| row["value"].as_str() == Some(value)) && element["enabled"].as_bool().is_none_or(|wanted| wanted == enabled);
                        (if holds { "satisfied" } else { "unsatisfied" }, None, Some(json!({"role": row["role"], "label": row["label"], "value": row["value"], "enabled": enabled}).to_string()))
                    }
                    _ => ("unknown", Some("multi_match"), None),
                };
                json!({"index": index, "status": status, "unknown_reason": reason, "observed_json": seen})
            })
            .collect();
        let all = |status: &str| outcomes.iter().all(|o| o["status"] == status);
        let any = |status: &str| outcomes.iter().any(|o| o["status"] == status);
        json!({"status": if all("satisfied") { "satisfied" } else if any("unsatisfied") { "unsatisfied" } else { "unknown" }, "stable": true, "elapsed_ms": 0, "samples": 1, "predicates": outcomes})
    }
}

/// The app behind the driver's tools.
struct Screen(Arc<App>);

impl Driver for Screen {
    fn tools(&self) -> Result<Vec<Value>, String> {
        Ok(["list_windows", "get_window_state", "verify_state", "click", "type_text", "press_key", "scroll", "drag", "run_script"]
            .iter()
            .map(|name| json!({"name": name, "description": format!("The driver's {name}."), "inputSchema": {"type": "object", "properties": {"pid": {"type": "integer"}}}}))
            .collect())
    }

    fn ask(&self, name: &str, _args: &Value) -> Result<Reply, String> {
        Ok(match name {
            // No stacking order is reported, so nobody is taken to be in the window's way.
            "list_windows" => Reply {
                structured: Some(
                    json!({"windows": [{"pid": PID, "window_id": WINDOW, "z_index": null}]}),
                ),
                ..Reply::said("Directory")
            },
            _ => Reply::said("Accessibility: granted"),
        })
    }

    fn act(&self, name: &str, args: &Value) -> Result<Reply, String> {
        let mut state = self.0.state();
        state.calls.push((name.to_owned(), args.clone()));
        Ok(match name {
            "get_window_state" => {
                let mut reply = Reply::said("window_id=7 pid=4242");
                if args["include_accessibility_tree"].as_bool() != Some(false) {
                    state.snapshot += 1;
                    let query = args["query"].as_str().map(str::to_lowercase);
                    let rows: Vec<Value> = App::rows(&state)
                        .into_iter()
                        .filter(|row| {
                            query.as_ref().is_none_or(|q| {
                                row["element_index"] == 0
                                    || row["label"].as_str().unwrap().to_lowercase().contains(q)
                            })
                        })
                        .collect();
                    let mut structured = json!({"window_id": WINDOW, "pid": PID, "snapshot_id": format!("s{}", state.snapshot), "elements_complete": true});
                    if matches!(args["tree_format"].as_str(), Some("elements" | "both")) {
                        structured["elements"] = json!(rows);
                    }
                    reply.text.push_str(
                        &rows
                            .iter()
                            .map(|row| {
                                format!(
                                    "\n- [{}] {} \"{}\"",
                                    row["element_index"],
                                    row["role"].as_str().unwrap(),
                                    row["label"].as_str().unwrap()
                                )
                            })
                            .collect::<String>(),
                    );
                    reply.structured = Some(structured);
                }
                if args["include_screenshot"].as_bool() != Some(false) {
                    reply
                        .images
                        .push(self.0.picture(&state, args["max_image_dimension"].as_u64()));
                }
                reply
            }
            "verify_state" => Reply {
                structured: Some(App::verify(&state, args)),
                ..Reply::said("verified")
            },
            "click" => match App::aimed_at(&state, args) {
                Ok(index) => {
                    App::press(&mut state, index.filter(|index| *index != 7));
                    Reply::said("Clicked.")
                }
                Err(why) => Reply::refused(why),
            },
            "type_text" => match App::aimed_at(&state, args) {
                Ok(index) => {
                    let field = index.or(state.focus);
                    let text = args["text"].as_str().unwrap_or_default().to_owned();
                    if !state.typing_is_lost {
                        match field {
                            Some(1) => state.query.push_str(&text),
                            Some(9) => state.password.push_str(&text),
                            _ => {}
                        }
                    }
                    Reply::said("Typed.")
                }
                Err(why) => Reply::refused(why),
            },
            _ => Reply::refused(format!("the made-up app has no {name}")),
        })
    }
}

/// A stand-in decisions endpoint: answers every request from `script`, which is given the
/// request and how many came before it.
struct Model {
    endpoint: String,
    asked: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn scripted(script: impl Fn(&Value, usize) -> Value + Send + 'static) -> Model {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/api/v1/decisions", listener.local_addr().unwrap());
        let (asked, requests) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(Mutex::new(Vec::new())),
        );
        let (count, kept) = (asked.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                let request: Value = serde_json::from_slice(&sent).unwrap();
                let body = script(&request, count.fetch_add(1, Ordering::SeqCst)).to_string();
                kept.lock().unwrap().push(request);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Model {
            endpoint,
            asked,
            requests,
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn decider(&self) -> Decider {
        Decider {
            model: "typesafe/jev-1.14".into(),
            key: "sk-test".into(),
            endpoint: self.endpoint.clone(),
        }
    }
}

/// One answer of the operating loop's question: how likely the goal is reached, and the move.
fn step(done: f64, chosen: &str) -> Value {
    json!({"answers": {"done": {"type": "noul", "noul": done}, "move": {"type": "choice", "choice": chosen}}})
}

/// Cases share the process-wide "stop" state with the tests that set it, so they take turns.
pub(crate) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Case {
    app: Arc<App>,
    computer: Computer,
    steps: Arc<Mutex<Vec<Value>>>,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Case {
    fn new(model: Option<&Model>, set: impl FnOnce(&mut State)) -> Case {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let app = App::new(set);
        let steps = Arc::new(Mutex::new(Vec::new()));
        let mut computer = Computer::around(
            Box::new(Screen(app.clone())),
            model.map(Model::decider),
            StepLog::Memory(steps.clone()),
        );
        // The same watching as for real, on a clock a test can afford.
        computer.pace = settle::Pace {
            every: Duration::from_millis(8),
            react: Duration::from_millis(90),
            limit: Duration::from_millis(700),
            still: 2,
        };
        Case {
            app,
            computer,
            steps,
            _turn: turn,
        }
    }

    /// Makes one call on the app's window and returns what the model would be told.
    fn call(&self, name: &str, mut args: Value) -> (String, bool, usize) {
        args["pid"] = json!(PID);
        if args.get("window_id").is_none() {
            args["window_id"] = json!(WINDOW);
        }
        let result = self.computer.call(name, &args);
        let content = result["content"].as_array().unwrap();
        (
            content[0]["text"].as_str().unwrap().to_owned(),
            result["isError"] == true,
            content.iter().filter(|c| c["type"] == "image").count(),
        )
    }

    fn step(&self, tool: &str) -> Value {
        self.steps
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|step| step["tool"] == tool)
            .cloned()
            .unwrap_or_else(|| panic!("no {tool} step was timed"))
    }
}

#[test]
fn text_typed_into_a_named_field_lands_and_is_read_back_from_the_field() {
    let case = Case::new(None, |_| {});
    let (said, failed, pictures) = case.call(
        "type_text",
        json!({"target": "the Search field", "text": "Jev"}),
    );
    assert_eq!(case.app.state().query, "Jev", "{said}");
    assert!(
        !failed && said.contains("Read back: \"Search\" now holds the text."),
        "{said}"
    );
    assert_eq!(pictures, 1, "the window afterwards is attached");
    // It went to the control itself, in the one way the driver takes a control: by its token.
    let sent = &case.app.calls("type_text")[0];
    assert!(
        sent["element_token"].is_string()
            && sent.get("x").is_none()
            && sent.get("target").is_none()
            && sent.get("window_id").is_none(),
        "{sent}"
    );
}

#[test]
fn text_that_does_not_land_is_never_reported_as_typed() {
    let case = Case::new(None, |app| app.typing_is_lost = true);
    let (said, _, _) = case.call(
        "type_text",
        json!({"target": "the Search field", "text": "Jev"}),
    );
    assert_eq!(case.app.state().query, "", "the app took nothing");
    assert!(
        said.contains(
            "Read back: \"Search\" is empty, not the text that was typed. It did not land"
        ),
        "{said}"
    );
    assert!(!said.contains("now holds the text"), "{said}");
}

#[test]
fn a_field_named_by_the_token_of_an_earlier_read_is_read_back_too() {
    let case = Case::new(None, |_| {});
    let (read, _, _) = case.call("get_window_state", json!({}));
    assert!(
        read.contains("[1] AXTextField \"Search\""),
        "the model is sent the tree as text, as before: {read}"
    );
    assert_eq!(
        case.app.calls("get_window_state")[0]["tree_format"],
        "both",
        "and the rows are kept to know what a token names"
    );
    // An action on a token carries no window of its own.
    let result = case.computer.call(
        "type_text",
        &json!({"pid": PID, "element_token": "s1:1", "text": "Jev"}),
    );
    let said = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(case.app.state().query, "Jev");
    assert!(
        result["isError"] == false && said.contains("Read back: \"Search\" now holds the text."),
        "{said}"
    );
}

#[test]
fn a_password_is_typed_and_never_read_back_or_quoted() {
    let case = Case::new(None, |_| {});
    let (said, failed, _) = case.call(
        "type_text",
        json!({"target": "the Password field", "text": "hunter2"}),
    );
    assert_eq!(case.app.state().password, "hunter2");
    assert!(
        !failed
            && said.contains("Typed into a password field, which is never read back.")
            && !said.contains("hunter2"),
        "{said}"
    );
    assert!(
        case.app.calls("verify_state").is_empty(),
        "the field was not read"
    );
    let step = case.step("type_text");
    assert!(
        !step.to_string().contains("hunter2") && !step.to_string().contains("Password"),
        "the step log holds times, not text: {step}"
    );
}

#[test]
fn a_press_that_does_nothing_is_said_to_have_done_nothing() {
    let case = Case::new(None, |_| {});
    let (said, failed, _) = case.call("click", json!({"target": "Dead"}));
    assert!(
        !failed && said.contains("Nothing in the window changed after this"),
        "{said}"
    );
    assert_eq!(case.step("click")["changed"], false);
    // A press that works is not accused of it.
    let (said, _, _) = case.call("click", json!({"target": "the Dark mode switch"}));
    assert!(
        case.app.state().dark && !said.contains("Nothing in the window changed"),
        "{said}"
    );
    assert_eq!(case.step("click")["changed"], true);
}

#[test]
fn a_name_that_two_controls_share_is_not_guessed_and_a_disabled_control_is_not_pressed() {
    let case = Case::new(None, |_| {});
    let (said, failed, _) = case.call("click", json!({"target": "the Archive button"}));
    assert!(
        failed && said.contains("2 controls are named \"Archive\""),
        "{said}"
    );
    let (said, failed, _) = case.call("click", json!({"target": "Delete"}));
    assert!(
        failed && said.contains("\"Delete\" is in the window but disabled"),
        "{said}"
    );
    let (said, failed, _) = case.call("click", json!({"target": "the round thing in the corner"}));
    assert!(
        failed && said.contains("Without a decisions model a target must be the name of a control"),
        "{said}"
    );
    assert!(
        case.app.calls("click").is_empty() && case.app.state().archived == 0,
        "nothing was pressed on a guess"
    );
}

#[test]
fn a_named_control_is_pressed_without_asking_a_model_where_it_is() {
    // The model chooses the move and is never asked where the switch is: it would say the
    // bottom right corner, where nothing is.
    let model = Model::scripted(|_, _| {
        let mut answer = step(0.1, "flip");
        answer["answers"]["t0"] =
            json!({"type": "box", "box": {"left": 0.9, "right": 0.95, "top": 0.9, "bottom": 0.95}});
        answer
    });
    let case = Case::new(Some(&model), |_| {});
    // `operate` is how a model with a decisions model clicks; one move, one step.
    let (said, failed, _) = case.call("operate", json!({"goal": "Dark mode is on.", "max_steps": 1, "expect_control": {"name": "Dark mode", "value": "1"},
        "moves": [{"name": "flip", "when": "The Dark mode switch is off.", "tool": "click", "args": {"target": "the Dark mode switch"}}]}));
    assert!(case.app.state().dark, "{said}");
    assert!(
        !failed
            && said.starts_with(
                "Done, confirmed by the window's controls: \"Dark mode\" reads \"1\"."
            ),
        "{said}"
    );
    let click = &case.app.calls("click")[0];
    assert!(
        click["element_token"].is_string() && click.get("x").is_none(),
        "the switch itself, not a point: {click}"
    );
}

#[test]
fn a_picture_that_looks_finished_does_not_end_the_work_when_the_control_says_otherwise() {
    // The decisions model is wrong the way picture judges are wrong about settings: it says
    // the goal is reached, at 97%, before anything has been done.
    let model = Model::scripted(|_, _| step(0.97, "flip"));
    let case = Case::new(Some(&model), |_| {});
    let (said, _, _) = case.call("operate", json!({"goal": "Dark mode is on.", "expect_control": {"name": "Dark mode", "value": "1"},
        "moves": [{"name": "flip", "when": "The Dark mode switch is off.", "tool": "click", "args": {"target": "the Dark mode switch"}}]}));
    assert!(
        case.app.state().dark,
        "the switch was really set, whatever the picture looked like: {said}"
    );
    assert!(
        said.starts_with("Done, confirmed by the window's controls"),
        "{said}"
    );
    assert_eq!(
        model.asked(),
        1,
        "the control's own value ended it, with no second opinion asked"
    );

    // The same wrong model without the proof is the false done this guards against.
    drop(case);
    let case = Case::new(Some(&model), |_| {});
    let (said, _, _) = case.call("operate", json!({"goal": "Dark mode is on.", "moves": [{"name": "flip", "when": "The Dark mode switch is off.", "tool": "click", "args": {"target": "the Dark mode switch"}}]}));
    assert!(
        said.starts_with("Done (97% sure)") && !case.app.state().dark,
        "{said}"
    );
}

#[test]
fn a_goal_the_controls_already_show_is_done_without_a_look_or_a_model() {
    let model = Model::scripted(|_, _| step(0.0, "flip"));
    let case = Case::new(Some(&model), |app| app.dark = true);
    let (said, _, _) = case.call("operate", json!({"goal": "Dark mode is on.", "expect_control": {"name": "Dark mode", "value": "1"},
        "moves": [{"name": "flip", "when": "The Dark mode switch is off.", "tool": "click", "args": {"target": "the Dark mode switch"}}]}));
    assert!(
        said.starts_with("Done, confirmed by the window's controls")
            && said.contains("No moves were made."),
        "{said}"
    );
    assert!(
        case.app.state().dark && case.app.calls("click").is_empty() && model.asked() == 0,
        "it was left as it was"
    );
}

#[test]
fn moves_that_change_nothing_are_told_to_the_model_and_end_the_loop() {
    let model = Model::scripted(|_, _| step(0.05, "poke"));
    let case = Case::new(Some(&model), |_| {});
    let (said, _, _) = case.call("operate", json!({"goal": "The results are showing.", "moves": [{"name": "poke", "when": "Always.", "tool": "click", "args": {"target": "Dead"}}]}));
    assert!(
        said.starts_with("Handed back: 3 moves in a row changed nothing in the window."),
        "{said}"
    );
    assert_eq!(
        case.app.calls("click").len(),
        3,
        "not all twelve it was allowed"
    );
    // The second time it was asked, the model was told what the first press did.
    let second = model.requests.lock().unwrap()[1]["state"][0]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        second.contains("1. poke DID NOTHING (the window did not change)"),
        "{second}"
    );
    assert!(case.app.state().results.is_none());
}

#[test]
fn done_seen_while_the_window_is_still_changing_is_looked_at_again_once_it_has_stopped() {
    // Not done before the press; done on every look after it.
    let model = Model::scripted(|_, asked| step(if asked == 0 { 0.1 } else { 0.97 }, "search"));
    let case = Case::new(Some(&model), |app| app.query = "Jev".into());
    // The press sets the whole window moving for longer than a wait may last.
    case.app.state().restless_until = Some(Instant::now() + Duration::from_millis(1100));
    let (said, _, _) = case.call("operate", json!({"goal": "Results for Jev are showing.", "moves": [{"name": "search", "when": "No results are showing.", "tool": "click", "args": {"target": "the Search button"}}]}));
    assert!(said.starts_with("Done (97% sure)"), "{said}");
    assert_eq!(case.app.calls("click").len(), 1);
    assert_eq!(
        model.asked(),
        3,
        "before the press, on the window mid-change, and once more when it was still"
    );
    assert!(
        case.app
            .state()
            .results
            .as_ref()
            .is_some_and(|(text, _)| text == "Results for Jev")
    );
}

#[test]
fn the_wait_after_an_action_lasts_as_long_as_the_window_takes_and_no_longer() {
    // A page that takes a while: the wait outlasts it, and the outcome is read from the app.
    let case = Case::new(None, |app| {
        app.query = "Jev".into();
        app.loads_for = Duration::from_millis(60);
    });
    let (said, failed, pictures) = case.call("click", json!({"target": "the Search button", "expect_control": {"name": "Results", "value": "Results for Jev"}}));
    assert!(
        !failed
            && said.contains(
                "Confirmed by the window's controls: \"Results\" reads \"Results for Jev\"."
            ),
        "{said}"
    );
    assert_eq!(pictures, 0, "proof from the app itself needs no picture");
    let slow = case.step("click");
    assert!(
        slow["ms"]["settle"].as_u64().unwrap() >= 60
            && slow["changed"] == true
            && slow["settled"] == true,
        "{slow}"
    );

    // A switch that answers at once: the wait is a fraction of the 700 ms it always used to be.
    drop(case);
    let case = Case::new(None, |_| {});
    case.call("click", json!({"target": "the Dark mode switch"}));
    let quick = case.step("click");
    assert!(
        quick["ms"]["settle"].as_u64().unwrap() < 350 && quick["changed"] == true,
        "{quick}"
    );
    assert!(case.app.state().dark);

    // What was expected and is not so is said with what the control reads instead.
    let (said, _, pictures) = case.call(
        "click",
        json!({"target": "Dead", "expect_control": {"name": "Dark mode", "value": "0"}}),
    );
    assert!(
        said.contains("Not so: \"Dark mode\" reads \"0\". The control reads \"1\""),
        "{said}"
    );
    assert_eq!(pictures, 1, "and the picture is attached to look at");
}

#[test]
fn something_playing_in_the_window_is_not_taken_for_the_app_reacting() {
    let case = Case::new(None, |app| app.spinner = true);
    // The first wait learns that the spinner is a spinner.
    case.call("click", json!({"target": "Dead"}));
    let (said, _, _) = case.call("click", json!({"target": "Dead"}));
    assert!(
        said.contains("Nothing in the window changed after this")
            && !said.contains("still changing"),
        "{said}"
    );
    let step = case.step("click");
    assert!(
        step["settled"] == true && step["ms"]["settle"].as_u64().unwrap() < 600,
        "it did not wait the spinner out: {step}"
    );
    // And a real change next to it still counts.
    let (said, _, _) = case.call("click", json!({"target": "the Dark mode switch"}));
    assert!(
        case.app.state().dark && !said.contains("Nothing in the window changed"),
        "{said}"
    );
}

#[test]
fn waiting_for_a_state_asks_the_model_again_only_when_the_window_has_changed() {
    let model = Model::scripted(
        |_, asked| json!({"answers": {"s1": {"type": "noul", "noul": if asked == 0 { 0.05 } else { 0.98 }}}}),
    );
    let case = Case::new(Some(&model), |app| {
        app.query = "Jev".into();
        app.loads_for = Duration::from_millis(500);
    });
    App::press(&mut case.app.state(), Some(2));
    let started = Instant::now();
    let (said, failed, _) = case.call(
        "wait_until",
        json!({"statement": "Results for Jev are showing.", "timeout_seconds": 10}),
    );
    assert!(!failed && said.starts_with("Yes (98%)"), "{said}");
    assert_eq!(
        model.asked(),
        2,
        "once at the start and once when the window changed, not on a timer"
    );
    assert!(
        started.elapsed() < Duration::from_millis(1400),
        "the change was noticed within a look or two: {:?}",
        started.elapsed()
    );
}

#[test]
fn every_step_is_timed_link_by_link() {
    let case = Case::new(None, |_| {});
    case.call("get_window_state", json!({}));
    case.call("click", json!({"target": "the Dark mode switch"}));
    let (read, click) = (case.step("get_window_state"), case.step("click"));
    assert!(
        read["ms"]["look"].is_u64() && read["outcome"] == "ok",
        "{read}"
    );
    for link in ["find", "look", "act", "settle", "check"] {
        assert!(click["ms"][link].is_u64(), "{link} is missing from {click}");
    }
    assert!(click["total_ms"].as_u64().unwrap() >= click["ms"]["settle"].as_u64().unwrap());
    let table = steps::summary(
        &case
            .steps
            .lock()
            .unwrap()
            .iter()
            .map(|step| step.to_string() + "\n")
            .collect::<String>(),
    );
    assert!(
        table.lines().any(|line| line.starts_with("click"))
            && table
                .lines()
                .any(|line| line.starts_with("get_window_state")),
        "{table}"
    );
}

#[test]
fn acting_by_name_and_checking_a_control_are_offered_with_or_without_a_decisions_model() {
    let case = Case::new(None, |_| {});
    let tools = case.computer.tools().unwrap();
    let tool = |name: &str| {
        tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not offered"))
            .clone()
    };
    for name in ["click", "type_text"] {
        let properties = &tool(name)["inputSchema"]["properties"];
        assert!(
            properties["target"]["description"]
                .as_str()
                .unwrap()
                .contains("Without a decisions model it must be such a name"),
            "{name}"
        );
        assert!(properties["expect_control"].is_object(), "{name}");
    }
    assert!(
        tool("scroll")["inputSchema"]["properties"]
            .get("target")
            .is_none(),
        "a scroll takes a point, and only a model finds one"
    );
    assert!(
        !tools
            .iter()
            .any(|t| t["name"] == "run_script" || t["name"] == "operate")
    );

    let model = Model::scripted(|_, _| json!({}));
    drop(case);
    let case = Case::new(Some(&model), |_| {});
    let tools = case.computer.tools().unwrap();
    let operate = tools.iter().find(|t| t["name"] == "operate").unwrap();
    assert!(operate["inputSchema"]["properties"]["expect_control"].is_object());
    assert!(
        !tools.iter().any(|t| t["name"] == "click"),
        "single moves still go through operate"
    );
}
