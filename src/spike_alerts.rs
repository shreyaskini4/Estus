//! Rolling-window write-spike detection and culprit-naming alert helpers.

use anyhow::Result;
use rusqlite::{params, Connection};

/// Default rolling window for spike evaluation (10 minutes).
pub const SPIKE_WINDOW_SECS: i64 = 600;

/// Bytes per NVMe `data_units_written` unit (1,000 × 512 bytes).
const BYTES_PER_DATA_UNIT: u64 = 512_000;

/// Decimal bytes per gigabyte (consistent with SMART data-unit scaling across Estus).
const BYTES_PER_GB: f64 = 1_000_000_000.0;

/// Structured event produced when a write spike exceeds the configured threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpikeAlertEvent {
    pub drive_id: String,
    pub drive_label: String,
    pub delta_bytes: u64,
    pub window_secs: i64,
    pub top_process: Option<String>,
    pub top_folder: Option<String>,
    pub message: String,
}

/// Computes total positive bytes written within `[now_ts - window_secs, now_ts]`.
///
/// Accepts `(ts, data_units_written)` snapshots sorted ascending or unsorted.
/// Counter resets/wraps (`current < previous`) are safely ignored (contributes 0).
pub fn rolling_window_delta_bytes(
    snapshots: &[(i64, u64)],
    now_ts: i64,
    window_secs: i64,
) -> u64 {
    if window_secs <= 0 || snapshots.len() < 2 {
        return 0;
    }

    let cutoff_ts = now_ts.saturating_sub(window_secs);
    let mut in_window: Vec<(i64, u64)> = snapshots
        .iter()
        .copied()
        .filter(|(ts, _)| *ts >= cutoff_ts && *ts <= now_ts)
        .collect();

    if in_window.len() < 2 {
        return 0;
    }

    in_window.sort_by_key(|(ts, _)| *ts);

    let mut delta_units: u64 = 0;
    for pair in in_window.windows(2) {
        let prev = pair[0].1;
        let curr = pair[1].1;
        if curr >= prev {
            delta_units = delta_units.saturating_add(curr - prev);
        }
    }

    delta_units.saturating_mul(BYTES_PER_DATA_UNIT)
}

/// Formats a human-readable spike alert message, naming the culprit process and/or folder when known.
///
/// Example: `"12.4 GB in 10 min, mostly cargo.exe in D:\\projects"`
pub fn format_spike_message(
    delta_bytes: u64,
    window_mins: u32,
    top_process: Option<&str>,
    top_folder: Option<&str>,
) -> String {
    let gb = delta_bytes as f64 / BYTES_PER_GB;
    let proc_opt = top_process.map(str::trim).filter(|s| !s.is_empty());
    let folder_opt = top_folder.map(str::trim).filter(|s| !s.is_empty());

    match (proc_opt, folder_opt) {
        (Some(proc_name), Some(folder)) => {
            format!("{gb:.1} GB in {window_mins} min, mostly {proc_name} in {folder}")
        }
        (Some(proc_name), None) => {
            format!("{gb:.1} GB in {window_mins} min, mostly {proc_name}")
        }
        (None, Some(folder)) => {
            format!("{gb:.1} GB in {window_mins} min, mostly in {folder}")
        }
        (None, None) => {
            format!("{gb:.1} GB in {window_mins} min")
        }
    }
}

/// Returns `true` when `delta_bytes` meets or exceeds `threshold_gb` and cooldown has elapsed.
pub fn should_fire_spike_alert(
    delta_bytes: u64,
    threshold_gb: f64,
    last_fired_ts: Option<i64>,
    now_ts: i64,
    cooldown_mins: u32,
) -> bool {
    if !threshold_gb.is_finite() || threshold_gb <= 0.0 {
        return false;
    }

    let threshold_bytes = threshold_gb * BYTES_PER_GB;
    if (delta_bytes as f64) < threshold_bytes {
        return false;
    }

    if let Some(last_ts) = last_fired_ts {
        let cooldown_secs = i64::from(cooldown_mins).saturating_mul(60);
        if now_ts.saturating_sub(last_ts) < cooldown_secs {
            return false;
        }
    }

    true
}

/// Evaluates recent SMART snapshots for `drive_id` over `SPIKE_WINDOW_SECS` and records a warning
/// alert in SQLite if the threshold is exceeded outside the cooldown window.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_and_record(
    conn: &Connection,
    drive_id: &str,
    drive_label: &str,
    now_ts: i64,
    threshold_gb: f64,
    cooldown_mins: u32,
    top_process: Option<&str>,
    top_folder: Option<&str>,
) -> Result<Option<SpikeAlertEvent>> {
    let cutoff_ts = now_ts.saturating_sub(SPIKE_WINDOW_SECS);
    let mut stmt = conn.prepare(
        "SELECT ts, data_units_written
         FROM ssd_snapshots
         WHERE drive_id = ?1 AND ts >= ?2 AND ts <= ?3
         ORDER BY ts ASC",
    )?;
    let rows = stmt.query_map(params![drive_id, cutoff_ts, now_ts], |row| {
        let ts: i64 = row.get(0)?;
        let written: i64 = row.get(1)?;
        Ok((ts, written.max(0) as u64))
    })?;

    let mut snapshots = Vec::new();
    for row in rows {
        snapshots.push(row?);
    }

    let delta_bytes = rolling_window_delta_bytes(&snapshots, now_ts, SPIKE_WINDOW_SECS);
    let state_key = format!("spike_last_ts:{drive_id}");
    let last_fired_ts = crate::db::get_alert_state(conn, &state_key)?
        .and_then(|v| v.parse::<i64>().ok());

    if !should_fire_spike_alert(delta_bytes, threshold_gb, last_fired_ts, now_ts, cooldown_mins) {
        return Ok(None);
    }

    let window_mins = (SPIKE_WINDOW_SECS / 60).max(1) as u32;
    let message = format_spike_message(delta_bytes, window_mins, top_process, top_folder);

    crate::db::insert_alert(conn, now_ts, Some(drive_id), "spike", "warning", &message)?;
    crate::db::set_alert_state(conn, &state_key, &now_ts.to_string())?;

    Ok(Some(SpikeAlertEvent {
        drive_id: drive_id.to_string(),
        drive_label: drive_label.to_string(),
        delta_bytes,
        window_secs: SPIKE_WINDOW_SECS,
        top_process: top_process.map(str::to_string),
        top_folder: top_folder.map(str::to_string),
        message,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::smart::SmartSnapshot;

    fn units_for_gb(gb: f64) -> u64 {
        ((gb * BYTES_PER_GB) / BYTES_PER_DATA_UNIT as f64).round() as u64
    }

    fn make_snapshot(ts: i64, units_written: u64) -> SmartSnapshot {
        SmartSnapshot {
            ts,
            data_units_written: units_written,
            data_units_read: 0,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 100,
            power_cycles: 10,
            temperature_c: Some(40),
            warning_temp_time: None,
            critical_temp_time: None,
            media_errors: None,
            unsafe_shutdowns: None,
            critical_warning: None,
            error_log_entries: None,
        }
    }

    #[test]
    fn normal_below_threshold_does_not_fire() {
        let now = 2_000;
        let units = units_for_gb(4.0);
        let snaps = vec![(now - 500, 1_000), (now, 1_000 + units)];
        let delta = rolling_window_delta_bytes(&snaps, now, SPIKE_WINDOW_SECS);
        assert_eq!(delta, units * BYTES_PER_DATA_UNIT);
        assert!(!should_fire_spike_alert(delta, 10.0, None, now, 30));
    }

    #[test]
    fn spike_above_threshold_fires_and_names_culprit() {
        let conn = Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();

        let now = 5_000;
        db::insert_snapshot(&conn, "nvme0", &make_snapshot(now - 500, 10_000)).unwrap();
        db::insert_snapshot(
            &conn,
            "nvme0",
            &make_snapshot(now, 10_000 + units_for_gb(12.4)),
        )
        .unwrap();

        let event = evaluate_and_record(
            &conn,
            "nvme0",
            "OS Drive",
            now,
            10.0,
            30,
            Some("cargo.exe"),
            Some(r"D:\projects"),
        )
        .unwrap()
        .expect("spike alert should fire");

        assert_eq!(event.drive_id, "nvme0");
        assert_eq!(event.drive_label, "OS Drive");
        assert_eq!(event.window_secs, SPIKE_WINDOW_SECS);
        assert_eq!(
            event.message,
            r"12.4 GB in 10 min, mostly cargo.exe in D:\projects"
        );

        let alerts = db::recent_alerts(&conn, 10).unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].kind, "spike");
        assert_eq!(alerts[0].severity, "warning");
        assert_eq!(alerts[0].drive_id.as_deref(), Some("nvme0"));
        assert_eq!(alerts[0].message, event.message);
    }

    #[test]
    fn cooldown_suppresses_repeated_alert() {
        let conn = Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();

        let t1 = 10_000;
        db::insert_snapshot(&conn, "nvme0", &make_snapshot(t1 - 300, 0)).unwrap();
        db::insert_snapshot(&conn, "nvme0", &make_snapshot(t1, units_for_gb(12.0))).unwrap();

        let first = evaluate_and_record(
            &conn,
            "nvme0",
            "OS Drive",
            t1,
            10.0,
            30,
            Some("cargo.exe"),
            None,
        )
        .unwrap();
        assert!(first.is_some());

        // 10 minutes later (within 30-minute cooldown)
        let t2 = t1 + 600;
        db::insert_snapshot(
            &conn,
            "nvme0",
            &make_snapshot(t2, units_for_gb(25.0)),
        )
        .unwrap();
        let second = evaluate_and_record(
            &conn,
            "nvme0",
            "OS Drive",
            t2,
            10.0,
            30,
            Some("cargo.exe"),
            None,
        )
        .unwrap();
        assert!(second.is_none());
        assert_eq!(db::recent_alerts(&conn, 10).unwrap().len(), 1);
    }

    #[test]
    fn cooldown_elapsed_allows_new_alert() {
        let now = 20_000;
        let last_fired = now - 30 * 60; // exact cooldown boundary
        assert!(should_fire_spike_alert(12_000_000_000, 10.0, Some(last_fired), now, 30));
        assert!(!should_fire_spike_alert(12_000_000_000, 10.0, Some(last_fired + 1), now, 30));
    }

    #[test]
    fn counter_reset_is_ignored() {
        let now = 10_000;
        let units = units_for_gb(2.0);
        let snaps = vec![
            (now - 500, 50_000),
            (now - 250, 100), // counter reset
            (now, 100 + units),
        ];
        // Only the positive delta after the reset counts
        assert_eq!(
            rolling_window_delta_bytes(&snaps, now, SPIKE_WINDOW_SECS),
            units * BYTES_PER_DATA_UNIT
        );
    }

    #[test]
    fn unsorted_snapshots_and_window_bounds_handled() {
        let now = 10_000;
        let units = units_for_gb(11.0);
        let snaps = vec![
            (now - 2_000, 0), // outside window
            (now, 1_000 + units),
            (now - 600, 1_000), // exactly at lower bound
        ];
        assert_eq!(
            rolling_window_delta_bytes(&snaps, now, SPIKE_WINDOW_SECS),
            units * BYTES_PER_DATA_UNIT
        );
    }

    #[test]
    fn message_formatting_fallbacks() {
        let bytes = 12_400_000_000;
        assert_eq!(
            format_spike_message(bytes, 10, Some("cargo.exe"), Some(r"D:\projects")),
            r"12.4 GB in 10 min, mostly cargo.exe in D:\projects"
        );
        assert_eq!(
            format_spike_message(bytes, 10, Some("cargo.exe"), None),
            "12.4 GB in 10 min, mostly cargo.exe"
        );
        assert_eq!(
            format_spike_message(bytes, 10, None, Some(r"D:\projects")),
            r"12.4 GB in 10 min, mostly in D:\projects"
        );
        assert_eq!(
            format_spike_message(bytes, 10, None, None),
            "12.4 GB in 10 min"
        );
        assert_eq!(
            format_spike_message(bytes, 10, Some("  "), Some("")),
            "12.4 GB in 10 min"
        );
    }
}
