//! Where the time of a step goes.
//!
//! Every action on the screen is a chain: look at the window, find the thing, ask a model,
//! send the input, wait for the app, check what came of it. When computer use feels slow there
//! was no telling which link it was. Each step now writes one line with the time of every link,
//! to a file on this computer (`computer-steps.jsonl` in Workmate's data folder), and
//! `workmate computer timings` prints the table.
//!
//! A line holds the tool's name, times and outcomes only: never what was typed, what a target
//! was called or anything read off the screen.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The links of a step, in the order they are shown.
pub const PHASES: &[&str] = &["look", "find", "decide", "act", "settle", "check"];
/// The log is started afresh, keeping one older file, when it passes this size.
const TURN_OVER_AT: u64 = 2 * 1024 * 1024;

/// Where step lines go.
#[derive(Clone, Debug)]
pub enum StepLog {
    Off,
    File(PathBuf),
    /// Kept in memory, for tests.
    Memory(Arc<Mutex<Vec<Value>>>),
}

impl StepLog {
    /// `WORKMATE_STEP_LOG` names the file, or is `off`; otherwise the data folder's
    /// `computer-steps.jsonl`.
    pub fn from_env() -> StepLog {
        match std::env::var("WORKMATE_STEP_LOG")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            Some(off) if off.eq_ignore_ascii_case("off") => StepLog::Off,
            Some(path) => StepLog::File(PathBuf::from(path)),
            None if cfg!(test) => StepLog::Off,
            None => StepLog::File(default_path()),
        }
    }

    fn write(&self, line: Value) {
        match self {
            StepLog::Off => {}
            StepLog::Memory(lines) => lines.lock().unwrap_or_else(|p| p.into_inner()).push(line),
            // A log that cannot be written is not worth failing a step over.
            StepLog::File(path) => {
                use std::io::Write;
                if std::fs::metadata(path).is_ok_and(|meta| meta.len() > TURN_OVER_AT) {
                    let _ = std::fs::rename(path, path.with_extension("jsonl.1"));
                }
                if let Some(folder) = path.parent() {
                    let _ = std::fs::create_dir_all(folder);
                }
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
    }
}

pub fn default_path() -> PathBuf {
    workmate_core::paths::data_dir().join("computer-steps.jsonl")
}

/// The clock of one step.
pub struct Clock {
    tool: String,
    started: Instant,
    spent: Vec<(&'static str, Duration)>,
    notes: serde_json::Map<String, Value>,
}

impl Clock {
    pub fn start(tool: &str) -> Clock {
        Clock {
            tool: tool.to_owned(),
            started: Instant::now(),
            spent: Vec::new(),
            notes: serde_json::Map::new(),
        }
    }

    /// Runs `work` and counts its time to `phase`.
    pub fn time<T>(&mut self, phase: &'static str, work: impl FnOnce() -> T) -> T {
        let began = Instant::now();
        let out = work();
        self.add(phase, began.elapsed());
        out
    }

    pub fn add(&mut self, phase: &'static str, time: Duration) {
        match self.spent.iter_mut().find(|(name, _)| *name == phase) {
            Some((_, total)) => *total += time,
            None => self.spent.push((phase, time)),
        }
    }

    /// Something about the step other than a time: whether the window changed, the effect.
    pub fn note(&mut self, key: &str, value: impl Into<Value>) {
        self.notes.insert(key.to_owned(), value.into());
    }

    pub fn spent(&self, phase: &str) -> Duration {
        self.spent
            .iter()
            .find(|(name, _)| *name == phase)
            .map(|(_, time)| *time)
            .unwrap_or_default()
    }

    /// Writes the step's line. `outcome` is one word: ok, failed, stopped.
    pub fn finish(self, log: &StepLog, outcome: &str) {
        if matches!(log, StepLog::Off) {
            return;
        }
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let ms: serde_json::Map<String, Value> = self
            .spent
            .iter()
            .map(|(phase, time)| ((*phase).to_owned(), json!(time.as_millis() as u64)))
            .collect();
        let mut line = json!({"at": at, "tool": self.tool, "total_ms": self.started.elapsed().as_millis() as u64, "ms": ms, "outcome": outcome});
        for (key, value) in self.notes {
            line[key] = value;
        }
        log.write(line);
    }
}

fn percentile(sorted: &[u64], part: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

/// The table `workmate computer timings` prints: for each tool, how many steps and the median
/// and ninetieth percentile of each link, in milliseconds.
pub fn summary(lines: &str) -> String {
    let mut tools: Vec<(String, Vec<Value>)> = Vec::new();
    for step in lines
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let Some(tool) = step["tool"].as_str().map(str::to_owned) else {
            continue;
        };
        match tools.iter_mut().find(|(name, _)| *name == tool) {
            Some((_, steps)) => steps.push(step),
            None => tools.push((tool, vec![step])),
        }
    }
    if tools.is_empty() {
        return "No steps have been timed yet.".to_owned();
    }
    let mut out = format!("{:<18}{:>6}{:>14}", "tool", "steps", "total");
    for phase in PHASES {
        out.push_str(&format!("{phase:>14}"));
    }
    out.push_str(&format!("{:>11}{:>10}\n", "no change", "unsettled"));
    for (tool, steps) in &tools {
        let column = |read: &dyn Fn(&Value) -> Option<u64>| {
            let mut times: Vec<u64> = steps.iter().filter_map(read).collect();
            times.sort_unstable();
            if times.is_empty() {
                "-".to_owned()
            } else {
                format!("{} / {}", percentile(&times, 0.5), percentile(&times, 0.9))
            }
        };
        out.push_str(&format!(
            "{tool:<18}{:>6}{:>14}",
            steps.len(),
            column(&|s| s["total_ms"].as_u64())
        ));
        for phase in PHASES {
            out.push_str(&format!("{:>14}", column(&|s| s["ms"][*phase].as_u64())));
        }
        let count = |key: &str, value: bool| {
            steps
                .iter()
                .filter(|s| s[key].as_bool() == Some(value))
                .count()
        };
        out.push_str(&format!(
            "{:>11}{:>10}\n",
            count("changed", false),
            count("settled", false)
        ));
    }
    out.push_str("Times are median / 90th percentile in ms. look: pictures taken; find: locating the target; decide: the decisions model choosing; act: input sent; settle: waiting for the window to stop changing; check: reading back and checking the outcome.");
    out
}

/// Reads the step log and prints its table.
pub fn timings(path: Option<&Path>) -> Result<String, String> {
    let path = path.map(Path::to_path_buf).unwrap_or_else(default_path);
    match std::fs::read_to_string(&path) {
        Ok(lines) => Ok(format!("{}\n{}", path.display(), summary(&lines))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(format!("{}\nNo steps have been timed yet.", path.display()))
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_writes_one_line_with_the_time_of_each_link_and_nothing_typed() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log = StepLog::Memory(lines.clone());
        let mut clock = Clock::start("type_text");
        clock.time("act", || std::thread::sleep(Duration::from_millis(3)));
        clock.add("settle", Duration::from_millis(40));
        clock.add("settle", Duration::from_millis(2));
        clock.note("changed", true);
        assert_eq!(clock.spent("settle"), Duration::from_millis(42));
        clock.finish(&log, "ok");
        let lines = lines.lock().unwrap();
        let line = &lines[0];
        assert_eq!(
            (
                line["tool"].as_str(),
                line["outcome"].as_str(),
                line["changed"].as_bool()
            ),
            (Some("type_text"), Some("ok"), Some(true))
        );
        assert!(
            line["ms"]["act"].as_u64().unwrap() >= 3
                && line["ms"]["settle"] == 42
                && line["total_ms"].as_u64().unwrap() >= 3
        );
        let keys: Vec<&String> = line.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 6, "only times and outcomes: {keys:?}");
    }

    #[test]
    fn the_table_gives_the_median_and_the_tail_of_each_link() {
        let lines: String = (1..=10).map(|n| json!({"tool": "click", "total_ms": n * 100, "ms": {"act": n, "settle": n * 10}, "changed": n != 3, "settled": true}).to_string() + "\n").collect::<String>()
            + "not json\n"
            + &json!({"tool": "operate", "total_ms": 2000, "ms": {"decide": 900}}).to_string();
        let table = summary(&lines);
        let click = table.lines().find(|l| l.starts_with("click")).unwrap();
        assert!(
            click.contains("600 / 900") && click.contains("60 / 90") && click.contains("6 / 9"),
            "{click}"
        );
        assert!(
            click.trim_end().ends_with("1         0"),
            "one step changed nothing, none was unsettled: {click}"
        );
        assert!(
            table
                .lines()
                .any(|l| l.starts_with("operate") && l.contains("900 / 900"))
        );
        assert_eq!(summary(""), "No steps have been timed yet.");
    }

    #[test]
    fn the_log_goes_to_a_file_one_line_a_step() {
        let path =
            std::env::temp_dir().join(format!("workmate-steps-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let log = StepLog::File(path.clone());
        Clock::start("click").finish(&log, "ok");
        Clock::start("click").finish(&log, "failed");
        let table = timings(Some(&path)).unwrap();
        assert!(
            table
                .lines()
                .any(|l| l.starts_with("click") && l.split_whitespace().nth(1) == Some("2")),
            "{table}"
        );
        std::fs::remove_file(&path).unwrap();
        assert!(
            timings(Some(&path))
                .unwrap()
                .ends_with("No steps have been timed yet.")
        );
    }
}
