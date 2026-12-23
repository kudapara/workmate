//! Briefing and reporting for delegated worker agents.
//!
//! A parent agent delegates through the `delegate_task` MCP tool. The worker starts with a fresh
//! conversation and only sees what the parent passes in the goal and context, so the briefing
//! must be self-contained. What comes back is the worker's final reply plus a receipt the runtime
//! builds from the worker's own tool calls, so the parent gets both an account and the evidence.

use crate::progress::Step;

/// The instruction message that starts a delegated worker.
pub fn worker_prompt(role: &str, goal: &str, context: &str) -> String {
    let role = role.trim();
    let goal = goal.trim();
    let context = context.trim();
    let mut out = String::from("You are a delegated worker agent working for another Workmate agent.\n");
    if !role.is_empty() {
        out.push_str(&format!("Your role: {role}.\n"));
    }
    out.push_str(&format!("Goal: {goal}\n"));
    if !context.is_empty() {
        out.push_str(&format!("\nContext from the parent agent:\n{context}\n"));
    }
    out.push_str(
        "\nCarry this out now. You have a fresh conversation and cannot see the parent's chat, so rely on the goal and context above. \
You cannot ask the user questions; make reasonable decisions and say what you assumed. \
You may be working in the same folder as other agents, so check a file before editing it and do not undo changes you did not make. \
When you are done, send your final reply as a concise report of what you did, what you found, any files you changed, and any problems or follow-ups.",
    );
    out
}

/// Files the worker wrote or edited, taken from its tool calls, in first-seen order.
pub fn touched_files(steps: &[Step]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for step in steps {
        let what = step.what.trim();
        let path = ["write: ", "edit: "].iter().find_map(|prefix| what.strip_prefix(prefix));
        if let Some(path) = path {
            let path = path.trim().to_owned();
            if !path.is_empty() && !files.contains(&path) {
                files.push(path);
            }
        }
    }
    files
}

/// A receipt the runtime builds from what the worker actually did: the progress summary line, the
/// failed calls and every tool call in order, plus the files it is known to have changed.
pub fn receipt(steps: &[Step], summary_line: Option<&str>) -> String {
    let mut out = String::from("Receipt from Workmate (built from the worker's tool calls):\n");
    match summary_line.map(str::trim).filter(|l| !l.is_empty()) {
        Some(line) => out.push_str(&format!("Summary: {line}\n")),
        None => out.push_str("Summary: no tool calls were recorded.\n"),
    }
    let failed = steps.iter().filter(|s| s.failed.is_some()).count();
    out.push_str(&format!("Tool calls: {} ({} failed)\n", steps.len(), failed));
    let files = touched_files(steps);
    if !files.is_empty() {
        out.push_str("Files written or edited:\n");
        for file in files {
            out.push_str(&format!("- {file}\n"));
        }
    }
    if !steps.is_empty() {
        out.push_str("Calls in order:\n");
        for (i, step) in steps.iter().enumerate() {
            match &step.failed {
                Some(why) => out.push_str(&format!("{}. {} (FAILED: {})\n", i + 1, step.what.trim(), why.trim())),
                None => out.push_str(&format!("{}. {}\n", i + 1, step.what.trim())),
            }
        }
    }
    out.trim_end().to_owned()
}

/// The result text handed back to the parent agent for one delegated task.
pub fn result_text(index: Option<(usize, usize)>, role: &str, goal: &str, status: &str, result: &str, error: &str, receipt: &str, worktree: Option<&str>) -> String {
    let mut out = String::new();
    if let Some((i, total)) = index {
        out.push_str(&format!("Subagent {i}/{total}: {goal}\n"));
    } else {
        out.push_str(&format!("Subagent: {goal}\n"));
    }
    if !role.trim().is_empty() {
        out.push_str(&format!("Role: {}\n", role.trim()));
    }
    out.push_str(&format!("Status: {status}\n"));
    if status == "done" {
        out.push_str("Final report:\n");
        out.push_str(result.trim());
        out.push('\n');
    } else {
        out.push_str("Error: ");
        out.push_str(if error.trim().is_empty() { "the worker did not finish." } else { error.trim() });
        out.push('\n');
    }
    if let Some(worktree) = worktree.filter(|w| !w.trim().is_empty()) {
        out.push_str(&format!("Isolated worktree: {worktree}\n"));
    }
    if !receipt.trim().is_empty() {
        out.push_str(receipt.trim());
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(what: &str) -> Step {
        Step { what: what.into(), failed: None }
    }

    #[test]
    fn the_worker_brief_carries_goal_context_and_role() {
        let prompt = worker_prompt("reviewer", "Review src/auth.rs", "The project is at /repo.");
        assert!(prompt.contains("Your role: reviewer."));
        assert!(prompt.contains("Goal: Review src/auth.rs"));
        assert!(prompt.contains("Context from the parent agent:\nThe project is at /repo."));
        assert!(prompt.contains("cannot ask the user questions"));
        assert!(prompt.contains("check a file before editing it"));
        let bare = worker_prompt("", "Say hello", "");
        assert!(!bare.contains("Your role"));
        assert!(!bare.contains("Context from the parent agent"));
    }

    #[test]
    fn receipts_list_summary_files_and_calls_in_order() {
        let steps = vec![
            step("read: src/auth.rs"),
            step("edit: src/auth.rs"),
            Step { what: "bash: cargo test".into(), failed: Some("2 tests failed".into()) },
            step("write: /repo/notes.md"),
            step("edit: src/auth.rs"),
        ];
        assert_eq!(touched_files(&steps), vec!["src/auth.rs", "/repo/notes.md"], "deduplicated, write/edit only");
        let r = receipt(&steps, Some("Done in 5s · 1 command, 2 file edits, 1 file lookup, 1 failed"));
        assert!(r.contains("Summary: Done in 5s"));
        assert!(r.contains("Tool calls: 5 (1 failed)"));
        assert!(r.contains("- src/auth.rs\n- /repo/notes.md"));
        assert!(r.contains("3. bash: cargo test (FAILED: 2 tests failed)"));
        assert!(r.contains("5. edit: src/auth.rs"));
        assert_eq!(receipt(&[], None), "Receipt from Workmate (built from the worker's tool calls):\nSummary: no tool calls were recorded.\nTool calls: 0 (0 failed)");
    }

    #[test]
    fn result_text_reports_success_or_failure_with_the_receipt() {
        let receipt = receipt(&[step("bash: cargo test")], Some("Done in 5s · 1 command"));
        let done = result_text(Some((1, 2)), "coder", "Fix the build", "done", "Fixed it.", "", &receipt, None);
        assert!(done.starts_with("Subagent 1/2: Fix the build\nRole: coder\nStatus: done\nFinal report:\nFixed it.\n"));
        assert!(done.contains("Receipt from Workmate"));
        let failed = result_text(None, "", "Research X", "failed", "", "depth limit reached", "", Some("/tmp/wt/x"));
        assert!(failed.contains("Status: failed\nError: depth limit reached\n"));
        assert!(failed.contains("Isolated worktree: /tmp/wt/x"));
    }
}
