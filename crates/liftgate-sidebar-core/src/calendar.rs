//! Exact proleptic Gregorian local calendar math for daily cost bars and 26-week activity heatmaps.

const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_MIN: i64 = 60_000;

/// Number of weekly columns rendered in the Token Activity heatmap (`26` weeks ≈ 6 months).
pub const HEATMAP_WEEKS: usize = 26;
/// Number of trailing days shown in the Cost Estimation bar chart.
pub const COST_BAR_DAYS: usize = 21;
/// Number of trailing days aggregated for the 30-day summary counters.
pub const WINDOW_30D_DAYS: usize = 30;

/// Calendar metadata for a single local day bucket.
#[derive(Clone, Debug)]
pub struct LocalDaySlot {
    pub start_unix_ms: u64,
    pub end_unix_ms: u64,
    pub year: i32,
    pub month: u8,
    pub day: u8,
    /// Monday = `0`, ..., Sunday = `6`.
    pub weekday: u8,
    pub date_iso: String,
    pub short_label: String,
}

/// Computes the local day grid ending on today's local day, spanning `HEATMAP_WEEKS` aligned weeks
/// (Monday..Sunday rows), together with the ascending `bounds` array for `GET /api/telemetry/usage/series`.
#[must_use]
pub fn build_local_day_grid(
    now_unix_ms: u64,
    tz_offset_mins: i32,
) -> (Vec<LocalDaySlot>, Vec<u64>) {
    let clamped_offset = i64::from(tz_offset_mins.clamp(-14 * 60, 14 * 60));
    let offset_ms = clamped_offset.saturating_mul(MS_PER_MIN);
    let now_i64 = i64::try_from(now_unix_ms).unwrap_or(i64::MAX / 2);
    let local_ms = now_i64.saturating_add(offset_ms);
    let today_days = local_ms.div_euclid(MS_PER_DAY);
    // 1970-01-01 was Thursday (index 3 when Monday = 0).
    let today_weekday = (today_days + 3).rem_euclid(7);
    let total_days_i64 = ((HEATMAP_WEEKS as i64 - 1) * 7) + today_weekday + 1;
    let total_days = usize::try_from(total_days_i64).unwrap_or(182);
    let start_day = today_days - (total_days_i64 - 1);

    let mut slots = Vec::with_capacity(total_days);
    let mut bounds = Vec::with_capacity(total_days + 1);

    for idx in 0..total_days {
        let day_index = start_day + idx as i64;
        let start_utc = day_index
            .saturating_mul(MS_PER_DAY)
            .saturating_sub(offset_ms);
        let end_utc = start_utc.saturating_add(MS_PER_DAY);
        let start_ms = u64::try_from(start_utc.max(0)).unwrap_or(0);
        let end_ms = u64::try_from(end_utc.max(0)).unwrap_or(start_ms.saturating_add(86_400_000));
        if idx == 0 {
            bounds.push(start_ms);
        }
        bounds.push(end_ms);
        let (year, month, day) = civil_from_days(day_index);
        let weekday = u8::try_from((day_index + 3).rem_euclid(7)).unwrap_or(0);
        slots.push(LocalDaySlot {
            start_unix_ms: start_ms,
            end_unix_ms: end_ms,
            year,
            month,
            day,
            weekday,
            date_iso: format!("{year:04}-{month:02}-{day:02}"),
            short_label: format!("{month}/{day}"),
        });
    }

    (slots, bounds)
}

/// Howard Hinnant's proleptic Gregorian calendar conversion from days since 1970-01-01.
#[must_use]
fn civil_from_days(days_since_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (
        i32::try_from(year).unwrap_or(1970),
        u8::try_from(m).unwrap_or(1),
        u8::try_from(d).unwrap_or(1),
    )
}
