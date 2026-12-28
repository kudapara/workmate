//! Spending metering and budget caps.
//!
//! Every assistant message reports its token counts and cost; [`crate::journal::Journal::record_usage`]
//! keeps one row per call under the space it was spent in, so spend can be summed per space or
//! across all of them and merged across machines. Caps are per space: a space's own usage counts
//! against its cap (inherited from the global cap when it has no override); the hub's cap counts
//! everything.

use crate::journal::{Journal, Result};
use crate::settings::Settings;
use crate::spaces::{self, Space};

/// Token counts and cost for one model call, as Pi reports them on each assistant message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub provider: String,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Best available total: the provider's billed cost, or Pi's catalog estimate.
    pub cost_usd: f64,
}

/// Spend against caps for one scope (a space, or the hub).
#[derive(Clone, Debug, PartialEq)]
pub struct BudgetStatus {
    pub daily_cap: Option<f64>,
    pub daily_spent: f64,
    pub monthly_cap: Option<f64>,
    pub monthly_spent: f64,
}

impl BudgetStatus {
    /// True when either cap is used up.
    pub fn exhausted(&self) -> bool {
        self.daily_cap.is_some_and(|c| self.daily_spent >= c) || self.monthly_cap.is_some_and(|c| self.monthly_spent >= c)
    }

    /// The cap that is used up, if any, as a message the user can act on.
    pub fn reason(&self) -> Option<String> {
        if let Some(cap) = self.daily_cap.filter(|c| self.daily_spent >= *c) {
            return Some(format!("the daily budget is reached (${:.2} of ${:.2})", self.daily_spent, cap));
        }
        if let Some(cap) = self.monthly_cap.filter(|c| self.monthly_spent >= *c) {
            return Some(format!("the monthly budget is reached (${:.2} of ${:.2})", self.monthly_spent, cap));
        }
        None
    }

    /// The command that raises the cap that is used up, with `<amount>` left to fill in: the
    /// space's own override when that is what set the cap, the global cap otherwise.
    pub fn raise_hint(&self, space: Option<&Space>) -> Option<String> {
        let monthly = if self.daily_cap.is_some_and(|c| self.daily_spent >= c) {
            false
        } else if self.monthly_cap.is_some_and(|c| self.monthly_spent >= c) {
            true
        } else {
            return None;
        };
        let own = space.filter(|s| if monthly { s.overrides.monthly_budget_usd.is_some() } else { s.overrides.daily_budget_usd.is_some() });
        Some(match own {
            Some(space) => format!("space set {} {} <amount>", space.handle, if monthly { "monthly-budget" } else { "budget" }),
            None => format!("budget set {} <amount>", if monthly { "monthly" } else { "daily" }),
        })
    }

    /// One line per cap, e.g. "today $0.42 of $5.00 · this month $3.10 (no cap)".
    pub fn summary(&self) -> String {
        let cap = |c: Option<f64>| c.map(|v| format!("${v:.2}")).unwrap_or_else(|| "no cap".to_owned());
        format!("today ${:.2} of {} · this month ${:.2} of {}", self.daily_spent, cap(self.daily_cap), self.monthly_spent, cap(self.monthly_cap))
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Start of the local month containing `now_ms`, given the local UTC offset in seconds.
pub fn month_start_ms(now_ms: i64, utc_offset_secs: i64) -> i64 {
    let stamp = crate::format_stamp(now_ms, utc_offset_secs);
    let year: i64 = stamp[..4].parse().unwrap_or(1970);
    let month: i64 = stamp[5..7].parse().unwrap_or(1);
    days_from_civil(year, month, 1) * 86_400_000 - utc_offset_secs * 1000
}

/// Spend and caps for `space` (or the hub when `None`) at `now_ms`.
pub fn status(journal: &Journal, settings: &Settings, space: Option<&Space>, now_ms: i64, utc_offset_secs: i64) -> Result<BudgetStatus> {
    let resolved = spaces::resolve(settings, space);
    let day_start = crate::day_start_ms(now_ms, utc_offset_secs);
    let month_start = month_start_ms(now_ms, utc_offset_secs);
    let scope: Vec<String> = space.map(|s| vec![s.id.clone()]).unwrap_or_default();
    let daily_spent = journal.spend_any(&scope, day_start, now_ms + 1)?;
    let monthly_spent = journal.spend_any(&scope, month_start, now_ms + 1)?;
    Ok(BudgetStatus { daily_cap: resolved.daily_budget_usd, daily_spent, monthly_cap: resolved.monthly_budget_usd, monthly_spent })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_starts_line_up_with_the_local_calendar() {
        // 2026-12-31 23:59 UTC is already 2027-01-01 01:59 in UTC+2.
        let at = 1_798_761_599_000;
        assert_eq!(month_start_ms(at, 0), days_from_civil(2026, 12, 1) * 86_400_000);
        assert_eq!(month_start_ms(at, 2 * 3600), days_from_civil(2027, 1, 1) * 86_400_000 - 2 * 3_600_000);
        assert_eq!(month_start_ms(0, 0), 0);
        // A leap February keeps the first on the first.
        let feb = 1_709_164_800_000; // 2024-02-29 00:00 UTC
        assert_eq!(month_start_ms(feb, 0), days_from_civil(2024, 2, 1) * 86_400_000);
    }

    #[test]
    fn status_reports_caps_spend_and_exhaustion() {
        let st = BudgetStatus { daily_cap: Some(5.0), daily_spent: 1.25, monthly_cap: None, monthly_spent: 10.0 };
        assert!(!st.exhausted());
        assert!(st.reason().is_none());
        assert_eq!(st.summary(), "today $1.25 of $5.00 · this month $10.00 of no cap");
        let over = BudgetStatus { daily_cap: None, daily_spent: 0.0, monthly_cap: Some(10.0), monthly_spent: 10.0 };
        assert!(over.exhausted());
        assert!(over.reason().unwrap().contains("monthly budget is reached ($10.00 of $10.00)"));
        let daily = BudgetStatus { daily_cap: Some(2.0), daily_spent: 2.5, monthly_cap: Some(50.0), monthly_spent: 2.5 };
        assert!(daily.reason().unwrap().starts_with("the daily budget"));
        assert!(!BudgetStatus { daily_cap: None, daily_spent: 99.0, monthly_cap: None, monthly_spent: 99.0 }.exhausted(), "no caps means no limit");
    }
}
