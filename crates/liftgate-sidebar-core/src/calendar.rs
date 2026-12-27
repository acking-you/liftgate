//! Shared period totals for the overview and individual accounts.
use std::collections::HashMap;

use liftgate_types::pricing::UsageSeriesResponse;
use time::{Duration, OffsetDateTime, UtcOffset};

use crate::{SidebarActivity, SidebarDay};

/// Midnight on Monday 25 weeks ago through tomorrow. Computing each local
/// midnight separately keeps 23- and 25-hour days in the right column.
pub(crate) struct Calendar {
    pub bounds: Vec<u64>,
    first_day: String,
}

impl Calendar {
    pub fn local(offset_minutes: Option<i32>) -> Self {
        let now = OffsetDateTime::now_utc();
        let fallback = offset_minutes
            .and_then(|m| UtcOffset::from_whole_seconds(m.checked_mul(60)?).ok())
            .unwrap_or(UtcOffset::UTC);
        let offset = UtcOffset::local_offset_at(now).unwrap_or(fallback);
        let today = now.to_offset(offset).date();
        let count = 25 * 7 + i64::from(today.weekday().number_from_monday());
        let first = today - Duration::days(count - 1);
        let bounds = (0..=count)
            .map(|n| {
                let midnight = (first + Duration::days(n)).midnight();
                let local =
                    UtcOffset::local_offset_at(midnight.assume_offset(offset)).unwrap_or(offset);
                midnight.assume_offset(local).unix_timestamp() as u64 * 1000
            })
            .collect();
        Self {
            bounds,
            first_day: first.to_string(),
        }
    }

    /// Reject a partial or differently bucketed response instead of treating missing days as zero.
    pub fn summarize(&self, series: UsageSeriesResponse) -> Option<Report> {
        let count = self.bounds.len() - 1;
        if series.intervals.len() != count {
            return None;
        }
        let mut report = Report {
            total: self.empty(),
            providers: HashMap::new(),
        };
        for (i, (interval, pair)) in series
            .intervals
            .into_iter()
            .zip(self.bounds.windows(2))
            .enumerate()
        {
            if pair != [interval.start_unix_ms, interval.end_unix_ms] {
                return None;
            }
            let left = count - i;
            report.total.push(
                left,
                SidebarDay {
                    tokens: interval.tokens.total(),
                    cost_usd: interval.cost_usd,
                    calls: interval.calls,
                },
                interval.cache_savings_usd,
                interval.unpriced_calls,
            );
            for p in interval.by_provider {
                let account = report
                    .providers
                    .entry(p.provider_id)
                    .or_insert_with(|| self.empty());
                account.push(
                    left,
                    SidebarDay {
                        tokens: p.tokens.total(),
                        cost_usd: p.cost_usd,
                        calls: p.calls,
                    },
                    p.cache_savings_usd,
                    p.unpriced_calls,
                );
            }
        }
        Some(report)
    }

    pub fn empty(&self) -> SidebarActivity {
        SidebarActivity {
            first_day: self.first_day.clone(),
            day_count: self.bounds.len() - 1,
            ..SidebarActivity::default()
        }
    }
}

pub(crate) struct Report {
    pub total: SidebarActivity,
    pub providers: HashMap<String, SidebarActivity>,
}

impl SidebarActivity {
    fn push(&mut self, left: usize, day: SidebarDay, savings: f64, unpriced: u64) {
        if left == 1 {
            self.tokens_1d = day.tokens;
            self.cost_1d_usd = day.cost_usd;
            self.calls_1d = day.calls;
        }
        if left <= 30 {
            self.tokens_30d = self.tokens_30d.saturating_add(day.tokens);
            self.cost_30d_usd += day.cost_usd;
            self.calls_30d = self.calls_30d.saturating_add(day.calls);
            self.cache_savings_30d_usd += savings;
            self.unpriced_calls_30d = self.unpriced_calls_30d.saturating_add(unpriced);
        }
        // A sparse series is enough for every chart, including a completely idle account.
        if day.tokens != 0 || day.calls != 0 || day.cost_usd != 0.0 {
            self.days.insert(self.day_count - left, day);
        }
    }
}
