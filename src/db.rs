use anyhow::Result;
use chrono::{NaiveDate, TimeZone};
use rusqlite::{params, Connection, OpenFlags};
use std::path::{Path, PathBuf};

use crate::smart::{DriveInfo, SmartSnapshot};

/// Maximum elapsed seconds between consecutive snapshots before attributing writes to offline/gap.
pub const GAP_THRESHOLD_SECS: i64 = 900;

/// Display label for historical rows written before per-drive attribution was tracked (`drive_id IS NULL`).
pub const UNKNOWN_DRIVE_LABEL: &str = "Unknown drive (before per-drive tracking)";

/// Converts a UTC epoch timestamp into a calendar date in the given `TimeZone`
/// (e.g., `chrono::Local` at runtime or a fixed offset like `UTC+05:30` in tests)
/// without panicking.
pub fn ts_to_tz_date<Tz: chrono::TimeZone>(ts: i64, tz: &Tz) -> Option<chrono::NaiveDate> {
    chrono::DateTime::from_timestamp(ts, 0).map(|dt| dt.with_timezone(tz).date_naive())
}

/// Resolves local midnight for `day` in `tz` to a UTC epoch timestamp without panicking.
/// Handles `Single`, `Ambiguous` (picks earliest), and `None` (DST spring-forward gap:
/// advances hour-by-hour safely, falling back to UTC midnight if needed).
fn resolve_tz_midnight<Tz: chrono::TimeZone>(day: chrono::NaiveDate, tz: &Tz) -> i64 {
    let naive_midnight = day
        .and_hms_opt(0, 0, 0)
        .expect("00:00:00 is always a valid time");
    for hour_offset in 0..=3 {
        let candidate = naive_midnight + chrono::Duration::hours(hour_offset);
        match tz.from_local_datetime(&candidate) {
            chrono::LocalResult::Single(dt) => return dt.timestamp(),
            chrono::LocalResult::Ambiguous(earliest, _latest) => return earliest.timestamp(),
            chrono::LocalResult::None => continue,
        }
    }
    chrono::Utc.from_utc_datetime(&naive_midnight).timestamp()
}

/// Returns the half-open UTC epoch timestamp range `[start_ts, end_ts)` covering
/// the full local calendar day `day` in timezone `tz`.
/// Safe across DST transitions (ambiguous fall-back or skipped spring-forward midnights)
/// and never panics.
pub fn local_day_bounds_ts<Tz: chrono::TimeZone>(day: chrono::NaiveDate, tz: &Tz) -> (i64, i64) {
    let start_ts = resolve_tz_midnight(day, tz);
    let end_ts = match day.succ_opt() {
        Some(next_day) => resolve_tz_midnight(next_day, tz),
        None => start_ts.saturating_add(86_400),
    };
    (start_ts, end_ts)
}

/// Hourly aggregated write volume (timestamp truncated to start of hour UTC).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HourlyWrites {
    pub hour_ts: i64,
    pub bytes: u64,
}

/// Detailed breakdown of SSD write activity for a single calendar day.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DayDetail {
    pub day: NaiveDate,
    pub total_bytes: u64,
    pub top_processes: Vec<(String, u64)>,
    pub top_folders: Vec<(String, u64)>,
    pub hourly_writes: Vec<HourlyWrites>,
}

/// Temperature sample extracted from a SMART snapshot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TemperaturePoint {
    pub ts: i64,
    pub temperature_c: i64,
    pub warning_temp_time: Option<u64>,
    pub critical_temp_time: Option<u64>,
}

/// Persisted alert record for spike, thermal, spare, or SMART health events.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AlertRecord {
    pub id: i64,
    pub ts: i64,
    pub drive_id: Option<String>,
    pub kind: String,
    pub severity: String, // "info" | "warning" | "critical"
    pub message: String,
    pub acknowledged: bool,
}

/// Represents daily write totals partitioned into active writes (while Estus was running)
/// and gap writes (while Estus was not running or between distant snapshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct DailyWrites {
    pub date: chrono::NaiveDate,
    pub active_bytes: u64,
    pub gap_bytes: u64,
}

impl DailyWrites {
    pub fn total_bytes(&self) -> u64 {
        self.active_bytes.saturating_add(self.gap_bytes)
    }
}

/// Represents an interval between two SMART snapshots in the last 24 hours.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotInterval {
    pub timestamp: i64,
    pub raw_data_units_written: u64,
    pub delta_gb: f64,
    pub attribution: String, // e.g., local date "YYYY-MM-DD" or "app not running"
}

/// Returns the path to the SQLite database file in the platform-specific data directory.
/// Ensures the parent directory exists.
pub fn get_db_path() -> Result<PathBuf> {
    let proj_dirs = directories::ProjectDirs::from("com", "estus", "Estus")
        .ok_or_else(|| anyhow::anyhow!("Failed to determine project directories"))?;
    let dir = proj_dirs.data_local_dir();
    std::fs::create_dir_all(dir)?;
    Ok(dir.join("estus.db"))
}

/// Initializes database connection using default application path.
pub fn init_db() -> Result<Connection> {
    let path = get_db_path()?;
    open_db(&path)
}

/// Applies SQLite PRAGMAs, creates tables/indexes, and runs database migrations.
pub fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS drives (
             id TEXT PRIMARY KEY,
             serial TEXT NOT NULL,
             model TEXT NOT NULL,
             capacity_bytes INTEGER NOT NULL,
             nickname TEXT,
             enabled INTEGER NOT NULL DEFAULT 1
         );
         CREATE TABLE IF NOT EXISTS ssd_snapshots (
             ts INTEGER NOT NULL,
             drive_id TEXT,
             data_units_written INTEGER NOT NULL,
             data_units_read INTEGER NOT NULL,
             percent_used INTEGER NOT NULL,
             available_spare INTEGER NOT NULL,
             power_on_hours INTEGER NOT NULL,
             power_cycles INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS process_writes (
             ts INTEGER NOT NULL,
             process_name TEXT NOT NULL,
             bytes_delta INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_process_writes_ts ON process_writes(ts);"
    )?;

    // Check if drive_id column exists and whether ts was defined as PRIMARY KEY
    let mut stmt = conn.prepare("PRAGMA table_info(ssd_snapshots)")?;
    let cols_info: Vec<(String, i64)> = stmt
        .query_map([], |row| Ok((row.get(1)?, row.get(5)?)))?
        .filter_map(|r| r.ok())
        .collect();

    let has_drive_id = cols_info.iter().any(|(name, _)| name == "drive_id");
    let ts_is_pk = cols_info.iter().any(|(name, pk)| name == "ts" && *pk > 0);

    if !has_drive_id {
        conn.execute("ALTER TABLE ssd_snapshots ADD COLUMN drive_id TEXT", [])?;
    }

    if ts_is_pk {
        // Migrate table to remove PRIMARY KEY constraint on ts alone so composite (drive_id, ts) uniqueness can be enforced
        conn.execute_batch(
            "CREATE TABLE ssd_snapshots_migrated (
                 ts INTEGER NOT NULL,
                 drive_id TEXT,
                 data_units_written INTEGER NOT NULL,
                 data_units_read INTEGER NOT NULL,
                 percent_used INTEGER NOT NULL,
                 available_spare INTEGER NOT NULL,
                 power_on_hours INTEGER NOT NULL,
                 power_cycles INTEGER NOT NULL
             );
             INSERT INTO ssd_snapshots_migrated (ts, drive_id, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles)
             SELECT ts, drive_id, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles FROM ssd_snapshots;
             DROP TABLE ssd_snapshots;
             ALTER TABLE ssd_snapshots_migrated RENAME TO ssd_snapshots;"
        )?;
    }

    // Assign existing snapshots with NULL or empty drive_id
    assign_orphan_snapshots(conn)?;

    // Deduplicate any pre-existing records with identical (drive_id, ts) before creating unique index
    conn.execute(
        "DELETE FROM ssd_snapshots WHERE rowid NOT IN (
             SELECT MIN(rowid) FROM ssd_snapshots GROUP BY drive_id, ts
         )",
        [],
    )?;

    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_ssd_snapshots_unique ON ssd_snapshots(drive_id, ts)",
        [],
    )?;

    // Check if protocol and device_path columns exist in drives
    let mut stmt_d = conn.prepare("PRAGMA table_info(drives)")?;
    let d_cols: Vec<String> = stmt_d
        .query_map([], |row| row.get(1))?
        .filter_map(|r| r.ok())
        .collect();

    if !d_cols.iter().any(|c| c == "protocol") {
        let _ = conn.execute("ALTER TABLE drives ADD COLUMN protocol TEXT DEFAULT ''", []);
    }
    if !d_cols.iter().any(|c| c == "device_path") {
        let _ = conn.execute("ALTER TABLE drives ADD COLUMN device_path TEXT DEFAULT ''", []);
    }

    // Migration to version 2: Purge legacy flawed process write deltas
    let user_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if user_version < 2 {
        conn.execute("DELETE FROM process_writes", [])?;
        conn.execute("PRAGMA user_version = 2", [])?;
        crate::logger::log_info(
            "Legacy process writes were purged and database migrated to version 2",
        );
    }

    // Ensure v3 health/temperature columns exist on ssd_snapshots
    let mut stmt_s = conn.prepare("PRAGMA table_info(ssd_snapshots)")?;
    let s_cols: Vec<String> = stmt_s
        .query_map([], |row| row.get(1))?
        .filter_map(|r| r.ok())
        .collect();
    for col in &[
        "temperature_c",
        "warning_temp_time",
        "critical_temp_time",
        "media_errors",
        "unsafe_shutdowns",
        "critical_warning",
        "error_log_entries",
    ] {
        if !s_cols.iter().any(|c| c == col) {
            conn.execute(
                &format!("ALTER TABLE ssd_snapshots ADD COLUMN {col} INTEGER"),
                [],
            )?;
        }
    }

    // Create v3 tables and indexes idempotently
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS process_writes_hourly (
             drive_id TEXT,
             hour_ts INTEGER NOT NULL,
             process_name TEXT NOT NULL,
             bytes INTEGER NOT NULL,
             source TEXT NOT NULL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS idx_pwh_unique
             ON process_writes_hourly(COALESCE(drive_id, ''), hour_ts, process_name, source);
         CREATE INDEX IF NOT EXISTS idx_pwh_hour_ts
             ON process_writes_hourly(hour_ts);

         CREATE TABLE IF NOT EXISTS folder_writes_daily (
             drive_id TEXT,
             day TEXT NOT NULL,
             folder_path TEXT NOT NULL,
             bytes INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_fwd_day ON folder_writes_daily(day);

         CREATE TABLE IF NOT EXISTS alerts (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             ts INTEGER NOT NULL,
             drive_id TEXT,
             kind TEXT NOT NULL,
             severity TEXT NOT NULL,
             message TEXT NOT NULL,
             acknowledged INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_alerts_ts ON alerts(ts);
         CREATE INDEX IF NOT EXISTS idx_alerts_ack ON alerts(acknowledged);

         CREATE TABLE IF NOT EXISTS alert_state (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );"
    )?;

    if user_version < 3 {
        conn.execute("PRAGMA user_version = 3", [])?;
        crate::logger::log_info("Database migrated to version 3 (v2 schema)");
    }

    if user_version < 4 {
        conn.execute("PRAGMA user_version = 4", [])?;
        crate::logger::log_info(
            "Database migrated to version 4: daily write totals and chart values are recomputed on demand from raw ssd_snapshots UTC epoch timestamps in local time (with proportional midnight splitting); process_writes_hourly stores UTC hour epochs and is bucketed in local time at query time; folder_writes_daily has no raw hourly source table so existing rows are preserved as-is",
        );
    }

    // Migration to version 5: Add drive_id column to folder_writes_daily and enforce per-drive unique index.
    let mut stmt_fwd = conn.prepare("PRAGMA table_info(folder_writes_daily)")?;
    let fwd_cols: Vec<String> = stmt_fwd
        .query_map([], |row| row.get(1))?
        .filter_map(|r| r.ok())
        .collect();
    if !fwd_cols.iter().any(|c| c == "drive_id") {
        conn.execute_batch(
            "CREATE TABLE folder_writes_daily_new (
                 drive_id TEXT,
                 day TEXT NOT NULL,
                 folder_path TEXT NOT NULL,
                 bytes INTEGER NOT NULL
             );
             INSERT INTO folder_writes_daily_new (drive_id, day, folder_path, bytes)
             SELECT NULL, day, folder_path, bytes FROM folder_writes_daily;
             DROP TABLE folder_writes_daily;
             ALTER TABLE folder_writes_daily_new RENAME TO folder_writes_daily;",
        )?;
    }
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_fwd_unique
             ON folder_writes_daily(COALESCE(drive_id, ''), day, folder_path);
         CREATE INDEX IF NOT EXISTS idx_fwd_day ON folder_writes_daily(day);
         CREATE INDEX IF NOT EXISTS idx_fwd_drive_day ON folder_writes_daily(drive_id, day);",
    )?;

    if user_version < 5 {
        conn.execute("PRAGMA user_version = 5", [])?;
        crate::logger::log_info(
            "Database migrated to version 5: added nullable drive_id column and per-drive indexes to folder_writes_daily while preserving legacy rows with drive_id = NULL",
        );
    }

    Ok(())
}

fn assign_orphan_snapshots(conn: &Connection) -> Result<()> {
    let first_drive_id: String = conn
        .query_row("SELECT id FROM drives LIMIT 1", [], |row| row.get(0))
        .unwrap_or_else(|_| "default".to_string());

    conn.execute(
        "UPDATE ssd_snapshots SET drive_id = ?1 WHERE drive_id IS NULL OR drive_id = ''",
        params![first_drive_id],
    )?;
    Ok(())
}

/// Opens SQLite database at the specified path and initializes WAL mode and tables.
pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    Ok(conn)
}

/// Inserts or replaces a drive metadata record in the drives table.
/// Preserves existing user nickname and enabled preference on conflict.
pub fn upsert_drive(conn: &Connection, drive: &DriveInfo) -> Result<()> {
    conn.execute(
        "INSERT INTO drives (id, serial, model, capacity_bytes, nickname, enabled, protocol, device_path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
             serial = excluded.serial,
             model = excluded.model,
             capacity_bytes = excluded.capacity_bytes,
             protocol = excluded.protocol,
             device_path = excluded.device_path,
             nickname = COALESCE(drives.nickname, excluded.nickname),
             enabled = drives.enabled",
        params![
            drive.id,
            drive.serial,
            drive.model,
            drive.capacity_bytes as i64,
            drive.nickname,
            if drive.enabled { 1 } else { 0 },
            drive.protocol,
            drive.device_path,
        ],
    )?;
    Ok(())
}

/// Retrieves all registered drives ordered by model and serial.
pub fn get_drives(conn: &Connection) -> Result<Vec<DriveInfo>> {
    let mut stmt = conn.prepare(
        "SELECT id, serial, model, capacity_bytes, nickname, enabled, COALESCE(protocol, ''), COALESCE(device_path, '')
         FROM drives
         ORDER BY model ASC, serial ASC"
    )?;

    let rows = stmt.query_map([], |row| {
        let enabled_int: i64 = row.get(5)?;
        Ok(DriveInfo {
            id: row.get(0)?,
            serial: row.get(1)?,
            model: row.get(2)?,
            capacity_bytes: row.get::<_, i64>(3)? as u64,
            nickname: row.get(4)?,
            enabled: enabled_int != 0,
            protocol: row.get(6)?,
            device_path: row.get(7)?,
        })
    })?;

    let mut drives = Vec::new();
    for row in rows {
        drives.push(row?);
    }
    Ok(drives)
}

/// Updates user settings (nickname and enabled flag) for a specific drive.
pub fn update_drive_settings(
    conn: &Connection,
    drive_id: &str,
    nickname: Option<&str>,
    enabled: bool,
) -> Result<()> {
    conn.execute(
        "UPDATE drives SET nickname = ?1, enabled = ?2 WHERE id = ?3",
        params![nickname, if enabled { 1 } else { 0 }, drive_id],
    )?;
    Ok(())
}

/// Maps a SELECT row of the 14 standard `ssd_snapshots` columns into a `SmartSnapshot`.
fn row_to_snapshot(row: &rusqlite::Row<'_>) -> rusqlite::Result<SmartSnapshot> {
    Ok(SmartSnapshot {
        ts: row.get(0)?,
        data_units_written: row.get::<_, i64>(1)? as u64,
        data_units_read: row.get::<_, i64>(2)? as u64,
        percent_used: row.get::<_, u8>(3)?,
        available_spare: row.get::<_, u8>(4)?,
        power_on_hours: row.get::<_, i64>(5)? as u64,
        power_cycles: row.get::<_, i64>(6)? as u64,
        temperature_c: row.get::<_, Option<i64>>(7)?,
        warning_temp_time: row.get::<_, Option<i64>>(8)?.map(|v| v.max(0) as u64),
        critical_temp_time: row.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
        media_errors: row.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
        unsafe_shutdowns: row.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u64),
        critical_warning: row.get::<_, Option<i64>>(12)?.map(|v| v.clamp(0, 255) as u8),
        error_log_entries: row.get::<_, Option<i64>>(13)?.map(|v| v.max(0) as u64),
    })
}

/// Inserts a SMART snapshot record for a specific drive.
/// Duplicate snapshots with identical (drive_id, ts) are cleanly ignored via INSERT OR IGNORE.
pub fn insert_snapshot(conn: &Connection, drive_id: &str, snapshot: &SmartSnapshot) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO ssd_snapshots (
             ts,
             drive_id,
             data_units_written,
             data_units_read,
             percent_used,
             available_spare,
             power_on_hours,
             power_cycles,
             temperature_c,
             warning_temp_time,
             critical_temp_time,
             media_errors,
             unsafe_shutdowns,
             critical_warning,
             error_log_entries
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            snapshot.ts,
            drive_id,
            snapshot.data_units_written as i64,
            snapshot.data_units_read as i64,
            snapshot.percent_used as i64,
            snapshot.available_spare as i64,
            snapshot.power_on_hours as i64,
            snapshot.power_cycles as i64,
            snapshot.temperature_c,
            snapshot.warning_temp_time.map(|v| v as i64),
            snapshot.critical_temp_time.map(|v| v as i64),
            snapshot.media_errors.map(|v| v as i64),
            snapshot.unsafe_shutdowns.map(|v| v as i64),
            snapshot.critical_warning.map(|v| v as i64),
            snapshot.error_log_entries.map(|v| v as i64),
        ],
    )?;
    Ok(())
}

/// Batch-inserts process write deltas for a given timestamp using a transaction.
pub fn insert_process_deltas(conn: &Connection, ts: i64, deltas: &[(String, u64)]) -> Result<()> {
    if deltas.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO process_writes (ts, process_name, bytes_delta) VALUES (?1, ?2, ?3)"
        )?;
        for (name, bytes) in deltas {
            stmt.execute(params![ts, name, *bytes as i64])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Pure, timezone-parameterized core for computing daily SMART write totals from
/// chronologically ordered `(ts, data_units_written)` snapshots for a single drive.
///
/// When two consecutive snapshots span different calendar dates in `tz`, `delta_bytes`
/// is split proportionally by elapsed time across each spanned date (with any integer
/// rounding remainder placed on the final date so the split pieces sum to `delta_bytes`
/// with zero rounding loss). Intervals exceeding `GAP_THRESHOLD_SECS` are attributed
/// to `gap_bytes`; shorter intervals are attributed to `active_bytes`.
/// Counter resets/wraps (`current < previous`) are ignored and logged.
pub fn compute_daily_writes_in_tz<Tz: chrono::TimeZone>(
    snapshots: &[(i64, u64)],
    tz: &Tz,
) -> std::collections::BTreeMap<NaiveDate, DailyWrites> {
    let mut per_day: std::collections::BTreeMap<NaiveDate, DailyWrites> =
        std::collections::BTreeMap::new();

    let mut prev_snap: Option<(i64, u64)> = None;
    for &(ts, written) in snapshots {
        if let Some((prev_ts, prev_written)) = prev_snap {
            if written < prev_written {
                crate::logger::log_warn(&format!(
                    "SMART counter reset/wrap detected: prev={}, current={}. Ignoring delta.",
                    prev_written, written
                ));
            } else {
                let delta_units = written - prev_written;
                let delta_bytes = delta_units.saturating_mul(512_000);
                let elapsed_secs = ts.saturating_sub(prev_ts);
                let is_gap = elapsed_secs > GAP_THRESHOLD_SECS;

                let add_bytes = |map: &mut std::collections::BTreeMap<NaiveDate, DailyWrites>,
                                 date: NaiveDate,
                                 bytes: u64| {
                    let entry = map.entry(date).or_insert(DailyWrites {
                        date,
                        active_bytes: 0,
                        gap_bytes: 0,
                    });
                    if is_gap {
                        entry.gap_bytes = entry.gap_bytes.saturating_add(bytes);
                    } else {
                        entry.active_bytes = entry.active_bytes.saturating_add(bytes);
                    }
                };

                match (ts_to_tz_date(prev_ts, tz), ts_to_tz_date(ts, tz)) {
                    (Some(prev_date), Some(curr_date))
                        if prev_date < curr_date && ts > prev_ts =>
                    {
                        let total_elapsed = (ts - prev_ts) as u128;
                        let mut allocated: u64 = 0;
                        let mut day = prev_date;
                        while day <= curr_date {
                            if day == curr_date {
                                let remainder = delta_bytes.saturating_sub(allocated);
                                if remainder > 0 || delta_bytes == 0 {
                                    add_bytes(&mut per_day, day, remainder);
                                }
                                break;
                            }

                            let (day_start, day_end) = local_day_bounds_ts(day, tz);
                            let seg_start = prev_ts.max(day_start);
                            let seg_end = ts.min(day_end);
                            let seg_secs = seg_end.saturating_sub(seg_start).max(0) as u128;
                            let share = ((delta_bytes as u128) * seg_secs / total_elapsed) as u64;
                            if share > 0 {
                                add_bytes(&mut per_day, day, share);
                                allocated = allocated.saturating_add(share);
                            }

                            match day.succ_opt() {
                                Some(next) => day = next,
                                None => break,
                            }
                        }
                    }
                    (_, Some(curr_date)) => {
                        add_bytes(&mut per_day, curr_date, delta_bytes);
                    }
                    (Some(prev_date), None) => {
                        add_bytes(&mut per_day, prev_date, delta_bytes);
                    }
                    (None, None) => {}
                }
            }
        }
        prev_snap = Some((ts, written));
    }

    per_day
}

/// Computes daily total bytes written over the last `days` days based ONLY on SMART snapshots.
/// If `drive_id` is `Some(id)`, returns daily writes for that drive based on SMART snapshots.
/// If `drive_id` is `None`, aggregates and sums writes across all drives by date.
///
/// Consecutive snapshots with elapsed time > `GAP_THRESHOLD_SECS` (900 seconds) are attributed
/// to `gap_bytes` (writes while Estus was not running), while normal intervals <= 900s are attributed
/// to `active_bytes`. The first snapshot for each drive serves as baseline and counts as zero bytes.
/// If a counter reset/wrap occurs (current < previous), the delta is ignored (0 bytes) and a warning is logged.
/// Intervals spanning local midnight are split proportionally by elapsed time across the spanned dates.
pub fn daily_writes(
    conn: &Connection,
    drive_id: Option<&str>,
    days: u32,
) -> Result<Vec<DailyWrites>> {
    if days == 0 {
        return Ok(Vec::new());
    }

    // Collect drive IDs to query
    let drive_ids: Vec<String> = match drive_id {
        Some(id) => vec![id.to_string()],
        None => {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT drive_id FROM ssd_snapshots WHERE drive_id IS NOT NULL AND drive_id != ''"
            )?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            ids.filter_map(|r| r.ok()).collect()
        }
    };

    let mut per_day: std::collections::BTreeMap<NaiveDate, DailyWrites> = std::collections::BTreeMap::new();

    for id in &drive_ids {
        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written
             FROM ssd_snapshots
             WHERE drive_id = ?1
             ORDER BY ts ASC"
        )?;
        let rows = stmt.query_map(params![id], |r| {
            let ts: i64 = r.get(0)?;
            let written: i64 = r.get(1)?;
            Ok((ts, written as u64))
        })?;

        let mut snaps = Vec::new();
        for row in rows {
            snaps.push(row?);
        }

        let drive_per_day = compute_daily_writes_in_tz(&snaps, &chrono::Local);
        for (date, dw) in drive_per_day {
            let entry = per_day.entry(date).or_insert(DailyWrites {
                date,
                active_bytes: 0,
                gap_bytes: 0,
            });
            entry.active_bytes = entry.active_bytes.saturating_add(dw.active_bytes);
            entry.gap_bytes = entry.gap_bytes.saturating_add(dw.gap_bytes);
        }
    }

    let today = chrono::Local::now().date_naive();
    let cutoff_date = today - chrono::Duration::days(days as i64);
    let res: Vec<DailyWrites> = per_day
        .into_values()
        .filter(|dw| dw.date >= cutoff_date)
        .collect();

    Ok(res)
}

/// Computes daily SMART write totals over the last `days` days for each drive separately,
/// keyed by `drive_id`. Drives with no daily write entries in the requested window are omitted.
pub fn daily_writes_per_drive(
    conn: &Connection,
    days: u32,
) -> Result<std::collections::BTreeMap<String, Vec<DailyWrites>>> {
    let mut per_drive = std::collections::BTreeMap::new();
    if days == 0 {
        return Ok(per_drive);
    }

    let mut stmt = conn.prepare(
        "SELECT DISTINCT drive_id
         FROM ssd_snapshots
         WHERE drive_id IS NOT NULL AND drive_id != ''
         ORDER BY drive_id ASC",
    )?;
    let drive_ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    for id in drive_ids {
        let writes = daily_writes(conn, Some(&id), days)?;
        if !writes.is_empty() {
            per_drive.insert(id, writes);
        }
    }

    Ok(per_drive)
}

/// Retrieves the top processes by total bytes written since `since_ts`, ordered descending.
pub fn top_processes(conn: &Connection, since_ts: i64, limit: u32) -> Result<Vec<(String, u64)>> {
    let mut stmt = conn.prepare(
        "SELECT process_name, SUM(bytes_delta) AS total
         FROM process_writes
         WHERE ts >= ?1
         GROUP BY process_name
         ORDER BY total DESC
         LIMIT ?2"
    )?;

    let rows = stmt.query_map(params![since_ts, limit], |row| {
        let name: String = row.get(0)?;
        let total: i64 = row.get(1)?;
        Ok((name, total.max(0) as u64))
    })?;

    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Retrieves the most recent SMART snapshot for a specified drive.
pub fn latest_snapshot(conn: &Connection, drive_id: &str) -> Result<Option<SmartSnapshot>> {
    let mut stmt = conn.prepare(
        "SELECT ts, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles,
                temperature_c, warning_temp_time, critical_temp_time, media_errors, unsafe_shutdowns, critical_warning, error_log_entries
         FROM ssd_snapshots
         WHERE drive_id = ?1
         ORDER BY ts DESC
         LIMIT 1"
    )?;

    let mut rows = stmt.query_map(params![drive_id], row_to_snapshot)?;

    if let Some(res) = rows.next() {
        Ok(Some(res?))
    } else {
        Ok(None)
    }
}

/// Retrieves the `n` most recent SMART snapshots, optionally filtered by `drive_id`.
pub fn recent_snapshots(
    conn: &Connection,
    drive_id: Option<&str>,
    n: u32,
) -> Result<Vec<SmartSnapshot>> {
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut result = Vec::new();
    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles,
                    temperature_c, warning_temp_time, critical_temp_time, media_errors, unsafe_shutdowns, critical_warning, error_log_entries
             FROM ssd_snapshots
             WHERE drive_id = ?1
             ORDER BY ts DESC
             LIMIT ?2"
        )?;
        let rows = stmt.query_map(params![id, n], row_to_snapshot)?;
        for row in rows {
            result.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles,
                    temperature_c, warning_temp_time, critical_temp_time, media_errors, unsafe_shutdowns, critical_warning, error_log_entries
             FROM ssd_snapshots
             ORDER BY ts DESC
             LIMIT ?1"
        )?;
        let rows = stmt.query_map(params![n], row_to_snapshot)?;
        for row in rows {
            result.push(row?);
        }
    }
    Ok(result)
}

/// Retrieves all SMART snapshots ordered chronologically, paired with their `drive_id`.
pub fn all_snapshots(
    conn: &Connection,
    drive_id: Option<&str>,
) -> Result<Vec<(String, SmartSnapshot)>> {
    let mut result = Vec::new();
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, SmartSnapshot)> {
        let id: String = row.get(14)?;
        Ok((id, row_to_snapshot(row)?))
    };

    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles,
                    temperature_c, warning_temp_time, critical_temp_time, media_errors, unsafe_shutdowns, critical_warning, error_log_entries,
                    COALESCE(drive_id, '')
             FROM ssd_snapshots
             WHERE drive_id = ?1
             ORDER BY ts ASC"
        )?;
        let rows = stmt.query_map(params![id], map_row)?;
        for row in rows {
            result.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles,
                    temperature_c, warning_temp_time, critical_temp_time, media_errors, unsafe_shutdowns, critical_warning, error_log_entries,
                    COALESCE(drive_id, '')
             FROM ssd_snapshots
             ORDER BY ts ASC"
        )?;
        let rows = stmt.query_map([], map_row)?;
        for row in rows {
            result.push(row?);
        }
    }
    Ok(result)
}

/// Batch-upserts hourly process write bytes, truncating `hour_ts` to start of the hour UTC,
/// and returns the exact number of rows inserted/updated.
///
/// `drive_id = None` stores SQL `NULL` cleanly and never skips rows.
pub fn upsert_process_writes_hourly_counted(
    conn: &Connection,
    drive_id: Option<&str>,
    hour_ts: i64,
    source: &str,
    entries: &[(String, u64)],
) -> Result<usize> {
    if entries.is_empty() {
        return Ok(0);
    }
    let aligned_hour = hour_ts.div_euclid(3600) * 3600;
    let tx = conn.unchecked_transaction()?;
    let mut affected = 0usize;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO process_writes_hourly (drive_id, hour_ts, process_name, bytes, source)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(COALESCE(drive_id, ''), hour_ts, process_name, source)
             DO UPDATE SET bytes = bytes + excluded.bytes",
        )?;
        for (proc_name, bytes) in entries {
            affected += stmt.execute(params![
                drive_id,
                aligned_hour,
                proc_name,
                *bytes as i64,
                source,
            ])?;
        }
    }
    tx.commit()?;
    Ok(affected)
}

/// Batch-upserts hourly process write bytes, truncating `hour_ts` to start of the hour UTC.
pub fn upsert_process_writes_hourly(
    conn: &Connection,
    drive_id: Option<&str>,
    hour_ts: i64,
    source: &str,
    entries: &[(String, u64)],
) -> Result<()> {
    upsert_process_writes_hourly_counted(conn, drive_id, hour_ts, source, entries)?;
    Ok(())
}

/// Batch-upserts daily folder write totals for an optional `drive_id` and caps retained folders
/// per `(drive_id, day)` to the top `max_folders_per_day`.
pub fn upsert_folder_writes_daily_for_drive(
    conn: &Connection,
    drive_id: Option<&str>,
    day: NaiveDate,
    entries: &[(String, u64)],
    max_folders_per_day: usize,
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let day_str = day.format("%Y-%m-%d").to_string();
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO folder_writes_daily (drive_id, day, folder_path, bytes)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(COALESCE(drive_id, ''), day, folder_path)
             DO UPDATE SET bytes = bytes + excluded.bytes",
        )?;
        for (folder, bytes) in entries {
            stmt.execute(params![drive_id, day_str, folder, *bytes as i64])?;
        }
    }
    if max_folders_per_day > 0 {
        tx.execute(
            "DELETE FROM folder_writes_daily
             WHERE drive_id IS ?1
               AND day = ?2
               AND folder_path NOT IN (
                   SELECT folder_path FROM folder_writes_daily
                   WHERE drive_id IS ?1
                     AND day = ?2
                   ORDER BY bytes DESC, folder_path ASC
                   LIMIT ?3
               )",
            params![drive_id, day_str, max_folders_per_day as i64],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Batch-upserts daily folder write totals with `drive_id = None` (legacy compatibility helper)
/// and caps retained folders for `day` to the top `max_folders_per_day`.
pub fn upsert_folder_writes_daily(
    conn: &Connection,
    day: NaiveDate,
    entries: &[(String, u64)],
    max_folders_per_day: usize,
) -> Result<()> {
    upsert_folder_writes_daily_for_drive(conn, None, day, entries, max_folders_per_day)
}

/// Aggregates hourly process write totals over the last `days` days, ordered ascending by `hour_ts`.
pub fn hourly_writes(
    conn: &Connection,
    drive_id: Option<&str>,
    days: u32,
) -> Result<Vec<HourlyWrites>> {
    if days == 0 {
        return Ok(Vec::new());
    }
    let now_ts = chrono::Utc::now().timestamp();
    let cutoff_ts = (now_ts - (days as i64) * 86_400).div_euclid(3600) * 3600;
    let mut result = Vec::new();

    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT hour_ts, SUM(bytes)
             FROM process_writes_hourly
             WHERE drive_id = ?1 AND hour_ts >= ?2
             GROUP BY hour_ts
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![id, cutoff_ts], |row| {
            Ok(HourlyWrites {
                hour_ts: row.get(0)?,
                bytes: row.get::<_, i64>(1)?.max(0) as u64,
            })
        })?;
        for row in rows {
            result.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT hour_ts, SUM(bytes)
             FROM process_writes_hourly
             WHERE hour_ts >= ?1
             GROUP BY hour_ts
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![cutoff_ts], |row| {
            Ok(HourlyWrites {
                hour_ts: row.get(0)?,
                bytes: row.get::<_, i64>(1)?.max(0) as u64,
            })
        })?;
        for row in rows {
            result.push(row?);
        }
    }

    Ok(result)
}

/// Returns detailed write breakdown (SMART total, top processes, top folders, hourly buckets) for a single day.
pub fn day_detail(
    conn: &Connection,
    drive_id: Option<&str>,
    day: NaiveDate,
) -> Result<DayDetail> {
    let (day_start_ts, day_end_ts) = local_day_bounds_ts(day, &chrono::Local);
    let day_str = day.format("%Y-%m-%d").to_string();

    // Total bytes from SMART daily_writes (spanning back far enough to cover `day`)
    let today = chrono::Local::now().date_naive();
    let span_days = (today - day).num_days().max(0) as u32 + 2;
    let total_bytes = daily_writes(conn, drive_id, span_days)?
        .into_iter()
        .find(|dw| dw.date == day)
        .map(|dw| dw.total_bytes())
        .unwrap_or(0);

    // Top processes from hourly table (with optional drive filter)
    let mut top_processes = Vec::new();
    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT process_name, SUM(bytes) AS total
             FROM process_writes_hourly
             WHERE drive_id = ?1 AND hour_ts >= ?2 AND hour_ts < ?3
             GROUP BY process_name
             ORDER BY total DESC
             LIMIT 20",
        )?;
        let rows = stmt.query_map(params![id, day_start_ts, day_end_ts], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in rows {
            top_processes.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT process_name, SUM(bytes) AS total
             FROM process_writes_hourly
             WHERE hour_ts >= ?1 AND hour_ts < ?2
             GROUP BY process_name
             ORDER BY total DESC
             LIMIT 20",
        )?;
        let rows = stmt.query_map(params![day_start_ts, day_end_ts], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in rows {
            top_processes.push(row?);
        }
    }

    // Hourly writes for this day
    let mut day_hourly = Vec::new();
    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT hour_ts, SUM(bytes)
             FROM process_writes_hourly
             WHERE drive_id = ?1 AND hour_ts >= ?2 AND hour_ts < ?3
             GROUP BY hour_ts
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![id, day_start_ts, day_end_ts], |row| {
            Ok(HourlyWrites {
                hour_ts: row.get(0)?,
                bytes: row.get::<_, i64>(1)?.max(0) as u64,
            })
        })?;
        for row in rows {
            day_hourly.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT hour_ts, SUM(bytes)
             FROM process_writes_hourly
             WHERE hour_ts >= ?1 AND hour_ts < ?2
             GROUP BY hour_ts
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![day_start_ts, day_end_ts], |row| {
            Ok(HourlyWrites {
                hour_ts: row.get(0)?,
                bytes: row.get::<_, i64>(1)?.max(0) as u64,
            })
        })?;
        for row in rows {
            day_hourly.push(row?);
        }
    }

    // Top folders for this day (filtered by drive_id when specified)
    let mut top_folders = Vec::new();
    if let Some(id) = drive_id {
        let mut stmt_f = conn.prepare(
            "SELECT folder_path, SUM(bytes) AS total
             FROM folder_writes_daily
             WHERE drive_id = ?1 AND day = ?2
             GROUP BY folder_path
             ORDER BY total DESC, folder_path ASC
             LIMIT 20",
        )?;
        let f_rows = stmt_f.query_map(params![id, day_str], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in f_rows {
            top_folders.push(row?);
        }
    } else {
        let mut stmt_f = conn.prepare(
            "SELECT folder_path, SUM(bytes) AS total
             FROM folder_writes_daily
             WHERE day = ?1
             GROUP BY folder_path
             ORDER BY total DESC, folder_path ASC
             LIMIT 20",
        )?;
        let f_rows = stmt_f.query_map(params![day_str], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in f_rows {
            top_folders.push(row?);
        }
    }

    Ok(DayDetail {
        day,
        total_bytes,
        top_processes,
        top_folders,
        hourly_writes: day_hourly,
    })
}

/// Retrieves temperature history points from `ssd_snapshots` over the last `days` days.
pub fn temperature_history(
    conn: &Connection,
    drive_id: Option<&str>,
    days: u32,
) -> Result<Vec<TemperaturePoint>> {
    if days == 0 {
        return Ok(Vec::new());
    }
    let cutoff_ts = chrono::Utc::now().timestamp() - (days as i64) * 86_400;
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<TemperaturePoint> {
        Ok(TemperaturePoint {
            ts: row.get(0)?,
            temperature_c: row.get(1)?,
            warning_temp_time: row.get::<_, Option<i64>>(2)?.map(|v| v.max(0) as u64),
            critical_temp_time: row.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
        })
    };

    let mut result = Vec::new();
    if let Some(id) = drive_id {
        let mut stmt = conn.prepare(
            "SELECT ts, temperature_c, warning_temp_time, critical_temp_time
             FROM ssd_snapshots
             WHERE drive_id = ?1 AND temperature_c IS NOT NULL AND ts >= ?2
             ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![id, cutoff_ts], map_row)?;
        for row in rows {
            result.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT ts, temperature_c, warning_temp_time, critical_temp_time
             FROM ssd_snapshots
             WHERE temperature_c IS NOT NULL AND ts >= ?1
             ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![cutoff_ts], map_row)?;
        for row in rows {
            result.push(row?);
        }
    }
    Ok(result)
}

/// Returns top processes from `process_writes_hourly` since `since_ts`, paired with their `drive_id`,
/// ordered descending by total bytes written.
///
/// When `drive_id` is `Some(id)`, matches strictly `drive_id = id` (never mixing other drives or NULL rows).
/// When `drive_id` is `None`, rows remain grouped by `(drive_id, process_name)`.
/// When `source` is `Some(src)`, filters strictly by that source.
pub fn top_processes_for_drive(
    conn: &Connection,
    drive_id: Option<&str>,
    since_ts: i64,
    source: Option<&str>,
    limit: u32,
) -> Result<Vec<(Option<String>, String, u64)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT drive_id, process_name, SUM(bytes) AS total
         FROM process_writes_hourly
         WHERE hour_ts >= ?1
           AND (?2 IS NULL OR drive_id = ?2)
           AND (?3 IS NULL OR source = ?3)
         GROUP BY drive_id, process_name
         ORDER BY total DESC, process_name ASC, COALESCE(drive_id, '') ASC
         LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![since_ts, drive_id, source, limit], |row| {
        let drive = row.get::<_, Option<String>>(0)?.filter(|s| !s.is_empty());
        Ok((
            drive,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?.max(0) as u64,
        ))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Returns top folders by cumulative bytes written since `since_day` (inclusive), paired with `drive_id`,
/// ordered descending by total bytes written.
///
/// When `drive_id` is `Some(id)`, matches strictly `drive_id = id` (never mixing other drives or NULL rows).
/// When `drive_id` is `None`, rows remain grouped by `(drive_id, folder_path)` and include NULL/empty rows as `None`.
pub fn top_folders_for_drive(
    conn: &Connection,
    drive_id: Option<&str>,
    since_day: NaiveDate,
    limit: u32,
) -> Result<Vec<(Option<String>, String, u64)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let since_str = since_day.format("%Y-%m-%d").to_string();
    let mut stmt = conn.prepare(
        "SELECT drive_id, folder_path, SUM(bytes) AS total
         FROM folder_writes_daily
         WHERE day >= ?1
           AND (?2 IS NULL OR drive_id = ?2)
         GROUP BY drive_id, folder_path
         ORDER BY total DESC, folder_path ASC, COALESCE(drive_id, '') ASC
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![since_str, drive_id, limit], |row| {
        let drive = row.get::<_, Option<String>>(0)?.filter(|s| !s.is_empty());
        Ok((
            drive,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?.max(0) as u64,
        ))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Returns top processes where `drive_id IS NULL OR drive_id = ''` since `since_ts`,
/// optionally filtered by `source`, ordered descending by total bytes written.
pub fn unknown_drive_processes(
    conn: &Connection,
    since_ts: i64,
    source: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, u64)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit_i64 = limit.min(i64::MAX as usize) as i64;
    let mut stmt = conn.prepare(
        "SELECT process_name, SUM(bytes) AS total
         FROM process_writes_hourly
         WHERE hour_ts >= ?1
           AND (drive_id IS NULL OR drive_id = '')
           AND (?2 IS NULL OR source = ?2)
         GROUP BY process_name
         ORDER BY total DESC, process_name ASC
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![since_ts, source, limit_i64], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Returns top folders where `drive_id IS NULL OR drive_id = ''` since `since_day` (inclusive),
/// ordered descending by total bytes written.
pub fn unknown_drive_folders(
    conn: &Connection,
    since_day: NaiveDate,
    limit: usize,
) -> Result<Vec<(String, u64)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let since_str = since_day.format("%Y-%m-%d").to_string();
    let limit_i64 = limit.min(i64::MAX as usize) as i64;
    let mut stmt = conn.prepare(
        "SELECT folder_path, SUM(bytes) AS total
         FROM folder_writes_daily
         WHERE day >= ?1
           AND (drive_id IS NULL OR drive_id = '')
         GROUP BY folder_path
         ORDER BY total DESC, folder_path ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![since_str, limit_i64], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Sums `process_writes_hourly.bytes` for the specified `drive_id` and `source`
/// for hours with `hour_ts >= since_ts`.
pub fn measured_bytes_since(
    conn: &Connection,
    drive_id: &str,
    since_ts: i64,
    source: &str,
) -> Result<u64> {
    let total: i64 = conn.query_row(
        "SELECT COALESCE(SUM(bytes), 0)
         FROM process_writes_hourly
         WHERE drive_id = ?1 AND hour_ts >= ?2 AND source = ?3",
        params![drive_id, since_ts, source],
        |row| row.get(0),
    )?;
    Ok(total.max(0) as u64)
}

/// Returns top folders by cumulative bytes written since `since_day` (inclusive).
pub fn top_folders(
    conn: &Connection,
    since_day: NaiveDate,
    limit: u32,
) -> Result<Vec<(String, u64)>> {
    let since_str = since_day.format("%Y-%m-%d").to_string();
    let mut stmt = conn.prepare(
        "SELECT folder_path, SUM(bytes) AS total
         FROM folder_writes_daily
         WHERE day >= ?1
         GROUP BY folder_path
         ORDER BY total DESC, folder_path ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![since_str, limit], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Inserts a new alert record and returns its row id.
pub fn insert_alert(
    conn: &Connection,
    ts: i64,
    drive_id: Option<&str>,
    kind: &str,
    severity: &str,
    message: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO alerts (ts, drive_id, kind, severity, message, acknowledged)
         VALUES (?1, ?2, ?3, ?4, ?5, 0)",
        params![ts, drive_id, kind, severity, message],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Retrieves the most recent alerts, ordered newest first.
pub fn recent_alerts(conn: &Connection, limit: u32) -> Result<Vec<AlertRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, ts, drive_id, kind, severity, message, acknowledged
         FROM alerts
         ORDER BY ts DESC, id DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |row| {
        Ok(AlertRecord {
            id: row.get(0)?,
            ts: row.get(1)?,
            drive_id: row.get(2)?,
            kind: row.get(3)?,
            severity: row.get(4)?,
            message: row.get(5)?,
            acknowledged: row.get::<_, i64>(6)? != 0,
        })
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Returns `(warning_count, critical_count)` for unacknowledged alerts.
pub fn unacknowledged_alert_counts(conn: &Connection) -> Result<(u32, u32)> {
    let warn_count: u32 = conn.query_row(
        "SELECT COUNT(*) FROM alerts WHERE acknowledged = 0 AND severity = 'warning'",
        [],
        |r| r.get(0),
    )?;
    let crit_count: u32 = conn.query_row(
        "SELECT COUNT(*) FROM alerts WHERE acknowledged = 0 AND severity = 'critical'",
        [],
        |r| r.get(0),
    )?;
    Ok((warn_count, crit_count))
}

/// Marks a single alert as acknowledged.
pub fn mark_alert_acknowledged(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE alerts SET acknowledged = 1 WHERE id = ?1",
        params![id],
    )?;
    Ok(())
}

/// Marks all unacknowledged alerts as acknowledged.
pub fn acknowledge_all_alerts(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE alerts SET acknowledged = 1 WHERE acknowledged = 0", [])?;
    Ok(())
}

/// Reads a value from `alert_state` by key.
pub fn get_alert_state(conn: &Connection, key: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT value FROM alert_state WHERE key = ?1")?;
    let mut rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
    Ok(rows.next().transpose()?)
}

/// Inserts or updates a key/value entry in `alert_state`.
pub fn set_alert_state(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO alert_state (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Creates a consistent backup of the SQLite database at `dest` using `VACUUM INTO`.
pub fn backup_to(conn: &Connection, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        std::fs::remove_file(dest)?;
    }
    let dest_str = dest
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Backup destination path is not valid UTF-8"))?;
    conn.execute("VACUUM INTO ?1", params![dest_str])?;
    Ok(())
}

/// Validates a SQLite backup file by opening it read-only, running `PRAGMA integrity_check`,
/// and confirming that all required Estus tables are present.
pub fn validate_backup_file(path: &Path) -> Result<()> {
    if !path.is_file() {
        anyhow::bail!("Backup file does not exist: {}", path.display());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        anyhow::bail!("Backup integrity check failed: {integrity}");
    }

    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let tables: std::collections::HashSet<String> = stmt
        .query_map([], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    for required in &[
        "drives",
        "ssd_snapshots",
        "process_writes",
        "process_writes_hourly",
        "folder_writes_daily",
        "alerts",
        "alert_state",
    ] {
        if !tables.contains(*required) {
            anyhow::bail!("Backup file is missing required table: {required}");
        }
    }

    Ok(())
}

/// Validates `src` and safely replaces `target_db_path` via temp copy + atomic rename.
pub fn restore_from(src: &Path, target_db_path: &Path) -> Result<()> {
    validate_backup_file(src)?;
    if let Some(parent) = target_db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let temp_path = target_db_path.with_extension("db.restore_tmp");
    std::fs::copy(src, &temp_path)?;

    // Clean up stale WAL/SHM sidecar files if present so the restored DB opens cleanly
    let wal_path = PathBuf::from(format!("{}-wal", target_db_path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", target_db_path.display()));
    let _ = std::fs::remove_file(&wal_path);
    let _ = std::fs::remove_file(&shm_path);

    if let Err(e) = std::fs::rename(&temp_path, target_db_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e.into());
    }
    Ok(())
}

/// Prunes old records across `process_writes`, `process_writes_hourly`, `folder_writes_daily`,
/// and acknowledged `alerts` older than `retention_days`.
pub fn prune(conn: &Connection, retention_days: u32) -> Result<()> {
    let now_ts = chrono::Utc::now().timestamp();
    let cutoff_ts = now_ts - (retention_days as i64) * 86_400;
    let cutoff_day = (chrono::Local::now().date_naive()
        - chrono::Duration::days(retention_days as i64))
    .format("%Y-%m-%d")
    .to_string();

    conn.execute("DELETE FROM process_writes WHERE ts < ?1", params![cutoff_ts])?;
    conn.execute(
        "DELETE FROM process_writes_hourly WHERE hour_ts < ?1",
        params![cutoff_ts],
    )?;
    conn.execute(
        "DELETE FROM folder_writes_daily WHERE day < ?1",
        params![cutoff_day],
    )?;
    conn.execute(
        "DELETE FROM alerts WHERE acknowledged = 1 AND ts < ?1",
        params![cutoff_ts],
    )?;
    Ok(())
}

/// Returns the current size of the primary SQLite database file on disk, or 0 if unavailable.
pub fn db_file_size_bytes() -> u64 {
    get_db_path()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0)
}

/// Prunes process write records older than `days` days.
pub fn prune_old_records(conn: &Connection, days: i64) -> Result<usize> {
    let now = chrono::Utc::now().timestamp();
    let cutoff_ts = now - days * 86_400;
    let deleted = conn.execute(
        "DELETE FROM process_writes WHERE ts < ?1",
        params![cutoff_ts],
    )?;
    Ok(deleted)
}

/// Resets write history: purges all process writes and prunes SSD snapshots
/// so that only the latest snapshot per drive is retained as a baseline.
pub fn reset_history(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM process_writes", [])?;
    tx.execute(
        "DELETE FROM ssd_snapshots
         WHERE rowid NOT IN (
             SELECT MIN(s.rowid)
             FROM ssd_snapshots s
             INNER JOIN (
                 SELECT drive_id, MAX(ts) AS max_ts
                 FROM ssd_snapshots
                 GROUP BY drive_id
             ) m ON (s.drive_id = m.drive_id OR (s.drive_id IS NULL AND m.drive_id IS NULL)) AND s.ts = m.max_ts
             GROUP BY s.drive_id
         )",
        [],
    )?;
    tx.commit()?;
    crate::logger::log_info(
        "History reset executed: cleared process_writes and pruned ssd_snapshots to latest baseline per drive",
    );
    Ok(())
}

/// Helper function to compute snapshot intervals from an optional baseline and a series of consecutive snapshots.
fn compute_intervals_from_snaps(
    baseline_snap: Option<(i64, u64)>,
    snaps: Vec<(i64, u64)>,
) -> Vec<SnapshotInterval> {
    let mut intervals = Vec::with_capacity(snaps.len());
    let mut prev_snap = baseline_snap;

    for (ts, written) in snaps {
        let (delta_gb, attribution) = match prev_snap {
            None => (0.0, "baseline".to_string()),
            Some((prev_ts, prev_written)) => {
                let elapsed_secs = ts.saturating_sub(prev_ts);
                let delta_gb = if written < prev_written {
                    crate::logger::log_warn(&format!(
                        "SMART counter reset/wrap detected: prev={}, current={}. Setting interval delta to 0.0 GB.",
                        prev_written, written
                    ));
                    0.0
                } else {
                    let delta_units = written.saturating_sub(prev_written);
                    (delta_units.saturating_mul(512_000)) as f64 / 1_000_000_000.0
                };
                let attribution = if elapsed_secs > GAP_THRESHOLD_SECS {
                    "app not running".to_string()
                } else {
                    let dt = chrono::DateTime::from_timestamp(ts, 0)
                        .map(|dt| dt.with_timezone(&chrono::Local))
                        .unwrap_or_else(chrono::Local::now);
                    dt.format("%Y-%m-%d").to_string()
                };
                (delta_gb, attribution)
            }
        };

        intervals.push(SnapshotInterval {
            timestamp: ts,
            raw_data_units_written: written,
            delta_gb,
            attribution,
        });

        prev_snap = Some((ts, written));
    }

    intervals
}

fn get_intervals_for_single_drive(
    conn: &Connection,
    drive_id: Option<&str>,
    cutoff_ts: i64,
) -> Result<Vec<SnapshotInterval>> {
    let (baseline, snaps) = if let Some(id) = drive_id {
        let mut baseline_stmt = conn.prepare(
            "SELECT ts, data_units_written FROM ssd_snapshots WHERE drive_id = ?1 AND ts < ?2 ORDER BY ts DESC LIMIT 1"
        )?;
        let mut b_rows = baseline_stmt.query_map(params![id, cutoff_ts], |r| {
            let ts: i64 = r.get(0)?;
            let written: i64 = r.get(1)?;
            Ok((ts, written as u64))
        })?;
        let baseline = b_rows.next().transpose()?;

        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written FROM ssd_snapshots WHERE drive_id = ?1 AND ts >= ?2 ORDER BY ts ASC"
        )?;
        let rows = stmt.query_map(params![id, cutoff_ts], |r| {
            let ts: i64 = r.get(0)?;
            let written: i64 = r.get(1)?;
            Ok((ts, written as u64))
        })?;
        let mut snaps = Vec::new();
        for r in rows {
            snaps.push(r?);
        }
        (baseline, snaps)
    } else {
        let mut baseline_stmt = conn.prepare(
            "SELECT ts, data_units_written FROM ssd_snapshots WHERE ts < ?1 ORDER BY ts DESC LIMIT 1"
        )?;
        let mut b_rows = baseline_stmt.query_map(params![cutoff_ts], |r| {
            let ts: i64 = r.get(0)?;
            let written: i64 = r.get(1)?;
            Ok((ts, written as u64))
        })?;
        let baseline = b_rows.next().transpose()?;

        let mut stmt = conn.prepare(
            "SELECT ts, data_units_written FROM ssd_snapshots WHERE ts >= ?1 ORDER BY ts ASC"
        )?;
        let rows = stmt.query_map(params![cutoff_ts], |r| {
            let ts: i64 = r.get(0)?;
            let written: i64 = r.get(1)?;
            Ok((ts, written as u64))
        })?;
        let mut snaps = Vec::new();
        for r in rows {
            snaps.push(r?);
        }
        (baseline, snaps)
    };

    Ok(compute_intervals_from_snaps(baseline, snaps))
}

/// Retrieves SMART write intervals since a given cutoff timestamp.
pub fn get_intervals_since(
    conn: &Connection,
    drive_id: Option<&str>,
    cutoff_ts: i64,
) -> Result<Vec<SnapshotInterval>> {
    match drive_id {
        Some(id) => get_intervals_for_single_drive(conn, Some(id), cutoff_ts),
        None => {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT drive_id FROM ssd_snapshots WHERE drive_id IS NOT NULL AND drive_id != ''"
            )?;
            let ids: Vec<String> = stmt
                .query_map([], |r| r.get(0))?
                .filter_map(|r| r.ok())
                .collect();

            if ids.is_empty() {
                get_intervals_for_single_drive(conn, None, cutoff_ts)
            } else if ids.len() == 1 {
                get_intervals_for_single_drive(conn, Some(&ids[0]), cutoff_ts)
            } else {
                let mut all_intervals = Vec::new();
                for id in &ids {
                    let mut intervals = get_intervals_for_single_drive(conn, Some(id), cutoff_ts)?;
                    all_intervals.append(&mut intervals);
                }
                all_intervals.sort_by_key(|i| i.timestamp);
                Ok(all_intervals)
            }
        }
    }
}

/// Retrieves SMART write intervals over the last 24 hours (now - 86,400s),
/// fetching the snapshot immediately preceding the 24-hour cutoff as the starting baseline
/// so the first interval has an accurate delta.
///
/// If `drive_id` is `Some(id)`, intervals are computed for that drive.
/// If `drive_id` is `None`, intervals are computed across drives and merged chronologically.
pub fn get_intervals_24h(
    conn: &Connection,
    drive_id: Option<&str>,
) -> Result<Vec<SnapshotInterval>> {
    let now_ts = chrono::Utc::now().timestamp();
    let cutoff_ts = now_ts - 86_400;

    get_intervals_since(conn, drive_id, cutoff_ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_db() -> Connection {
        let conn = Connection::open_in_memory().expect("failed to open in-memory db");
        init_schema(&conn).expect("failed to init schema");
        conn
    }

    #[test]
    fn test_schema_init() {
        let conn = create_test_db();

        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap();
        let tables: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert!(tables.contains(&"drives".to_string()));
        assert!(tables.contains(&"ssd_snapshots".to_string()));
        assert!(tables.contains(&"process_writes".to_string()));
    }

    #[test]
    fn test_upsert_and_get_drives() -> Result<()> {
        let conn = create_test_db();

        let drive1 = DriveInfo {
            id: "SAMSUNG_980_123".to_string(),
            serial: "123".to_string(),
            model: "Samsung 980".to_string(),
            capacity_bytes: 1_000_000_000_000,
            protocol: "NVMe".to_string(),
            device_path: "/dev/nvme0".to_string(),
            nickname: Some("System Drive".to_string()),
            enabled: true,
        };

        upsert_drive(&conn, &drive1)?;
        let drives = get_drives(&conn)?;
        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].id, "SAMSUNG_980_123");
        assert_eq!(drives[0].nickname, Some("System Drive".to_string()));

        // Update settings (nickname & enabled)
        update_drive_settings(&conn, "SAMSUNG_980_123", Some("Main OS"), false)?;
        let updated = get_drives(&conn)?;
        assert_eq!(updated[0].nickname, Some("Main OS".to_string()));
        assert!(!updated[0].enabled);

        // Upserting again should preserve user nickname and enabled preference
        let drive1_rediscovered = DriveInfo {
            id: "SAMSUNG_980_123".to_string(),
            serial: "123".to_string(),
            model: "Samsung 980".to_string(),
            capacity_bytes: 1_000_000_000_000,
            protocol: "NVMe".to_string(),
            device_path: "/dev/nvme0".to_string(),
            nickname: None,
            enabled: true,
        };
        upsert_drive(&conn, &drive1_rediscovered)?;
        let preserved = get_drives(&conn)?;
        assert_eq!(preserved[0].nickname, Some("Main OS".to_string()));
        assert!(!preserved[0].enabled);

        Ok(())
    }

    #[test]
    fn test_snapshots_insert_and_retrieve_multiple_drives() -> Result<()> {
        let conn = create_test_db();

        assert!(latest_snapshot(&conn, "drive1")?.is_none());
        assert!(recent_snapshots(&conn, Some("drive1"), 10)?.is_empty());

        let s1 = SmartSnapshot {
            ts: 1000,
            data_units_written: 50,
            data_units_read: 25,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 5,
            ..Default::default()
        };
        insert_snapshot(&conn, "drive1", &s1)?;

        let s2 = SmartSnapshot {
            ts: 2000,
            data_units_written: 100,
            data_units_read: 50,
            percent_used: 2,
            available_spare: 99,
            power_on_hours: 20,
            power_cycles: 6,
            ..Default::default()
        };
        insert_snapshot(&conn, "drive1", &s2)?;

        let s3 = SmartSnapshot {
            ts: 1500,
            data_units_written: 75,
            data_units_read: 35,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 15,
            power_cycles: 5,
            ..Default::default()
        };
        insert_snapshot(&conn, "drive2", &s3)?;

        let latest_d1 = latest_snapshot(&conn, "drive1")?.expect("expected snapshot");
        assert_eq!(latest_d1, s2);

        let latest_d2 = latest_snapshot(&conn, "drive2")?.expect("expected snapshot");
        assert_eq!(latest_d2, s3);

        let recent_d1 = recent_snapshots(&conn, Some("drive1"), 10)?;
        assert_eq!(recent_d1.len(), 2);
        assert_eq!(recent_d1[0], s2);
        assert_eq!(recent_d1[1], s1);

        let recent_all = recent_snapshots(&conn, None, 10)?;
        assert_eq!(recent_all.len(), 3);
        assert_eq!(recent_all[0], s2);
        assert_eq!(recent_all[1], s3);
        assert_eq!(recent_all[2], s1);

        Ok(())
    }

    #[test]
    fn test_process_deltas_and_top_processes() -> Result<()> {
        let conn = create_test_db();

        let ts1 = 1000;
        let deltas1 = vec![
            ("chrome.exe".to_string(), 500_000),
            ("code.exe".to_string(), 300_000),
            ("system".to_string(), 100_000),
        ];
        insert_process_deltas(&conn, ts1, &deltas1)?;

        let ts2 = 2000;
        let deltas2 = vec![
            ("chrome.exe".to_string(), 200_000),
            ("code.exe".to_string(), 400_000),
            ("cargo.exe".to_string(), 800_000),
        ];
        insert_process_deltas(&conn, ts2, &deltas2)?;

        let top = top_processes(&conn, 0, 10)?;
        assert_eq!(top.len(), 4);
        assert_eq!(top[0], ("cargo.exe".to_string(), 800_000));
        assert_eq!(top[1], ("code.exe".to_string(), 700_000));
        assert_eq!(top[2], ("chrome.exe".to_string(), 700_000));
        assert_eq!(top[3], ("system".to_string(), 100_000));

        let top_2 = top_processes(&conn, 0, 2)?;
        assert_eq!(top_2.len(), 2);

        let top_recent = top_processes(&conn, 1500, 10)?;
        assert_eq!(top_recent.len(), 3);
        assert_eq!(top_recent[0], ("cargo.exe".to_string(), 800_000));
        assert_eq!(top_recent[1], ("code.exe".to_string(), 400_000));
        assert_eq!(top_recent[2], ("chrome.exe".to_string(), 200_000));

        Ok(())
    }

    #[test]
    fn test_daily_writes_no_process_writes_fallback() -> Result<()> {
        let conn = create_test_db();

        let now = chrono::Utc::now().timestamp();
        let day_sec = 86_400;

        let ts_today = now;
        let ts_yesterday = now - day_sec;

        insert_process_deltas(&conn, ts_today, &[("proc1".into(), 1000), ("proc2".into(), 500)])?;
        insert_process_deltas(&conn, ts_yesterday, &[("proc1".into(), 2000)])?;

        // Fallback removed: daily_writes must return empty vec when ssd_snapshots has no data
        let writes = daily_writes(&conn, None, 3)?;
        assert!(writes.is_empty(), "Expected no fallback to process_writes");

        let zero = daily_writes(&conn, None, 0)?;
        assert!(zero.is_empty());

        Ok(())
    }

    #[test]
    fn test_daily_writes_with_snapshots_per_drive_and_aggregated() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();
        let day_sec = 86_400;

        // Drive 1:
        // Day -2 baseline: 1000 units
        // Day -1: 1050 units (delta 50 units = 25,600,000 bytes)
        // Today: 1150 units (delta 100 units = 51,200,000 bytes)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 2 * day_sec,
            data_units_written: 1000,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 2,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - day_sec,
            data_units_written: 1050,
            data_units_read: 520,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 34,
            power_cycles: 2,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now,
            data_units_written: 1150,
            data_units_read: 550,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 58,
            power_cycles: 2,
            ..Default::default()
        })?;

        // Drive 2:
        // Day -1 baseline: 2000 units
        // Today: 2100 units (delta 100 units = 51,200,000 bytes)
        insert_snapshot(&conn, "drive2", &SmartSnapshot {
            ts: now - day_sec,
            data_units_written: 2000,
            data_units_read: 1000,
            percent_used: 2,
            available_spare: 98,
            power_on_hours: 100,
            power_cycles: 5,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive2", &SmartSnapshot {
            ts: now,
            data_units_written: 2100,
            data_units_read: 1050,
            percent_used: 2,
            available_spare: 98,
            power_on_hours: 124,
            power_cycles: 5,
            ..Default::default()
        })?;

        // Query drive 1 specifically (proportional split across spanned local dates preserves exact total)
        let d1_writes = daily_writes(&conn, Some("drive1"), 4)?;
        assert!(!d1_writes.is_empty());
        let total_d1: u64 = d1_writes.iter().map(|d| d.total_bytes()).sum();
        assert_eq!(total_d1, 150 * 512_000);

        // Query drive 2 specifically
        let d2_writes = daily_writes(&conn, Some("drive2"), 4)?;
        assert!(!d2_writes.is_empty());
        let total_d2: u64 = d2_writes.iter().map(|d| d.total_bytes()).sum();
        assert_eq!(total_d2, 100 * 512_000);

        // Query aggregated ("All drives")
        let all_writes = daily_writes(&conn, None, 4)?;
        let total_all: u64 = all_writes.iter().map(|d| d.total_bytes()).sum();
        assert_eq!(total_all, (150 + 100) * 512_000);

        Ok(())
    }

    #[test]
    fn test_normal_deltas_within_gap_threshold() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Local::now().timestamp();

        // Three snapshots 300 seconds apart (<= 900s)
        let s0 = SmartSnapshot {
            ts: now - 600,
            data_units_written: 500,
            data_units_read: 100,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        };
        let s1 = SmartSnapshot {
            ts: now - 300,
            data_units_written: 550, // +50 units
            data_units_read: 110,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        };
        let s2 = SmartSnapshot {
            ts: now,
            data_units_written: 620, // +70 units
            data_units_read: 120,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        };

        insert_snapshot(&conn, "drive_norm", &s0)?;
        insert_snapshot(&conn, "drive_norm", &s1)?;
        insert_snapshot(&conn, "drive_norm", &s2)?;

        let writes = daily_writes(&conn, Some("drive_norm"), 7)?;
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].active_bytes, (50 + 70) * 512_000);
        assert_eq!(writes[0].gap_bytes, 0);
        assert_eq!(writes[0].total_bytes(), (50 + 70) * 512_000);

        Ok(())
    }

    #[test]
    fn test_first_snapshot_baseline_counts_as_zero() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Local::now().timestamp();

        let s0 = SmartSnapshot {
            ts: now,
            data_units_written: 1_000_000,
            data_units_read: 500_000,
            percent_used: 5,
            available_spare: 95,
            power_on_hours: 100,
            power_cycles: 10,
            ..Default::default()
        };

        insert_snapshot(&conn, "drive_baseline", &s0)?;

        let writes = daily_writes(&conn, Some("drive_baseline"), 30)?;
        assert!(writes.is_empty(), "First snapshot must count as baseline with zero bytes");

        Ok(())
    }

    #[test]
    fn test_counter_reset_ignored_and_logged() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Local::now().timestamp();

        // Snapshot 0: baseline (1000 units)
        insert_snapshot(&conn, "drive_reset", &SmartSnapshot {
            ts: now - 600,
            data_units_written: 1000,
            data_units_read: 100,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 1: reset/wrap (200 units < 1000 units -> delta ignored)
        insert_snapshot(&conn, "drive_reset", &SmartSnapshot {
            ts: now - 300,
            data_units_written: 200,
            data_units_read: 100,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 2: subsequent normal write (+50 units from 200 to 250)
        insert_snapshot(&conn, "drive_reset", &SmartSnapshot {
            ts: now,
            data_units_written: 250,
            data_units_read: 100,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        let writes = daily_writes(&conn, Some("drive_reset"), 7)?;
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].active_bytes, 50 * 512_000);
        assert_eq!(writes[0].gap_bytes, 0);
        assert_eq!(writes[0].total_bytes(), 50 * 512_000);

        Ok(())
    }

    #[test]
    fn test_gap_detection_over_threshold_attributed_to_gap_bytes() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Local::now().timestamp();

        // Snapshot 0: baseline
        insert_snapshot(&conn, "drive_gap", &SmartSnapshot {
            ts: now - 3000,
            data_units_written: 100,
            data_units_read: 50,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 1: 300s later (<= 900s) -> active writes
        insert_snapshot(&conn, "drive_gap", &SmartSnapshot {
            ts: now - 2700,
            data_units_written: 150, // +50 units active
            data_units_read: 50,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 2: 2400s later (> 900s GAP_THRESHOLD_SECS) -> gap writes (while Estus wasn't running)
        insert_snapshot(&conn, "drive_gap", &SmartSnapshot {
            ts: now - 300,
            data_units_written: 250, // +100 units gap
            data_units_read: 50,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 3: 300s later (<= 900s) -> active writes again
        insert_snapshot(&conn, "drive_gap", &SmartSnapshot {
            ts: now,
            data_units_written: 290, // +40 units active
            data_units_read: 50,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        let writes = daily_writes(&conn, Some("drive_gap"), 7)?;
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].active_bytes, (50 + 40) * 512_000);
        assert_eq!(writes[0].gap_bytes, 100 * 512_000);
        assert_eq!(writes[0].total_bytes(), 190 * 512_000);

        Ok(())
    }

    #[test]
    fn test_day_boundary_using_local_timezone() -> Result<()> {
        let conn = create_test_db();
        let today = chrono::Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);

        let dt_yesterday_late = yesterday
            .and_hms_opt(23, 55, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .single()
            .expect("local datetime unambiguous")
            .timestamp();
        let dt_yesterday_base = dt_yesterday_late - 300;

        let dt_today_early = today
            .and_hms_opt(0, 5, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .single()
            .expect("local datetime unambiguous")
            .timestamp();

        // Snapshot on yesterday evening (baseline)
        insert_snapshot(&conn, "drive_tz", &SmartSnapshot {
            ts: dt_yesterday_base,
            data_units_written: 1000,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot on yesterday evening (+50 units)
        insert_snapshot(&conn, "drive_tz", &SmartSnapshot {
            ts: dt_yesterday_late,
            data_units_written: 1050,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot across midnight on today early (+80 units, 600s after previous <= 900s)
        insert_snapshot(&conn, "drive_tz", &SmartSnapshot {
            ts: dt_today_early,
            data_units_written: 1130,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        let writes = daily_writes(&conn, Some("drive_tz"), 7)?;
        // 23:55 -> 00:05 spans midnight evenly (300s on yesterday, 300s on today),
        // so the 80-unit delta splits 40 / 40 across yesterday and today.
        let y_entry = writes.iter().find(|dw| dw.date == yesterday).expect("yesterday entry");
        assert_eq!(y_entry.active_bytes, (50 + 40) * 512_000);
        assert_eq!(y_entry.gap_bytes, 0);

        let t_entry = writes.iter().find(|dw| dw.date == today).expect("today entry");
        assert_eq!(t_entry.active_bytes, 40 * 512_000);
        assert_eq!(t_entry.gap_bytes, 0);

        Ok(())
    }

    #[test]
    fn test_prune_old_records() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();
        let day_sec = 86_400;

        insert_process_deltas(&conn, now - 100 * day_sec, &[("old1".into(), 100)])?;
        insert_process_deltas(&conn, now - 50 * day_sec, &[("old2".into(), 200)])?;
        insert_process_deltas(&conn, now - 10 * day_sec, &[("recent".into(), 300)])?;
        insert_process_deltas(&conn, now, &[("now".into(), 400)])?;

        let deleted = prune_old_records(&conn, 30)?;
        assert_eq!(deleted, 2);

        let top = top_processes(&conn, 0, 10)?;
        assert_eq!(top.len(), 2);
        assert!(top.iter().any(|(name, _)| name == "recent"));
        assert!(top.iter().any(|(name, _)| name == "now"));

        Ok(())
    }

    #[test]
    fn test_duplicate_snapshot_ignored_without_modification() -> Result<()> {
        let conn = create_test_db();

        let s1 = SmartSnapshot {
            ts: 1_700_000_000,
            data_units_written: 100,
            data_units_read: 50,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 2,
            ..Default::default()
        };

        // First insertion should succeed
        insert_snapshot(&conn, "drive1", &s1)?;

        let retrieved1 = latest_snapshot(&conn, "drive1")?.expect("snapshot should exist");
        assert_eq!(retrieved1.ts, 1_700_000_000);
        assert_eq!(retrieved1.data_units_written, 100);

        // Attempt second insertion with exact same (drive_id, ts) but modified data
        let s2 = SmartSnapshot {
            ts: 1_700_000_000,
            data_units_written: 999, // Should NOT overwrite or bump timestamp
            data_units_read: 999,
            percent_used: 5,
            available_spare: 90,
            power_on_hours: 20,
            power_cycles: 4,
            ..Default::default()
        };

        // Second insertion must succeed without error (ignored)
        insert_snapshot(&conn, "drive1", &s2)?;

        // Verify total row count for drive1 is still 1
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM ssd_snapshots WHERE drive_id = 'drive1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1, "Duplicate snapshot must be ignored, not inserted");

        // Verify data was NOT overwritten
        let retrieved2 = latest_snapshot(&conn, "drive1")?.expect("snapshot should exist");
        assert_eq!(retrieved2.ts, 1_700_000_000, "Timestamp must not be bumped");
        assert_eq!(retrieved2.data_units_written, 100, "Original snapshot must be retained");

        // Inserting the same timestamp for a DIFFERENT drive must succeed
        insert_snapshot(&conn, "drive2", &s2)?;
        let retrieved_d2 = latest_snapshot(&conn, "drive2")?.expect("drive2 snapshot should exist");
        assert_eq!(retrieved_d2.ts, 1_700_000_000, "Different drive with same ts must succeed");
        assert_eq!(retrieved_d2.data_units_written, 999);

        let total_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM ssd_snapshots",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(total_count, 2);

        Ok(())
    }

    #[test]
    fn test_get_db_path() -> Result<()> {
        let path = get_db_path()?;
        assert!(path.ends_with("estus.db"));
        assert!(path.parent().unwrap().exists());
        Ok(())
    }

    #[test]
    fn test_migration_to_version_2() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        // Manually create schema at user_version = 1 with legacy process writes
        conn.execute_batch(
            "PRAGMA user_version = 1;
             CREATE TABLE process_writes (
                 ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes_delta INTEGER NOT NULL
             );
             CREATE TABLE ssd_snapshots (
                 ts INTEGER NOT NULL,
                 drive_id TEXT,
                 data_units_written INTEGER NOT NULL,
                 data_units_read INTEGER NOT NULL,
                 percent_used INTEGER NOT NULL,
                 available_spare INTEGER NOT NULL,
                 power_on_hours INTEGER NOT NULL,
                 power_cycles INTEGER NOT NULL
             );
             INSERT INTO process_writes (ts, process_name, bytes_delta) VALUES (1000, 'legacy.exe', 999999);
             INSERT INTO ssd_snapshots (ts, drive_id, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles)
             VALUES (1000, 'drive1', 100, 50, 1, 100, 10, 1);"
        )?;

        let count_procs_before: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        assert_eq!(count_procs_before, 1);
        let count_snaps_before: i64 = conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(count_snaps_before, 1);

        // Run init_schema which triggers migration to version 2
        init_schema(&conn)?;

        // Verify version bumped to latest
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 5);

        // Verify legacy process writes were purged
        let count_procs_after: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        assert_eq!(count_procs_after, 0);

        // Verify snapshots are intact
        let count_snaps_after: i64 = conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(count_snaps_after, 1);

        // Insert new valid process write
        conn.execute("INSERT INTO process_writes (ts, process_name, bytes_delta) VALUES (2000, 'valid.exe', 500)", [])?;

        // Re-running init_schema must NOT purge valid process writes since version is already >= 2
        init_schema(&conn)?;
        let count_procs_final: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        assert_eq!(count_procs_final, 1);

        Ok(())
    }

    #[test]
    fn test_reset_history() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();

        // Populate process writes
        insert_process_deltas(&conn, now - 1000, &[("proc1.exe".to_string(), 5000)])?;
        insert_process_deltas(&conn, now - 500, &[("proc2.exe".to_string(), 10000)])?;
        let proc_count: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        assert_eq!(proc_count, 2);

        // Populate multiple snapshots for drive1 and drive2
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 3000,
            data_units_written: 1000,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 2000,
            data_units_written: 1050,
            data_units_read: 520,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 11,
            power_cycles: 1,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 1000,
            data_units_written: 1120, // Latest for drive1
            data_units_read: 550,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 12,
            power_cycles: 1,
            ..Default::default()
        })?;

        insert_snapshot(&conn, "drive2", &SmartSnapshot {
            ts: now - 2500,
            data_units_written: 2000,
            data_units_read: 1000,
            percent_used: 2,
            available_spare: 99,
            power_on_hours: 50,
            power_cycles: 2,
            ..Default::default()
        })?;
        insert_snapshot(&conn, "drive2", &SmartSnapshot {
            ts: now - 500,
            data_units_written: 2080, // Latest for drive2
            data_units_read: 1040,
            percent_used: 2,
            available_spare: 99,
            power_on_hours: 51,
            power_cycles: 2,
            ..Default::default()
        })?;

        let snap_count_before: i64 = conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(snap_count_before, 5);

        // Execute reset_history
        reset_history(&conn)?;

        // Verify process_writes is completely emptied
        let proc_count_after: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        assert_eq!(proc_count_after, 0);

        // Verify ssd_snapshots has exactly 2 records remaining (1 latest per drive)
        let snap_count_after: i64 = conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(snap_count_after, 2);

        let d1_snap = latest_snapshot(&conn, "drive1")?.expect("drive1 snapshot");
        assert_eq!(d1_snap.ts, now - 1000);
        assert_eq!(d1_snap.data_units_written, 1120);

        let d2_snap = latest_snapshot(&conn, "drive2")?.expect("drive2 snapshot");
        assert_eq!(d2_snap.ts, now - 500);
        assert_eq!(d2_snap.data_units_written, 2080);

        // daily_writes immediately after reset should be empty since only 1 baseline snapshot exists per drive
        let dw = daily_writes(&conn, None, 30)?;
        assert!(dw.is_empty(), "Immediately after reset, daily writes should have no delta");

        // Subsequent snapshot computes writes starting from the retained baseline
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now,
            data_units_written: 1150, // +30 units from 1120 baseline
            data_units_read: 560,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 13,
            power_cycles: 1,
            ..Default::default()
        })?;
        let dw_after = daily_writes(&conn, Some("drive1"), 30)?;
        assert_eq!(dw_after.len(), 1);
        assert_eq!(dw_after[0].total_bytes(), 30 * 512_000);

        // Calling reset_history on a single-snapshot db or empty db should succeed
        reset_history(&conn)?;
        let snap_count_after_second_reset: i64 = conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(snap_count_after_second_reset, 2);

        Ok(())
    }

    #[test]
    fn test_get_intervals_24h_empty_db() -> Result<()> {
        let conn = create_test_db();

        let intervals_drive = get_intervals_24h(&conn, Some("drive1"))?;
        assert!(intervals_drive.is_empty(), "Empty DB must return empty intervals for specific drive");

        let intervals_all = get_intervals_24h(&conn, None)?;
        assert!(intervals_all.is_empty(), "Empty DB must return empty intervals for All drives");

        Ok(())
    }

    #[test]
    fn test_get_intervals_24h_normal_and_baseline() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();

        // Snapshot 1: baseline (no prior snapshot)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 600,
            data_units_written: 1000,
            data_units_read: 500,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        // Snapshot 2: 300s later (< 900s, normal interval)
        // 100 units written = 100 * 512_000 / 1e9 = 0.0512 GB
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 300,
            data_units_written: 1100,
            data_units_read: 550,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 10,
            power_cycles: 1,
            ..Default::default()
        })?;

        let intervals = get_intervals_24h(&conn, Some("drive1"))?;
        assert_eq!(intervals.len(), 2);

        // First snapshot has no prior snapshot -> baseline
        assert_eq!(intervals[0].timestamp, now - 600);
        assert_eq!(intervals[0].raw_data_units_written, 1000);
        assert_eq!(intervals[0].delta_gb, 0.0);
        assert_eq!(intervals[0].attribution, "baseline");

        // Second snapshot has delta 0.0512 GB and local date attribution
        assert_eq!(intervals[1].timestamp, now - 300);
        assert_eq!(intervals[1].raw_data_units_written, 1100);
        assert!((intervals[1].delta_gb - 0.0512).abs() < 1e-6);

        let expected_date = chrono::DateTime::from_timestamp(now - 300, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(intervals[1].attribution, expected_date);

        Ok(())
    }

    #[test]
    fn test_get_intervals_24h_gap_interval() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();

        // Snapshot 1: baseline
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 2500,
            data_units_written: 2000,
            data_units_read: 1000,
            percent_used: 2,
            available_spare: 99,
            power_on_hours: 20,
            power_cycles: 2,
            ..Default::default()
        })?;

        // Snapshot 2: 2000s later (> 900s GAP_THRESHOLD_SECS -> "app not running")
        // 200 units = 200 * 512_000 / 1e9 = 0.1024 GB
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 500,
            data_units_written: 2200,
            data_units_read: 1100,
            percent_used: 2,
            available_spare: 99,
            power_on_hours: 20,
            power_cycles: 2,
            ..Default::default()
        })?;

        let intervals = get_intervals_24h(&conn, Some("drive1"))?;
        assert_eq!(intervals.len(), 2);

        assert_eq!(intervals[0].attribution, "baseline");
        assert_eq!(intervals[1].attribution, "app not running");
        assert!((intervals[1].delta_gb - 0.1024).abs() < 1e-6);

        Ok(())
    }

    #[test]
    fn test_get_intervals_24h_preceding_baseline() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();

        // Baseline snapshot preceding the 24-hour cutoff (now - 86,400s)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 90_000,
            data_units_written: 5000,
            data_units_read: 2500,
            percent_used: 5,
            available_spare: 98,
            power_on_hours: 100,
            power_cycles: 10,
            ..Default::default()
        })?;

        // First snapshot within the 24h window (now - 85,000s).
        // Preceding snapshot at now - 90_000s is used as baseline.
        // Elapsed = 5000s > 900s -> "app not running", delta = 50 units (0.0256 GB)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 85_000,
            data_units_written: 5050,
            data_units_read: 2525,
            percent_used: 5,
            available_spare: 98,
            power_on_hours: 101,
            power_cycles: 10,
            ..Default::default()
        })?;

        // Second snapshot within 24h window (now - 84,500s).
        // Elapsed = 500s <= 900s -> local date, delta = 50 units (0.0256 GB)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 84_500,
            data_units_written: 5100,
            data_units_read: 2550,
            percent_used: 5,
            available_spare: 98,
            power_on_hours: 101,
            power_cycles: 10,
            ..Default::default()
        })?;

        let intervals = get_intervals_24h(&conn, Some("drive1"))?;
        // Only snapshots >= cutoff are returned in the 24h intervals list
        assert_eq!(intervals.len(), 2);

        assert_eq!(intervals[0].timestamp, now - 85_000);
        assert_eq!(intervals[0].raw_data_units_written, 5050);
        assert!((intervals[0].delta_gb - 0.0256).abs() < 1e-6);
        assert_eq!(intervals[0].attribution, "app not running");

        assert_eq!(intervals[1].timestamp, now - 84_500);
        assert_eq!(intervals[1].raw_data_units_written, 5100);
        assert!((intervals[1].delta_gb - 0.0256).abs() < 1e-6);
        assert_ne!(intervals[1].attribution, "app not running");
        assert_ne!(intervals[1].attribution, "baseline");

        Ok(())
    }

    #[test]
    fn test_get_intervals_24h_counter_reset() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();

        // Snapshot 1: baseline
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 600,
            data_units_written: 10000,
            data_units_read: 5000,
            percent_used: 3,
            available_spare: 95,
            power_on_hours: 50,
            power_cycles: 5,
            ..Default::default()
        })?;

        // Snapshot 2: counter reset / drive swap (written drops to 500)
        insert_snapshot(&conn, "drive1", &SmartSnapshot {
            ts: now - 300,
            data_units_written: 500,
            data_units_read: 250,
            percent_used: 1,
            available_spare: 100,
            power_on_hours: 1,
            power_cycles: 1,
            ..Default::default()
        })?;

        let intervals = get_intervals_24h(&conn, Some("drive1"))?;
        assert_eq!(intervals.len(), 2);

        assert_eq!(intervals[0].attribution, "baseline");
        assert_eq!(intervals[0].delta_gb, 0.0);

        // Counter reset must produce delta_gb = 0.0
        assert_eq!(intervals[1].raw_data_units_written, 500);
        assert_eq!(intervals[1].delta_gb, 0.0);

        Ok(())
    }

    #[test]
    fn test_migration_v2_to_v3_preserves_snapshots_and_creates_tables() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA user_version = 2;
             CREATE TABLE drives (
                 id TEXT PRIMARY KEY,
                 serial TEXT NOT NULL,
                 model TEXT NOT NULL,
                 capacity_bytes INTEGER NOT NULL,
                 nickname TEXT,
                 enabled INTEGER NOT NULL DEFAULT 1,
                 protocol TEXT DEFAULT '',
                 device_path TEXT DEFAULT ''
             );
             CREATE TABLE ssd_snapshots (
                 ts INTEGER NOT NULL,
                 drive_id TEXT,
                 data_units_written INTEGER NOT NULL,
                 data_units_read INTEGER NOT NULL,
                 percent_used INTEGER NOT NULL,
                 available_spare INTEGER NOT NULL,
                 power_on_hours INTEGER NOT NULL,
                 power_cycles INTEGER NOT NULL
             );
             CREATE TABLE process_writes (
                 ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes_delta INTEGER NOT NULL
             );
             INSERT INTO ssd_snapshots (ts, drive_id, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles)
             VALUES (1700000000, 'drive1', 500, 250, 3, 98, 100, 12);",
        )?;

        init_schema(&conn)?;

        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 5);

        // Existing snapshot preserved with NULL/None for new health fields
        let snap = latest_snapshot(&conn, "drive1")?.expect("preserved snapshot");
        assert_eq!(snap.ts, 1_700_000_000);
        assert_eq!(snap.data_units_written, 500);
        assert_eq!(snap.temperature_c, None);
        assert_eq!(snap.media_errors, None);
        assert_eq!(snap.critical_warning, None);

        // New snapshot with health fields round-trips
        let s2 = SmartSnapshot {
            ts: 1_700_000_300,
            data_units_written: 520,
            data_units_read: 260,
            percent_used: 3,
            available_spare: 98,
            power_on_hours: 100,
            power_cycles: 12,
            temperature_c: Some(47),
            warning_temp_time: Some(5),
            critical_temp_time: Some(0),
            media_errors: Some(1),
            unsafe_shutdowns: Some(4),
            critical_warning: Some(2),
            error_log_entries: Some(9),
        };
        insert_snapshot(&conn, "drive1", &s2)?;
        let loaded = latest_snapshot(&conn, "drive1")?.expect("new snapshot");
        assert_eq!(loaded, s2);

        // Verify all new tables exist
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
        let tables: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        for t in &[
            "process_writes_hourly",
            "folder_writes_daily",
            "alerts",
            "alert_state",
        ] {
            assert!(tables.contains(&t.to_string()), "missing table {t}");
        }
        Ok(())
    }

    #[test]
    fn test_process_writes_hourly_upsert_and_query() -> Result<()> {
        let conn = create_test_db();
        let now_hour = (chrono::Utc::now().timestamp() / 3600) * 3600;

        // First upsert with NULL drive_id and non-aligned timestamp
        upsert_process_writes_hourly(
            &conn,
            None,
            now_hour + 123,
            "etw",
            &[("cargo.exe".into(), 1000), ("chrome.exe".into(), 500)],
        )?;
        // Second upsert adds to existing NULL drive_id row instead of inserting duplicate
        upsert_process_writes_hourly(
            &conn,
            None,
            now_hour + 456,
            "etw",
            &[("cargo.exe".into(), 2000)],
        )?;
        // Upsert with specific drive_id
        upsert_process_writes_hourly(
            &conn,
            Some("drive1"),
            now_hour,
            "etw",
            &[("steam.exe".into(), 4000)],
        )?;

        let all = hourly_writes(&conn, None, 1)?;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].hour_ts, now_hour);
        assert_eq!(all[0].bytes, 1000 + 500 + 2000 + 4000);

        let d1 = hourly_writes(&conn, Some("drive1"), 1)?;
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].bytes, 4000);

        Ok(())
    }

    #[test]
    fn test_folder_writes_daily_capping_and_top_folders() -> Result<()> {
        let conn = create_test_db();
        let today = chrono::Utc::now().date_naive();

        upsert_folder_writes_daily(
            &conn,
            today,
            &[
                ("C:\\a".into(), 100),
                ("C:\\b".into(), 500),
                ("C:\\c".into(), 300),
                ("C:\\d".into(), 200),
            ],
            2, // Keep top 2
        )?;

        let top = top_folders(&conn, today, 10)?;
        assert_eq!(top.len(), 2);
        assert_eq!(top[0], ("C:\\b".to_string(), 500));
        assert_eq!(top[1], ("C:\\c".to_string(), 300));

        // Add more bytes to C:\b
        upsert_folder_writes_daily(&conn, today, &[("C:\\b".into(), 250)], 2)?;
        let top2 = top_folders(&conn, today, 10)?;
        assert_eq!(top2[0], ("C:\\b".to_string(), 750));

        Ok(())
    }

    #[test]
    fn test_day_detail_and_temperature_history() -> Result<()> {
        let conn = create_test_db();
        let today_local = chrono::Local::now().date_naive();
        let (day_start, _) = local_day_bounds_ts(today_local, &chrono::Local);
        let hour_ts = ((day_start + 12 * 3600) / 3600) * 3600;

        upsert_process_writes_hourly(
            &conn,
            Some("drive1"),
            hour_ts,
            "etw",
            &[("rustc.exe".into(), 8_000_000), ("git.exe".into(), 1_000_000)],
        )?;
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some("drive1"),
            today_local,
            &[("D:\\target".into(), 8_000_000)],
            50,
        )?;

        let detail = day_detail(&conn, Some("drive1"), today_local)?;
        assert_eq!(detail.day, today_local);
        assert_eq!(detail.top_processes[0], ("rustc.exe".to_string(), 8_000_000));
        assert_eq!(detail.top_folders[0], ("D:\\target".to_string(), 8_000_000));
        assert_eq!(detail.hourly_writes.len(), 1);
        assert_eq!(detail.hourly_writes[0].bytes, 9_000_000);

        let now = chrono::Utc::now().timestamp();
        insert_snapshot(
            &conn,
            "drive1",
            &SmartSnapshot {
                ts: now - 300,
                data_units_written: 100,
                temperature_c: Some(42),
                warning_temp_time: Some(0),
                critical_temp_time: Some(0),
                ..Default::default()
            },
        )?;
        insert_snapshot(
            &conn,
            "drive1",
            &SmartSnapshot {
                ts: now,
                data_units_written: 110,
                temperature_c: None, // Should be skipped by temperature_history
                ..Default::default()
            },
        )?;

        let temps = temperature_history(&conn, Some("drive1"), 7)?;
        assert_eq!(temps.len(), 1);
        assert_eq!(temps[0].temperature_c, 42);
        assert_eq!(temps[0].warning_temp_time, Some(0));

        Ok(())
    }

    #[test]
    fn test_alerts_and_alert_state_roundtrip() -> Result<()> {
        let conn = create_test_db();

        let id1 = insert_alert(&conn, 1000, Some("drive1"), "spike", "warning", "12 GB in 10m")?;
        let id2 = insert_alert(&conn, 2000, Some("drive1"), "temp", "critical", "82 C")?;
        let _id3 = insert_alert(&conn, 3000, None, "info", "info", "check complete")?;

        assert_eq!(unacknowledged_alert_counts(&conn)?, (1, 1));

        let recent = recent_alerts(&conn, 10)?;
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].kind, "info");
        assert_eq!(recent[1].id, id2);
        assert!(!recent[1].acknowledged);

        mark_alert_acknowledged(&conn, id1)?;
        assert_eq!(unacknowledged_alert_counts(&conn)?, (0, 1));

        acknowledge_all_alerts(&conn)?;
        assert_eq!(unacknowledged_alert_counts(&conn)?, (0, 0));

        assert_eq!(get_alert_state(&conn, "last_spike_ts")?, None);
        set_alert_state(&conn, "last_spike_ts", "1700000000")?;
        assert_eq!(
            get_alert_state(&conn, "last_spike_ts")?,
            Some("1700000000".to_string())
        );
        set_alert_state(&conn, "last_spike_ts", "1700000900")?;
        assert_eq!(
            get_alert_state(&conn, "last_spike_ts")?,
            Some("1700000900".to_string())
        );

        Ok(())
    }

    #[test]
    fn test_backup_validate_and_restore() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("estus_backup_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let src_db = dir.join("src.db");
        let backup_db = dir.join("backup.db");
        let target_db = dir.join("target.db");
        let bad_file = dir.join("bad.db");

        {
            let conn = open_db(&src_db)?;
            insert_alert(&conn, 1234, Some("d1"), "spike", "warning", "hello")?;
            backup_to(&conn, &backup_db)?;
        }

        validate_backup_file(&backup_db)?;

        // Reject invalid file
        std::fs::write(&bad_file, b"not a sqlite database")?;
        assert!(validate_backup_file(&bad_file).is_err());
        assert!(restore_from(&bad_file, &target_db).is_err());

        // Restore valid backup
        restore_from(&backup_db, &target_db)?;
        let restored = open_db(&target_db)?;
        let alerts = recent_alerts(&restored, 10)?;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].message, "hello");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn test_prune_all_tables() -> Result<()> {
        let conn = create_test_db();
        let now = chrono::Utc::now().timestamp();
        let old_ts = now - 60 * 86_400;
        let old_day = chrono::Utc::now().date_naive() - chrono::Duration::days(60);
        let today = chrono::Utc::now().date_naive();

        insert_process_deltas(&conn, old_ts, &[("old.exe".into(), 100)])?;
        insert_process_deltas(&conn, now, &[("new.exe".into(), 200)])?;
        upsert_process_writes_hourly(&conn, None, old_ts, "etw", &[("old.exe".into(), 100)])?;
        upsert_process_writes_hourly(&conn, None, now, "etw", &[("new.exe".into(), 200)])?;
        upsert_folder_writes_daily(&conn, old_day, &[("C:\\old".into(), 100)], 10)?;
        upsert_folder_writes_daily(&conn, today, &[("C:\\new".into(), 200)], 10)?;

        let old_ack = insert_alert(&conn, old_ts, None, "spike", "warning", "old ack")?;
        mark_alert_acknowledged(&conn, old_ack)?;
        insert_alert(&conn, old_ts, None, "temp", "critical", "old unack")?;

        prune(&conn, 30)?;

        let p_count: i64 = conn.query_row("SELECT COUNT(*) FROM process_writes", [], |r| r.get(0))?;
        let ph_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM process_writes_hourly", [], |r| r.get(0))?;
        let f_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM folder_writes_daily", [], |r| r.get(0))?;
        let a_count: i64 = conn.query_row("SELECT COUNT(*) FROM alerts", [], |r| r.get(0))?;

        assert_eq!(p_count, 1);
        assert_eq!(ph_count, 1);
        assert_eq!(f_count, 1);
        // Old acknowledged alert removed; old unacknowledged alert kept
        assert_eq!(a_count, 1);

        Ok(())
    }

    #[test]
    fn test_ist_midnight_and_utc_midnight_boundaries() {
        let ist = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();

        // 1. Local IST midnight: 23:55 -> 00:05 IST (18:25 -> 18:35 UTC)
        let t_2355_ist = ist.with_ymd_and_hms(2026, 12, 25, 23, 55, 0).unwrap().timestamp();
        let t_0005_ist = ist.with_ymd_and_hms(2026, 12, 26, 0, 5, 0).unwrap().timestamp();
        assert_eq!(ts_to_tz_date(t_2355_ist, &ist), Some(d1));
        assert_eq!(ts_to_tz_date(t_0005_ist, &ist), Some(d2));

        let snaps = vec![(t_2355_ist, 1000), (t_0005_ist, 1100)]; // +100 units = 51,200,000 bytes
        let res = compute_daily_writes_in_tz(&snaps, &ist);
        assert_eq!(res.get(&d1).unwrap().active_bytes, 50 * 512_000);
        assert_eq!(res.get(&d2).unwrap().active_bytes, 50 * 512_000);
        assert_eq!(res.get(&d1).unwrap().gap_bytes, 0);
        assert_eq!(res.get(&d2).unwrap().gap_bytes, 0);

        // 2. Around 00:00 UTC (05:25 -> 05:35 IST): both MUST stay on the same local date d2
        let t_0525_ist = ist.with_ymd_and_hms(2026, 12, 26, 5, 25, 0).unwrap().timestamp();
        let t_0535_ist = ist.with_ymd_and_hms(2026, 12, 26, 5, 35, 0).unwrap().timestamp();
        assert_eq!(ts_to_tz_date(t_0525_ist, &ist), Some(d2));
        assert_eq!(ts_to_tz_date(t_0535_ist, &ist), Some(d2));

        let utc_cross = vec![(t_0525_ist, 2000), (t_0535_ist, 2080)];
        let res_utc = compute_daily_writes_in_tz(&utc_cross, &ist);
        assert_eq!(res_utc.len(), 1);
        assert_eq!(res_utc.get(&d2).unwrap().active_bytes, 80 * 512_000);
        assert_eq!(res_utc.get(&d2).unwrap().gap_bytes, 0);
    }

    #[test]
    fn test_proportional_midnight_split_active_and_rounding() {
        let ist = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();

        // 23:55 -> 00:05 IST: 600s (<= 900s active), 50% / 50%, odd delta (101 units) so remainder goes to last day
        let t_start = ist.with_ymd_and_hms(2026, 12, 25, 23, 55, 0).unwrap().timestamp();
        let t_end = ist.with_ymd_and_hms(2026, 12, 26, 0, 5, 0).unwrap().timestamp();
        let total_units = 101u64;
        let total_bytes = total_units * 512_000;

        let res = compute_daily_writes_in_tz(&[(t_start, 500), (t_end, 500 + total_units)], &ist);
        let b1 = res.get(&d1).unwrap().active_bytes;
        let b2 = res.get(&d2).unwrap().active_bytes;
        assert_eq!(b1 + b2, total_bytes, "split must preserve exact total bytes");
        assert_eq!(b1, total_bytes / 2);
        assert_eq!(b2, total_bytes - total_bytes / 2);
    }

    #[test]
    fn test_gap_midnight_split_attributed_to_gap_bytes() {
        let ist = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();

        // 23:00 -> 01:00 IST: 7200s (> 900s GAP_THRESHOLD_SECS), 50% / 50%
        let t_start = ist.with_ymd_and_hms(2026, 12, 25, 23, 0, 0).unwrap().timestamp();
        let t_end = ist.with_ymd_and_hms(2026, 12, 26, 1, 0, 0).unwrap().timestamp();
        let total_units = 200u64;
        let total_bytes = total_units * 512_000;

        let res = compute_daily_writes_in_tz(&[(t_start, 100), (t_end, 100 + total_units)], &ist);
        assert_eq!(res.get(&d1).unwrap().active_bytes, 0);
        assert_eq!(res.get(&d2).unwrap().active_bytes, 0);
        assert_eq!(res.get(&d1).unwrap().gap_bytes, total_bytes / 2);
        assert_eq!(res.get(&d2).unwrap().gap_bytes, total_bytes / 2);
        assert_eq!(res.get(&d1).unwrap().gap_bytes + res.get(&d2).unwrap().gap_bytes, total_bytes);
    }

    #[test]
    fn test_local_day_bounds_ts_dst_safe_no_panic() {
        let ist = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let (start, end) = local_day_bounds_ts(day, &ist);
        assert_eq!(end - start, 86_400);
        assert_eq!(ts_to_tz_date(start, &ist), Some(day));
        assert_eq!(ts_to_tz_date(end - 1, &ist), Some(day));
        assert_eq!(ts_to_tz_date(end, &ist), day.succ_opt());

        // Also verify chrono::Local and NaiveDate::MAX never panic
        let local_day = chrono::Local::now().date_naive();
        let (ls, le) = local_day_bounds_ts(local_day, &chrono::Local);
        assert!(le > ls);

        let (ms, me) = local_day_bounds_ts(NaiveDate::MAX, &ist);
        assert!(me >= ms);
    }

    #[test]
    fn test_migration_v3_to_v4_preserves_data() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        let today = chrono::Local::now().date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let (day_start, _) = local_day_bounds_ts(today, &chrono::Local);
        let t1 = day_start + 3600;
        let t2 = t1 + 300;
        let t3 = t2 + 300;
        let hour_ts = t1.div_euclid(3600) * 3600;

        conn.execute_batch(&format!(
            "PRAGMA user_version = 3;
             CREATE TABLE drives (
                 id TEXT PRIMARY KEY,
                 serial TEXT NOT NULL,
                 model TEXT NOT NULL,
                 capacity_bytes INTEGER NOT NULL,
                 nickname TEXT,
                 enabled INTEGER NOT NULL DEFAULT 1,
                 protocol TEXT DEFAULT '',
                 device_path TEXT DEFAULT ''
             );
             CREATE TABLE ssd_snapshots (
                 ts INTEGER NOT NULL,
                 drive_id TEXT,
                 data_units_written INTEGER NOT NULL,
                 data_units_read INTEGER NOT NULL,
                 percent_used INTEGER NOT NULL,
                 available_spare INTEGER NOT NULL,
                 power_on_hours INTEGER NOT NULL,
                 power_cycles INTEGER NOT NULL,
                 temperature_c INTEGER,
                 warning_temp_time INTEGER,
                 critical_temp_time INTEGER,
                 media_errors INTEGER,
                 unsafe_shutdowns INTEGER,
                 critical_warning INTEGER,
                 error_log_entries INTEGER
             );
             CREATE TABLE process_writes (
                 ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes_delta INTEGER NOT NULL
             );
             CREATE TABLE process_writes_hourly (
                 drive_id TEXT,
                 hour_ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 source TEXT NOT NULL
             );
             CREATE TABLE folder_writes_daily (
                 day TEXT NOT NULL,
                 folder_path TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 PRIMARY KEY (day, folder_path)
             );
             INSERT INTO drives (id, serial, model, capacity_bytes) VALUES ('drive1', 'SN1', 'Model1', 1000000000);
             INSERT INTO ssd_snapshots (ts, drive_id, data_units_written, data_units_read, percent_used, available_spare, power_on_hours, power_cycles)
             VALUES ({t1}, 'drive1', 1000, 500, 2, 100, 50, 10),
                    ({t2}, 'drive1', 1040, 510, 2, 100, 50, 10),
                    ({t3}, 'drive1', 1100, 520, 2, 100, 50, 10);
             INSERT INTO process_writes_hourly (drive_id, hour_ts, process_name, bytes, source)
             VALUES ('drive1', {hour_ts}, 'test.exe', 12345, 'etw');
             INSERT INTO folder_writes_daily (day, folder_path, bytes)
             VALUES ('{today_str}', 'C:\\Temp', 67890);"
        ))?;

        init_schema(&conn)?;

        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 5);

        // Existing rows across all tables are preserved
        let snap_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM ssd_snapshots", [], |r| r.get(0))?;
        assert_eq!(snap_count, 3);
        let pwh_bytes: i64 = conn.query_row(
            "SELECT bytes FROM process_writes_hourly WHERE process_name = 'test.exe'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(pwh_bytes, 12345);
        let fwd_bytes: i64 = conn.query_row(
            "SELECT bytes FROM folder_writes_daily WHERE day = ?1 AND folder_path = 'C:\\Temp'",
            params![today_str],
            |r| r.get(0),
        )?;
        assert_eq!(fwd_bytes, 67890);

        // Today's total from daily_writes equals exact sum of today's local-time deltas
        let expected_today_bytes = ((1040 - 1000) + (1100 - 1040)) * 512_000u64;
        let dw = daily_writes(&conn, Some("drive1"), 7)?;
        let today_dw = dw
            .into_iter()
            .find(|d| d.date == today)
            .expect("today entry in daily_writes");
        assert_eq!(today_dw.active_bytes, expected_today_bytes);
        assert_eq!(today_dw.gap_bytes, 0);
        assert_eq!(today_dw.total_bytes(), expected_today_bytes);

        Ok(())
    }

    #[test]
    fn test_migration_v4_to_v5_adds_folder_drive_id_and_preserves_null() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        let today = chrono::Local::now().date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let hour_ts = (chrono::Utc::now().timestamp() / 3600) * 3600;

        conn.execute_batch(&format!(
            "PRAGMA user_version = 4;
             CREATE TABLE drives (
                 id TEXT PRIMARY KEY,
                 serial TEXT NOT NULL,
                 model TEXT NOT NULL,
                 capacity_bytes INTEGER NOT NULL,
                 nickname TEXT,
                 enabled INTEGER NOT NULL DEFAULT 1,
                 protocol TEXT DEFAULT '',
                 device_path TEXT DEFAULT ''
             );
             CREATE TABLE ssd_snapshots (
                 ts INTEGER NOT NULL,
                 drive_id TEXT,
                 data_units_written INTEGER NOT NULL,
                 data_units_read INTEGER NOT NULL,
                 percent_used INTEGER NOT NULL,
                 available_spare INTEGER NOT NULL,
                 power_on_hours INTEGER NOT NULL,
                 power_cycles INTEGER NOT NULL,
                 temperature_c INTEGER,
                 warning_temp_time INTEGER,
                 critical_temp_time INTEGER,
                 media_errors INTEGER,
                 unsafe_shutdowns INTEGER,
                 critical_warning INTEGER,
                 error_log_entries INTEGER
             );
             CREATE TABLE process_writes (
                 ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes_delta INTEGER NOT NULL
             );
             CREATE TABLE process_writes_hourly (
                 drive_id TEXT,
                 hour_ts INTEGER NOT NULL,
                 process_name TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 source TEXT NOT NULL
             );
             CREATE UNIQUE INDEX idx_pwh_unique
                 ON process_writes_hourly(COALESCE(drive_id, ''), hour_ts, process_name, source);
             CREATE TABLE folder_writes_daily (
                 day TEXT NOT NULL,
                 folder_path TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 PRIMARY KEY (day, folder_path)
             );
             INSERT INTO process_writes_hourly (drive_id, hour_ts, process_name, bytes, source)
             VALUES (NULL, {hour_ts}, 'legacy_proc.exe', 11111, 'etw');
             INSERT INTO folder_writes_daily (day, folder_path, bytes)
             VALUES ('{today_str}', 'C:\\Legacy', 22222);"
        ))?;

        init_schema(&conn)?;

        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 5);

        // Legacy folder row preserved with drive_id = NULL
        let (fwd_drive, fwd_bytes): (Option<String>, i64) = conn.query_row(
            "SELECT drive_id, bytes FROM folder_writes_daily WHERE day = ?1 AND folder_path = 'C:\\Legacy'",
            params![today_str],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(fwd_drive, None);
        assert_eq!(fwd_bytes, 22222);

        // Legacy process row preserved with drive_id = NULL
        let (pwh_drive, pwh_bytes): (Option<String>, i64) = conn.query_row(
            "SELECT drive_id, bytes FROM process_writes_hourly WHERE process_name = 'legacy_proc.exe'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(pwh_drive, None);
        assert_eq!(pwh_bytes, 11111);

        // Same folder path can now coexist for drive A and NULL
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some("drive_a"),
            today,
            &[("C:\\Legacy".into(), 33333)],
            10,
        )?;
        let rows = top_folders_for_drive(&conn, None, today, 10)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], (Some("drive_a".to_string()), "C:\\Legacy".to_string(), 33333));
        assert_eq!(rows[1], (None, "C:\\Legacy".to_string(), 22222));

        // Re-running init_schema is idempotent and preserves all rows
        init_schema(&conn)?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM folder_writes_daily", [], |r| r.get(0))?;
        assert_eq!(count, 2);

        Ok(())
    }

    #[test]
    fn test_per_drive_queries_isolate_drives() -> Result<()> {
        let conn = create_test_db();
        let today = chrono::Local::now().date_naive();
        let (day_start, _) = local_day_bounds_ts(today, &chrono::Local);
        let hour_ts = ((day_start + 10 * 3600) / 3600) * 3600;
        let t_base = day_start + 3600;

        // SMART snapshots for drive_a and drive_b
        insert_snapshot(
            &conn,
            "drive_a",
            &SmartSnapshot {
                ts: t_base,
                data_units_written: 100,
                ..Default::default()
            },
        )?;
        insert_snapshot(
            &conn,
            "drive_a",
            &SmartSnapshot {
                ts: t_base + 300,
                data_units_written: 120, // +20 units
                ..Default::default()
            },
        )?;
        insert_snapshot(
            &conn,
            "drive_b",
            &SmartSnapshot {
                ts: t_base,
                data_units_written: 500,
                ..Default::default()
            },
        )?;
        insert_snapshot(
            &conn,
            "drive_b",
            &SmartSnapshot {
                ts: t_base + 300,
                data_units_written: 550, // +50 units
                ..Default::default()
            },
        )?;

        // Process writes across drive_a, drive_b, and legacy NULL
        upsert_process_writes_hourly(
            &conn,
            Some("drive_a"),
            hour_ts,
            "etw",
            &[("proc_shared.exe".into(), 1000), ("proc_a.exe".into(), 500)],
        )?;
        upsert_process_writes_hourly(
            &conn,
            Some("drive_a"),
            hour_ts,
            "delta",
            &[("proc_a.exe".into(), 700)],
        )?;
        upsert_process_writes_hourly(
            &conn,
            Some("drive_b"),
            hour_ts,
            "etw",
            &[("proc_shared.exe".into(), 4000), ("proc_b.exe".into(), 2000)],
        )?;
        upsert_process_writes_hourly(
            &conn,
            None,
            hour_ts,
            "etw",
            &[("proc_legacy.exe".into(), 9000)],
        )?;

        // Folder writes across drive_a, drive_b, and legacy NULL with per-drive capping
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some("drive_a"),
            today,
            &[("C:\\shared".into(), 1000), ("C:\\only_a".into(), 500), ("C:\\drop_a".into(), 10)],
            2,
        )?;
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some("drive_b"),
            today,
            &[("D:\\only_b".into(), 5000), ("C:\\shared".into(), 3000), ("D:\\drop_b".into(), 20)],
            2,
        )?;
        upsert_folder_writes_daily(
            &conn,
            today,
            &[("C:\\legacy".into(), 8000)],
            2,
        )?;

        // 1. daily_writes_per_drive keeps drive_a and drive_b strictly separate
        let per_drive = daily_writes_per_drive(&conn, 7)?;
        assert_eq!(per_drive.len(), 2);
        assert_eq!(per_drive["drive_a"][0].total_bytes(), 20 * 512_000);
        assert_eq!(per_drive["drive_b"][0].total_bytes(), 50 * 512_000);

        // 2. top_processes_for_drive isolates drive_a, drive_b, and source
        let procs_a_etw = top_processes_for_drive(&conn, Some("drive_a"), hour_ts, Some("etw"), 10)?;
        assert_eq!(
            procs_a_etw,
            vec![
                (Some("drive_a".to_string()), "proc_shared.exe".to_string(), 1000),
                (Some("drive_a".to_string()), "proc_a.exe".to_string(), 500),
            ]
        );
        let procs_a_all_src = top_processes_for_drive(&conn, Some("drive_a"), hour_ts, None, 10)?;
        assert_eq!(
            procs_a_all_src,
            vec![
                (Some("drive_a".to_string()), "proc_a.exe".to_string(), 1200),
                (Some("drive_a".to_string()), "proc_shared.exe".to_string(), 1000),
            ]
        );
        let procs_b = top_processes_for_drive(&conn, Some("drive_b"), hour_ts, Some("etw"), 10)?;
        assert_eq!(
            procs_b,
            vec![
                (Some("drive_b".to_string()), "proc_shared.exe".to_string(), 4000),
                (Some("drive_b".to_string()), "proc_b.exe".to_string(), 2000),
            ]
        );
        let procs_all = top_processes_for_drive(&conn, None, hour_ts, Some("etw"), 10)?;
        assert_eq!(procs_all[0], (None, "proc_legacy.exe".to_string(), 9000));
        assert_eq!(procs_all.len(), 5);

        // 3. top_folders_for_drive isolates drive_a, drive_b, and NULL; capping is per-drive
        let folders_a = top_folders_for_drive(&conn, Some("drive_a"), today, 10)?;
        assert_eq!(
            folders_a,
            vec![
                (Some("drive_a".to_string()), "C:\\shared".to_string(), 1000),
                (Some("drive_a".to_string()), "C:\\only_a".to_string(), 500),
            ]
        );
        let folders_b = top_folders_for_drive(&conn, Some("drive_b"), today, 10)?;
        assert_eq!(
            folders_b,
            vec![
                (Some("drive_b".to_string()), "D:\\only_b".to_string(), 5000),
                (Some("drive_b".to_string()), "C:\\shared".to_string(), 3000),
            ]
        );
        let folders_all = top_folders_for_drive(&conn, None, today, 10)?;
        assert_eq!(folders_all.len(), 5);
        assert_eq!(folders_all[0], (None, "C:\\legacy".to_string(), 8000));

        // 4. measured_bytes_since isolates drive_id and source
        assert_eq!(measured_bytes_since(&conn, "drive_a", hour_ts, "etw")?, 1500);
        assert_eq!(measured_bytes_since(&conn, "drive_a", hour_ts, "delta")?, 700);
        assert_eq!(measured_bytes_since(&conn, "drive_b", hour_ts, "etw")?, 6000);
        assert_eq!(measured_bytes_since(&conn, "drive_a", hour_ts + 3600, "etw")?, 0);

        // 5. day_detail filters top_folders (as well as processes/hourly/total) by drive_id
        let detail_a = day_detail(&conn, Some("drive_a"), today)?;
        assert_eq!(detail_a.total_bytes, 20 * 512_000);
        assert_eq!(
            detail_a.top_folders,
            vec![
                ("C:\\shared".to_string(), 1000),
                ("C:\\only_a".to_string(), 500),
            ]
        );
        let detail_b = day_detail(&conn, Some("drive_b"), today)?;
        assert_eq!(detail_b.total_bytes, 50 * 512_000);
        assert_eq!(
            detail_b.top_folders,
            vec![
                ("D:\\only_b".to_string(), 5000),
                ("C:\\shared".to_string(), 3000),
            ]
        );
        let detail_all = day_detail(&conn, None, today)?;
        assert_eq!(detail_all.total_bytes, 70 * 512_000);
        assert_eq!(detail_all.top_folders[0], ("C:\\legacy".to_string(), 8000));
        assert_eq!(detail_all.top_folders[1], ("D:\\only_b".to_string(), 5000));
        assert_eq!(detail_all.top_folders[2], ("C:\\shared".to_string(), 4000));

        Ok(())
    }

    #[test]
    fn test_null_drive_rows_visible_in_all_drives_and_unknown_helpers() -> Result<()> {
        let conn = create_test_db();
        let today = chrono::Local::now().date_naive();
        let hour_ts = (chrono::Utc::now().timestamp() / 3600) * 3600;

        // Empty batch returns 0.
        assert_eq!(
            upsert_process_writes_hourly_counted(&conn, None, hour_ts, "etw", &[])?,
            0
        );

        // Insert NULL-drive process rows and verify exact counted return.
        let inserted_null = upsert_process_writes_hourly_counted(
            &conn,
            None,
            hour_ts,
            "etw",
            &[("unknown_a.exe".into(), 1000), ("unknown_b.exe".into(), 500)],
        )?;
        assert_eq!(inserted_null, 2);

        // Update one existing NULL-drive row and verify exact count.
        let updated_null = upsert_process_writes_hourly_counted(
            &conn,
            None,
            hour_ts,
            "etw",
            &[("unknown_a.exe".into(), 250)],
        )?;
        assert_eq!(updated_null, 1);

        // Insert an empty-string drive_id row on a different source to verify NULL/'' normalization.
        let inserted_empty = upsert_process_writes_hourly_counted(
            &conn,
            Some(""),
            hour_ts,
            "sysinfo",
            &[("empty_drive.exe".into(), 700)],
        )?;
        assert_eq!(inserted_empty, 1);

        // Insert drive_a process row.
        let inserted_a = upsert_process_writes_hourly_counted(
            &conn,
            Some("drive_a"),
            hour_ts,
            "etw",
            &[("known_a.exe".into(), 2000)],
        )?;
        assert_eq!(inserted_a, 1);

        // top_processes_for_drive(None, ...) must return both NULL/'' and drive_a rows.
        let all_procs = top_processes_for_drive(&conn, None, hour_ts, None, 10)?;
        assert_eq!(
            all_procs,
            vec![
                (Some("drive_a".to_string()), "known_a.exe".to_string(), 2000),
                (None, "unknown_a.exe".to_string(), 1250),
                (None, "empty_drive.exe".to_string(), 700),
                (None, "unknown_b.exe".to_string(), 500),
            ]
        );

        // unknown_drive_processes returns ONLY NULL/'' rows (respecting source filter).
        let unk_procs_all = unknown_drive_processes(&conn, hour_ts, None, 10)?;
        assert_eq!(
            unk_procs_all,
            vec![
                ("unknown_a.exe".to_string(), 1250),
                ("empty_drive.exe".to_string(), 700),
                ("unknown_b.exe".to_string(), 500),
            ]
        );
        let unk_procs_etw = unknown_drive_processes(&conn, hour_ts, Some("etw"), 10)?;
        assert_eq!(
            unk_procs_etw,
            vec![
                ("unknown_a.exe".to_string(), 1250),
                ("unknown_b.exe".to_string(), 500),
            ]
        );
        assert!(unknown_drive_processes(&conn, hour_ts, None, 0)?.is_empty());

        // Insert NULL-drive, empty-string-drive, and drive_a folder rows.
        upsert_folder_writes_daily_for_drive(
            &conn,
            None,
            today,
            &[("C:\\Unmapped".into(), 3000)],
            10,
        )?;
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some(""),
            today,
            &[("D:\\EmptyId".into(), 1500)],
            10,
        )?;
        upsert_folder_writes_daily_for_drive(
            &conn,
            Some("drive_a"),
            today,
            &[("C:\\DriveA".into(), 4000)],
            10,
        )?;

        // top_folders_for_drive(None, ...) returns both NULL/'' and drive_a rows.
        let all_folders = top_folders_for_drive(&conn, None, today, 10)?;
        assert_eq!(
            all_folders,
            vec![
                (Some("drive_a".to_string()), "C:\\DriveA".to_string(), 4000),
                (None, "C:\\Unmapped".to_string(), 3000),
                (None, "D:\\EmptyId".to_string(), 1500),
            ]
        );

        // unknown_drive_folders returns ONLY NULL/'' rows.
        let unk_folders = unknown_drive_folders(&conn, today, 10)?;
        assert_eq!(
            unk_folders,
            vec![
                ("C:\\Unmapped".to_string(), 3000),
                ("D:\\EmptyId".to_string(), 1500),
            ]
        );
        assert!(unknown_drive_folders(&conn, today, 0)?.is_empty());

        Ok(())
    }
}
