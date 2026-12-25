use std::collections::HashMap;

use anyhow::Result;
use rusqlite::Connection;

use crate::db;
use crate::smart::SmartSnapshot;

/// A single health alert event generated from evaluating a SMART snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthAlertEvent {
    pub drive_id: String,
    pub kind: String,
    pub severity: String,
    pub message: String,
}

fn state_key(drive_id: &str, suffix: &str) -> String {
    format!("health:{drive_id}:{suffix}")
}

const STATE_SUFFIXES: &[&str] = &[
    "wear_step",
    "available_spare",
    "spare_below_threshold",
    "media_errors",
    "critical_warning",
    "unsafe_shutdowns",
    "temp_alert_level",
    "warning_temp_time",
];

/// Decodes every NVMe Critical Warning bit (bits 0..=5 per NVM Express spec) into plain English.
pub fn decode_critical_warning(mask: u8) -> Vec<String> {
    let mut warnings = Vec::new();
    if mask & 0x01 != 0 {
        warnings.push("Available spare capacity has fallen below threshold".to_string());
    }
    if mask & 0x02 != 0 {
        warnings.push(
            "Temperature is above an over-temperature or below an under-temperature threshold"
                .to_string(),
        );
    }
    if mask & 0x04 != 0 {
        warnings.push(
            "NVM subsystem reliability has been degraded due to media or internal errors"
                .to_string(),
        );
    }
    if mask & 0x08 != 0 {
        warnings.push("Media has been placed in read-only mode".to_string());
    }
    if mask & 0x10 != 0 {
        warnings.push("Volatile memory backup device has failed".to_string());
    }
    if mask & 0x20 != 0 {
        warnings.push("Persistent memory region has become read-only or unreliable".to_string());
    }
    warnings
}

/// Evaluates SMART health metric transitions against `prev_state` and updates `prev_state`
/// keys (`health:{drive_id}:...`) so restarts never repeat already-alerted events.
pub fn evaluate_health_changes(
    drive_id: &str,
    drive_label: &str,
    prev_state: &mut HashMap<String, String>,
    snap: &SmartSnapshot,
    temp_warning_c: i64,
    spare_warning_pct: u8,
) -> Vec<HealthAlertEvent> {
    let mut events = Vec::new();

    // 1. Percentage Used crossing each 5% step.
    let wear_key = state_key(drive_id, "wear_step");
    let step = (snap.percent_used / 5) * 5;
    let prev_step = prev_state
        .get(&wear_key)
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);
    if step > prev_step && step >= 5 {
        let severity = if step >= 80 {
            "critical"
        } else if step >= 50 {
            "warning"
        } else {
            "info"
        };
        events.push(HealthAlertEvent {
            drive_id: drive_id.to_string(),
            kind: "wear_step".to_string(),
            severity: severity.to_string(),
            message: format!(
                "{drive_label} endurance usage reached {}% (crossed {}% milestone).",
                snap.percent_used, step
            ),
        });
        prev_state.insert(wear_key, step.to_string());
    }

    // 2. Available Spare decreasing OR below `spare_warning_pct`.
    let spare_key = state_key(drive_id, "available_spare");
    let spare_latch_key = state_key(drive_id, "spare_below_threshold");
    let prev_spare = prev_state
        .get(&spare_key)
        .and_then(|v| v.parse::<u8>().ok());
    let was_below = prev_state
        .get(&spare_latch_key)
        .is_some_and(|v| v == "true");
    let is_below = snap.available_spare < spare_warning_pct;
    let decreased = prev_spare.is_some_and(|p| snap.available_spare < p);

    if is_below && (!was_below || decreased) {
        events.push(HealthAlertEvent {
            drive_id: drive_id.to_string(),
            kind: "available_spare".to_string(),
            severity: "critical".to_string(),
            message: format!(
                "{drive_label} available spare dropped to {}% (below {}% warning threshold).",
                snap.available_spare, spare_warning_pct
            ),
        });
        prev_state.insert(spare_latch_key.clone(), "true".to_string());
    } else if !is_below
        && decreased
        && let Some(prev) = prev_spare
    {
        events.push(HealthAlertEvent {
            drive_id: drive_id.to_string(),
            kind: "available_spare".to_string(),
            severity: "warning".to_string(),
            message: format!(
                "{drive_label} available spare decreased from {}% to {}%.",
                prev, snap.available_spare
            ),
        });
    }

    if !is_below && was_below {
        prev_state.insert(spare_latch_key, "false".to_string());
    }
    if prev_spare != Some(snap.available_spare) {
        prev_state.insert(spare_key, snap.available_spare.to_string());
    }

    // 3. Media and Data Integrity Errors > 0 or increasing.
    if let Some(errors) = snap.media_errors {
        let key = state_key(drive_id, "media_errors");
        let prev = prev_state.get(&key).and_then(|v| v.parse::<u64>().ok());
        if errors > 0 && prev.is_none_or(|p| errors > p) {
            let msg = match prev {
                Some(p) => format!(
                    "{drive_label} media and data integrity errors increased from {p} to {errors}."
                ),
                None => format!(
                    "{drive_label} reported {errors} media and data integrity error(s)."
                ),
            };
            events.push(HealthAlertEvent {
                drive_id: drive_id.to_string(),
                kind: "media_errors".to_string(),
                severity: "critical".to_string(),
                message: msg,
            });
        }
        if prev != Some(errors) {
            prev_state.insert(key, errors.to_string());
        }
    }

    // 4. NVMe Critical Warning bitmask non-zero.
    if let Some(mask) = snap.critical_warning {
        let key = state_key(drive_id, "critical_warning");
        let prev_mask = prev_state
            .get(&key)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        if mask != 0 && mask != prev_mask {
            let decoded = decode_critical_warning(mask);
            let details = if decoded.is_empty() {
                format!("Critical warning bitmask 0x{mask:02X}")
            } else {
                decoded.join("; ")
            };
            events.push(HealthAlertEvent {
                drive_id: drive_id.to_string(),
                kind: "critical_warning".to_string(),
                severity: "critical".to_string(),
                message: format!("{drive_label} critical warning (0x{mask:02X}): {details}"),
            });
        }
        if mask != prev_mask || !prev_state.contains_key(&key) {
            prev_state.insert(key, mask.to_string());
        }
    }

    // 5. Unsafe Shutdowns increasing (only after baseline recorded).
    if let Some(count) = snap.unsafe_shutdowns {
        let key = state_key(drive_id, "unsafe_shutdowns");
        match prev_state.get(&key).and_then(|v| v.parse::<u64>().ok()) {
            Some(prev) => {
                if count > prev {
                    let delta = count - prev;
                    events.push(HealthAlertEvent {
                        drive_id: drive_id.to_string(),
                        kind: "unsafe_shutdowns".to_string(),
                        severity: "warning".to_string(),
                        message: format!(
                            "{drive_label} recorded {delta} new unsafe shutdown(s) (total: {count})."
                        ),
                    });
                    prev_state.insert(key, count.to_string());
                } else if count < prev {
                    prev_state.insert(key, count.to_string());
                }
            }
            None => {
                // Record baseline without alerting on the first poll.
                prev_state.insert(key, count.to_string());
            }
        }
    }

    // 6. Temperature > temp_warning_c (critical if >= temp_warning_c + 10)
    //    and Warning Composite Temperature Time increasing.
    if let Some(temp) = snap.temperature_c {
        let temp_key = state_key(drive_id, "temp_alert_level");
        let level = if temp >= temp_warning_c + 10 {
            "critical"
        } else if temp > temp_warning_c {
            "warning"
        } else {
            "none"
        };
        let prev_level = prev_state
            .get(&temp_key)
            .map(|s| s.as_str())
            .unwrap_or("none");
        let level_rank = |l: &str| -> u8 {
            match l {
                "critical" => 2,
                "warning" => 1,
                _ => 0,
            }
        };
        if level_rank(level) > level_rank(prev_level) {
            events.push(HealthAlertEvent {
                drive_id: drive_id.to_string(),
                kind: "temperature".to_string(),
                severity: level.to_string(),
                message: format!(
                    "{drive_label} temperature reached {temp}°C (warning threshold: {temp_warning_c}°C)."
                ),
            });
        }
        if level != prev_level {
            prev_state.insert(temp_key, level.to_string());
        }
    }

    if let Some(wtt) = snap.warning_temp_time {
        let wtt_key = state_key(drive_id, "warning_temp_time");
        match prev_state.get(&wtt_key).and_then(|v| v.parse::<u64>().ok()) {
            Some(prev) => {
                if wtt > prev {
                    let delta = wtt - prev;
                    events.push(HealthAlertEvent {
                        drive_id: drive_id.to_string(),
                        kind: "warning_temp_time".to_string(),
                        severity: "warning".to_string(),
                        message: format!(
                            "{drive_label} warning composite temperature time increased by {delta} min (total: {wtt} min)."
                        ),
                    });
                    prev_state.insert(wtt_key, wtt.to_string());
                } else if wtt < prev {
                    prev_state.insert(wtt_key, wtt.to_string());
                }
            }
            None => {
                prev_state.insert(wtt_key, wtt.to_string());
            }
        }
    }

    events
}

/// Loads persisted alert state from SQLite, evaluates SMART health changes,
/// persists updated state keys, and inserts every emitted alert record.
pub fn evaluate_and_persist(
    conn: &Connection,
    drive_id: &str,
    drive_label: &str,
    now_ts: i64,
    snap: &SmartSnapshot,
    temp_warning_c: i64,
    spare_warning_pct: u8,
) -> Result<Vec<HealthAlertEvent>> {
    let mut state_map = HashMap::new();
    for suffix in STATE_SUFFIXES {
        let key = state_key(drive_id, suffix);
        if let Some(val) = db::get_alert_state(conn, &key)? {
            state_map.insert(key, val);
        }
    }
    let original_state = state_map.clone();

    let events = evaluate_health_changes(
        drive_id,
        drive_label,
        &mut state_map,
        snap,
        temp_warning_c,
        spare_warning_pct,
    );

    for (key, value) in &state_map {
        if original_state.get(key) != Some(value) {
            db::set_alert_state(conn, key, value)?;
        }
    }

    for ev in &events {
        db::insert_alert(
            conn,
            now_ts,
            Some(&ev.drive_id),
            &ev.kind,
            &ev.severity,
            &ev.message,
        )?;
    }

    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_snap() -> SmartSnapshot {
        SmartSnapshot {
            ts: 1_700_000_000,
            available_spare: 100,
            percent_used: 0,
            ..Default::default()
        }
    }

    #[test]
    fn test_decode_critical_warning_all_bits() {
        assert!(decode_critical_warning(0x00).is_empty());

        let expected = [
            (0x01, "Available spare capacity has fallen below threshold"),
            (
                0x02,
                "Temperature is above an over-temperature or below an under-temperature threshold",
            ),
            (
                0x04,
                "NVM subsystem reliability has been degraded due to media or internal errors",
            ),
            (0x08, "Media has been placed in read-only mode"),
            (0x10, "Volatile memory backup device has failed"),
            (
                0x20,
                "Persistent memory region has become read-only or unreliable",
            ),
        ];

        for (bit, text) in expected {
            assert_eq!(decode_critical_warning(bit), vec![text.to_string()]);
        }

        let all = decode_critical_warning(0x3F);
        assert_eq!(all.len(), 6);
    }

    #[test]
    fn test_wear_step_crossing_and_no_repeat() {
        let mut state = HashMap::new();
        let mut snap = base_snap();

        // Below 5% -> no alert.
        snap.percent_used = 4;
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Cross 5% -> info alert.
        snap.percent_used = 7;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "wear_step");
        assert_eq!(evs[0].severity, "info");

        // Same 5% bucket -> no repeat.
        snap.percent_used = 9;
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Cross 50% -> warning alert.
        snap.percent_used = 52;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, "warning");

        // Cross 80% -> critical alert.
        snap.percent_used = 80;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, "critical");

        // Restart / repeat at 84% -> no repeat.
        snap.percent_used = 84;
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());
    }

    #[test]
    fn test_available_spare_decrease_and_threshold() {
        let mut state = HashMap::new();
        let mut snap = base_snap();

        // Baseline at 100%.
        snap.available_spare = 100;
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Decrease to 90% -> warning.
        snap.available_spare = 90;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "available_spare");
        assert_eq!(evs[0].severity, "warning");

        // Unchanged -> no alert.
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Drop below threshold (15%) -> critical.
        snap.available_spare = 12;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, "critical");

        // Unchanged below threshold -> no repeat.
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Decreases further while below threshold -> critical.
        snap.available_spare = 10;
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, "critical");
    }

    #[test]
    fn test_media_errors_and_critical_warning() {
        let mut state = HashMap::new();
        let mut snap = base_snap();
        snap.media_errors = Some(0);
        snap.critical_warning = Some(0);
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        snap.media_errors = Some(2);
        snap.critical_warning = Some(0x04 | 0x08);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 2);
        assert!(evs.iter().any(|e| e.kind == "media_errors" && e.severity == "critical"));
        let cw = evs.iter().find(|e| e.kind == "critical_warning").unwrap();
        assert_eq!(cw.severity, "critical");
        assert!(cw.message.contains("read-only mode"));
        assert!(cw.message.contains("reliability has been degraded"));

        // No repeat when unchanged.
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Increasing media errors alerts again.
        snap.media_errors = Some(5);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "media_errors");
    }

    #[test]
    fn test_unsafe_shutdowns_baseline_vs_increase() {
        let mut state = HashMap::new();
        let mut snap = base_snap();

        // First poll records baseline without alerting.
        snap.unsafe_shutdowns = Some(14);
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Unchanged -> no alert.
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Increase -> warning alert.
        snap.unsafe_shutdowns = Some(16);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "unsafe_shutdowns");
        assert_eq!(evs[0].severity, "warning");
        assert!(evs[0].message.contains("2 new unsafe shutdown"));
    }

    #[test]
    fn test_temperature_threshold_and_warning_temp_time() {
        let mut state = HashMap::new();
        let mut snap = base_snap();

        // Normal temp and baseline warning_temp_time -> no alert.
        snap.temperature_c = Some(45);
        snap.warning_temp_time = Some(3);
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Over temp_warning_c (71 > 70) -> warning.
        snap.temperature_c = Some(72);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "temperature");
        assert_eq!(evs[0].severity, "warning");

        // Still at warning level -> no repeat.
        snap.temperature_c = Some(75);
        assert!(evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15).is_empty());

        // Escalate to critical (>= temp_warning_c + 10) -> critical.
        snap.temperature_c = Some(80);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].severity, "critical");

        // Cool back down and warning_temp_time increases -> warning_temp_time alert only.
        snap.temperature_c = Some(50);
        snap.warning_temp_time = Some(8);
        let evs = evaluate_health_changes("d1", "NVMe0", &mut state, &snap, 70, 15);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "warning_temp_time");
        assert_eq!(evs[0].severity, "warning");
        assert!(evs[0].message.contains("5 min"));
    }

    #[test]
    fn test_evaluate_and_persist_round_trip() {
        let conn = Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();

        let mut snap = base_snap();
        snap.percent_used = 10;
        snap.unsafe_shutdowns = Some(5);

        let evs = evaluate_and_persist(&conn, "d1", "Main SSD", 1_700_000_000, &snap, 70, 15).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "wear_step");

        // Re-running with the same snapshot persists no duplicate alerts.
        let evs2 = evaluate_and_persist(&conn, "d1", "Main SSD", 1_700_000_060, &snap, 70, 15).unwrap();
        assert!(evs2.is_empty());

        let stored = db::recent_alerts(&conn, 10).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].kind, "wear_step");
        assert_eq!(stored[0].drive_id.as_deref(), Some("d1"));
    }
}
