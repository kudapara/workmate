//! Installing and listing Agent Skills for the Pi agent.
//!
//! A skill is a folder with a `SKILL.md` file whose frontmatter names and describes it. Pi scans
//! `<agent-dir>/skills/` at start-up (and the shared `~/.agents/skills/` folder), advertises each
//! skill to the model, and loads the full instructions only when a task calls for it.

use std::path::{Path, PathBuf};

use crate::paths;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// Folder name (the stable id used for removing it).
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Where the skill lives: `workmate` for Workmate's own folder, `shared` for ~/.agents/skills.
    pub source: &'static str,
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && ((value.starts_with('"') && value.ends_with('"')) || (value.starts_with('\'') && value.ends_with('\''))) {
        value[1..value.len() - 1].to_owned()
    } else {
        value.to_owned()
    }
}

/// Reads the frontmatter block of a SKILL.md file: `(name, description)`.
pub fn frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    // Enough YAML for these two keys: a value on the key's line, or a block (`>`, `|`, or
    // nothing) continued on the indented lines below it, which is how long descriptions are written.
    let mut fields: Vec<(String, String)> = Vec::new();
    for raw in lines {
        if raw.trim() == "---" {
            break;
        }
        let indented = raw.starts_with([' ', '\t']);
        let line = raw.trim();
        if indented {
            if let Some((_, value)) = fields.last_mut() {
                if !line.is_empty() {
                    if !value.is_empty() {
                        value.push(' ');
                    }
                    value.push_str(line);
                }
            }
        } else if let Some((key, value)) = line.split_once(':') {
            let value = value.trim();
            let block = matches!(value.trim_end_matches(['-', '+']), ">" | "|");
            fields.push((key.trim().to_owned(), if block { String::new() } else { value.to_owned() }));
        }
    }
    let field = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| unquote(v)).filter(|v| !v.is_empty());
    (field("name"), field("description"))
}

/// Reads the skill in one directory, or `None` if it has no valid SKILL.md.
fn read_skill(dir: &Path, source: &'static str) -> Option<Skill> {
    let file = dir.join("SKILL.md");
    let text = std::fs::read_to_string(file).ok()?;
    let (name, description) = frontmatter(&text);
    let id = dir.file_name()?.to_string_lossy().into_owned();
    let description = description?;
    let name = name.unwrap_or_else(|| id.clone());
    Some(Skill { id, name, description, path: dir.to_path_buf(), source })
}

fn walk_skill_dirs(root: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 || !root.is_dir() {
        return;
    }
    if root.join("SKILL.md").is_file() {
        out.push(root.to_path_buf());
        return; // a skill's supporting files don't contain nested skills to scan
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).collect();
    dirs.sort();
    for dir in dirs {
        walk_skill_dirs(&dir, out, depth + 1);
    }
}

/// Finds skills in a skills directory (which may contain skill folders or be a skill itself).
pub fn list_in(root: &Path, source: &'static str) -> Vec<Skill> {
    let mut dirs = Vec::new();
    walk_skill_dirs(root, &mut dirs, 0);
    dirs.into_iter().filter_map(|d| read_skill(&d, source)).collect()
}

/// All skills the agent can see: Workmate's own installed ones and the user's shared ones.
pub fn list_all(workmate_root: &Path, shared_root: &Path) -> Vec<Skill> {
    let mut skills = list_in(workmate_root, "workmate");
    let mut shared = list_in(shared_root, "shared");
    shared.retain(|s| !skills.iter().any(|w| w.name.eq_ignore_ascii_case(&s.name) || w.id == s.id));
    skills.extend(shared);
    skills.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    skills
}

fn resolve_source(source: &str) -> Result<PathBuf, String> {
    let source = source.trim().trim_matches('"');
    if source.is_empty() {
        return Err("Say which skill folder to add, for example: skill add ~/.agents/skills/hyperframes".into());
    }
    let direct = if let Some(rest) = source.strip_prefix("~/") { paths::home_dir().join(rest) } else { PathBuf::from(source) };
    if direct.exists() {
        return Ok(direct);
    }
    // A bare name can mean one of the user's existing shared skills, or one already on disk.
    let shared = paths::global_skills_dir().join(source);
    if shared.exists() {
        return Ok(shared);
    }
    if let Ok(cwd) = std::env::current_dir() {
        let here = cwd.join(source);
        if here.exists() {
            return Ok(here);
        }
    }
    Err(format!("I couldn't find a skill at \"{source}\" (or in ~/.agents/skills)."))
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistrySkill {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Human-readable source, e.g. Anthropic's official Agent Skills repository.
    pub source: &'static str,
    pub repo: &'static str,
    pub path: &'static str,
}

/// Curated skills from two trusted, public GitHub repositories. The list is static so the UI
/// works offline; installing one downloads it with git.
pub const REGISTRY: &[RegistrySkill] = &[
    RegistrySkill { id: "pdf", name: "PDF", description: "Read, extract, merge, split and create PDF files.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/pdf" },
    RegistrySkill { id: "docx", name: "Word documents", description: "Create, read, edit and manipulate Word .docx documents.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/docx" },
    RegistrySkill { id: "xlsx", name: "Excel spreadsheets", description: "Create, read, edit and analyse Excel .xlsx spreadsheets.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/xlsx" },
    RegistrySkill { id: "pptx", name: "PowerPoint decks", description: "Create and edit PowerPoint decks and presentations.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/pptx" },
    RegistrySkill { id: "frontend-design", name: "Frontend design", description: "Design guidance for building distinctive, intentional user interfaces.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/frontend-design" },
    RegistrySkill { id: "webapp-testing", name: "Web app testing", description: "Test local web apps with Playwright: clicks, screenshots and debugging.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/webapp-testing" },
    RegistrySkill { id: "web-artifacts-builder", name: "Web artifacts builder", description: "Build multi-component HTML artifacts with React, Tailwind and shadcn/ui.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/web-artifacts-builder" },
    RegistrySkill { id: "mcp-builder", name: "MCP builder", description: "Build high-quality MCP servers and tools for LLMs.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/mcp-builder" },
    RegistrySkill { id: "skill-creator", name: "Skill creator", description: "Create new skills, improve existing ones and measure performance.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/skill-creator" },
    RegistrySkill { id: "doc-coauthoring", name: "Doc co-authoring", description: "Structured workflow for co-authoring docs, specs and proposals.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/doc-coauthoring" },
    RegistrySkill { id: "canvas-design", name: "Canvas design", description: "Create posters, art and visual designs as PNG and PDF.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/canvas-design" },
    RegistrySkill { id: "algorithmic-art", name: "Algorithmic art", description: "Create generative art with p5.js and seeded randomness.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/algorithmic-art" },
    RegistrySkill { id: "brand-guidelines", name: "Brand guidelines", description: "Apply Anthropic's brand colours and typography to documents and pages.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/brand-guidelines" },
    RegistrySkill { id: "theme-factory", name: "Theme factory", description: "Style documents, slides and pages with ten preset themes.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/theme-factory" },
    RegistrySkill { id: "slack-gif-creator", name: "Slack GIF creator", description: "Make animated GIFs optimised for Slack.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/slack-gif-creator" },
    RegistrySkill { id: "internal-comms", name: "Internal comms", description: "Write internal communications in established company formats.", source: "Anthropic · official", repo: "https://github.com/anthropics/skills.git", path: "skills/internal-comms" },
    RegistrySkill { id: "browser-tools", name: "Browser tools", description: "Interactive browser automation via Chrome DevTools Protocol.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "browser-tools" },
    RegistrySkill { id: "vscode", name: "VS Code diffs", description: "VS Code integration for viewing diffs and comparing files.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "vscode" },
    RegistrySkill { id: "youtube-transcript", name: "YouTube transcripts", description: "Fetch YouTube transcripts for summarisation and analysis.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "youtube-transcript" },
    RegistrySkill { id: "transcribe", name: "Transcribe", description: "Local speech-to-text transcription on Apple Silicon macOS.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "transcribe" },
    RegistrySkill { id: "brave-search", name: "Brave search", description: "Web search and content extraction via the Brave Search API.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "brave-search" },
    RegistrySkill { id: "gccli", name: "Google Calendar CLI", description: "Google Calendar CLI for events and availability.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "gccli" },
    RegistrySkill { id: "gdcli", name: "Google Drive CLI", description: "Google Drive CLI for searching, uploading and sharing files.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "gdcli" },
    RegistrySkill { id: "gmcli", name: "Gmail CLI", description: "Gmail CLI for searching, reading and sending email.", source: "Pi Skills · MIT", repo: "https://github.com/badlogic/pi-skills.git", path: "gmcli" },
];

/// Looks up a registry skill by id, name or case-insensitive name.
pub fn find_registry(query: &str) -> Option<&'static RegistrySkill> {
    let q = query.trim().to_lowercase();
    REGISTRY.iter().find(|s| s.id.eq_ignore_ascii_case(&q) || s.name.eq_ignore_ascii_case(&q))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("could not create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("could not read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&src).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            continue; // don't copy links out of a skill folder
        }
        if entry.file_name() == ".git" {
            continue; // version history is not part of the skill
        }
        if meta.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| format!("could not copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && !id.contains(['/', '\\'])
}


/// Where a skill named in `skill add` comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A folder already on this computer.
    Local(PathBuf),
    /// A registry entry, which has to be downloaded first.
    Registry(&'static RegistrySkill),
    /// A GitHub (or other git) repository that may hold one or more skills.
    Repo(String),
}

/// Recognises a repository address to install skills from: `https://…`, `git@…`, `ssh://…` and
/// the shorthand `github.com/owner/repo`. Returns it tidied, or `None` for anything else.
pub fn repo_url(source: &str) -> Option<String> {
    let s = source.trim().trim_matches(|c: char| c == '"' || c == '\'');
    let lower = s.to_lowercase();
    let url = if lower.starts_with("https://") || lower.starts_with("git@") || lower.starts_with("ssh://") {
        s.to_owned()
    } else if lower.starts_with("github.com/") || lower.starts_with("www.github.com/") {
        format!("https://{s}")
    } else {
        return None;
    };
    // What a browser adds after the address is not part of it.
    let url = url.split(['?', '#']).next().unwrap_or_default();
    Some(url.trim_end_matches('/').to_owned())
}

/// Addresses that look like repositories but that I will not download from, and why.
fn refused_url(source: &str) -> Option<&'static str> {
    let lower = source.trim().trim_matches(|c: char| c == '"' || c == '\'').to_lowercase();
    ["http://", "git://", "ftp://", "ftps://", "file://"].iter().any(|scheme| lower.starts_with(scheme)).then_some(
        "I only download skills over https or ssh, where what arrives is what the address holds. Use the https:// address of the repository.",
    )
}

/// What to clone and which part of it to install, read from a repository address. A link copied
/// from a GitHub page (`…/owner/repo/tree/<branch>/<folder>`, or `…/blob/<branch>/<folder>/SKILL.md`)
/// names one branch and one folder; a plain address names the whole repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoRef {
    pub clone_url: String,
    pub branch: Option<String>,
    /// The folder inside the repository to install from; empty for all of it.
    pub path: String,
}

pub fn repo_ref(url: &str) -> Result<RepoRef, String> {
    let whole = || RepoRef { clone_url: url.to_owned(), branch: None, path: String::new() };
    let lower = url.to_lowercase();
    let Some(host) = ["https://github.com/", "https://www.github.com/"].iter().find(|h| lower.starts_with(**h)) else { return Ok(whole()) };
    let parts: Vec<&str> = url[host.len()..].split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return Err("That GitHub address has no repository in it. It should look like https://github.com/owner/repo".into());
    }
    let clone_url = format!("https://github.com/{}/{}", parts[0], parts[1]);
    match parts.get(2).copied() {
        None => Ok(RepoRef { clone_url, branch: None, path: String::new() }),
        Some(kind @ ("tree" | "blob")) if parts.len() >= 4 => {
            let mut folders = parts[4..].to_vec();
            if kind == "blob" {
                folders.pop(); // the file itself; its folder is the skill
            }
            if parts[3].starts_with('-') || folders.iter().any(|f| *f == ".." || *f == "." || f.starts_with('-')) {
                return Err("That address has a branch or folder I will not follow.".into());
            }
            Ok(RepoRef { clone_url, branch: Some(parts[3].to_owned()), path: folders.join("/") })
        }
        Some(_) => Err("I can install from a repository (https://github.com/owner/repo) or from a folder in one (…/tree/main/folder), not from that kind of GitHub page.".into()),
    }
}

/// Works out what `source` names, without downloading or copying anything. A path or a folder
/// that holds a skill wins; a bare registry name is the registry's, even if some unrelated
/// folder of that name happens to be nearby.
pub fn locate(source: &str) -> Result<Source, String> {
    if let Some(why) = refused_url(source) {
        return Err(why.to_owned());
    }
    if let Some(url) = repo_url(source) {
        repo_ref(&url)?;
        return Ok(Source::Repo(url));
    }
    let local = resolve_source(source).and_then(|resolved| {
        if resolved.is_file() {
            if resolved.file_name().is_some_and(|n| n == "SKILL.md") {
                resolved.parent().map(Path::to_path_buf).ok_or_else(|| "that file has no parent folder".to_owned())
            } else {
                Err(format!("{} is not a skill folder or a SKILL.md file.", resolved.display()))
            }
        } else {
            Ok(resolved)
        }
    });
    match (local, find_registry(source)) {
        (Ok(dir), Some(entry)) if !dir.join("SKILL.md").is_file() => Ok(Source::Registry(entry)),
        (Ok(dir), _) => Ok(Source::Local(dir)),
        (Err(_), Some(entry)) => Ok(Source::Registry(entry)),
        (Err(why), None) => Err(format!("{why} It is not in the trusted registry either. Try \"skills\" to see what is available.")),
    }
}

/// How long a registry download may take before it is given up on.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// A registry skill downloaded to a temporary folder, which is deleted when this is dropped.
#[derive(Debug)]
pub struct Fetched {
    root: PathBuf,
    /// The skill's own folder inside the download.
    pub dir: PathBuf,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Downloads a registry skill with git. Slow (seconds to minutes): call it off the UI thread and
/// without holding the session.
pub fn fetch(entry: &RegistrySkill) -> Result<Fetched, String> {
    fetch_from(entry.repo, entry.path, entry.id)
}

/// The transports git may use for a download. Tests widen it to reach a repository on disk.
#[cfg(not(test))]
const PROTOCOLS: &str = "https:ssh";
#[cfg(test)]
const PROTOCOLS: &str = "https:ssh:file";

/// Clones `repo` into a fresh temporary folder, waiting at most [`FETCH_TIMEOUT`].
fn clone_repo(repo: &str, branch: Option<&str>, dest: &Path, what: &str) -> Result<(), String> {
    let mut command = std::process::Command::new("git");
    command.args(["clone", "--depth", "1", "--quiet", "--single-branch", "--no-tags"]);
    if let Some(branch) = branch {
        command.args(["--branch", branch]);
    }
    command
        // After `--` nothing in the address can be read as an option to git.
        .arg("--")
        .arg(repo)
        .arg(dest)
        // No other transport, whatever the address or a redirect asks for.
        .env("GIT_ALLOW_PROTOCOL", PROTOCOLS)
        // Found on the login shell's PATH too, never waiting on a password prompt nobody can see.
        .env("PATH", crate::pi::search_path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| format!("Downloading {what} needs git, and I could not run it: {e}"))?;
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if started.elapsed() > FETCH_TIMEOUT => {
                child.kill().ok();
                child.wait().ok();
                return Err(format!("Downloading {what} took too long; check the connection and try again."));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            std::io::Read::read_to_string(&mut stderr, &mut err).ok();
        }
        let why = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("git clone failed").trim().to_owned();
        return Err(format!("Could not download {what} from {repo}: {why}"));
    }
    Ok(())
}

fn temp_root() -> PathBuf {
    // Two downloads started in the same millisecond must not share a folder.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("workmate-skill-dl-{}-{}-{n}", std::process::id(), crate::now_ms()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn fetch_from(repo: &str, path: &str, id: &str) -> Result<Fetched, String> {
    let root = temp_root();
    let fetched = Fetched { dir: root.join(path), root };
    clone_repo(repo, None, &fetched.root, &format!("\"{id}\""))?;
    if !fetched.dir.join("SKILL.md").is_file() {
        return Err(format!("The download of \"{id}\" has no skill at {path}; the registry entry may be out of date."));
    }
    Ok(fetched)
}

/// Downloads a whole repository with git; it may hold one skill or many. Slow (seconds to
/// minutes): call it off the UI thread and without holding the session. The returned
/// [`Fetched::dir`] is the repository's root folder.
pub fn fetch_repo(repo: &str) -> Result<Fetched, String> {
    let wanted = repo_ref(repo)?;
    // Made before the download so that it is cleaned up however this ends.
    let mut fetched = Fetched { root: temp_root(), dir: PathBuf::new() };
    let clone = fetched.root.join(repo_name(&wanted.clone_url));
    clone_repo(&wanted.clone_url, wanted.branch.as_deref(), &clone, "the repository")?;
    fetched.dir = if wanted.path.is_empty() { clone } else { clone.join(&wanted.path) };
    if !fetched.dir.is_dir() {
        return Err(format!("There is no folder \"{}\" in that repository.", wanted.path));
    }
    Ok(fetched)
}

/// The folder name a repository is cloned into, so a repository that is itself one skill keeps
/// its own name as the skill id.
fn repo_name(repo: &str) -> String {
    let last = repo.trim_end_matches('/').rsplit(|c| c == '/' || c == ':').next().unwrap_or("repo");
    let last = last.strip_suffix(".git").unwrap_or(last);
    if last.is_empty() || last == "." || last == ".." { "repo".to_owned() } else { last.to_owned() }
}

/// Finds every skill folder (a folder holding `SKILL.md`) inside a downloaded repository.
fn skill_dirs_in(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    walk_skill_dirs(root, &mut dirs, 0);
    dirs.sort();
    dirs
}

/// Installs every skill found in a downloaded repository. Each result is one skill, or why it
/// was skipped (for example because it is already installed).
pub fn install_repo(root: &Path, workmate_root: &Path) -> Result<Vec<Result<Skill, String>>, String> {
    let dirs = skill_dirs_in(root);
    if dirs.is_empty() {
        return Err("No SKILL.md files were found in that repository, so there is nothing to install.".to_owned());
    }
    // A problem is reported by where the skill is in the repository, not by the temporary download.
    let within = |dir: &Path, why: String| why.replace(&dir.display().to_string(), &dir.strip_prefix(root).ok().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("the repository")).display().to_string());
    Ok(dirs.iter().map(|dir| install_directory(dir, workmate_root).map_err(|why| within(dir, why))).collect())
}

/// Installs a skill from a folder on this computer.
pub fn install_directory(dir: &Path, workmate_root: &Path) -> Result<Skill, String> {
    let parsed = read_skill(dir, "workmate").ok_or_else(|| format!("No valid SKILL.md with a name and description was found in {}.", dir.display()))?;
    let dest = workmate_root.join(&parsed.id);
    if !valid_id(&parsed.id) {
        return Err(format!("The skill's folder name \"{}\" is not safe to install.", parsed.id));
    }
    if dest.exists() {
        return Err(format!("Skill \"{}\" is already installed. Remove it first with: skill remove {}", parsed.id, parsed.id));
    }
    // The agent already reads the shared folder, so a copy would only be a second, stale one.
    if let (Ok(real), Ok(shared)) = (dir.canonicalize(), paths::global_skills_dir().canonicalize()) {
        if real.starts_with(&shared) {
            return Err(format!("\"{}\" is in ~/.agents/skills, which I already read. There is nothing to install.", parsed.name));
        }
    }
    std::fs::create_dir_all(workmate_root).map_err(|e| format!("could not create the skills folder: {e}"))?;
    if let Err(why) = copy_tree(dir, &dest) {
        // Half a skill must not be left behind looking installed.
        std::fs::remove_dir_all(&dest).ok();
        return Err(why);
    }
    Ok(Skill { path: dest, source: "workmate", ..parsed })
}

/// Installs a local skill folder or a skill from the trusted registry, downloading it if need
/// be. This blocks for the length of a download; the app uses [`locate`], [`fetch`] and
/// [`install_directory`] separately so that it does not.
pub fn install(source: &str, workmate_root: &Path) -> Result<Skill, String> {
    match locate(source)? {
        Source::Local(dir) => install_directory(&dir, workmate_root),
        Source::Registry(entry) => install_directory(&fetch(entry)?.dir, workmate_root),
        Source::Repo(url) => {
            let fetched = fetch_repo(&url)?;
            let results = install_repo(&fetched.dir, workmate_root)?;
            let mut first = None;
            let mut errors = Vec::new();
            for result in results {
                match result {
                    Ok(skill) => {
                        if first.is_none() {
                            first = Some(skill);
                        }
                    }
                    Err(e) => errors.push(e),
                }
            }
            first.ok_or_else(|| errors.into_iter().next().unwrap_or_else(|| "No skills were installed.".to_owned()))
        }
    }
}

/// Removes one of Workmate's installed skills by folder id or by its frontmatter name.
pub fn remove(query: &str, workmate_root: &Path) -> Result<Skill, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Say which skill to remove: skill remove <name>".into());
    }
    let skills = list_in(workmate_root, "workmate");
    let found = skills.into_iter().find(|s| s.id == query || s.name.eq_ignore_ascii_case(query));
    let Some(skill) = found else {
        return Err(format!("No skill named \"{query}\" is installed in Workmate. Type \"skills\" to see installed skills."));
    };
    if !valid_id(&skill.id) {
        return Err(format!("Refusing to remove a suspicious skill folder name \"{}\".", skill.id));
    }
    // Only ever delete inside Workmate's own skills folder, even if a link in it points elsewhere.
    let inside = match (skill.path.canonicalize(), workmate_root.canonicalize()) {
        (Ok(real), Ok(root)) => real != root && real.starts_with(&root),
        _ => false,
    };
    if !inside {
        return Err(format!("\"{}\" does not live in Workmate's skills folder, so I left it alone.", skill.name));
    }
    std::fs::remove_dir_all(&skill.path).map_err(|e| format!("could not remove {}: {e}", skill.path.display()))?;
    Ok(skill)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("workmate-skills-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_skill(root: &Path, id: &str, name: &str, description: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\nDo the thing.\n")).unwrap();
        std::fs::write(dir.join("scripts/run.sh"), "echo hi\n").unwrap();
    }

    #[test]
    fn reads_frontmatter_and_finds_nested_skills() {
        let (name, desc) = frontmatter("---\nname: \"pdf-tools\"\ndescription: Extract PDFs.\nother: x\n---\nbody");
        assert_eq!(name.as_deref(), Some("pdf-tools"));
        assert_eq!(desc.as_deref(), Some("Extract PDFs."));
        assert_eq!(frontmatter("no frontmatter"), (None, None));

        let root = temp_dir("scan");
        make_skill(&root.join("group"), "html-tools", "html-tools", "Build pages.");
        let found = list_in(&root, "workmate");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "html-tools");
        assert_eq!(found[0].id, "html-tools");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn installs_copies_and_removes_a_skill() {
        let base = temp_dir("install");
        let shared = base.join("shared");
        let workmate = base.join("workmate-skills");
        make_skill(&shared, "code-review", "code-review", "Review a pull request carefully.");
        let installed = install(&shared.join("code-review").to_string_lossy(), &workmate).unwrap();
        assert_eq!(installed.id, "code-review");
        assert_eq!(installed.source, "workmate");
        assert!(workmate.join("code-review/SKILL.md").is_file());
        assert!(workmate.join("code-review/scripts/run.sh").is_file(), "supporting files are copied too");
        assert!(install(&shared.join("code-review").to_string_lossy(), &workmate).is_err(), "no silent overwrite");
        let all = list_all(&workmate, &shared);
        assert_eq!(all.iter().filter(|s| s.id == "code-review").count(), 1, "shared copy is hidden behind the installed one");
        let removed = remove("code-review", &workmate).unwrap();
        assert_eq!(removed.id, "code-review");
        assert!(!workmate.join("code-review").exists());
        assert!(remove("code-review", &workmate).is_err());
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn long_descriptions_written_as_yaml_blocks_are_read() {
        let folded = "---\nname: hyperframes\ndescription: >\n  Mandatory entry point for video work.\n  Read this first.\nlicense: MIT\n---\nbody";
        assert_eq!(frontmatter(folded), (Some("hyperframes".into()), Some("Mandatory entry point for video work. Read this first.".into())));
        let continued = "---\nname: docs\ndescription: Editable docs people share,\n  comment on and export.\n---\n";
        assert_eq!(frontmatter(continued).1.as_deref(), Some("Editable docs people share, comment on and export."));
        let colon = "---\ndescription: \"Use when: the user asks\"\nname: x\n---\n";
        assert_eq!(frontmatter(colon), (Some("x".into()), Some("Use when: the user asks".into())));
        assert_eq!(frontmatter("---\nname: x\ndescription: |\n---\n").1, None, "an empty block is no description");
    }

    #[cfg(unix)]
    #[test]
    fn removing_never_reaches_outside_the_skills_folder() {
        let base = temp_dir("contain");
        let (outside, root) = (base.join("elsewhere"), base.join("skills"));
        make_skill(&outside, "precious", "precious", "Not Workmate's to delete.");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let err = remove("precious", &root).unwrap_err();
        assert!(err.contains("left it alone"), "{err}");
        assert!(outside.join("precious/SKILL.md").is_file());
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn version_history_is_not_copied_with_a_skill() {
        let base = temp_dir("git");
        make_skill(&base.join("src"), "notes", "notes", "Take notes.");
        std::fs::create_dir_all(base.join("src/notes/.git")).unwrap();
        std::fs::write(base.join("src/notes/.git/HEAD"), "ref").unwrap();
        install(&base.join("src/notes").to_string_lossy(), &base.join("out")).unwrap();
        assert!(base.join("out/notes/SKILL.md").is_file() && !base.join("out/notes/.git").exists());
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn rejects_folders_without_a_usable_skill_md() {
        let base = temp_dir("invalid");
        let bad = base.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("SKILL.md"), "---\nname: bad\n---\nno description").unwrap();
        let err = install(&bad.to_string_lossy(), &base.join("out")).unwrap_err();
        assert!(err.contains("SKILL.md"));
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn a_registry_name_is_the_registrys_unless_a_real_skill_is_named() {
        assert_eq!(locate("pdf"), Ok(Source::Registry(find_registry("pdf").unwrap())));
        assert_eq!(locate("Excel spreadsheets"), Ok(Source::Registry(find_registry("xlsx").unwrap())));
        let base = temp_dir("locate");
        // A folder that only shares the name is not what was asked for; a skill at a path is.
        std::fs::create_dir_all(base.join("plain/pdf")).unwrap();
        make_skill(&base.join("mine"), "pdf", "pdf", "My own PDF skill.");
        assert_eq!(locate(&base.join("mine/pdf").to_string_lossy()), Ok(Source::Local(base.join("mine/pdf"))));
        assert_eq!(locate(&base.join("mine/pdf/SKILL.md").to_string_lossy()), Ok(Source::Local(base.join("mine/pdf"))));
        assert!(locate("no-such-skill-anywhere").unwrap_err().contains("registry"));
        assert!(locate(&base.join("mine/pdf/scripts/run.sh").to_string_lossy()).is_err());
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn every_registry_entry_has_its_own_id_and_a_folder_of_that_name() {
        for (i, entry) in REGISTRY.iter().enumerate() {
            assert!(valid_id(entry.id) && entry.repo.starts_with("https://github.com/") && !entry.description.is_empty(), "{entry:?}");
            // The installed folder is the last part of the path, and "Installed" is shown by id.
            assert_eq!(entry.path.rsplit('/').next(), Some(entry.id), "{entry:?}");
            assert!(REGISTRY[..i].iter().all(|other| other.id != entry.id && !other.name.eq_ignore_ascii_case(entry.name)), "{entry:?} is listed twice");
        }
    }

    /// A download from a local git repository standing in for GitHub: the skill arrives, the
    /// temporary copy is cleaned up, and failures say why.
    #[test]
    fn a_registry_skill_is_downloaded_with_git_and_cleaned_up() {
        let base = temp_dir("fetch");
        let repo = base.join("repo");
        make_skill(&repo.join("skills"), "notes", "notes", "Take notes.");
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").output().map(|o| o.status.success()).unwrap_or(false);
        if !(git(&["init", "--quiet"]) && git(&["add", "."]) && git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "--quiet", "-m", "x"])) {
            eprintln!("skipped: git is not available");
            return;
        }
        let url = format!("file://{}", repo.display());
        let fetched = fetch_from(&url, "skills/notes", "notes").unwrap();
        let temporary = fetched.root.clone();
        let installed = install_directory(&fetched.dir, &base.join("out")).unwrap();
        assert_eq!(installed.id, "notes");
        assert!(base.join("out/notes/scripts/run.sh").is_file() && !base.join("out/notes/.git").exists());
        drop(fetched);
        assert!(!temporary.exists(), "the download is not left behind");
        let wrong = fetch_from(&url, "skills/gone", "gone").unwrap_err();
        assert!(wrong.contains("out of date"), "{wrong}");
        let missing = fetch_from(&format!("file://{}", base.join("nowhere").display()), "x", "x").unwrap_err();
        assert!(missing.contains("Could not download"), "{missing}");
        std::fs::remove_dir_all(base).ok();
    }

    /// A folder link installs only that folder's skill; a wrong folder or branch says so; and
    /// nothing is left in the temporary folder either way.
    #[test]
    fn a_link_to_one_folder_of_a_repository_installs_only_that_skill() {
        let base = temp_dir("subpath");
        let repo = base.join("pack");
        make_skill(&repo.join("skills"), "notes", "notes", "Take notes.");
        make_skill(&repo.join("skills"), "other", "other", "Something else.");
        std::fs::create_dir_all(repo.join("skills/broken")).unwrap();
        std::fs::write(repo.join("skills/broken/SKILL.md"), "---\nname: broken\n---\n").unwrap();
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").output().map(|o| o.status.success()).unwrap_or(false);
        if !(git(&["init", "--quiet", "-b", "main"]) && git(&["add", "."]) && git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "--quiet", "-m", "x"])) {
            eprintln!("skipped: git is not available");
            return;
        }
        let url = format!("file://{}", repo.display());
        // Other tests download at the same time, so look only for this test's repositories.
        let left_behind = || std::fs::read_dir(std::env::temp_dir()).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().starts_with("workmate-skill-dl-") && (e.path().join("pack").exists() || e.path().join("nowhere").exists())).count();
        // The whole repository: both good skills, and the broken one named by its place in it.
        let fetched = fetch_repo(&url).unwrap();
        let results = install_repo(&fetched.dir, &base.join("all")).unwrap();
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 2);
        let problem = results.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert!(problem.contains("in skills/broken.") && !problem.contains("workmate-skill-dl"), "{problem}");
        drop(fetched);
        // One folder of it, as the clone step sees a GitHub folder link.
        let clone = base.join("one-clone");
        clone_repo(&url, Some("main"), &clone, "the repository").unwrap();
        let only = install_repo(&clone.join("skills/notes"), &base.join("one")).unwrap();
        assert_eq!(only.len(), 1);
        assert!(base.join("one/notes/SKILL.md").is_file() && !base.join("one/other").exists());
        // A branch that is not there fails with git's reason.
        let missing = clone_repo(&url, Some("no-such-branch"), &base.join("x"), "the repository").unwrap_err();
        assert!(missing.contains("Could not download"), "{missing}");
        assert!(fetch_repo(&format!("file://{}", base.join("nowhere").display())).is_err());
        assert_eq!(left_behind(), 0, "no download is left behind, even after a failure");
        std::fs::remove_dir_all(base).ok();
    }

    /// A real GitHub folder link, end to end.
    #[test]
    #[ignore = "downloads a repository from GitHub"]
    fn a_real_github_folder_link_installs_one_skill() {
        let base = temp_dir("real-link");
        let Ok(Source::Repo(url)) = locate("https://github.com/anthropics/skills/tree/main/skills/pdf?x=1") else { panic!() };
        let fetched = fetch_repo(&url).unwrap();
        let results = install_repo(&fetched.dir, &base.join("out")).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].as_ref().map(|s| s.id.as_str()), Ok("pdf"));
        assert!(fetch_repo("https://github.com/anthropics/skills/tree/main/skills/no-such-skill").unwrap_err().contains("no folder"));
        std::fs::remove_dir_all(base).ok();
    }

    /// Against the real repositories: every entry is where the registry says and reads as a skill.
    #[test]
    #[ignore = "downloads the two registry repositories from GitHub"]
    fn the_registry_matches_the_real_repositories() {
        let mut clones: Vec<(&str, Fetched)> = Vec::new();
        for entry in REGISTRY {
            if !clones.iter().any(|(repo, _)| *repo == entry.repo) {
                clones.push((entry.repo, fetch(entry).unwrap()));
            }
            let root = &clones.iter().find(|(repo, _)| *repo == entry.repo).unwrap().1.root;
            let skill = read_skill(&root.join(entry.path), "workmate");
            assert!(skill.as_ref().is_some_and(|s| s.id == entry.id && s.description.len() > 20), "{}: {skill:?}", entry.id);
        }
    }

    #[test]
    fn registry_has_trusted_sources_and_finds_skills_by_id_or_name() {
        assert!(REGISTRY.iter().any(|s| s.repo.contains("anthropics/skills")));
        assert!(REGISTRY.iter().any(|s| s.repo.contains("badlogic/pi-skills")));
        assert_eq!(find_registry("xlsx").unwrap().name, "Excel spreadsheets");
        assert_eq!(find_registry("Excel spreadsheets").unwrap().id, "xlsx");
        assert_eq!(find_registry("browser-tools").unwrap().source, "Pi Skills · MIT");
        assert!(find_registry("does-not-exist").is_none());
    }


    #[test]
    fn a_github_url_is_recognised_as_a_repository() {
        assert_eq!(repo_url("https://github.com/badlogic/pi-skills"), Some("https://github.com/badlogic/pi-skills".into()));
        assert_eq!(repo_url("https://github.com/badlogic/pi-skills/"), Some("https://github.com/badlogic/pi-skills".into()));
        assert_eq!(repo_url("github.com/anthropics/skills"), Some("https://github.com/anthropics/skills".into()));
        assert_eq!(repo_url("git@github.com:me/my-skills.git"), Some("git@github.com:me/my-skills.git".into()));
        assert_eq!(repo_url("  \"https://gitlab.com/me/skills\"  "), Some("https://gitlab.com/me/skills".into()));
        assert_eq!(repo_url("https://github.com/me/skills?tab=readme-ov-file#install"), Some("https://github.com/me/skills".into()));
        // Transports that can be tampered with on the way are refused, with the reason.
        for unsafe_url in ["http://github.com/me/skills", "git://example.com/skills", "file:///etc"] {
            assert_eq!(repo_url(unsafe_url), None);
            assert!(locate(unsafe_url).unwrap_err().contains("https or ssh"), "{unsafe_url}");
        }
        // A link copied from a GitHub page names a branch and a folder.
        let whole = |url: &str| RepoRef { clone_url: url.into(), branch: None, path: String::new() };
        assert_eq!(repo_ref("https://github.com/anthropics/skills"), Ok(whole("https://github.com/anthropics/skills")));
        assert_eq!(repo_ref("https://github.com/anthropics/skills.git"), Ok(whole("https://github.com/anthropics/skills.git")));
        assert_eq!(repo_ref("git@github.com:me/my-skills.git"), Ok(whole("git@github.com:me/my-skills.git")));
        let page = RepoRef { clone_url: "https://github.com/anthropics/skills".into(), branch: Some("main".into()), path: "skills/pdf".into() };
        assert_eq!(repo_ref("https://github.com/anthropics/skills/tree/main/skills/pdf"), Ok(page.clone()));
        assert_eq!(repo_ref("https://github.com/anthropics/skills/blob/main/skills/pdf/SKILL.md"), Ok(page));
        assert_eq!(repo_ref("https://github.com/me/skills/tree/v2").unwrap().path, "");
        for bad in ["https://github.com/anthropics", "https://github.com/me/skills/issues/4", "https://github.com/me/skills/tree/main/../../etc", "https://github.com/me/skills/tree/--upload-pack=x/a"] {
            assert!(repo_ref(bad).is_err() && locate(bad).is_err(), "{bad}");
        }
        assert_eq!(repo_url("pdf"), None);
        assert_eq!(repo_url("~/skills/x"), None);
        assert_eq!(locate("https://github.com/badlogic/pi-skills"), Ok(Source::Repo("https://github.com/badlogic/pi-skills".into())));
        assert_eq!(repo_name("https://github.com/badlogic/pi-skills.git"), "pi-skills");
        assert_eq!(repo_name("git@github.com:me/my-skills.git"), "my-skills");
    }

    #[test]
    fn a_repository_installs_every_skill_it_holds() {
        let base = temp_dir("repo-install");
        let repo = base.join("my-skills");
        make_skill(&repo.join("skills"), "alpha", "alpha", "First skill.");
        make_skill(&repo, "beta", "beta", "Second skill.");
        let results = install_repo(&repo, &base.join("out")).unwrap();
        let names: Vec<String> = results.into_iter().map(|r| r.unwrap().name).collect();
        assert_eq!(names, vec!["beta", "alpha"], "repository order");
        assert!(base.join("out/alpha/SKILL.md").is_file() && base.join("out/beta/SKILL.md").is_file());
        // Installing again does not overwrite; each conflict is reported.
        let again = install_repo(&repo, &base.join("out")).unwrap();
        assert!(again.iter().all(|r| r.is_err()));
        // A repo with no skills says so.
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(install_repo(&empty, &base.join("out")).unwrap_err().contains("No SKILL.md"));
        // A repo that is itself one skill keeps the repo name as the skill's folder (id).
        let single = base.join("single-skill");
        make_skill(&single, ".", "single-skill", "Just one.");
        let results = install_repo(&single, &base.join("out2")).unwrap();
        assert_eq!(results.len(), 1);
        let skill = results.into_iter().next().unwrap().unwrap();
        assert_eq!(skill.id, "single-skill");
        std::fs::remove_dir_all(base).ok();
    }

}
