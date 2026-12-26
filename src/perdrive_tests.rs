//! Comprehensive two-drive per-drive isolation and correctness tests.
//!
//! Uses two synthetic drives with markedly different write profiles:
//! - `drive_a`: heavy writer
//! - `drive_b`: light writer

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::Local;
use rusqlite::Connection;

use crate::db::{self, DailyWrites};
use crate::health_alerts;
use crate::projection;
use crate::smart::SmartSnapshot;
use crate::spike_alerts;

const BYTES_PER_DATA_UNIT: u64 = 512_000;
const BYTES_PER_GB: f64 = 1_000_000_000.0;

const DRIVE_A: &str = "drive_a";
const DRIVE_B: &str = "drive_b";

fn create_test_db() -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory sqlite db");
    db::init_schema(&conn).expect("init schema");
    conn
}

fn units_for_gb(gb: f64) -> u64 {
    ((gb * BYTES_PER_GB) / BYTES_PER_DATA_UNIT as f64).round() as u64
}

fn snap(ts: i64, written_units: u64) -> SmartSnapshot {
    SmartSnapshot {
        ts,
        data_units_written: written_units,
        available_spare: 100,
        ..Default::default()
    }
}

fn day_morning_ts(day: chrono::NaiveDate) -> i64 {
    let (start, _) = db::local_day_bounds_ts(day, &Local);
    start + 10 * 3600
}

fn by_date(rows: Vec<DailyWrites>) -> BTreeMap<chrono::NaiveDate, DailyWrites> {
    rows.into_iter().map(|dw| (dw.date, dw)).collect()
}

#[test]
fn test_two_drives_daily_totals_separate_and_sum_matches_all() {
    let conn = create_test_db();
    let today = Local::now().date_naive();
    let d2 = today - chrono::Duration::days(2);
    let d1 = today - chrono::Duration::days(1);
    let d0 = today;

    // drive_a (heavy writer): writes on d2 (active + gap), d1 (active), d0 (active)
    let a_d2 = day_morning_ts(d2);
    let a_d1 = day_morning_ts(d1);
    let a_d0 = day_morning_ts(d0);
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d2, 10_000)).unwrap();
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d2 + 300, 12_000)).unwrap(); // +2000 active
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d2 + 3_000, 15_500)).unwrap(); // +3500 gap (>900s)
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d1, 15_500)).unwrap(); // cross-day +0 gap
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d1 + 300, 23_500)).unwrap(); // +8000 active
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d0, 23_500)).unwrap(); // cross-day +0 gap
    db::insert_snapshot(&conn, DRIVE_A, &snap(a_d0 + 600, 29_500)).unwrap(); // +6000 active

    // drive_b (light writer): writes on d2 (active) and d0 (active + gap); zero delta on d1
    let b_d2 = day_morning_ts(d2);
    let b_d1 = day_morning_ts(d1);
    let b_d0 = day_morning_ts(d0);
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d2, 500)).unwrap();
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d2 + 300, 520)).unwrap(); // +20 active
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d1, 520)).unwrap(); // +0 gap
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d0, 520)).unwrap(); // +0 gap
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d0 + 300, 550)).unwrap(); // +30 active
    db::insert_snapshot(&conn, DRIVE_B, &snap(b_d0 + 2_400, 595)).unwrap(); // +45 gap (>900s)

    let a_map = by_date(db::daily_writes(&conn, Some(DRIVE_A), 7).unwrap());
    let b_map = by_date(db::daily_writes(&conn, Some(DRIVE_B), 7).unwrap());
    let all_map = by_date(db::daily_writes(&conn, None, 7).unwrap());

    // Exact per-drive totals for heavy writer
    assert_eq!(a_map[&d2].active_bytes, 2_000 * BYTES_PER_DATA_UNIT);
    assert_eq!(a_map[&d2].gap_bytes, 3_500 * BYTES_PER_DATA_UNIT);
    assert_eq!(a_map[&d1].active_bytes, 8_000 * BYTES_PER_DATA_UNIT);
    assert_eq!(a_map[&d1].gap_bytes, 0);
    assert_eq!(a_map[&d0].active_bytes, 6_000 * BYTES_PER_DATA_UNIT);
    assert_eq!(a_map[&d0].gap_bytes, 0);

    // Exact per-drive totals for light writer
    assert_eq!(b_map[&d2].active_bytes, 20 * BYTES_PER_DATA_UNIT);
    assert_eq!(b_map[&d2].gap_bytes, 0);
    assert_eq!(b_map[&d1].active_bytes, 0);
    assert_eq!(b_map[&d1].gap_bytes, 0);
    assert_eq!(b_map[&d0].active_bytes, 30 * BYTES_PER_DATA_UNIT);
    assert_eq!(b_map[&d0].gap_bytes, 45 * BYTES_PER_DATA_UNIT);

    // "All drives" matches drive_a + drive_b on every single day (active, gap, and total)
    let union_dates: BTreeSet<_> = a_map.keys().chain(b_map.keys()).copied().collect();
    let all_dates: BTreeSet<_> = all_map.keys().copied().collect();
    assert_eq!(all_dates, union_dates);

    for day in union_dates {
        let a = a_map.get(&day).copied().unwrap_or_default();
        let b = b_map.get(&day).copied().unwrap_or_default();
        let all = all_map[&day];
        assert_eq!(all.active_bytes, a.active_bytes + b.active_bytes, "active mismatch on {day}");
        assert_eq!(all.gap_bytes, a.gap_bytes + b.gap_bytes, "gap mismatch on {day}");
        assert_eq!(all.total_bytes(), a.total_bytes() + b.total_bytes(), "total mismatch on {day}");

        let detail_a = db::day_detail(&conn, Some(DRIVE_A), day).unwrap();
        let detail_b = db::day_detail(&conn, Some(DRIVE_B), day).unwrap();
        let detail_all = db::day_detail(&conn, None, day).unwrap();
        assert_eq!(
            detail_all.total_bytes,
            detail_a.total_bytes + detail_b.total_bytes,
            "day_detail total mismatch on {day}"
        );
    }

    // daily_writes_per_drive agrees with single-drive daily_writes
    let per_drive = db::daily_writes_per_drive(&conn, 7).unwrap();
    assert_eq!(per_drive.len(), 2);
    assert_eq!(by_date(per_drive[DRIVE_A].clone()), a_map);
    assert_eq!(by_date(per_drive[DRIVE_B].clone()), b_map);
}

#[test]
fn test_counter_reset_on_one_drive_does_not_affect_other() {
    let conn = create_test_db();
    let today = Local::now().date_naive();
    let base = day_morning_ts(today);

    // drive_a (heavy writer) experiences a counter reset at base + 600
    db::insert_snapshot(&conn, DRIVE_A, &snap(base, 100_000)).unwrap();
    db::insert_snapshot(&conn, DRIVE_A, &snap(base + 300, 105_000)).unwrap(); // +5,000
    db::insert_snapshot(&conn, DRIVE_A, &snap(base + 600, 200)).unwrap(); // reset -> 0
    db::insert_snapshot(&conn, DRIVE_A, &snap(base + 900, 1_200)).unwrap(); // +1,000

    // drive_b (light writer) has steady positive deltas at identical timestamps
    db::insert_snapshot(&conn, DRIVE_B, &snap(base, 1_000)).unwrap();
    db::insert_snapshot(&conn, DRIVE_B, &snap(base + 300, 1_040)).unwrap(); // +40
    db::insert_snapshot(&conn, DRIVE_B, &snap(base + 600, 1_090)).unwrap(); // +50
    db::insert_snapshot(&conn, DRIVE_B, &snap(base + 900, 1_150)).unwrap(); // +60

    let a_writes = db::daily_writes(&conn, Some(DRIVE_A), 7).unwrap();
    let b_writes = db::daily_writes(&conn, Some(DRIVE_B), 7).unwrap();
    let all_writes = db::daily_writes(&conn, None, 7).unwrap();

    assert_eq!(a_writes.len(), 1);
    assert_eq!(a_writes[0].active_bytes, (5_000 + 1_000) * BYTES_PER_DATA_UNIT);
    assert_eq!(a_writes[0].gap_bytes, 0);

    assert_eq!(b_writes.len(), 1);
    assert_eq!(b_writes[0].active_bytes, (40 + 50 + 60) * BYTES_PER_DATA_UNIT);
    assert_eq!(b_writes[0].gap_bytes, 0);

    assert_eq!(all_writes.len(), 1);
    assert_eq!(
        all_writes[0].total_bytes(),
        a_writes[0].total_bytes() + b_writes[0].total_bytes()
    );

    // Check raw interval deltas directly
    let intervals_a = db::get_intervals_since(&conn, Some(DRIVE_A), base).unwrap();
    let intervals_b = db::get_intervals_since(&conn, Some(DRIVE_B), base).unwrap();
    assert_eq!(intervals_a[2].delta_gb, 0.0, "reset interval on drive_a must be 0.0 GB");
    assert!(
        (intervals_b[2].delta_gb - (50 * BYTES_PER_DATA_UNIT) as f64 / BYTES_PER_GB).abs() < 1e-9,
        "drive_b delta at reset timestamp must be unaffected"
    );
}

#[test]
fn test_spike_alert_cooldown_isolated_per_drive() {
    let conn = create_test_db();
    let t1 = 1_750_000_000;
    let window_start = t1 - spike_alerts::SPIKE_WINDOW_SECS + 60;

    // Both drives spike at t1 (drive_a heavy: 25 GB, drive_b: 11 GB)
    db::insert_snapshot(&conn, DRIVE_A, &snap(window_start, 10_000)).unwrap();
    db::insert_snapshot(
        &conn,
        DRIVE_A,
        &snap(t1, 10_000 + units_for_gb(25.0)),
    )
    .unwrap();

    db::insert_snapshot(&conn, DRIVE_B, &snap(window_start, 1_000)).unwrap();
    db::insert_snapshot(
        &conn,
        DRIVE_B,
        &snap(t1, 1_000 + units_for_gb(11.0)),
    )
    .unwrap();

    // First spike on drive_a fires and places drive_a on 30-min cooldown
    let a_first = spike_alerts::evaluate_and_record(
        &conn,
        DRIVE_A,
        "Heavy NVMe",
        t1,
        10.0,
        30,
        Some("video_enc.exe"),
        Some(r"D:\renders"),
    )
    .unwrap()
    .expect("drive_a first spike must fire");
    assert_eq!(a_first.drive_id, DRIVE_A);

    // Simultaneous spike on drive_b MUST still fire (not blocked by drive_a cooldown)
    let b_first = spike_alerts::evaluate_and_record(
        &conn,
        DRIVE_B,
        "Light SSD",
        t1,
        10.0,
        30,
        Some("updater.exe"),
        Some(r"C:\updates"),
    )
    .unwrap()
    .expect("drive_b spike must fire despite drive_a cooldown");
    assert_eq!(b_first.drive_id, DRIVE_B);

    // Confirm cooldown keys are distinct
    assert_eq!(
        db::get_alert_state(&conn, "spike_last_ts:drive_a").unwrap().as_deref(),
        Some(t1.to_string().as_str())
    );
    assert_eq!(
        db::get_alert_state(&conn, "spike_last_ts:drive_b").unwrap().as_deref(),
        Some(t1.to_string().as_str())
    );

    // 10 min later (within 30-min cooldown): repeat spike on drive_a is suppressed
    let t2 = t1 + 600;
    db::insert_snapshot(
        &conn,
        DRIVE_A,
        &snap(t2, 10_000 + units_for_gb(50.0)),
    )
    .unwrap();
    let a_second = spike_alerts::evaluate_and_record(
        &conn, DRIVE_A, "Heavy NVMe", t2, 10.0, 30, None, None,
    )
    .unwrap();
    assert!(a_second.is_none(), "drive_a must remain on cooldown at t2");

    // 10 min later: repeat spike on drive_b is also suppressed by drive_b's own cooldown
    db::insert_snapshot(
        &conn,
        DRIVE_B,
        &snap(t2, 1_000 + units_for_gb(26.0)),
    )
    .unwrap();
    let b_second = spike_alerts::evaluate_and_record(
        &conn, DRIVE_B, "Light SSD", t2, 10.0, 30, None, None,
    )
    .unwrap();
    assert!(b_second.is_none(), "drive_b must remain on its own cooldown at t2");

    // Fresh light writer drive_c below threshold must NOT fire even while drive_a is spiking heavily
    db::insert_snapshot(&conn, "drive_c", &snap(t1, 100)).unwrap();
    db::insert_snapshot(&conn, "drive_c", &snap(t2, 100 + units_for_gb(0.5))).unwrap();
    let c_ev = spike_alerts::evaluate_and_record(
        &conn, "drive_c", "Idle SSD", t2, 10.0, 30, None, None,
    )
    .unwrap();
    assert!(c_ev.is_none(), "drive_a heavy writes must never trigger alert on drive_c");

    let stored = db::recent_alerts(&conn, 10).unwrap();
    assert_eq!(stored.len(), 2);
    let ids: BTreeSet<_> = stored.iter().filter_map(|a| a.drive_id.as_deref()).collect();
    assert_eq!(ids, BTreeSet::from([DRIVE_A, DRIVE_B]));
}

#[test]
fn test_health_alert_state_isolated_per_drive() {
    let conn = create_test_db();
    let now = 1_750_000_000;

    // Baseline healthy snapshots for both drives (records unsafe_shutdowns baseline too)
    let mut base_a = snap(now, 50_000);
    base_a.percent_used = 0;
    base_a.available_spare = 100;
    base_a.media_errors = Some(0);
    base_a.unsafe_shutdowns = Some(5);

    let mut base_b = snap(now, 1_000);
    base_b.percent_used = 0;
    base_b.available_spare = 100;
    base_b.media_errors = Some(0);
    base_b.unsafe_shutdowns = Some(2);

    assert!(health_alerts::evaluate_and_persist(&conn, DRIVE_A, "Heavy", now, &base_a, 70, 15).unwrap().is_empty());
    assert!(health_alerts::evaluate_and_persist(&conn, DRIVE_B, "Light", now, &base_b, 70, 15).unwrap().is_empty());

    // drive_a degrades across wear_step (55% warning), available_spare (12% critical), media_errors (4 critical), unsafe_shutdowns (+3)
    let mut degraded_a = base_a.clone();
    degraded_a.ts = now + 300;
    degraded_a.percent_used = 55;
    degraded_a.available_spare = 12;
    degraded_a.media_errors = Some(4);
    degraded_a.unsafe_shutdowns = Some(8);

    let evs_a = health_alerts::evaluate_and_persist(
        &conn, DRIVE_A, "Heavy", now + 300, &degraded_a, 70, 15,
    )
    .unwrap();
    let kinds_a: BTreeSet<_> = evs_a.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds_a,
        BTreeSet::from(["wear_step", "available_spare", "media_errors", "unsafe_shutdowns"])
    );
    assert!(evs_a.iter().all(|e| e.drive_id == DRIVE_A));

    // Re-evaluating drive_a with identical values emits nothing
    assert!(
        health_alerts::evaluate_and_persist(
            &conn, DRIVE_A, "Heavy", now + 600, &degraded_a, 70, 15,
        )
        .unwrap()
        .is_empty()
    );

    // drive_b now hits smaller wear_step (10% info), spare drop below threshold (14% critical), media_errors (1 critical)
    // NONE of these may be suppressed by drive_a's higher wear_step (55), lower spare (12), or higher media_errors (4)
    let mut degraded_b = base_b.clone();
    degraded_b.ts = now + 600;
    degraded_b.percent_used = 10;
    degraded_b.available_spare = 14;
    degraded_b.media_errors = Some(1);
    degraded_b.unsafe_shutdowns = Some(2); // unchanged

    let evs_b = health_alerts::evaluate_and_persist(
        &conn, DRIVE_B, "Light", now + 600, &degraded_b, 70, 15,
    )
    .unwrap();
    let kinds_b: BTreeSet<_> = evs_b.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds_b,
        BTreeSet::from(["wear_step", "available_spare", "media_errors"])
    );
    assert!(evs_b.iter().all(|e| e.drive_id == DRIVE_B));

    // In-memory evaluate_health_changes also keeps state maps strictly scoped by drive_id
    let mut state = HashMap::new();
    let mut mem_a = base_a;
    mem_a.percent_used = 80;
    mem_a.media_errors = Some(9);
    let mut mem_b = base_b;
    mem_b.percent_used = 5;
    mem_b.media_errors = Some(1);

    let mem_evs_a = health_alerts::evaluate_health_changes(DRIVE_A, "Heavy", &mut state, &mem_a, 70, 15);
    assert!(mem_evs_a.iter().any(|e| e.kind == "wear_step" && e.severity == "critical"));
    assert!(mem_evs_a.iter().any(|e| e.kind == "media_errors"));

    let mem_evs_b = health_alerts::evaluate_health_changes(DRIVE_B, "Light", &mut state, &mem_b, 70, 15);
    assert!(mem_evs_b.iter().any(|e| e.kind == "wear_step" && e.severity == "info"));
    assert!(mem_evs_b.iter().any(|e| e.kind == "media_errors"));
    assert!(state.keys().any(|k| k.starts_with("health:drive_a:")));
    assert!(state.keys().any(|k| k.starts_with("health:drive_b:")));

    // Persisted alerts are tagged with their owning drive_id
    let stored = db::recent_alerts(&conn, 20).unwrap();
    assert_eq!(stored.len(), 7);
    assert_eq!(stored.iter().filter(|a| a.drive_id.as_deref() == Some(DRIVE_A)).count(), 4);
    assert_eq!(stored.iter().filter(|a| a.drive_id.as_deref() == Some(DRIVE_B)).count(), 3);
}

#[test]
fn test_projection_independent_per_drive() {
    let conn = create_test_db();
    let today = Local::now().date_naive();

    // Seed 15 days of SMART snapshots so the baseline day falls outside the 14-day average window:
    // drive_a (heavy writer): 100 GB/day, 20% used, 10 TB total written -> 500 GB/% -> 40 TB left -> 400 days
    // drive_b (light writer): 2 GB/day, 5% used, 10 TB total written -> 2 TB/% -> 190 TB left -> 95,000 days (> 30 years)
    let a_daily_units = units_for_gb(100.0);
    let b_daily_units = units_for_gb(2.0);
    let a_start_units = units_for_gb(10_000.0) - a_daily_units * 14;
    let b_start_units = units_for_gb(10_000.0) - b_daily_units * 14;

    for offset in 0..=14 {
        let day = today - chrono::Duration::days(14 - offset);
        let ts = day_morning_ts(day);

        let mut sa = snap(ts, a_start_units + a_daily_units * offset as u64);
        sa.percent_used = 20;
        db::insert_snapshot(&conn, DRIVE_A, &sa).unwrap();

        let mut sb = snap(ts, b_start_units + b_daily_units * offset as u64);
        sb.percent_used = 5;
        db::insert_snapshot(&conn, DRIVE_B, &sb).unwrap();
    }

    let latest_a = db::latest_snapshot(&conn, DRIVE_A).unwrap().unwrap();
    let latest_b = db::latest_snapshot(&conn, DRIVE_B).unwrap().unwrap();
    let dw_a = db::daily_writes(&conn, Some(DRIVE_A), 14).unwrap();
    let dw_b = db::daily_writes(&conn, Some(DRIVE_B), 14).unwrap();
    let dw_all = db::daily_writes(&conn, None, 14).unwrap();

    let avg_a = projection::avg_14d_daily_bytes(&dw_a);
    let avg_b = projection::avg_14d_daily_bytes(&dw_b);
    let avg_all = projection::avg_14d_daily_bytes(&dw_all);

    // Every day spans midnight proportionally (10:00 AM snapshots mean today has 10/24 of a day),
    // so assert the rate bounds are exact and that all-drives equals the exact sum of A + B.
    let a_rate = a_daily_units * BYTES_PER_DATA_UNIT;
    let b_rate = b_daily_units * BYTES_PER_DATA_UNIT;
    assert!(avg_a > (a_rate * 9) / 10 && avg_a <= a_rate, "avg_a={avg_a}, a_rate={a_rate}");
    assert!(avg_b > (b_rate * 9) / 10 && avg_b <= b_rate, "avg_b={avg_b}, b_rate={b_rate}");
    assert_eq!(avg_all, avg_a + avg_b);

    let proj_a = projection::project_lifespan(
        latest_a.percent_used,
        latest_a.data_units_written * BYTES_PER_DATA_UNIT,
        avg_a,
        0.0,
        today,
    );
    let proj_b = projection::project_lifespan(
        latest_b.percent_used,
        latest_b.data_units_written * BYTES_PER_DATA_UNIT,
        avg_b,
        0.0,
        today,
    );

    let expected_a_days =
        ((100 - 20) as u128 * (latest_a.data_units_written * BYTES_PER_DATA_UNIT / 20) as u128
            / avg_a as u128) as u64;
    let expected_b_days =
        ((100 - 5) as u128 * (latest_b.data_units_written * BYTES_PER_DATA_UNIT / 5) as u128
            / avg_b as u128) as u64;

    assert_eq!(proj_a.days_left, Some(expected_a_days));
    assert_eq!(proj_b.days_left, Some(expected_b_days));
    assert_eq!(proj_b.label, "> 30 years");
    assert!(proj_a.days_left.unwrap() < 500);
    assert!(proj_b.days_left.unwrap() > projection::MAX_PROJECTION_DAYS);

    // Adding a huge extra burst to drive_a MUST NOT alter drive_b's projection at all
    let mut burst_a = latest_a.clone();
    burst_a.ts += 300;
    burst_a.data_units_written += units_for_gb(200.0);
    db::insert_snapshot(&conn, DRIVE_A, &burst_a).unwrap();

    let dw_a_after = db::daily_writes(&conn, Some(DRIVE_A), 14).unwrap();
    let dw_b_after = db::daily_writes(&conn, Some(DRIVE_B), 14).unwrap();
    let proj_a_after = projection::project_lifespan(
        burst_a.percent_used,
        burst_a.data_units_written * BYTES_PER_DATA_UNIT,
        projection::avg_14d_daily_bytes(&dw_a_after),
        0.0,
        today,
    );
    let proj_b_after = projection::project_lifespan(
        latest_b.percent_used,
        latest_b.data_units_written * BYTES_PER_DATA_UNIT,
        projection::avg_14d_daily_bytes(&dw_b_after),
        0.0,
        today,
    );

    assert!(proj_a_after.effective_daily_bytes > proj_a.effective_daily_bytes);
    assert!(proj_a_after.days_left.unwrap() < proj_a.days_left.unwrap());
    assert_eq!(proj_b_after, proj_b);
}

#[test]
fn test_per_drive_top_processes_and_folders_isolated() {
    let conn = create_test_db();
    let today = Local::now().date_naive();
    let hour_ts = day_morning_ts(today).div_euclid(3600) * 3600;

    // Process writes: drive_a (heavy), drive_b (light), and legacy NULL rows
    db::upsert_process_writes_hourly(
        &conn,
        Some(DRIVE_A),
        hour_ts,
        "etw",
        &[("shared.exe".into(), 90_000_000), ("heavy_a.exe".into(), 50_000_000)],
    )
    .unwrap();
    db::upsert_process_writes_hourly(
        &conn,
        Some(DRIVE_A),
        hour_ts,
        "sysinfo",
        &[("heavy_a.exe".into(), 10_000_000)],
    )
    .unwrap();
    db::upsert_process_writes_hourly(
        &conn,
        Some(DRIVE_B),
        hour_ts,
        "etw",
        &[("shared.exe".into(), 2_000_000), ("light_b.exe".into(), 500_000)],
    )
    .unwrap();
    db::upsert_process_writes_hourly(
        &conn,
        None,
        hour_ts,
        "etw",
        &[("shared.exe".into(), 77_000_000), ("legacy.exe".into(), 88_000_000)],
    )
    .unwrap();

    // Folder writes: drive_a, drive_b, and legacy NULL (with per-drive cap = 2)
    db::upsert_folder_writes_daily_for_drive(
        &conn,
        Some(DRIVE_A),
        today,
        &[
            (r"C:\shared".into(), 90_000_000),
            (r"D:\heavy_a".into(), 40_000_000),
            (r"D:\pruned_a".into(), 100),
        ],
        2,
    )
    .unwrap();
    db::upsert_folder_writes_daily_for_drive(
        &conn,
        Some(DRIVE_B),
        today,
        &[
            (r"C:\shared".into(), 1_500_000),
            (r"E:\light_b".into(), 300_000),
            (r"E:\pruned_b".into(), 50),
        ],
        2,
    )
    .unwrap();
    db::upsert_folder_writes_daily(
        &conn,
        today,
        &[(r"C:\shared".into(), 66_000_000), (r"C:\legacy".into(), 99_000_000)],
        2,
    )
    .unwrap();

    // top_processes_for_drive strictly isolates drive_a, drive_b, NULL, and source
    assert_eq!(
        db::top_processes_for_drive(&conn, Some(DRIVE_A), hour_ts, Some("etw"), 10).unwrap(),
        vec![
            (Some(DRIVE_A.to_string()), "shared.exe".to_string(), 90_000_000),
            (Some(DRIVE_A.to_string()), "heavy_a.exe".to_string(), 50_000_000),
        ]
    );
    assert_eq!(
        db::top_processes_for_drive(&conn, Some(DRIVE_B), hour_ts, Some("etw"), 10).unwrap(),
        vec![
            (Some(DRIVE_B.to_string()), "shared.exe".to_string(), 2_000_000),
            (Some(DRIVE_B.to_string()), "light_b.exe".to_string(), 500_000),
        ]
    );
    // "All" view (None) still keeps drive_a, drive_b, and NULL rows distinct
    let all_procs = db::top_processes_for_drive(&conn, None, hour_ts, Some("etw"), 10).unwrap();
    assert_eq!(all_procs.len(), 6);
    assert_eq!(
        all_procs.iter().filter(|(d, p, _)| p == "shared.exe" && d.is_some()).count(),
        2
    );
    assert!(all_procs.contains(&(None, "shared.exe".to_string(), 77_000_000)));
    assert!(all_procs.contains(&(None, "legacy.exe".to_string(), 88_000_000)));

    // top_folders_for_drive strictly isolates drive_a, drive_b, and NULL
    assert_eq!(
        db::top_folders_for_drive(&conn, Some(DRIVE_A), today, 10).unwrap(),
        vec![
            (Some(DRIVE_A.to_string()), r"C:\shared".to_string(), 90_000_000),
            (Some(DRIVE_A.to_string()), r"D:\heavy_a".to_string(), 40_000_000),
        ]
    );
    assert_eq!(
        db::top_folders_for_drive(&conn, Some(DRIVE_B), today, 10).unwrap(),
        vec![
            (Some(DRIVE_B.to_string()), r"C:\shared".to_string(), 1_500_000),
            (Some(DRIVE_B.to_string()), r"E:\light_b".to_string(), 300_000),
        ]
    );
    let all_folders = db::top_folders_for_drive(&conn, None, today, 10).unwrap();
    assert_eq!(all_folders.len(), 6);
    assert!(all_folders.contains(&(None, r"C:\legacy".to_string(), 99_000_000)));
    assert!(all_folders.contains(&(None, r"C:\shared".to_string(), 66_000_000)));

    // measured_bytes_since isolates drive and source
    assert_eq!(db::measured_bytes_since(&conn, DRIVE_A, hour_ts, "etw").unwrap(), 140_000_000);
    assert_eq!(db::measured_bytes_since(&conn, DRIVE_A, hour_ts, "sysinfo").unwrap(), 10_000_000);
    assert_eq!(db::measured_bytes_since(&conn, DRIVE_B, hour_ts, "etw").unwrap(), 2_500_000);

    // day_detail also isolates processes and folders per drive
    let detail_a = db::day_detail(&conn, Some(DRIVE_A), today).unwrap();
    assert_eq!(detail_a.top_processes[0], ("shared.exe".to_string(), 90_000_000));
    assert_eq!(detail_a.top_folders, vec![(r"C:\shared".to_string(), 90_000_000), (r"D:\heavy_a".to_string(), 40_000_000)]);

    let detail_b = db::day_detail(&conn, Some(DRIVE_B), today).unwrap();
    assert_eq!(detail_b.top_processes, vec![("shared.exe".to_string(), 2_000_000), ("light_b.exe".to_string(), 500_000)]);
    assert_eq!(detail_b.top_folders, vec![(r"C:\shared".to_string(), 1_500_000), (r"E:\light_b".to_string(), 300_000)]);
}

#[test]
fn test_temperature_history_isolated_per_drive() {
    let conn = create_test_db();
    let now = chrono::Utc::now().timestamp();

    // Out-of-window sample on drive_a (should be excluded for 7-day query)
    let mut old_a = snap(now - 10 * 86_400, 100);
    old_a.temperature_c = Some(85);
    db::insert_snapshot(&conn, DRIVE_A, &old_a).unwrap();

    // Interleaved in-window samples: drive_a runs hot, drive_b runs cool
    let mut a1 = snap(now - 600, 500);
    a1.temperature_c = Some(68);
    a1.warning_temp_time = Some(2);
    a1.critical_temp_time = Some(0);
    db::insert_snapshot(&conn, DRIVE_A, &a1).unwrap();

    let mut b1 = snap(now - 500, 100);
    b1.temperature_c = Some(34);
    b1.warning_temp_time = Some(0);
    b1.critical_temp_time = Some(0);
    db::insert_snapshot(&conn, DRIVE_B, &b1).unwrap();

    let mut a_none = snap(now - 400, 900);
    a_none.temperature_c = None;
    db::insert_snapshot(&conn, DRIVE_A, &a_none).unwrap();

    let mut a2 = snap(now - 300, 1_500);
    a2.temperature_c = Some(76);
    a2.warning_temp_time = Some(5);
    a2.critical_temp_time = Some(1);
    db::insert_snapshot(&conn, DRIVE_A, &a2).unwrap();

    let mut b2 = snap(now - 200, 120);
    b2.temperature_c = Some(37);
    b2.warning_temp_time = Some(0);
    b2.critical_temp_time = Some(0);
    db::insert_snapshot(&conn, DRIVE_B, &b2).unwrap();

    let hist_a = db::temperature_history(&conn, Some(DRIVE_A), 7).unwrap();
    let hist_b = db::temperature_history(&conn, Some(DRIVE_B), 7).unwrap();
    let hist_all = db::temperature_history(&conn, None, 7).unwrap();

    assert_eq!(hist_a.len(), 2);
    assert_eq!(hist_a[0].ts, now - 600);
    assert_eq!(hist_a[0].temperature_c, 68);
    assert_eq!(hist_a[0].warning_temp_time, Some(2));
    assert_eq!(hist_a[0].critical_temp_time, Some(0));
    assert_eq!(hist_a[1].ts, now - 300);
    assert_eq!(hist_a[1].temperature_c, 76);
    assert_eq!(hist_a[1].warning_temp_time, Some(5));
    assert_eq!(hist_a[1].critical_temp_time, Some(1));

    assert_eq!(hist_b.len(), 2);
    assert_eq!(hist_b[0].ts, now - 500);
    assert_eq!(hist_b[0].temperature_c, 34);
    assert_eq!(hist_b[1].ts, now - 200);
    assert_eq!(hist_b[1].temperature_c, 37);

    assert_eq!(hist_all.len(), hist_a.len() + hist_b.len());
}
