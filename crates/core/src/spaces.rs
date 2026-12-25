//! Spaces: project-scoped slices of Workmate.
//!
//! A space is a small fractal of the whole tool: its own brief, journal scope, sessions, workers,
//! tools, persona and budget. Everything a space does not set is inherited from the global
//! settings, so a space stores only its differences and changing a global default reaches every
//! space that did not override it.
//!
//! Records are sync-friendly: time-sortable ids, created/updated timestamps, a version and a
//! tombstone (`deleted_at`) instead of hard deletes.

use serde::{Deserialize, Serialize};

use crate::settings::Settings;

/// The fixed id of the default space. Existing entries land here.
pub const INBOX_ID: &str = "inbox";
/// The fixed handle of the default space.
pub const INBOX_HANDLE: &str = "inbox";

/// A project workspace inside Workmate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Space {
    pub id: String,
    /// Display name, unique among live spaces (case-insensitive).
    pub name: String,
    /// Short lowercase handle used in commands and `@handle` mentions.
    pub handle: String,
    /// One-line purpose, shown in the list and the space chip.
    pub purpose: String,
    /// The space brief: context and conventions layered on the global instructions.
    #[serde(default)]
    pub brief: String,
    /// Persona overrides; unset fields inherit the global pet.
    #[serde(default)]
    pub persona: Persona,
    /// Settings overrides; unset fields inherit the global settings.
    #[serde(default)]
    pub overrides: Overrides,
    pub created_at: i64,
    pub updated_at: i64,
    /// Bumped on every write, for last-write-wins sync.
    #[serde(default)]
    pub version: i64,
    /// Soft-delete tombstone.
    #[serde(default)]
    pub deleted_at: Option<i64>,
}

/// How a space's pet looks and introduces itself. Every field inherits when `None`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Persona {
    /// Totem id (see the app's `totems` module); `None` uses the global pet.
    pub totem: Option<String>,
    /// What the pet answers to inside this space; `None` uses the space name.
    pub name: Option<String>,
    /// Accent colour, e.g. `#7c5cff`; `None` uses the totem's global colour.
    pub color: Option<String>,
    /// One-line greeting said when the space is entered.
    pub greeting: Option<String>,
}

/// Per-space overrides. Every field is optional: `None` inherits the global value. Budgets are
/// USD caps; `None` means the global budget (or none). `key_ref` names a credential in the
/// local key store, so the key itself never appears in a synced record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub summary_model: Option<String>,
    pub decision_model: Option<String>,
    pub child_model: Option<String>,
    /// Name of the credential holding the API key; `None` inherits the global key.
    pub key_ref: Option<String>,
    pub computer_use: Option<bool>,
    pub agent_cwd: Option<String>,
    pub max_children: Option<u32>,
    pub max_depth: Option<u32>,
    /// When set, replaces the global always-allow list; an empty list asks for everything.
    pub always_allow: Option<Vec<String>>,
    /// Tool allowlist (MCP tool names); `None` inherits every tool.
    pub tools: Option<Vec<String>>,
    /// Skill allowlist (skill directory names); `None` inherits every installed skill.
    pub skills: Option<Vec<String>>,
    pub daily_budget_usd: Option<f64>,
    pub monthly_budget_usd: Option<f64>,
}

/// The effective configuration for one turn, after resolving global settings and a space's
/// overrides. `space_id` is the space the turn runs in, or `None` in the main hub.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub space_id: Option<String>,
    pub space_handle: Option<String>,
    pub provider: String,
    pub model: String,
    pub summary_model: String,
    pub decision_model: String,
    pub child_model: String,
    pub key_ref: Option<String>,
    pub computer_use: bool,
    pub agent_cwd: String,
    pub max_children: u32,
    pub max_depth: u32,
    pub always_allow: Vec<String>,
    pub tools: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub daily_budget_usd: Option<f64>,
    pub monthly_budget_usd: Option<f64>,
    /// Resolved look. The name falls back to the space name; in the hub it is empty, which
    /// means the totem's own name (the totems live in the app, see [`Resolved::pet_name_or`]).
    pub totem: String,
    pub pet_name: String,
    pub color: Option<String>,
    pub greeting: String,
    pub brief: String,
}

impl Resolved {
    /// What the pet answers to: the persona or space name, or `totem_name` in the hub.
    pub fn pet_name_or<'a>(&'a self, totem_name: &'a str) -> &'a str {
        if self.pet_name.trim().is_empty() { totem_name } else { &self.pet_name }
    }

    /// What a space adds to the agent's system prompt: its brief, and the skills it is limited
    /// to. Empty in the hub and for a space that sets neither.
    pub fn prompt_notes(&self) -> String {
        let mut text = String::new();
        if self.space_id.is_some() && !self.brief.trim().is_empty() {
            text.push_str(&format!("\n\nYou are working in the user's \"{}\" space. Its brief:\n{}", self.space_handle.as_deref().unwrap_or(""), self.brief.trim()));
        }
        if let Some(skills) = &self.skills {
            if skills.is_empty() {
                text.push_str("\n\nIn this space do not use any skills.");
            } else {
                text.push_str(&format!("\n\nIn this space use only these skills: {}. Do not load any other skill.", skills.join(", ")));
            }
        }
        text
    }

    /// Whether a tool may run in this resolved scope. `None` scope allows everything.
    pub fn allows_tool(&self, tool: &str) -> bool {
        self.tools.as_ref().is_none_or(|list| list.iter().any(|t| t == tool))
    }

    /// Whether a skill is available in this resolved scope. `None` scope allows everything.
    pub fn allows_skill(&self, skill: &str) -> bool {
        self.skills.as_ref().is_none_or(|list| list.iter().any(|s| s == skill))
    }
}

/// Normalises a name into a handle: lowercase ASCII alphanumerics joined by single dashes.
pub fn handle_for(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    out
}

/// Resolves the global settings with an optional space's overrides layered on top.
pub fn resolve(settings: &Settings, space: Option<&Space>) -> Resolved {
    let o = space.map(|s| &s.overrides);
    let p = space.map(|s| &s.persona);
    let pick = |over: Option<&Option<String>>, base: &str| over.and_then(|v| v.clone()).unwrap_or_else(|| base.to_owned());
    let provider = pick(o.and_then(|o| Some(&o.provider)), &settings.provider);
    let model = pick(o.and_then(|o| Some(&o.model)), &settings.model);
    let summary_model = pick(o.and_then(|o| Some(&o.summary_model)), &settings.summary_model);
    let decision_model = pick(o.and_then(|o| Some(&o.decision_model)), &settings.decision_model);
    let child_model = pick(o.and_then(|o| Some(&o.child_model)), &settings.child_model);
    let agent_cwd = pick(o.and_then(|o| Some(&o.agent_cwd)), &settings.agent_cwd);
    let max_children = o.and_then(|o| o.max_children).unwrap_or(settings.max_children).max(1);
    let max_depth = o.and_then(|o| o.max_depth).unwrap_or(settings.max_depth).max(1);
    let always_allow = o.and_then(|o| o.always_allow.clone()).unwrap_or_else(|| settings.always_allow.clone());
    let totem = p.and_then(|p| p.totem.clone()).unwrap_or_else(|| settings.pet.clone());
    let pet_name = p
        .and_then(|p| p.name.clone())
        .or_else(|| space.map(|s| s.name.clone()))
        .unwrap_or_default();
    let color = p.and_then(|p| p.color.clone());
    let greeting = p.and_then(|p| p.greeting.clone()).unwrap_or_default();
    Resolved {
        space_id: space.map(|s| s.id.clone()),
        space_handle: space.map(|s| s.handle.clone()),
        provider,
        model,
        summary_model,
        decision_model,
        child_model,
        key_ref: o.and_then(|o| o.key_ref.clone()),
        computer_use: o.and_then(|o| o.computer_use).unwrap_or(settings.computer_use),
        agent_cwd,
        max_children,
        max_depth,
        always_allow,
        tools: o.and_then(|o| o.tools.clone()),
        skills: o.and_then(|o| o.skills.clone()),
        daily_budget_usd: o.and_then(|o| o.daily_budget_usd).or(settings.daily_budget_usd),
        monthly_budget_usd: o.and_then(|o| o.monthly_budget_usd).or(settings.monthly_budget_usd),
        totem,
        pet_name,
        color,
        greeting,
        brief: space.map(|s| s.brief.clone()).unwrap_or_default(),
    }
}

/// The fixed Inbox space record.
pub fn inbox(now_ms: i64) -> Space {
    Space {
        id: INBOX_ID.to_owned(),
        name: "Inbox".to_owned(),
        handle: INBOX_HANDLE.to_owned(),
        purpose: "Everything that has no project of its own.".to_owned(),
        brief: String::new(),
        persona: Persona::default(),
        overrides: Overrides::default(),
        created_at: now_ms,
        updated_at: now_ms,
        version: 1,
        deleted_at: None,
    }
}

/// Picks the live space matching `query` (id, handle, exact name, then unique prefix of name or
/// handle). Ambiguous prefixes return an error naming the candidates.
pub fn find<'a>(spaces: &'a [Space], query: &str) -> Result<Option<&'a Space>, String> {
    let q = query.trim().trim_start_matches('@').to_lowercase();
    if q.is_empty() {
        return Ok(None);
    }
    let live: Vec<&Space> = spaces.iter().filter(|s| s.deleted_at.is_none()).collect();
    if let Some(s) = live.iter().find(|s| s.id.to_lowercase() == q || s.handle == q || s.name.to_lowercase() == q) {
        return Ok(Some(s));
    }
    let matches: Vec<&Space> = live.iter().copied().filter(|s| s.handle.starts_with(&q) || s.name.to_lowercase().starts_with(&q)).collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some(matches[0])),
        _ => Err(format!(
            "More than one space matches \"{query}\": {}. Say the full name.",
            matches.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(name: &str, o: Overrides) -> Space {
        Space {
            id: format!("id-{name}"),
            name: name.to_owned(),
            handle: handle_for(name),
            purpose: String::new(),
            brief: format!("{name} brief"),
            persona: Persona::default(),
            overrides: o,
            created_at: 1,
            updated_at: 1,
            version: 1,
            deleted_at: None,
        }
    }

    #[test]
    fn handles_are_lowercase_and_dashed() {
        assert_eq!(handle_for("Workmate Dev"), "workmate-dev");
        assert_eq!(handle_for("  Client: Acme!! 2026 "), "client-acme-2026");
        assert_eq!(handle_for("---"), "");
    }

    #[test]
    fn unset_space_fields_inherit_global_settings() {
        let mut global = Settings::default();
        global.provider = "anthropic".into();
        global.model = "claude".into();
        global.max_children = 4;
        global.always_allow = vec!["git status".into()];
        global.pet = "shumba".into();
        global.computer_use = true;
        let hub = resolve(&global, None);
        assert_eq!(hub.provider, "anthropic");
        assert_eq!(hub.model, "claude");
        assert_eq!(hub.max_children, 4);
        assert_eq!(hub.always_allow, vec!["git status"]);
        assert_eq!(hub.totem, "shumba");
        assert!(hub.computer_use);
        assert!(!hub.space_id.is_some());
        assert!(hub.tools.is_none() && hub.allows_tool("anything"));
        assert_eq!(hub.pet_name_or("Shumba"), "Shumba", "the hub pet keeps its totem's name");
        assert_eq!(hub.prompt_notes(), "");

        let bare = resolve(&global, Some(&space("Bare", Overrides::default())));
        assert_eq!(bare.provider, "anthropic");
        assert_eq!(bare.model, "claude");
        assert_eq!(bare.always_allow, vec!["git status"]);
        assert_eq!(bare.totem, "shumba");
        assert!(bare.computer_use);
        assert_eq!(bare.pet_name, "Bare", "unnamed pet takes the space name");
        assert_eq!(bare.brief, "Bare brief");
        assert_eq!(bare.pet_name_or("Shumba"), "Bare");
        assert!(bare.prompt_notes().contains("Bare brief") && !bare.prompt_notes().contains("skills"), "{}", bare.prompt_notes());
    }

    #[test]
    fn space_overrides_win_including_empty_lists_and_budgets() {
        let mut global = Settings::default();
        global.provider = "openai".into();
        global.model = "gpt".into();
        global.computer_use = true;
        let o = Overrides {
            provider: Some("openrouter".into()),
            model: Some("savant".into()),
            key_ref: Some("client-acme".into()),
            computer_use: Some(false),
            max_children: Some(1),
            always_allow: Some(Vec::new()),
            tools: Some(vec!["journal_search".into()]),
            skills: Some(vec!["research".into()]),
            daily_budget_usd: Some(5.0),
            ..Default::default()
        };
        let s = space("Client Acme", o);
        let r = resolve(&global, Some(&s));
        assert_eq!(r.provider, "openrouter");
        assert_eq!(r.model, "savant");
        assert_eq!(r.key_ref.as_deref(), Some("client-acme"));
        assert!(!r.computer_use);
        assert!(r.always_allow.is_empty(), "an explicit empty list overrides the global one");
        assert!(r.allows_tool("journal_search") && !r.allows_tool("pomodoro_start"));
        assert!(r.allows_skill("research") && !r.allows_skill("deploy"));
        assert!(r.prompt_notes().contains("use only these skills: research"), "{}", r.prompt_notes());
        assert_eq!(r.daily_budget_usd, Some(5.0));
        assert_eq!(r.monthly_budget_usd, None, "unset budget inherits the unbounded global cap");
        let mut capped = global.clone();
        capped.daily_budget_usd = Some(20.0);
        capped.monthly_budget_usd = Some(200.0);
        let inherited = resolve(&capped, Some(&space("Client Acme", Overrides::default())));
        assert_eq!((inherited.daily_budget_usd, inherited.monthly_budget_usd), (Some(20.0), Some(200.0)), "a space inherits the global caps");
        let overridden = resolve(&capped, Some(&space("Big", Overrides { monthly_budget_usd: Some(50.0), ..Default::default() })));
        assert_eq!((overridden.daily_budget_usd, overridden.monthly_budget_usd), (Some(20.0), Some(50.0)), "each cap overrides independently");
        assert_eq!(r.space_handle.as_deref(), Some("client-acme"));
    }

    #[test]
    fn persona_overrides_global_pet() {
        let global = Settings::default();
        let mut s = space("Design", Overrides::default());
        s.persona = Persona { totem: Some("nzou".into()), name: Some("Tembo".into()), color: Some("#ff8800".into()), greeting: Some("Ready to draw.".into()) };
        let r = resolve(&global, Some(&s));
        assert_eq!(r.totem, "nzou");
        assert_eq!(r.pet_name, "Tembo");
        assert_eq!(r.color.as_deref(), Some("#ff8800"));
        assert_eq!(r.greeting, "Ready to draw.");
    }

    #[test]
    fn find_matches_id_handle_name_and_unique_prefixes() {
        let spaces = vec![inbox(1), space("Workmate Dev", Overrides::default()), space("Client Acme", Overrides::default()), space("Client Beta", Overrides::default())];
        assert_eq!(find(&spaces, "workmate dev").unwrap().unwrap().handle, "workmate-dev");
        assert_eq!(find(&spaces, "@work").unwrap().unwrap().name, "Workmate Dev");
        assert_eq!(find(&spaces, "inbox").unwrap().unwrap().id, INBOX_ID);
        let amb = find(&spaces, "client").unwrap_err();
        assert!(amb.contains("Client Acme") && amb.contains("Client Beta"), "{amb}");
        assert!(find(&spaces, "nope").unwrap().is_none());
        assert!(find(&spaces, "").unwrap().is_none());
    }
}
