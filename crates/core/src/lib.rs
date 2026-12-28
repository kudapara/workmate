//! Workmate core: everything that is not pixels.
//!
//! This crate has no UI dependency so it builds and tests the same on macOS, Linux and Windows.
//!
//! - [`journal`]: the single local timeline every quest, note, sticky and focus session lands in.
//! - [`command`]: the rule-based quest parser that works with no AI key at all.
//! - [`pomodoro`]: the focus/break timer as a pure state machine.
//! - [`presence`]: whether the person is using the computer right now, and their stop on screen work.
//! - [`approval`]: the policy deciding which agent tool calls run, ask first, or never run.
//! - [`pi`]: the client for the Pi agent sidecar (`pi --mode rpc`, JSON lines over stdio).
//! - [`mcp`]: a small MCP server exposing the journal to the agent.
//! - [`worklog`]: one entry for each piece of work an agent finished, kept in the journal.
//! - [`meeting`]: listening to a call: noticing it, cutting it into utterances, the transcript.
//! - [`spaces`]: project-scoped slices of Workmate that inherit from the global settings.
//! - [`budget`]: token/cost metering and per-space budget caps.
//! - [`lease`]: exclusive, expiring leases on shared resources such as the screen.
//! - [`link`]: what devices say to each other, and who may connect.
//! - [`mirror`]: copies between the journal and this device's replica, both ways.
//! - [`replica`]: one device's copy of the shared state, in a form that merges with the others'.
//! - [`settings`] and [`paths`]: where things live on each platform.

pub mod approval;
pub mod budget;
pub mod command;
pub mod decisions;
pub mod delegation;
pub mod journal;
pub mod lease;
pub mod link;
pub mod mcp;
pub mod meeting;
pub mod mirror;
pub mod paths;
pub mod pi;
pub mod pomodoro;
pub mod presence;
pub mod progress;
pub mod replica;
pub mod roam;
pub mod session;
pub mod sessions;
pub mod settings;
pub mod skills;
pub mod spaces;
pub mod voice;
pub mod worklog;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Start of the local day containing `now_ms`, given the local UTC offset in seconds.
pub fn day_start_ms(now_ms: i64, utc_offset_secs: i64) -> i64 {
    const DAY: i64 = 86_400_000;
    let local = now_ms + utc_offset_secs * 1000;
    local.div_euclid(DAY) * DAY - utc_offset_secs * 1000
}

/// `YYYY-MM-DD HH:MM` for `ms` shifted by `utc_offset_secs` (pass `0` for UTC).
pub fn format_stamp(ms: i64, utc_offset_secs: i64) -> String {
    let secs = ms.div_euclid(1000) + utc_offset_secs;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm), valid across the whole proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

/// `HH:MM` for `ms` shifted by `utc_offset_secs`.
pub fn format_clock(ms: i64, utc_offset_secs: i64) -> String {
    format_stamp(ms, utc_offset_secs)[11..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_follow_the_calendar() {
        assert_eq!(format_stamp(0, 0), "1970-01-01 00:00");
        assert_eq!(format_stamp(951_782_400_000, 0), "2000-02-29 00:00");
        assert_eq!(format_stamp(1_798_761_599_000, 0), "2026-12-31 23:59");
        assert_eq!(format_stamp(1_798_761_599_000, 2 * 3600), "2027-01-01 01:59");
        assert_eq!(format_stamp(-1000, 0), "1969-12-31 23:59");
        assert_eq!(format_clock(90 * 60_000, 3600), "02:30");
    }

    #[test]
    fn day_start_respects_the_offset() {
        // 01:30 UTC on some day: in UTC+2 it is 03:30 local, so the day began at 22:00 UTC the day before.
        let now = 20_000 * 86_400_000 + 90 * 60_000;
        let start = day_start_ms(now, 2 * 3600);
        assert_eq!((now - start) / 60_000, 3 * 60 + 30);
        assert_eq!(day_start_ms(now, 0) % 86_400_000, 0);
    }
}
