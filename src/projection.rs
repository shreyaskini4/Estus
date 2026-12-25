use chrono::{Duration, NaiveDate};

use crate::db::DailyWrites;

/// Maximum number of projected days before capping display to `"> 30 years"`.
pub const MAX_PROJECTION_DAYS: u64 = 365 * 30;

/// Maximum allowed "what-if" write reduction percentage.
pub const MAX_WHAT_IF_CUT_PCT: f64 = 90.0;

/// Number of recent days averaged by [`avg_14d_daily_bytes`].
pub const AVG_WINDOW_DAYS: usize = 14;

/// Estimated SSD lifespan projection based on observed wear rate and daily writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifespanProjection {
    pub days_left: Option<u64>,
    pub projected_date: Option<NaiveDate>,
    pub effective_daily_bytes: u64,
    pub bytes_per_percent: Option<u64>,
    pub label: String,
}

/// Computes the average daily total bytes written over up to the last 14 days.
///
/// Sorts a copy of `daily_writes` by date ascending and averages the most recent
/// `min(len, 14)` entries using `u128` arithmetic to prevent overflow.
/// Returns `0` if `daily_writes` is empty.
pub fn avg_14d_daily_bytes(daily_writes: &[DailyWrites]) -> u64 {
    if daily_writes.is_empty() {
        return 0;
    }

    let mut sorted = daily_writes.to_vec();
    sorted.sort_by_key(|dw| dw.date);

    let count = sorted.len().min(AVG_WINDOW_DAYS);
    let start_idx = sorted.len() - count;
    let total_bytes: u128 = sorted[start_idx..]
        .iter()
        .map(|dw| dw.total_bytes() as u128)
        .sum();

    (total_bytes / count as u128).min(u64::MAX as u128) as u64
}

/// Projects remaining SSD lifespan until 100% `percentage_used`.
///
/// `what_if_cut_pct` is clamped to `0.0..=90.0` (with `NaN` treated as `0.0`).
/// Uses `u128` arithmetic when computing remaining bytes and days to avoid overflow.
pub fn project_lifespan(
    percent_used: u8,
    total_host_bytes_written: u64,
    daily_bytes: u64,
    what_if_cut_pct: f64,
    today: NaiveDate,
) -> LifespanProjection {
    let cut = if what_if_cut_pct.is_nan() {
        0.0
    } else {
        what_if_cut_pct.clamp(0.0, MAX_WHAT_IF_CUT_PCT)
    };
    let effective_daily_bytes = (daily_bytes as f64 * (1.0 - cut / 100.0)).round() as u64;

    if percent_used >= 100 {
        let proj = LifespanProjection {
            days_left: Some(0),
            projected_date: Some(today),
            effective_daily_bytes,
            bytes_per_percent: Some(total_host_bytes_written / percent_used as u64),
            label: "Reached 100%".to_string(),
        };
        return proj;
    }

    let bytes_per_percent = if percent_used > 0 {
        Some(total_host_bytes_written / percent_used as u64)
    } else {
        None
    };

    if percent_used == 0 || effective_daily_bytes == 0 {
        return LifespanProjection {
            days_left: None,
            projected_date: None,
            effective_daily_bytes,
            bytes_per_percent,
            label: "Indefinite".to_string(),
        };
    }

    let bpp = bytes_per_percent.expect("percent_used > 0 guarantees bytes_per_percent");
    let remaining_bytes = (100 - percent_used) as u128 * bpp as u128;
    let days = (remaining_bytes / effective_daily_bytes as u128).min(u64::MAX as u128) as u64;

    let projected_date = if days > MAX_PROJECTION_DAYS {
        None
    } else {
        today.checked_add_signed(Duration::days(days as i64))
    };

    let mut proj = LifespanProjection {
        days_left: Some(days),
        projected_date,
        effective_daily_bytes,
        bytes_per_percent,
        label: String::new(),
    };
    proj.label = format_projected_summary(&proj);
    proj
}

/// Formats a concise human-readable summary for a [`LifespanProjection`].
pub fn format_projected_summary(proj: &LifespanProjection) -> String {
    match (proj.days_left, proj.projected_date) {
        (Some(0), _) => "Reached 100%".to_string(),
        (None, _) => "Indefinite".to_string(),
        (Some(days), None) if days > MAX_PROJECTION_DAYS => "> 30 years".to_string(),
        (Some(days), Some(date)) => {
            let unit = if days == 1 { "day" } else { "days" };
            format!(
                "~{} {} (reaches 100% around {})",
                format_with_commas(days),
                unit,
                date.format("%B %Y")
            )
        }
        (Some(days), None) => {
            let unit = if days == 1 { "day" } else { "days" };
            format!("~{} {}", format_with_commas(days), unit)
        }
    }
}

fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_day(year: i32, month: u32, day: u32, active_bytes: u64, gap_bytes: u64) -> DailyWrites {
        DailyWrites {
            date: NaiveDate::from_ymd_opt(year, month, day).unwrap(),
            active_bytes,
            gap_bytes,
        }
    }

    #[test]
    fn test_zero_percent_used_is_indefinite() {
        let today = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let proj = project_lifespan(0, 50_000_000_000, 10_000_000_000, 0.0, today);
        assert_eq!(proj.days_left, None);
        assert_eq!(proj.projected_date, None);
        assert_eq!(proj.bytes_per_percent, None);
        assert_eq!(proj.effective_daily_bytes, 10_000_000_000);
        assert_eq!(proj.label, "Indefinite");
        assert_eq!(format_projected_summary(&proj), "Indefinite");
    }

    #[test]
    fn test_zero_write_rate_is_indefinite() {
        let today = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let proj = project_lifespan(25, 250_000_000_000, 0, 0.0, today);
        assert_eq!(proj.days_left, None);
        assert_eq!(proj.projected_date, None);
        assert_eq!(proj.bytes_per_percent, Some(10_000_000_000));
        assert_eq!(proj.effective_daily_bytes, 0);
        assert_eq!(proj.label, "Indefinite");
        assert_eq!(format_projected_summary(&proj), "Indefinite");
    }

    #[test]
    fn test_hundred_percent_used_is_reached_100() {
        let today = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let proj = project_lifespan(100, 1_000_000_000_000, 10_000_000_000, 0.0, today);
        assert_eq!(proj.days_left, Some(0));
        assert_eq!(proj.projected_date, Some(today));
        assert_eq!(proj.label, "Reached 100%");
        assert_eq!(format_projected_summary(&proj), "Reached 100%");

        let over = project_lifespan(105, 1_050_000_000_000, 0, 50.0, today);
        assert_eq!(over.days_left, Some(0));
        assert_eq!(over.projected_date, Some(today));
        assert_eq!(over.label, "Reached 100%");
    }

    #[test]
    fn test_normal_14d_rate_and_projected_month_year() {
        let today = NaiveDate::from_ymd_opt(2025, 4, 15).unwrap();
        // 10% used with 100 TB written -> 10 TB per percent, 900 TB remaining.
        // At ~633.8 GB/day -> 1420 days -> 2029-03-05 -> "March 2029".
        let total_written = 100_000_000_000_000u64;
        let remaining = 900_000_000_000_000u64;
        let daily = remaining / 1_420;
        let daily_data: Vec<DailyWrites> = (1..=14)
            .map(|d| make_day(2025, 4, d, daily, 0))
            .collect();
        let avg = avg_14d_daily_bytes(&daily_data);
        assert_eq!(avg, daily);

        let proj = project_lifespan(10, total_written, avg, 0.0, today);
        assert_eq!(proj.bytes_per_percent, Some(10_000_000_000_000));
        assert_eq!(proj.effective_daily_bytes, daily);
        assert_eq!(proj.days_left, Some(1_420));
        assert_eq!(
            proj.projected_date,
            today.checked_add_signed(Duration::days(1_420))
        );
        assert_eq!(
            proj.label,
            "~1,420 days (reaches 100% around March 2029)"
        );
        assert_eq!(format_projected_summary(&proj), proj.label);
    }

    #[test]
    fn test_what_if_50_pct_cut_doubles_remaining_days() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let base = project_lifespan(20, 200_000_000_000, 10_000_000_000, 0.0, today);
        let halved = project_lifespan(20, 200_000_000_000, 10_000_000_000, 50.0, today);

        assert_eq!(base.days_left, Some(80));
        assert_eq!(halved.days_left, Some(160));
        assert_eq!(halved.effective_daily_bytes, 5_000_000_000);
    }

    #[test]
    fn test_what_if_clamped_to_90_pct_and_zero() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let at_90 = project_lifespan(20, 200_000_000_000, 10_000_000_000, 90.0, today);
        let over_90 = project_lifespan(20, 200_000_000_000, 10_000_000_000, 150.0, today);
        assert_eq!(at_90, over_90);
        assert_eq!(at_90.effective_daily_bytes, 1_000_000_000);
        assert_eq!(at_90.days_left, Some(800));

        let at_0 = project_lifespan(20, 200_000_000_000, 10_000_000_000, 0.0, today);
        let negative = project_lifespan(20, 200_000_000_000, 10_000_000_000, -25.0, today);
        assert_eq!(at_0, negative);
    }

    #[test]
    fn test_over_30_year_cap() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        // 1% used with 1 TB written -> 99 TB remaining at 1 GB/day -> 99,000 days (> 30 years)
        let proj = project_lifespan(1, 1_000_000_000_000, 1_000_000_000, 0.0, today);
        assert!(proj.days_left.unwrap() > MAX_PROJECTION_DAYS);
        assert_eq!(proj.projected_date, None);
        assert_eq!(proj.label, "> 30 years");
        assert_eq!(format_projected_summary(&proj), "> 30 years");
    }

    #[test]
    fn test_avg_14d_daily_bytes_empty_fewer_and_more_than_14_days() {
        assert_eq!(avg_14d_daily_bytes(&[]), 0);

        let fewer = vec![
            make_day(2026, 11, 1, 10_000, 0),
            make_day(2026, 11, 2, 15_000, 5_000),
            make_day(2026, 11, 3, 30_000, 0),
        ];
        assert_eq!(avg_14d_daily_bytes(&fewer), 20_000);

        let mut more = Vec::new();
        // First 5 days: 500,000 each (should be ignored)
        for day in 1..=5 {
            more.push(make_day(2026, 11, day, 500_000, 0));
        }
        // Last 14 days: 10,000 total each (8,000 active + 2,000 gap)
        for day in 6..=19 {
            more.push(make_day(2026, 11, day, 8_000, 2_000));
        }
        assert_eq!(avg_14d_daily_bytes(&more), 10_000);

        more.reverse();
        assert_eq!(avg_14d_daily_bytes(&more), 10_000);
    }
}
