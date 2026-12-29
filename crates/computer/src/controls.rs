//! A window's controls, as the app itself reports them, used for three things a picture does
//! worse:
//!
//! - **Finding a control by its name.** "the Save button" is looked up in the window's
//!   accessibility tree first. Exactly one enabled control of that name is acted on as that
//!   control, not as a guessed pixel; none or several falls back to finding it in the picture.
//! - **Reading back what was typed.** After typing into a known field, the field's value is
//!   read and must hold the text.
//! - **Proving a state.** "The Dark mode switch is on" is checked against the control's own
//!   value, which a picture of a settings pane gets wrong often enough to matter.
//!
//! The rows come from the driver's `get_window_state` and the checks run through its
//! `verify_state`, which read AX on macOS, UI Automation on Windows and AT-SPI on Linux and
//! answer in one shape, so nothing here knows which desktop it is on. Roles are spelled
//! differently on each (`AXButton`, `Button`, `push button`); they are compared with the
//! differences taken out.

use serde_json::{Value, json};

/// One control of a window.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub index: u64,
    pub role: String,
    pub label: String,
    pub value: Option<String>,
    pub enabled: bool,
    /// A password field: never read, never quoted.
    pub secret: bool,
}

/// The controls of one window as last read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    /// The read these rows belong to: `<snapshot>:<index>` is a row's element token.
    pub snapshot: String,
    pub rows: Vec<Row>,
    /// Whether the read saw every control. A cut-off read cannot show there is only one of a name.
    pub complete: bool,
}

impl Tree {
    pub fn token(&self, row: &Row) -> String {
        format!("{}:{}", self.snapshot, row.index)
    }

    /// The row an element token names, when it is from this read.
    pub fn named_by(&self, token: &str) -> Option<&Row> {
        let (snapshot, index) = token.rsplit_once(':')?;
        let index: u64 = index.parse().ok()?;
        (snapshot == self.snapshot)
            .then(|| self.rows.iter().find(|row| row.index == index))
            .flatten()
    }
}

/// A role with the platform's spelling taken out: `AXButton`, `push button` and `Button` are
/// all `button`.
pub fn role(raw: &str) -> String {
    let plain: String = raw
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect();
    let plain = plain.strip_prefix("ax").unwrap_or(&plain).to_owned();
    match plain.as_str() {
        "pushbutton" => "button".into(),
        "pagetab" | "tabitem" => "tab".into(),
        "hyperlink" => "link".into(),
        "edit" | "entry" | "textbox" => "textfield".into(),
        "checkmenuitem" => "checkbox".into(),
        _ => plain,
    }
}

/// A label as it is compared: case, runs of spaces and a trailing ellipsis do not count.
pub fn plain(label: &str) -> String {
    let joined = label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    joined.trim_end_matches(['…', '.']).trim().to_owned()
}

/// Reads the controls out of a `get_window_state` answer that carries `elements`.
pub fn tree(structured: &Value) -> Option<Tree> {
    let snapshot = structured["snapshot_id"].as_str()?.to_owned();
    let rows = structured["elements"]
        .as_array()?
        .iter()
        .filter_map(|element| {
            let text = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| element[*key].as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            };
            let raw_role = text(&["role"]).unwrap_or_default();
            let secret = element["is_password"].as_bool() == Some(true) || {
                let role = role(&raw_role);
                role.contains("secure") || role.contains("password")
            };
            Some(Row {
                index: element["element_index"].as_u64()?,
                role: raw_role,
                label: text(&["label", "title", "name", "description"]).unwrap_or_default(),
                value: if secret {
                    None
                } else {
                    element["value"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| element["value"].as_f64().map(|n| n.to_string()))
                },
                enabled: element["enabled"].as_bool() != Some(false),
                secret,
            })
        })
        .collect();
    let cut = structured["truncated"].as_bool() == Some(true)
        || structured["elements_complete"].as_bool() == Some(false);
    Some(Tree {
        snapshot,
        rows,
        complete: !cut,
    })
}

/// A control asked for by name.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub name: String,
    /// The kind of control the words say it is, as [`role`] spells kinds.
    pub kinds: &'static [&'static str],
}

/// The words that say what kind of control something is, longest first, and the roles each covers.
const KINDS: &[(&str, &[&str])] = &[
    ("radio button", &["radiobutton"]),
    (
        "text field",
        &["textfield", "textarea", "searchfield", "combobox", "text"],
    ),
    (
        "search field",
        &["textfield", "searchfield", "combobox", "text"],
    ),
    ("menu item", &["menuitem"]),
    ("check box", &["checkbox", "switch", "togglebutton"]),
    ("checkbox", &["checkbox", "switch", "togglebutton"]),
    ("switch", &["switch", "checkbox", "togglebutton"]),
    ("toggle", &["switch", "checkbox", "togglebutton"]),
    (
        "button",
        &["button", "togglebutton", "menubutton", "popupbutton"],
    ),
    (
        "field",
        &["textfield", "textarea", "searchfield", "combobox", "text"],
    ),
    ("link", &["link"]),
    ("tab", &["tab", "radiobutton"]),
    (
        "menu",
        &["menu", "menubutton", "menubaritem", "popupbutton"],
    ),
    ("slider", &["slider"]),
];
/// Words that place a thing or tell it apart by looks: with one of these the description is of
/// something to find in the picture, not a name to look up.
const DESCRIBING: &[&str] = &[
    " at ", " in ", " on ", " of ", " near ", " next ", " below ", " above ", " under ",
    " beside ", " with ", " left", " right", " top", " bottom", " corner", " first", " second",
    " third", " last",
];

/// Reads a target as the name of a control, when it is one: `Save`, `the Save button`,
/// `the "Add to queue" button`. A description (`the blue button at the bottom of the dialog`)
/// is not a name and gives `None`.
pub fn wanted(target: &str) -> Option<Wanted> {
    let target = target.trim();
    let quoted = ['"', '“', '\''].iter().find_map(|open| {
        let close = if *open == '“' { '”' } else { *open };
        let start = target.find(*open)? + open.len_utf8();
        let end = start + target[start..].find(close)?;
        (end > start).then(|| {
            (
                target[start..end].to_owned(),
                target[end + close.len_utf8()..].to_owned(),
            )
        })
    });
    let (name, rest) = match quoted {
        Some((name, rest)) => (name, rest.to_lowercase()),
        None => {
            let lower = format!(" {} ", target.to_lowercase());
            if DESCRIBING.iter().any(|word| lower.contains(word)) {
                return None;
            }
            let mut name = target;
            for lead in ["the ", "a ", "an "] {
                if name.to_lowercase().starts_with(lead) {
                    name = &name[lead.len()..];
                    break;
                }
            }
            let lower = name.to_lowercase();
            match KINDS
                .iter()
                .find(|(word, _)| lower.ends_with(&format!(" {word}")))
            {
                Some((word, _)) => (
                    name[..name.len() - word.len()].trim().to_owned(),
                    (*word).to_owned(),
                ),
                None => (name.to_owned(), String::new()),
            }
        }
    };
    let name = name.trim().to_owned();
    // "the button" names a kind of thing, not a thing.
    if name.is_empty()
        || name.split_whitespace().count() > 6
        || KINDS
            .iter()
            .any(|(word, _)| name.eq_ignore_ascii_case(word))
    {
        return None;
    }
    let rest = format!(" {} ", rest.trim());
    let kinds = KINDS
        .iter()
        .find(|(word, _)| rest.contains(&format!(" {word} ")))
        .map(|(_, kinds)| *kinds)
        .unwrap_or(&[]);
    Some(Wanted { name, kinds })
}

/// What looking a name up in a window's controls gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    One(Row),
    /// The only control of that name cannot be used now.
    Disabled(Row),
    /// Several controls have that name: the roles of each, to say so.
    Many(Vec<String>),
    None,
}

/// Looks a name up. Only the whole name counts, and only one control may have it: with a kind
/// given, among controls of that kind first.
pub fn find(tree: &Tree, wanted: &Wanted) -> Found {
    let name = plain(&wanted.name);
    let named: Vec<&Row> = tree
        .rows
        .iter()
        .filter(|row| !row.label.is_empty() && plain(&row.label) == name)
        .collect();
    let of_kind: Vec<&Row> = named
        .iter()
        .copied()
        .filter(|row| wanted.kinds.contains(&role(&row.role).as_str()))
        .collect();
    let candidates = if of_kind.is_empty() { named } else { of_kind };
    let usable: Vec<&Row> = candidates
        .iter()
        .copied()
        .filter(|row| row.enabled)
        .collect();
    match (usable.as_slice(), candidates.as_slice()) {
        ([one], _) => Found::One((**one).clone()),
        ([], [one]) => Found::Disabled((**one).clone()),
        ([], []) => Found::None,
        (_, all) => Found::Many(all.iter().map(|row| role(&row.role)).collect()),
    }
}

/// One thing a control must read for a step or a goal to count as done.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    pub name: String,
    pub role: Option<String>,
    pub value: Option<String>,
    pub selected: Option<bool>,
    pub enabled: Option<bool>,
}

impl Expected {
    /// As the sentence it stands for.
    pub fn sentence(&self) -> String {
        let mut said: Vec<String> = Vec::new();
        said.extend(
            self.value
                .as_ref()
                .map(|value| format!("reads \"{value}\"")),
        );
        said.extend(self.selected.map(|on| {
            if on {
                "is selected".to_owned()
            } else {
                "is not selected".to_owned()
            }
        }));
        said.extend(self.enabled.map(|on| {
            if on {
                "is enabled".to_owned()
            } else {
                "is disabled".to_owned()
            }
        }));
        if said.is_empty() {
            said.push("is there".into());
        }
        format!("\"{}\" {}", self.name, said.join(" and "))
    }

    /// As a predicate of the driver's `verify_state`.
    fn predicate(&self) -> Value {
        let mut selector = json!({"label_contains": self.name});
        if let Some(role) = &self.role {
            selector["role"] = json!(role);
        }
        let mut element = json!({"selector": selector});
        if let Some(value) = &self.value {
            element["value_equals"] = json!(value);
        }
        if let Some(selected) = self.selected {
            element["selected"] = json!(selected);
        }
        if let Some(enabled) = self.enabled {
            element["enabled"] = json!(enabled);
        }
        if self.value.is_none() && self.selected.is_none() && self.enabled.is_none() {
            element["exists"] = json!(true);
        }
        json!({"element": element})
    }
}

/// Reads `expect_control`: one object or up to eight, each naming a control and what it reads.
pub fn expected(given: &Value) -> Result<Vec<Expected>, String> {
    let listed: Vec<&Value> = match given {
        Value::Null => return Ok(Vec::new()),
        Value::Array(all) => all.iter().collect(),
        one => vec![one],
    };
    if listed.len() > 8 {
        return Err("expect_control takes at most 8 controls.".into());
    }
    listed
        .into_iter()
        .map(|one| {
            let name = one["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("every expect_control needs \"name\": the control's label, as the window's controls list it")?;
            let text = |key: &str| one[key].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
            let value = text("value").or_else(|| one["value"].as_f64().map(|n| n.to_string())).or_else(|| one["value"].as_bool().map(|b| u8::from(b).to_string()));
            Ok(Expected { name: name.to_owned(), role: text("role"), value, selected: one["selected"].as_bool(), enabled: one["enabled"].as_bool() })
        })
        .collect()
}

/// The arguments for `verify_state`. `wait_ms` is how long the driver may wait for the state.
pub fn verify_args(pid: &Value, window_id: &Value, expected: &[Expected], wait_ms: u64) -> Value {
    json!({
        "pid": pid, "window_id": window_id,
        "expect": expected.iter().map(Expected::predicate).collect::<Vec<_>>(),
        "timeout_ms": wait_ms.min(10_000),
        // One read when there is no waiting; otherwise the state must hold on two in a row.
        "stable_samples": if wait_ms == 0 { 1 } else { 2 }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    Yes,
    No,
    /// The controls could not say: not found, several of the name, or not readable.
    Unknown,
}

/// What the window's controls said about what was expected of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Verified {
    pub holds: Holds,
    /// One line for each expectation that does not hold or could not be read.
    pub misses: Vec<String>,
}

/// What a control was read as, from the driver's projection of it.
fn observed(outcome: &Value) -> Option<String> {
    let seen: Value = serde_json::from_str(outcome["observed_json"].as_str()?).ok()?;
    let mut said: Vec<String> = Vec::new();
    said.extend(
        seen["value"]
            .as_str()
            .map(|value| format!("reads \"{}\"", brief(value))),
    );
    said.extend(seen["value"].as_f64().map(|value| format!("reads {value}")));
    for key in ["selected", "checked", "enabled"] {
        said.extend(seen[key].as_bool().map(|on| format!("{key}: {on}")));
    }
    (!said.is_empty()).then(|| said.join(", "))
}

/// Reads a `verify_state` answer.
pub fn verified(structured: &Value, expected: &[Expected]) -> Verified {
    let outcomes = structured["predicates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut misses = Vec::new();
    let mut holds = match structured["status"].as_str() {
        Some("satisfied") => Holds::Yes,
        Some("unsatisfied") => Holds::No,
        _ => Holds::Unknown,
    };
    for (index, expected) in expected.iter().enumerate() {
        let outcome = outcomes
            .iter()
            .find(|o| o["index"].as_u64() == Some(index as u64))
            .cloned()
            .unwrap_or(Value::Null);
        match outcome["status"].as_str() {
            Some("satisfied") => {}
            Some("unsatisfied") => misses.push(format!(
                "Not so: {}. The control {}.",
                expected.sentence(),
                observed(&outcome).unwrap_or_else(|| "was read and says otherwise".into())
            )),
            _ => {
                let why = match outcome["unknown_reason"].as_str() {
                    Some("multi_match") => {
                        "several controls have that name: add role, or a longer name".to_owned()
                    }
                    Some("target_missing") => "the window is gone".to_owned(),
                    Some("untrusted_source") => {
                        "it is inside a web page, whose controls are not trusted for this"
                            .to_owned()
                    }
                    Some("stability_unproven") => "it was still changing".to_owned(),
                    Some(other) => other.replace('_', " "),
                    None => "no control of that name was found".to_owned(),
                };
                misses.push(format!("Not read: {} ({why}).", expected.sentence()));
                if holds == Holds::Yes {
                    holds = Holds::Unknown;
                }
            }
        }
    }
    if holds == Holds::Yes && !misses.is_empty() {
        holds = Holds::Unknown;
    }
    Verified { holds, misses }
}

/// Text cut short for quoting back.
pub fn brief(text: &str) -> String {
    let line = text.replace(['\n', '\r'], " ");
    if line.chars().count() <= 120 {
        line
    } else {
        format!("{}…", line.chars().take(120).collect::<String>())
    }
}

/// Whether a field that reads `value` holds the `typed` text.
pub fn holds_text(value: &str, typed: &str) -> bool {
    let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (value, typed) = (squeeze(value), squeeze(typed));
    !typed.is_empty() && value.contains(&typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Tree {
        tree(&json!({"snapshot_id": "s01", "elements_complete": true, "elements": [
            {"element_index": 0, "role": "AXWindow", "label": "Directory"},
            {"element_index": 1, "role": "AXTextField", "label": "Search", "value": ""},
            {"element_index": 2, "role": "AXButton", "label": "Search"},
            {"element_index": 3, "role": "push button", "label": "Delete…", "enabled": false},
            {"element_index": 4, "role": "Button", "label": "Archive"},
            {"element_index": 5, "role": "Button", "label": "Archive"},
            {"element_index": 6, "role": "AXSecureTextField", "label": "Password", "value": "hunter2"},
            {"element_index": 7, "role": "Edit", "label": "PIN", "value": "1234", "is_password": true}
        ]}))
        .unwrap()
    }

    #[test]
    fn roles_read_the_same_on_every_desktop() {
        for raw in ["AXButton", "push button", "Button", "PushButton"] {
            assert_eq!(role(raw), "button", "{raw}");
        }
        assert_eq!(
            (role("AXTextField"), role("Edit"), role("entry")),
            ("textfield".into(), "textfield".into(), "textfield".into())
        );
        assert_eq!(
            (role("page tab"), role("TabItem"), role("AXCheckBox")),
            ("tab".into(), "tab".into(), "checkbox".into())
        );
    }

    #[test]
    fn a_target_is_read_as_a_name_only_when_it_is_one() {
        assert_eq!(
            wanted("Save"),
            Some(Wanted {
                name: "Save".into(),
                kinds: &[]
            })
        );
        assert_eq!(wanted("the Save button").unwrap().name, "Save");
        assert!(wanted("the Save button").unwrap().kinds.contains(&"button"));
        assert_eq!(
            wanted("the Add to Render Queue button").unwrap().name,
            "Add to Render Queue"
        );
        assert_eq!(
            wanted("the \"Skip Ad\" button at the bottom").unwrap().name,
            "Skip Ad"
        );
        assert!(
            wanted("the Search field")
                .unwrap()
                .kinds
                .contains(&"textfield")
        );
        for described in [
            "the blue Skip button at the bottom of the welcome dialog",
            "the orange knob on the mirror's ring",
            "the button",
            "the first row",
            "",
        ] {
            assert_eq!(wanted(described), None, "{described}");
        }
    }

    #[test]
    fn a_name_finds_a_control_only_when_exactly_one_usable_control_has_it() {
        let tree = window();
        let found = |target: &str| find(&tree, &wanted(target).unwrap());
        // Two controls are called Search; the kind in the words tells them apart.
        assert!(matches!(found("Search"), Found::Many(_)));
        assert!(matches!(found("the Search button"), Found::One(row) if row.index == 2));
        assert!(matches!(found("the search field"), Found::One(row) if row.index == 1));
        assert_eq!(tree.token(&tree.rows[2]), "s01:2");
        // Case and a trailing ellipsis do not count; a disabled control is found and said to be so.
        assert!(matches!(found("delete"), Found::Disabled(row) if row.index == 3));
        assert!(matches!(found("the Archive button"), Found::Many(kinds) if kinds.len() == 2));
        assert_eq!(found("Arch"), Found::None, "part of a name is not the name");
        assert_eq!(
            tree.named_by("s01:1").map(|row| row.label.as_str()),
            Some("Search")
        );
        assert_eq!(
            tree.named_by("s00:1"),
            None,
            "a token from another read names nothing here"
        );
    }

    #[test]
    fn a_password_field_is_never_read() {
        let tree = window();
        assert!(tree.rows[6].secret && tree.rows[6].value.is_none());
        assert!(tree.rows[7].secret && tree.rows[7].value.is_none());
    }

    #[test]
    fn a_cut_off_read_is_known_to_be_incomplete() {
        assert!(
            !tree(&json!({"snapshot_id": "s", "truncated": true, "elements": []}))
                .unwrap()
                .complete
        );
        assert!(
            tree(&json!({"snapshot_id": "s", "elements": []}))
                .unwrap()
                .complete
        );
        assert_eq!(
            tree(&json!({"snapshot_id": "s", "tree_markdown": "- [1] AXButton"})),
            None,
            "a read without rows gives no controls"
        );
    }

    #[test]
    fn expectations_become_the_drivers_predicates() {
        let all = expected(&json!([{"name": "Dark mode", "role": "switch", "value": true}, {"name": "Save", "enabled": false}, {"name": "Results"}])).unwrap();
        assert_eq!(all[0].sentence(), "\"Dark mode\" reads \"1\"");
        let args = verify_args(&json!(7), &json!(9), &all, 0);
        assert_eq!(
            args["expect"][0],
            json!({"element": {"selector": {"label_contains": "Dark mode", "role": "switch"}, "value_equals": "1"}})
        );
        assert_eq!(
            args["expect"][1],
            json!({"element": {"selector": {"label_contains": "Save"}, "enabled": false}})
        );
        assert_eq!(
            args["expect"][2],
            json!({"element": {"selector": {"label_contains": "Results"}, "exists": true}})
        );
        assert_eq!(
            (args["timeout_ms"].as_u64(), args["stable_samples"].as_u64()),
            (Some(0), Some(1))
        );
        assert_eq!(
            verify_args(&json!(7), &json!(9), &all, 1500)["stable_samples"],
            2
        );
        assert!(
            expected(&json!({"value": "1"})).is_err()
                && expected(&json!([{}, {}, {}, {}, {}, {}, {}, {}, {}])).is_err()
        );
        assert_eq!(expected(&Value::Null).unwrap(), Vec::new());
    }

    #[test]
    fn a_verification_says_what_each_control_read() {
        let all =
            expected(&json!([{"name": "Dark mode", "value": "1"}, {"name": "Save"}])).unwrap();
        let yes = verified(
            &json!({"status": "satisfied", "predicates": [{"index": 0, "status": "satisfied"}, {"index": 1, "status": "satisfied"}]}),
            &all,
        );
        assert_eq!(
            yes,
            Verified {
                holds: Holds::Yes,
                misses: vec![]
            }
        );
        let no = verified(
            &json!({"status": "unsatisfied", "predicates": [{"index": 0, "status": "unsatisfied", "observed_json": "{\"value\":\"0\",\"enabled\":true}"}, {"index": 1, "status": "satisfied"}]}),
            &all,
        );
        assert_eq!(no.holds, Holds::No);
        assert_eq!(
            no.misses,
            vec![
                "Not so: \"Dark mode\" reads \"1\". The control reads \"0\", enabled: true."
                    .to_owned()
            ]
        );
        let unknown = verified(
            &json!({"status": "unknown", "predicates": [{"index": 0, "status": "unknown", "unknown_reason": "multi_match"}, {"index": 1, "status": "satisfied"}]}),
            &all,
        );
        assert_eq!(unknown.holds, Holds::Unknown);
        assert!(unknown.misses[0].contains("several controls have that name"));
        assert_eq!(
            verified(&json!({}), &all).holds,
            Holds::Unknown,
            "no answer is never a yes"
        );
    }

    #[test]
    fn typed_text_must_be_in_the_field() {
        assert!(
            holds_text("Jev", "Jev")
                && holds_text("  find  Jev now", "Jev")
                && holds_text("a\nb", "a b")
        );
        assert!(!holds_text("", "Jev") && !holds_text("Je", "Jev") && !holds_text("anything", ""));
    }
}
