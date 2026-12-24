//! Requests and answers for a decisions model.
//!
//! A decisions model is not a chat model. It is given some state and typed questions and returns
//! typed answers with probabilities, never prose, through its own endpoint
//! (`POST /api/v1/decisions` on OpenRouter); the chat endpoint refuses it. Workmate uses one,
//! when the user has chosen one, for what such models are good at and chat models are poor at:
//!
//! - **Where is it?** A `box` question over a screenshot returns where a described thing is, so
//!   the agent clicks a measured position instead of guessing pixels.
//! - **Is it so? Which one?** A `noul` (yes/no) or `choice` question over a screenshot answers
//!   with a probability, so the agent can check a screen without reading it itself.
//!
//! This module only builds the request bodies and reads the answers; sending them is the
//! caller's business. Nothing here is trusted to be present: a missing or refused answer is
//! "not answered", never "no".

use serde_json::{Value, json};

pub const ENDPOINT: &str = "https://openrouter.ai/api/v1/decisions";
/// The environment variable that names the decisions model for `workmate computer`.
pub const MODEL_ENV: &str = "WORKMATE_DECISION_MODEL";
/// The environment variable holding the key for [`ENDPOINT`].
pub const KEY_ENV: &str = "OPENROUTER_API_KEY";

/// A screenshot as the driver returns it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub mime: String,
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

impl Shot {
    fn part(&self) -> Value {
        json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", self.mime, self.base64)}})
    }
}

/// Asks where `target` is in the screenshot, and in the same request whether it is there at
/// all: a box question always answers with four edges, even for something that is not shown.
pub fn locate_request(model: &str, target: &str, shot: &Shot) -> Value {
    json!({
        "model": model,
        "state": ["Screenshot of one window of a desktop app.", shot.part()],
        "questions": {
            "where": { "type": "box", "instructions": format!("The part of the screenshot to click for: {target}") },
            "shown": { "type": "noul", "instructions": format!("The screenshot shows this, visible and not covered: {target}") }
        }
    })
}

/// Where something is in a screenshot, in the screenshot's own pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Located {
    /// The centre of the box.
    pub x: u32,
    pub y: u32,
    /// The box itself: left, top, right, bottom.
    pub edges: [u32; 4],
    /// How likely the thing is on screen at all, when the model answered that.
    pub shown: Option<f64>,
    pub confidence: Option<f64>,
}

/// Reads the answer to [`locate_request`]. `Err` says why there is no usable position.
pub fn read_located(response: &Value, shot: &Shot) -> Result<Located, String> {
    let answer = answer(response, "where", "box")?;
    let edge = |name: &str| answer["box"][name].as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
    let (Some(left), Some(right), Some(top), Some(bottom)) = (edge("left"), edge("right"), edge("top"), edge("bottom")) else {
        return Err("the decisions model returned no box".into());
    };
    if right < left || bottom < top {
        return Err("the decisions model returned an inside-out box".into());
    }
    let (w, h) = (f64::from(shot.width), f64::from(shot.height));
    let px = |fraction: f64, size: f64| (fraction * size).round().min(size - 1.0).max(0.0) as u32;
    Ok(Located {
        x: px((left + right) / 2.0, w),
        y: px((top + bottom) / 2.0, h),
        edges: [px(left, w), px(top, h), px(right, w), px(bottom, h)],
        shown: self::answer(response, "shown", "noul").ok().and_then(|a| a["noul"].as_f64()),
        confidence: answer["confidence"].as_f64(),
    })
}

/// Asks a yes/no question about the screenshot, or, with `options`, which of them holds.
/// Each option is `(key, what it means)`.
pub fn judge_request(model: &str, question: &str, options: &[(String, String)], shot: &Shot) -> Value {
    let ask = if options.is_empty() {
        json!({ "type": "noul", "instructions": question })
    } else {
        let criteria: serde_json::Map<String, Value> = options.iter().map(|(key, meaning)| (key.clone(), json!(if meaning.is_empty() { key } else { meaning }))).collect();
        json!({ "type": "choice", "instructions": question, "criteria": criteria })
    };
    json!({
        "model": model,
        "state": ["Screenshot of one window of a desktop app.", shot.part()],
        "questions": { "ask": ask }
    })
}

/// Asks several yes/no questions about the screenshot in one request.
pub fn check_request(model: &str, statements: &[String], shot: &Shot) -> Value {
    let questions: serde_json::Map<String, Value> =
        statements.iter().enumerate().map(|(i, statement)| (format!("s{}", i + 1), json!({ "type": "noul", "instructions": statement }))).collect();
    json!({
        "model": model,
        "state": ["Screenshot of one window of a desktop app.", shot.part()],
        "questions": questions
    })
}

/// Reads the answers to [`check_request`], in order: the likelihood each statement is true, or
/// `None` where the model did not answer.
pub fn read_checked(response: &Value, count: usize) -> Vec<Option<f64>> {
    (1..=count).map(|i| answer(response, &format!("s{i}"), "noul").ok().and_then(|a| a["noul"].as_f64()).map(|p| p.clamp(0.0, 1.0))).collect()
}

/// The option [`step_request`] adds to the caller's moves: none of them fits.
pub const STUCK: &str = "stuck";

/// One turn of an operating loop, asked in a single request: is the goal reached, and if not,
/// which of the moves the chat model laid out is the right one for what the window shows now.
/// `moves` are `(name, when it is the right move)`; `made` is what has been done so far, which
/// is the only memory the decisions model has between turns.
///
/// `targets` are the things the moves point at. Each is asked for as a box in the same request,
/// so the move that is picked can be made at once: a second request to find its target would
/// double the time of every step.
pub fn step_request(model: &str, goal: &str, moves: &[(String, String)], targets: &[String], made: &[String], shot: &Shot) -> Value {
    let mut criteria: serde_json::Map<String, Value> = moves.iter().map(|(name, when)| (name.clone(), json!(when))).collect();
    criteria.insert(STUCK.into(), json!("None of the other options fits what the screenshot shows, or the moves made so far have changed nothing."));
    let history = if made.is_empty() { "No moves have been made yet.".to_owned() } else { format!("Moves made so far, oldest first: {}.", made.join("; ")) };
    let mut questions = json!({
        "done": { "type": "noul", "instructions": format!("The screenshot shows the goal has been reached: {goal}") },
        "move": { "type": "choice", "instructions": format!("The one move to make next, given what the screenshot shows, to get to the goal: {goal}"), "criteria": criteria }
    });
    for (i, target) in targets.iter().enumerate() {
        questions[format!("t{i}")] = json!({ "type": "box", "instructions": format!("The part of the screenshot to click for: {target}") });
    }
    json!({
        "model": model,
        "state": [format!("Screenshot of one window of a desktop app, as it is now. The goal: {goal} {history}"), shot.part()],
        "questions": questions
    })
}

/// Where target `index` of a [`step_request`] is, in the screenshot's pixels, if it was found.
pub fn read_step_target(response: &Value, index: usize, shot: &Shot) -> Option<(u32, u32)> {
    let found = answer(response, &format!("t{index}"), "box").ok()?;
    let edge = |name: &str| found["box"][name].as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
    let (left, right, top, bottom) = (edge("left")?, edge("right")?, edge("top")?, edge("bottom")?);
    if right < left || bottom < top {
        return None;
    }
    let px = |fraction: f64, size: u32| (fraction * f64::from(size)).round().min(f64::from(size) - 1.0).max(0.0) as u32;
    Some((px((left + right) / 2.0, shot.width), px((top + bottom) / 2.0, shot.height)))
}

/// Asks where several described things are in one picture.
pub fn boxes_request(model: &str, about: &str, targets: &[String], shot: &Shot) -> Value {
    let questions: serde_json::Map<String, Value> =
        targets.iter().enumerate().map(|(i, target)| (format!("t{i}"), json!({ "type": "box", "instructions": format!("The part of the picture that is: {target}") }))).collect();
    json!({ "model": model, "state": [about, shot.part()], "questions": questions })
}

/// One answer to [`boxes_request`] as fractions of the picture: left, top, right, bottom.
pub fn read_box(response: &Value, index: usize) -> Option<[f64; 4]> {
    let found = answer(response, &format!("t{index}"), "box").ok()?;
    let edge = |name: &str| found["box"][name].as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
    let (left, top, right, bottom) = (edge("left")?, edge("top")?, edge("right")?, edge("bottom")?);
    (right >= left && bottom >= top).then_some([left, top, right, bottom])
}

/// One turn of an adjusting loop. A decisions model sees what is on a screen well and tells two
/// screenshots apart well, but it cannot predict what a control will do, so it is never asked
/// which way to move one. It is asked what it can see: with the screenshot from before the last
/// nudge and the one from after, which of the two is closer to the objective. The loop tries a
/// direction and this says whether that helped. `before` is `None` on the first look.
///
/// `targets` are found in the newest screenshot, in the same request.
pub fn compare_request(model: &str, objective: &str, targets: &[String], before: Option<&Shot>, after: &Shot) -> Value {
    let mut questions = json!({
        "done": { "type": "noul", "instructions": format!("The newest screenshot shows: {objective}") }
    });
    for (i, target) in targets.iter().enumerate() {
        questions[format!("t{i}")] = json!({ "type": "box", "instructions": format!("In the newest screenshot, the part to click for: {target}") });
    }
    let state = match before {
        Some(before) => {
            questions["closer"] = json!({ "type": "choice", "instructions": format!("In which screenshot this is closer to being true: {objective}"), "criteria": {
                "before": "The screenshot from before the move.",
                "after": "The screenshot from after the move.",
                "same": "There is no visible difference between them in this respect."
            }});
            json!(["Two screenshots of one window of a desktop app. Before the last move:", before.part(), "After the last move, the newest screenshot, which is how the window is now:", after.part()])
        }
        None => json!(["Screenshot of one window of a desktop app. It is the newest screenshot.", after.part()]),
    };
    json!({ "model": model, "state": state, "questions": questions })
}

/// What a nudge did, as the decisions model saw it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nudge {
    Better,
    Worse,
    Same,
}

/// Reads the answer to [`compare_request`]: how likely the objective holds now, and what the
/// last nudge did (`None` when two screenshots were not compared or the model did not say).
pub fn read_compared(response: &Value) -> (Option<f64>, Option<Nudge>) {
    let done = answer(response, "done", "noul").ok().and_then(|a| a["noul"].as_f64()).map(|p| p.clamp(0.0, 1.0));
    let nudge = answer(response, "closer", "choice").ok().and_then(|a| match a["choice"].as_str() {
        Some("after") => Some(Nudge::Better),
        Some("before") => Some(Nudge::Worse),
        Some("same") => Some(Nudge::Same),
        _ => None,
    });
    (done, nudge)
}

/// Reads the answer to [`step_request`]: how likely the goal is reached, and the move chosen
/// with how likely it is the right one (when the model said).
pub fn read_step(response: &Value) -> Result<(Option<f64>, String, Option<f64>), String> {
    let done = answer(response, "done", "noul").ok().and_then(|a| a["noul"].as_f64()).map(|p| p.clamp(0.0, 1.0));
    let picked = answer(response, "move", "choice")?;
    let chosen = picked["choice"].as_str().ok_or("the decisions model chose no move")?.to_owned();
    let likelihood = picked["probabilities"][&chosen].as_f64();
    Ok((done, chosen, likelihood))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Judged {
    /// The probability that the statement is true.
    Likelihood(f64),
    /// The chosen option and, when given, each option's probability, most likely first.
    Choice { chosen: String, probabilities: Vec<(String, f64)> },
}

/// Reads the answer to [`judge_request`].
pub fn read_judged(response: &Value, had_options: bool) -> Result<Judged, String> {
    if !had_options {
        let p = answer(response, "ask", "noul")?["noul"].as_f64().ok_or("the decisions model returned no probability")?;
        return Ok(Judged::Likelihood(p.clamp(0.0, 1.0)));
    }
    let answer = answer(response, "ask", "choice")?;
    let chosen = answer["choice"].as_str().ok_or("the decisions model chose nothing")?.to_owned();
    let mut probabilities: Vec<(String, f64)> =
        answer["probabilities"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect()).unwrap_or_default();
    probabilities.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(Judged::Choice { chosen, probabilities })
}

/// The answer to question `key`, which must be of type `kind`. A refusal, a missing key or
/// another type is "not answered".
fn answer<'a>(response: &'a Value, key: &str, kind: &str) -> Result<&'a Value, String> {
    let answer = &response["answers"][key];
    match answer["type"].as_str() {
        Some(t) if t == kind => Ok(answer),
        Some("refusal") => Err("the decisions model declined to answer".into()),
        _ => Err("the decisions model did not answer".into()),
    }
}

/// Turns an error body from the endpoint into something worth showing: the message, and when
/// the model does not serve the question type, which types it does serve.
pub fn error_text(status: u16, body: &Value) -> String {
    let error = if body["error"].is_object() { &body["error"] } else { body };
    let message = error["message"].as_str().unwrap_or("no details given");
    let accepted: Vec<&str> = error["metadata"]["accepted_question_types"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let hint = if accepted.is_empty() { String::new() } else { format!(" This decisions model answers only: {}.", accepted.join(", ")) };
    format!("the decisions endpoint answered {status}: {message}.{hint}")
}

/// Width and height of a PNG or JPEG from the start of its bytes.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let be = |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        return Some((be(16), be(20)));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        // Walk the JPEG segments to the first start-of-frame, which carries the size.
        let mut at = 2;
        while at + 9 < bytes.len() {
            if bytes[at] != 0xFF {
                return None;
            }
            let marker = bytes[at + 1];
            let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                let height = u32::from(u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]));
                let width = u32::from(u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]));
                return Some((width, height));
            }
            at += 2 + length;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot() -> Shot {
        Shot { mime: "image/png".into(), base64: "AAAA".into(), width: 1366, height: 855 }
    }

    #[test]
    fn boxes_are_asked_for_together_and_read_as_fractions() {
        let body = boxes_request("m", "Part of a window.", &["the knob".into(), "the ring".into()], &shot());
        assert!(body["questions"]["t1"]["instructions"].as_str().unwrap().ends_with("the ring"));
        let said = json!({"answers": {"t0": {"type": "box", "box": {"left": 0.25, "top": 0.5, "right": 0.75, "bottom": 1.0}}, "t1": {"type": "box", "box": {"left": 0.9, "top": 0.5, "right": 0.1, "bottom": 1.0}}}});
        assert_eq!(read_box(&said, 0), Some([0.25, 0.5, 0.75, 1.0]));
        assert_eq!(read_box(&said, 1), None, "an inside-out box is no box");
        assert_eq!(read_box(&said, 2), None);
    }

    #[test]
    fn a_comparison_sends_both_screenshots_and_never_asks_which_way_to_move() {
        let first = compare_request("m", "The beam is on the pot.", &["the knob".into()], None, &shot());
        assert!(first["questions"]["closer"].is_null() && first["state"].as_array().unwrap().len() == 2);
        let next = compare_request("m", "The beam is on the pot.", &["the knob".into()], Some(&shot()), &shot());
        let state = next["state"].as_array().unwrap();
        assert_eq!(state.iter().filter(|part| part["type"] == "image_url").count(), 2);
        assert!(next["questions"]["t0"]["instructions"].as_str().unwrap().contains("newest screenshot"));
        assert_eq!(next["questions"]["closer"]["criteria"].as_object().unwrap().len(), 3);
        let said = |choice: &str| json!({"answers": {"done": {"type": "noul", "noul": 0.2}, "closer": {"type": "choice", "choice": choice}}});
        assert_eq!(read_compared(&said("after")), (Some(0.2), Some(Nudge::Better)));
        assert_eq!(read_compared(&said("before")).1, Some(Nudge::Worse));
        assert_eq!(read_compared(&said("same")).1, Some(Nudge::Same));
        assert_eq!(read_compared(&json!({"answers": {}})), (None, None));
    }

    #[test]
    fn a_step_asks_whether_it_is_done_and_which_move_in_one_request() {
        let moves = [("nudge".to_owned(), "The beam misses the pot.".to_owned())];
        let body = step_request("typesafe/jev-1.14", "Every pot is lit.", &moves, &["the knob".to_owned()], &["1. nudge".to_owned()], &shot());
        assert_eq!(body["questions"]["t0"]["type"], "box");
        let boxed = json!({"answers": {"t0": {"type": "box", "box": {"left": 0.4, "right": 0.6, "top": 0.0, "bottom": 0.2}}}});
        assert_eq!((read_step_target(&boxed, 0, &shot()), read_step_target(&boxed, 1, &shot())), (Some((683, 86)), None));
        assert_eq!((body["questions"]["done"]["type"].as_str(), body["questions"]["move"]["type"].as_str()), (Some("noul"), Some("choice")));
        let criteria = body["questions"]["move"]["criteria"].as_object().unwrap();
        assert!(criteria.contains_key("nudge") && criteria.contains_key(STUCK));
        assert!(body["state"][0].as_str().unwrap().contains("Moves made so far, oldest first: 1. nudge."));
        let answered = json!({"answers": {"done": {"type": "noul", "noul": 0.2}, "move": {"type": "choice", "choice": "nudge", "probabilities": {"nudge": 0.8, "stuck": 0.2}}}});
        assert_eq!(read_step(&answered).unwrap(), (Some(0.2), "nudge".to_owned(), Some(0.8)));
        assert!(read_step(&json!({"answers": {"done": {"type": "noul", "noul": 0.2}}})).is_err(), "no move chosen is not a move");
    }

    #[test]
    fn locating_asks_where_and_whether_in_one_request() {
        let body = locate_request("typesafe/jev-1.14", "the Skip button", &shot());
        assert_eq!(body["model"], "typesafe/jev-1.14");
        assert_eq!(body["state"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(body["questions"]["where"]["type"], "box");
        assert!(body["questions"]["where"]["instructions"].as_str().unwrap().ends_with("the Skip button"));
        assert_eq!(body["questions"]["shown"]["type"], "noul");
        assert!(body.get("messages").is_none(), "this is not a chat request");
    }

    #[test]
    fn a_box_becomes_a_point_in_the_screenshots_pixels() {
        let response = json!({"answers": {
            "where": {"type": "box", "box": {"left": 0.30, "right": 0.34, "top": 0.55, "bottom": 0.59}, "confidence": 0.9},
            "shown": {"type": "noul", "noul": 0.97}
        }});
        let found = read_located(&response, &shot()).unwrap();
        assert_eq!((found.x, found.y), (437, 487));
        assert_eq!(found.edges, [410, 470, 464, 504]);
        assert_eq!((found.shown, found.confidence), (Some(0.97), Some(0.9)));
        // Edges outside the image are pulled in, and the point never falls off it.
        let edge = json!({"answers": {"where": {"type": "box", "box": {"left": 0.99, "right": 1.4, "top": -0.2, "bottom": 0.0}}}});
        let found = read_located(&edge, &shot()).unwrap();
        assert_eq!((found.x, found.y, found.edges, found.shown), (1359, 0, [1352, 0, 1365, 0], None));
    }

    #[test]
    fn no_answer_is_not_a_position() {
        for response in [
            json!({"answers": {"where": {"type": "refusal"}}}),
            json!({"answers": {}}),
            json!({"answers": {"where": {"type": "noul", "noul": 1.0}}}),
            json!({"answers": {"where": {"type": "box", "box": {"left": 0.5}}}}),
            json!({"answers": {"where": {"type": "box", "box": {"left": 0.6, "right": 0.2, "top": 0.1, "bottom": 0.2}}}}),
        ] {
            assert!(read_located(&response, &shot()).is_err(), "{response}");
        }
    }

    #[test]
    fn judging_is_yes_no_or_a_choice() {
        let yes_no = judge_request("m", "A sign-in dialog is showing.", &[], &shot());
        assert_eq!(yes_no["questions"]["ask"], json!({"type": "noul", "instructions": "A sign-in dialog is showing."}));
        assert_eq!(read_judged(&json!({"answers": {"ask": {"type": "noul", "noul": 0.04}}}), false), Ok(Judged::Likelihood(0.04)));

        let options = [("editor".to_owned(), "A note is open for editing.".to_owned()), ("list".to_owned(), String::new())];
        let choice = judge_request("m", "Which screen is this?", &options, &shot());
        assert_eq!(choice["questions"]["ask"]["criteria"], json!({"editor": "A note is open for editing.", "list": "list"}));
        let read = read_judged(&json!({"answers": {"ask": {"type": "choice", "choice": "list", "probabilities": {"editor": 0.1, "list": 0.9}}}}), true);
        assert_eq!(read, Ok(Judged::Choice { chosen: "list".into(), probabilities: vec![("list".into(), 0.9), ("editor".into(), 0.1)] }));
        assert!(read_judged(&json!({"answers": {"ask": {"type": "refusal"}}}), false).is_err());
    }

    #[test]
    fn several_statements_go_in_one_request() {
        let body = check_request("m", &["The Deliver page is showing.".into(), "A render is running.".into()], &shot());
        assert_eq!(body["questions"]["s2"], json!({"type": "noul", "instructions": "A render is running."}));
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);
        let read = read_checked(&json!({"answers": {"s1": {"type": "noul", "noul": 0.97}, "s2": {"type": "refusal"}}}), 2);
        assert_eq!(read, [Some(0.97), None], "an unanswered statement is not a no");
    }

    #[test]
    fn errors_say_what_the_model_can_do() {
        let body = json!({"error": {"code": 400, "message": "box is not supported", "metadata": {"accepted_question_types": ["noul", "choice", "score"]}}});
        assert_eq!(error_text(400, &body), "the decisions endpoint answered 400: box is not supported. This decisions model answers only: noul, choice, score.");
        assert_eq!(error_text(402, &json!({"message": "Insufficient credits"})), "the decisions endpoint answered 402: Insufficient credits.");
    }

    #[test]
    fn image_sizes_are_read_from_png_and_jpeg_headers() {
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        png.extend([0, 0, 5, 86, 0, 0, 3, 87, 8, 6, 0, 0, 0]);
        assert_eq!(image_size(&png), Some((1366, 855)));
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC0, 0, 17, 8, 3, 87, 5, 86, 3, 0, 0, 0];
        assert_eq!(image_size(&jpeg), Some((1366, 855)));
        assert_eq!(image_size(b"GIF89a"), None);
    }
}
