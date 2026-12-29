use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::smart::{DriveInfo, SmartError, SmartSnapshot};

/// Configuration options for an individual drive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DriveConfig {
    pub nickname: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

fn default_spike_alert_threshold_gb() -> f64 {
    10.0
}

fn default_spike_alert_cooldown_mins() -> u32 {
    30
}

fn default_temp_warning_c() -> i64 {
    70
}

fn default_spare_warning_pct() -> u8 {
    15
}

fn default_retention_days() -> u32 {
    90
}

/// Application configuration and persistence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub alert_threshold_gb: f64,
    pub start_with_windows: bool,
    pub last_notified_date: Option<NaiveDate>,
    #[serde(default)]
    pub custom_smartctl_path: Option<String>,
    #[serde(default)]
    pub drives: std::collections::HashMap<String, DriveConfig>,
    #[serde(default)]
    pub verbose_logging: bool,
    #[serde(default)]
    pub theme_mode: crate::theme::ThemeMode,
    #[serde(default = "default_spike_alert_threshold_gb")]
    pub spike_alert_threshold_gb: f64,
    #[serde(default = "default_spike_alert_cooldown_mins")]
    pub spike_alert_cooldown_mins: u32,
    #[serde(default = "default_temp_warning_c")]
    pub temp_warning_c: i64,
    #[serde(default = "default_spare_warning_pct")]
    pub spare_warning_pct: u8,
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    #[serde(default = "default_true")]
    pub update_check_enabled: bool,
    #[serde(default)]
    pub last_update_check_ts: Option<i64>,
    #[serde(default)]
    pub webhook_discord_url: Option<String>,
    #[serde(default)]
    pub webhook_telegram_token: Option<String>,
    #[serde(default)]
    pub webhook_telegram_chat_id: Option<String>,
    #[serde(default = "default_true")]
    pub webhook_spikes: bool,
    #[serde(default = "default_true")]
    pub webhook_health: bool,
    #[serde(default)]
    pub webhook_daily_summary: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            alert_threshold_gb: 100.0,
            start_with_windows: false,
            last_notified_date: None,
            custom_smartctl_path: None,
            drives: std::collections::HashMap::new(),
            verbose_logging: false,
            theme_mode: crate::theme::ThemeMode::default(),
            spike_alert_threshold_gb: default_spike_alert_threshold_gb(),
            spike_alert_cooldown_mins: default_spike_alert_cooldown_mins(),
            temp_warning_c: default_temp_warning_c(),
            spare_warning_pct: default_spare_warning_pct(),
            retention_days: default_retention_days(),
            update_check_enabled: true,
            last_update_check_ts: None,
            webhook_discord_url: None,
            webhook_telegram_token: None,
            webhook_telegram_chat_id: None,
            webhook_spikes: true,
            webhook_health: true,
            webhook_daily_summary: false,
        }
    }
}

/// Returns the path to `settings.json` within the system config directory.
pub fn settings_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("com", "estus", "Estus")
        .map(|dirs| dirs.config_dir().join("settings.json"))
}

impl Settings {
    /// Loads settings from standard `settings.json`. Returns default if missing or corrupted.
    pub fn load() -> Self {
        if let Some(path) = settings_path() {
            Self::load_from_path(&path)
        } else {
            let def = Self::default();
            crate::logger::set_verbose_logging(def.verbose_logging);
            def
        }
    }

    /// Loads settings from a specified file path. Returns default on error or nonexistence.
    pub fn load_from_path(path: &Path) -> Self {
        if !path.exists() {
            let def = Self::default();
            crate::logger::set_verbose_logging(def.verbose_logging);
            return def;
        }

        let settings: Self = match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        crate::logger::set_verbose_logging(settings.verbose_logging);
        settings
    }

    /// Persists settings to standard `settings.json`.
    pub fn save(&self) -> Result<()> {
        let path = settings_path()
            .ok_or_else(|| anyhow::anyhow!("Unable to determine configuration directory"))?;
        self.save_to_path(&path)
    }

    /// Persists settings to a specific file path.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        crate::logger::set_verbose_logging(self.verbose_logging);
        Ok(())
    }

    /// Applies Windows startup configuration using scheduled-task autostart.
    pub fn apply_autostart(&self) -> Result<()> {
        if self.start_with_windows {
            crate::autostart::enable()?;
        } else {
            crate::autostart::disable()?;
        }
        Ok(())
    }

    /// Backwards-compatible alias for `apply_autostart`.
    pub fn apply_auto_launch(&self) -> Result<()> {
        self.apply_autostart()
    }
}

/// Global shared state accessible by UI and background worker threads.
#[derive(Debug, Clone)]
pub struct SharedState {
    pub detected_drives: Vec<DriveInfo>,
    pub selected_drive_id: Option<String>,
    pub per_drive_snapshots: std::collections::HashMap<String, SmartSnapshot>,
    pub per_drive_daily_writes: std::collections::HashMap<String, Vec<crate::db::DailyWrites>>,
    pub per_drive_intervals: std::collections::HashMap<String, Vec<crate::db::SnapshotInterval>>,
    pub per_drive_processes_today: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub per_drive_processes_7d: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub per_drive_processes_30d: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub per_drive_folders_today: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub per_drive_folders_7d: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub per_drive_folders_30d: std::collections::HashMap<String, Vec<(String, u64)>>,
    pub all_processes_today: Vec<(Option<String>, String, u64)>,
    pub all_processes_7d: Vec<(Option<String>, String, u64)>,
    pub all_processes_30d: Vec<(Option<String>, String, u64)>,
    pub all_folders_today: Vec<(Option<String>, String, u64)>,
    pub all_folders_7d: Vec<(Option<String>, String, u64)>,
    pub all_folders_30d: Vec<(Option<String>, String, u64)>,
    pub per_drive_coverage: std::collections::HashMap<String, f64>,
    pub per_drive_unattributed_bytes: std::collections::HashMap<String, u64>,
    pub per_drive_physical_etw_bytes: std::collections::HashMap<String, u64>,
    pub per_drive_hourly_writes: std::collections::HashMap<String, Vec<crate::db::HourlyWrites>>,
    pub per_drive_temperature_history:
        std::collections::HashMap<String, Vec<crate::db::TemperaturePoint>>,
    pub latest_smart: Option<SmartSnapshot>,
    pub smart_error: Option<SmartError>,
    pub daily_writes: Vec<crate::db::DailyWrites>,
    pub intervals_24h: Vec<crate::db::SnapshotInterval>,
    pub top_processes_today: Vec<(String, u64)>,
    pub top_processes_7d: Vec<(String, u64)>,
    pub top_processes_30d: Vec<(String, u64)>,
    pub top_folders_today: Vec<(String, u64)>,
    pub top_folders_7d: Vec<(String, u64)>,
    pub top_folders_30d: Vec<(String, u64)>,
    pub hourly_writes: Vec<crate::db::HourlyWrites>,
    pub temperature_history: Vec<crate::db::TemperaturePoint>,
    pub alerts: Vec<crate::db::AlertRecord>,
    pub unack_warnings: u32,
    pub unack_critical: u32,
    pub write_source: crate::etw::WriteSource,
    pub etw_fallback_reason: Option<String>,
    pub etw_stalled: bool,
    pub available_update: Option<crate::update_check::UpdateInfo>,
    pub latest_ssd_delta_bytes: Option<u64>,
    pub settings: Settings,
    pub data_changed: bool,
    pub show_window: bool,
    pub should_quit: bool,
    pub resolved_smartctl_path: Option<String>,
    pub smartctl_version: Option<String>,
    pub last_raw_error: Option<String>,
    pub last_raw_output: Option<String>,
    pub active_device: Option<String>,
    pub rescan_requested: bool,
    pub is_logon_startup: bool,
    pub initialization_error: Option<String>,
    pub autostart_status: crate::autostart::AutostartStatus,
    pub egui_ctx: Option<egui::Context>,
}

impl SharedState {
    pub fn new(settings: Settings) -> Self {
        crate::logger::set_verbose_logging(settings.verbose_logging);
        Self {
            detected_drives: Vec::new(),
            selected_drive_id: None,
            per_drive_snapshots: std::collections::HashMap::new(),
            per_drive_daily_writes: std::collections::HashMap::new(),
            per_drive_intervals: std::collections::HashMap::new(),
            per_drive_processes_today: std::collections::HashMap::new(),
            per_drive_processes_7d: std::collections::HashMap::new(),
            per_drive_processes_30d: std::collections::HashMap::new(),
            per_drive_folders_today: std::collections::HashMap::new(),
            per_drive_folders_7d: std::collections::HashMap::new(),
            per_drive_folders_30d: std::collections::HashMap::new(),
            all_processes_today: Vec::new(),
            all_processes_7d: Vec::new(),
            all_processes_30d: Vec::new(),
            all_folders_today: Vec::new(),
            all_folders_7d: Vec::new(),
            all_folders_30d: Vec::new(),
            per_drive_coverage: std::collections::HashMap::new(),
            per_drive_unattributed_bytes: std::collections::HashMap::new(),
            per_drive_physical_etw_bytes: std::collections::HashMap::new(),
            per_drive_hourly_writes: std::collections::HashMap::new(),
            per_drive_temperature_history: std::collections::HashMap::new(),
            latest_smart: None,
            smart_error: None,
            daily_writes: Vec::new(),
            intervals_24h: Vec::new(),
            top_processes_today: Vec::new(),
            top_processes_7d: Vec::new(),
            top_processes_30d: Vec::new(),
            top_folders_today: Vec::new(),
            top_folders_7d: Vec::new(),
            top_folders_30d: Vec::new(),
            hourly_writes: Vec::new(),
            temperature_history: Vec::new(),
            alerts: Vec::new(),
            unack_warnings: 0,
            unack_critical: 0,
            write_source: crate::etw::WriteSource::Sysinfo,
            etw_fallback_reason: None,
            etw_stalled: false,
            available_update: None,
            latest_ssd_delta_bytes: None,
            settings,
            data_changed: false,
            show_window: true,
            should_quit: false,
            resolved_smartctl_path: None,
            smartctl_version: None,
            last_raw_error: None,
            last_raw_output: None,
            active_device: None,
            rescan_requested: false,
            is_logon_startup: false,
            initialization_error: None,
            autostart_status: crate::autostart::AutostartStatus::default(),
            egui_ctx: None,
        }
    }

    /// Stores the `egui::Context` so background threads can wake the UI on data updates.
    pub fn set_egui_ctx(&mut self, ctx: egui::Context) {
        self.egui_ctx = Some(ctx);
    }

    /// Marks shared state as changed and wakes the UI thread if an `egui::Context` is registered.
    pub fn mark_data_changed(&mut self) {
        self.data_changed = true;
        if let Some(ref ctx) = self.egui_ctx {
            ctx.request_repaint();
        }
    }

    pub fn get_selected_drive(&self) -> Option<&DriveInfo> {
        self.selected_drive_id
            .as_ref()
            .and_then(|id| self.detected_drives.iter().find(|d| &d.id == id))
    }

    pub fn get_selected_snapshot(&self) -> Option<&SmartSnapshot> {
        if let Some(ref id) = self.selected_drive_id {
            self.per_drive_snapshots.get(id)
        } else {
            self.latest_smart.as_ref()
        }
    }

    pub fn get_selected_daily_writes(&self) -> &[crate::db::DailyWrites] {
        if let Some(ref id) = self.selected_drive_id {
            self.per_drive_daily_writes
                .get(id)
                .map(|v| v.as_slice())
                .unwrap_or(&[])
        } else {
            &self.daily_writes
        }
    }

    pub fn get_selected_intervals_24h(&self) -> &[crate::db::SnapshotInterval] {
        if let Some(ref id) = self.selected_drive_id {
            self.per_drive_intervals
                .get(id)
                .map(|v| v.as_slice())
                .unwrap_or(&[])
        } else {
            &self.intervals_24h
        }
    }
}

pub type AppState = Arc<Mutex<SharedState>>;

/// Creates a new thread-safe `AppState` wrapper around `SharedState`.
pub fn new_app_state(settings: Settings) -> AppState {
    Arc::new(Mutex::new(SharedState::new(settings)))
}

/// Global handle to the active ETW tracker session (when running elevated on Windows).
static ACTIVE_ETW: Mutex<Option<crate::etw::EtwTracker>> = Mutex::new(None);

/// Stops and drops the active ETW tracker cleanly, if one is running.
pub fn stop_active_etw() {
    if let Ok(mut guard) = ACTIVE_ETW.lock()
        && let Some(mut tracker) = guard.take()
    {
        tracker.stop();
    }
}

/// Rebuilds the active ETW tracker's volume-to-drive map when detected drives change.
pub fn update_etw_drives(drives: &[DriveInfo]) {
    if let Ok(guard) = ACTIVE_ETW.lock()
        && let Some(ref tracker) = *guard
    {
        tracker.update_drive_mapping(drives);
    }
}

/// Returns per-drive measured ETW write bytes for `pid`.
pub fn etw_measured_for_pid_by_drive(pid: u32) -> std::collections::HashMap<String, u64> {
    if let Ok(guard) = ACTIVE_ETW.lock()
        && let Some(ref tracker) = *guard
    {
        return tracker.measured_bytes_for_pid_by_drive(pid);
    }
    std::collections::HashMap::new()
}

/// Resets the active ETW tracker's byte counter for `pid`.
pub fn etw_reset_pid_counter(pid: u32) {
    if let Ok(guard) = ACTIVE_ETW.lock()
        && let Some(ref tracker) = *guard
    {
        tracker.reset_pid_counter(pid);
    }
}

/// Returns `true` if the active ETW tracker is currently running.
pub fn is_etw_running() -> bool {
    ACTIVE_ETW
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|t| t.is_active()))
        .unwrap_or(false)
}

/// Returns today's physical ETW bytes written per drive (from `Microsoft-Windows-Kernel-Disk`).
pub fn etw_physical_bytes_today() -> std::collections::HashMap<String, u64> {
    if let Ok(guard) = ACTIVE_ETW.lock()
        && let Some(ref tracker) = *guard
        && tracker.is_active()
    {
        return tracker.physical_bytes_today();
    }
    std::collections::HashMap::new()
}

/// Flushes the active ETW tracker's in-memory aggregates to SQLite.
fn flush_active_etw(conn: &rusqlite::Connection) -> bool {
    if let Ok(guard) = ACTIVE_ETW.lock()
        && let Some(ref tracker) = *guard
        && tracker.is_active()
    {
        if let Err(e) = tracker.flush_to_db(conn) {
            crate::logger::log_error(&format!("Failed to flush ETW aggregates to DB: {e}"));
        }
        return true;
    }
    false
}

/// Returns the active ETW tracker's recent window culprits, if available.
fn etw_window_culprits() -> crate::etw::WindowCulprits {
    ACTIVE_ETW
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|t| t.snapshot_window_culprits()))
        .unwrap_or((None, None))
}

/// Computes the attribution coverage ratio (`measured / smart_delta`) and unattributed
/// write bytes (`smart_delta.saturating_sub(measured)`).
///
/// Returns `(None, 0)` when `smart_delta_bytes == 0`.
pub fn compute_coverage_and_unattributed(
    measured_bytes: u64,
    smart_delta_bytes: u64,
) -> (Option<f64>, u64) {
    if smart_delta_bytes == 0 {
        return (None, 0);
    }
    let ratio = measured_bytes as f64 / smart_delta_bytes as f64;
    let unattributed = smart_delta_bytes.saturating_sub(measured_bytes);
    (Some(ratio), unattributed)
}

/// Aggregates `(drive_id, process_name, bytes)` rows into total bytes per process name.
fn aggregate_process_totals(
    rows: &[(Option<String>, String, u64)],
    limit: usize,
) -> Vec<(String, u64)> {
    let mut totals: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for (_, name, bytes) in rows {
        let entry = totals.entry(name.clone()).or_insert(0);
        *entry = entry.saturating_add(*bytes);
    }
    let mut out: Vec<(String, u64)> = totals.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

/// Snapshot of per-drive and aggregated attribution, coverage, hourly, and temperature data.
struct AttributionSnapshot {
    per_drive_processes_today: std::collections::HashMap<String, Vec<(String, u64)>>,
    per_drive_processes_7d: std::collections::HashMap<String, Vec<(String, u64)>>,
    per_drive_processes_30d: std::collections::HashMap<String, Vec<(String, u64)>>,
    per_drive_folders_today: std::collections::HashMap<String, Vec<(String, u64)>>,
    per_drive_folders_7d: std::collections::HashMap<String, Vec<(String, u64)>>,
    per_drive_folders_30d: std::collections::HashMap<String, Vec<(String, u64)>>,
    all_processes_today: Vec<(Option<String>, String, u64)>,
    all_processes_7d: Vec<(Option<String>, String, u64)>,
    all_processes_30d: Vec<(Option<String>, String, u64)>,
    all_folders_today: Vec<(Option<String>, String, u64)>,
    all_folders_7d: Vec<(Option<String>, String, u64)>,
    all_folders_30d: Vec<(Option<String>, String, u64)>,
    per_drive_coverage: std::collections::HashMap<String, f64>,
    per_drive_unattributed_bytes: std::collections::HashMap<String, u64>,
    per_drive_physical_etw_bytes: std::collections::HashMap<String, u64>,
    per_drive_hourly_writes: std::collections::HashMap<String, Vec<crate::db::HourlyWrites>>,
    per_drive_temperature_history:
        std::collections::HashMap<String, Vec<crate::db::TemperaturePoint>>,
    top_processes_today: Vec<(String, u64)>,
    top_processes_7d: Vec<(String, u64)>,
    top_processes_30d: Vec<(String, u64)>,
    top_folders_today: Vec<(String, u64)>,
    top_folders_7d: Vec<(String, u64)>,
    top_folders_30d: Vec<(String, u64)>,
    hourly_writes: Vec<crate::db::HourlyWrites>,
    temperature_history: Vec<crate::db::TemperaturePoint>,
}

impl AttributionSnapshot {
    fn load(
        conn: &rusqlite::Connection,
        drives: &[DriveInfo],
        per_drive_daily: &std::collections::HashMap<String, Vec<crate::db::DailyWrites>>,
        today: NaiveDate,
        write_source: crate::etw::WriteSource,
    ) -> Self {
        let now_ts = chrono::Utc::now().timestamp();
        let (today_start_ts, _) = crate::db::local_day_bounds_ts(today, &Local);
        let ts_7d = now_ts - 7 * 86_400;
        let ts_30d = now_ts - 30 * 86_400;
        let day_7d = today - chrono::Duration::days(7);
        let day_30d = today - chrono::Duration::days(30);

        let mut per_drive_processes_today = std::collections::HashMap::new();
        let mut per_drive_processes_7d = std::collections::HashMap::new();
        let mut per_drive_processes_30d = std::collections::HashMap::new();
        let mut per_drive_folders_today = std::collections::HashMap::new();
        let mut per_drive_folders_7d = std::collections::HashMap::new();
        let mut per_drive_folders_30d = std::collections::HashMap::new();
        let per_drive_physical_etw_bytes = etw_physical_bytes_today();
        let mut per_drive_coverage = std::collections::HashMap::new();
        let mut per_drive_unattributed_bytes = std::collections::HashMap::new();
        let mut per_drive_hourly_writes = std::collections::HashMap::new();
        let mut per_drive_temperature_history = std::collections::HashMap::new();

        for drive in drives {
            let p_today: Vec<(String, u64)> =
                crate::db::top_processes_for_drive(conn, Some(&drive.id), today_start_ts, Some("etw"), 10)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, name, bytes)| (name, bytes))
                    .collect();
            let p_7d: Vec<(String, u64)> =
                crate::db::top_processes_for_drive(conn, Some(&drive.id), ts_7d, Some("etw"), 10)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, name, bytes)| (name, bytes))
                    .collect();
            let p_30d: Vec<(String, u64)> =
                crate::db::top_processes_for_drive(conn, Some(&drive.id), ts_30d, Some("etw"), 10)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, name, bytes)| (name, bytes))
                    .collect();

            let f_today: Vec<(String, u64)> =
                crate::db::top_folders_for_drive(conn, Some(&drive.id), today, 20)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, folder, bytes)| (folder, bytes))
                    .collect();
            let f_7d: Vec<(String, u64)> =
                crate::db::top_folders_for_drive(conn, Some(&drive.id), day_7d, 20)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, folder, bytes)| (folder, bytes))
                    .collect();
            let f_30d: Vec<(String, u64)> =
                crate::db::top_folders_for_drive(conn, Some(&drive.id), day_30d, 20)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, folder, bytes)| (folder, bytes))
                    .collect();

            let measured = crate::db::measured_bytes_since(conn, &drive.id, today_start_ts, "etw")
                .unwrap_or(0);
            let smart_today = per_drive_daily
                .get(&drive.id)
                .and_then(|daily| daily.iter().find(|dw| dw.date == today))
                .map(|dw| dw.total_bytes())
                .unwrap_or(0);
            let physical_opt = per_drive_physical_etw_bytes.get(&drive.id).copied();
            let (cov_opt, _smart_unattributed) =
                compute_coverage_and_unattributed(measured, smart_today);
            let unattributed = crate::etw_disk::compute_physical_or_smart_unattributed(
                physical_opt,
                smart_today,
                measured,
            );
            if let Some(ratio) = cov_opt {
                per_drive_coverage.insert(drive.id.clone(), ratio.clamp(0.0, 2.0));
            }
            per_drive_unattributed_bytes.insert(drive.id.clone(), unattributed);

            per_drive_processes_today.insert(drive.id.clone(), p_today);
            per_drive_processes_7d.insert(drive.id.clone(), p_7d);
            per_drive_processes_30d.insert(drive.id.clone(), p_30d);
            per_drive_folders_today.insert(drive.id.clone(), f_today);
            per_drive_folders_7d.insert(drive.id.clone(), f_7d);
            per_drive_folders_30d.insert(drive.id.clone(), f_30d);
            per_drive_hourly_writes.insert(
                drive.id.clone(),
                crate::db::hourly_writes(conn, Some(&drive.id), 14).unwrap_or_default(),
            );
            per_drive_temperature_history.insert(
                drive.id.clone(),
                crate::db::temperature_history(conn, Some(&drive.id), 30).unwrap_or_default(),
            );
        }

        let all_processes_today =
            crate::db::top_processes_for_drive(conn, None, today_start_ts, Some("etw"), 20)
                .unwrap_or_default();
        let all_processes_7d =
            crate::db::top_processes_for_drive(conn, None, ts_7d, Some("etw"), 20)
                .unwrap_or_default();
        let all_processes_30d =
            crate::db::top_processes_for_drive(conn, None, ts_30d, Some("etw"), 20)
                .unwrap_or_default();

        let all_folders_today =
            crate::db::top_folders_for_drive(conn, None, today, 20).unwrap_or_default();
        let all_folders_7d =
            crate::db::top_folders_for_drive(conn, None, day_7d, 20).unwrap_or_default();
        let all_folders_30d =
            crate::db::top_folders_for_drive(conn, None, day_30d, 20).unwrap_or_default();

        // Keep legacy top_processes_* populated honestly: measured ETW when active, raw sysinfo deltas on fallback.
        let (top_processes_today, top_processes_7d, top_processes_30d) = match write_source {
            crate::etw::WriteSource::Etw => (
                aggregate_process_totals(&all_processes_today, 10),
                aggregate_process_totals(&all_processes_7d, 10),
                aggregate_process_totals(&all_processes_30d, 10),
            ),
            crate::etw::WriteSource::Sysinfo => (
                crate::db::top_processes(conn, today_start_ts, 10).unwrap_or_default(),
                crate::db::top_processes(conn, ts_7d, 10).unwrap_or_default(),
                crate::db::top_processes(conn, ts_30d, 10).unwrap_or_default(),
            ),
        };

        let top_folders_today = crate::db::top_folders(conn, today, 20).unwrap_or_default();
        let top_folders_7d = crate::db::top_folders(conn, day_7d, 20).unwrap_or_default();
        let top_folders_30d = crate::db::top_folders(conn, day_30d, 20).unwrap_or_default();
        let hourly_writes = crate::db::hourly_writes(conn, None, 14).unwrap_or_default();
        let temperature_history =
            crate::db::temperature_history(conn, None, 30).unwrap_or_default();

        Self {
            per_drive_processes_today,
            per_drive_processes_7d,
            per_drive_processes_30d,
            per_drive_folders_today,
            per_drive_folders_7d,
            per_drive_folders_30d,
            all_processes_today,
            all_processes_7d,
            all_processes_30d,
            all_folders_today,
            all_folders_7d,
            all_folders_30d,
            per_drive_coverage,
            per_drive_unattributed_bytes,
            per_drive_physical_etw_bytes,
            per_drive_hourly_writes,
            per_drive_temperature_history,
            top_processes_today,
            top_processes_7d,
            top_processes_30d,
            top_folders_today,
            top_folders_7d,
            top_folders_30d,
            hourly_writes,
            temperature_history,
        }
    }

    fn apply_to_state(self, s: &mut SharedState) {
        s.per_drive_processes_today = self.per_drive_processes_today;
        s.per_drive_processes_7d = self.per_drive_processes_7d;
        s.per_drive_processes_30d = self.per_drive_processes_30d;
        s.per_drive_folders_today = self.per_drive_folders_today;
        s.per_drive_folders_7d = self.per_drive_folders_7d;
        s.per_drive_folders_30d = self.per_drive_folders_30d;
        s.all_processes_today = self.all_processes_today;
        s.all_processes_7d = self.all_processes_7d;
        s.all_processes_30d = self.all_processes_30d;
        s.all_folders_today = self.all_folders_today;
        s.all_folders_7d = self.all_folders_7d;
        s.all_folders_30d = self.all_folders_30d;
        s.per_drive_coverage = self.per_drive_coverage;
        s.per_drive_unattributed_bytes = self.per_drive_unattributed_bytes;
        s.per_drive_physical_etw_bytes = self.per_drive_physical_etw_bytes;
        s.per_drive_hourly_writes = self.per_drive_hourly_writes;
        s.per_drive_temperature_history = self.per_drive_temperature_history;
        s.top_processes_today = self.top_processes_today;
        s.top_processes_7d = self.top_processes_7d;
        s.top_processes_30d = self.top_processes_30d;
        s.top_folders_today = self.top_folders_today;
        s.top_folders_7d = self.top_folders_7d;
        s.top_folders_30d = self.top_folders_30d;
        s.hourly_writes = self.hourly_writes;
        s.temperature_history = self.temperature_history;
    }
}

/// Triggers a Windows toast notification when daily write threshold is exceeded.
pub fn fire_notification(today_gb: f64, threshold_gb: f64) -> Result<()> {
    notify_rust::Notification::new()
        .appname("Estus")
        .summary("SSD Write Alert")
        .body(&format!(
            "Today's SSD writes ({:.1} GB) exceeded your daily threshold of {:.1} GB.",
            today_gb, threshold_gb
        ))
        .show()?;
    Ok(())
}

/// Triggers a notification for a specific drive exceeding its threshold.
pub fn fire_drive_notification(drive_name: &str, today_gb: f64, threshold_gb: f64) -> Result<()> {
    notify_rust::Notification::new()
        .appname("Estus")
        .summary("SSD Write Alert")
        .body(&format!(
            "Today's writes on {} ({:.1} GB) exceeded daily threshold of {:.1} GB.",
            drive_name, today_gb, threshold_gb
        ))
        .show()?;
    Ok(())
}

/// Checks if a drive's today writes exceed the threshold, sending at most one notification per day.
pub fn check_and_send_drive_alert(
    state: &AppState,
    _drive_id: &str,
    drive_name: &str,
    today_bytes: u64,
    today_date: NaiveDate,
) -> Result<bool> {
    let mut state_guard = state
        .lock()
        .map_err(|e| anyhow::anyhow!("State mutex poisoned: {e}"))?;

    let threshold_gb = state_guard.settings.alert_threshold_gb;
    if crate::analytics::is_daily_threshold_exceeded(today_bytes, threshold_gb)
        && state_guard.settings.last_notified_date != Some(today_date)
    {
        let today_gb = today_bytes as f64 / crate::analytics::BYTES_PER_GB;
        if let Err(e) = fire_drive_notification(drive_name, today_gb, threshold_gb) {
            crate::logger::log_warn(&format!("Failed to display notification: {e}"));
        }
        state_guard.settings.last_notified_date = Some(today_date);
        if let Err(e) = state_guard.settings.save() {
            crate::logger::log_error(&format!("Failed to save settings with updated notification date: {e}"));
        }
        return Ok(true);
    }
    Ok(false)
}

/// Checks if today's writes exceed the configured threshold, sending at most one notification per day.
pub fn check_and_send_alert(
    state: &AppState,
    today_bytes: u64,
    today_date: NaiveDate,
) -> Result<bool> {
    let mut state_guard = state
        .lock()
        .map_err(|e| anyhow::anyhow!("State mutex poisoned: {e}"))?;

    let threshold_gb = state_guard.settings.alert_threshold_gb;
    if crate::analytics::is_daily_threshold_exceeded(today_bytes, threshold_gb)
        && state_guard.settings.last_notified_date != Some(today_date) {
            let today_gb = today_bytes as f64 / crate::analytics::BYTES_PER_GB;
            if let Err(e) = fire_notification(today_gb, threshold_gb) {
                crate::logger::log_warn(&format!("Failed to display notification: {e}"));
            }
            state_guard.settings.last_notified_date = Some(today_date);
            if let Err(e) = state_guard.settings.save() {
                crate::logger::log_error(&format!("Failed to save settings with updated notification date: {e}"));
            }
            return Ok(true);
        }
    Ok(false)
}

/// Formats the dynamic system tray tooltip (e.g. `"Estus: 26% used, 14.2 GB written today"`).
pub fn format_tray_tooltip(wear_pct: Option<u8>, today_bytes: u64) -> String {
    let today_gb = today_bytes as f64 / crate::analytics::BYTES_PER_GB;
    match wear_pct {
        Some(pct) => format!("Estus: {pct}% used, {today_gb:.1} GB written today"),
        None => format!("Estus: {today_gb:.1} GB written today"),
    }
}

/// Reloads alerts and unacknowledged warning/critical counts from SQLite into `SharedState`.
pub fn refresh_alerts_state(state: &AppState) {
    if let Ok(conn) = crate::db::init_db() {
        let alerts = crate::db::recent_alerts(&conn, 200).unwrap_or_default();
        let (warnings, critical) = crate::db::unacknowledged_alert_counts(&conn).unwrap_or((0, 0));
        if let Ok(mut s) = state.lock() {
            s.alerts = alerts;
            s.unack_warnings = warnings;
            s.unack_critical = critical;
            s.mark_data_changed();
        }
    }
}

/// Builds a crisp 32x32 anti-aliased RGBA tray icon with a drive glyph and semantic health dot.
pub fn build_tray_icon(wear_pct: Option<u8>) -> Result<tray_icon::Icon> {
    build_tray_icon_with_alert(wear_pct, 0)
}

/// Builds a 32x32 tray icon tinted for alert severity: `0` = normal, `1` = amber warning, `2` = red critical.
pub fn build_tray_icon_with_alert(wear_pct: Option<u8>, alert_level: u8) -> Result<tray_icon::Icon> {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];

    let health_dot: [u8; 3] = match alert_level {
        2 => [212, 102, 89], // rust red critical alert
        1 => [201, 130, 43], // ember amber warning alert
        _ => match wear_pct {
            Some(w) if w >= 80 => [212, 102, 89],
            Some(w) if w >= 50 => [201, 130, 43],
            Some(_) => [123, 168, 128],
            None => [201, 130, 43],
        },
    };

    let bg = [22u8, 23, 26]; // #16171A
    let border = match alert_level {
        2 => [184, 74, 62],  // #B84A3E
        1 => [201, 130, 43], // #C9822B
        _ => [58, 62, 69],   // #3A3E45
    };
    let drive_fill = [230u8, 225, 214]; // #E6E1D6
    let accent = match alert_level {
        2 => [184, 74, 62],
        _ => [201, 130, 43],
    };

    // Signed distance to rounded rectangle centered at (15.5, 15.5), half-size 14.5, radius 6.0
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let cx = (px - 16.0).abs() - 8.5;
            let cy = (py - 16.0).abs() - 8.5;
            let dist = cx.max(0.0).hypot(cy.max(0.0)) + cx.max(cy).min(0.0) - 6.0;

            let idx = (y * size + x) * 4;
            if dist > 0.75 {
                continue; // transparent outside
            }

            let alpha = ((0.75 - dist) / 1.5).clamp(0.0, 1.0);
            let mut rgb = if dist > -1.0 { border } else { bg };

            // Inner SSD silhouette (x: 8..24, y: 7..23)
            if (8.0..=24.0).contains(&px) && (7.0..=23.0).contains(&py) {
                let in_inner_cutout = (10.5..=21.5).contains(&px) && (9.5..=17.5).contains(&py);
                let in_pins = (11.0..=21.0).contains(&px)
                    && (20.5..=23.0).contains(&py)
                    && ((px as i32) % 2 == 0);
                if in_inner_cutout {
                    rgb = accent;
                } else if !in_pins {
                    rgb = drive_fill;
                }
            }

            // Semantic health status dot in bottom-right corner at (24.5, 24.5), radius 4.5
            let dot_dist = (px - 24.5).hypot(py - 24.5);
            if dot_dist <= 5.5 {
                if dot_dist <= 4.0 {
                    rgb = health_dot;
                } else {
                    rgb = bg; // dark halo for crisp contrast
                }
            }

            rgba[idx] = rgb[0];
            rgba[idx + 1] = rgb[1];
            rgba[idx + 2] = rgb[2];
            rgba[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }

    tray_icon::Icon::from_rgba(rgba, size as u32, size as u32)
        .map_err(|e| anyhow::anyhow!("Failed to construct tray icon: {e}"))
}

/// Initializes the system tray icon with "Show" and "Quit" menu entries.
pub fn init_tray() -> Result<(tray_icon::TrayIcon, tray_icon::menu::MenuId, tray_icon::menu::MenuId)> {
    let menu = tray_icon::menu::Menu::new();
    let show_item = tray_icon::menu::MenuItem::new("Show", true, None);
    let quit_item = tray_icon::menu::MenuItem::new("Quit", true, None);

    let show_id = show_item.id().clone();
    let quit_id = quit_item.id().clone();

    menu.append(&show_item)?;
    menu.append(&quit_item)?;

    let icon = build_tray_icon(None)?;

    let tray = tray_icon::TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Estus")
        .with_icon(icon)
        .build()?;

    Ok((tray, show_id, quit_id))
}

/// Processes incoming tray icon and context menu events.
/// Returns true if a "Show" event was triggered.
pub fn handle_tray_events(
    state: &AppState,
    show_id: &tray_icon::menu::MenuId,
    quit_id: &tray_icon::menu::MenuId,
) -> bool {
    let mut show_requested = false;

    while let Ok(event) = tray_icon::menu::MenuEvent::receiver().try_recv() {
        if event.id == *show_id {
            crate::logger::log_info("Tray menu: Show requested");
            if let Ok(mut s) = state.lock() {
                s.show_window = true;
            }
            show_requested = true;
        } else if event.id == *quit_id {
            crate::logger::log_info("Tray menu: Quit clicked. Terminating application.");
            take_exit_snapshot(state);
            stop_active_etw();
            if let Ok(mut s) = state.lock() {
                s.should_quit = true;
            }
            std::process::exit(0);
        }
    }

    while let Ok(event) = tray_icon::TrayIconEvent::receiver().try_recv() {
        match event {
            tray_icon::TrayIconEvent::DoubleClick { .. } => {
                crate::logger::log_info("Tray icon double-clicked: showing window");
                if let Ok(mut s) = state.lock() {
                    s.show_window = true;
                }
                show_requested = true;
            }
            tray_icon::TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                ..
            } => {
                crate::logger::log_info("Tray icon left-clicked: showing window");
                if let Ok(mut s) = state.lock() {
                    s.show_window = true;
                }
                show_requested = true;
            }
            _ => {}
        }
    }

    show_requested
}

/// Ensures that the platform-specific data and configuration directories exist.
pub fn ensure_app_directories() -> Result<(PathBuf, PathBuf)> {
    let proj_dirs = directories::ProjectDirs::from("com", "estus", "Estus")
        .ok_or_else(|| anyhow::anyhow!("Failed to determine project directories"))?;
    let data_dir = proj_dirs.data_local_dir().to_path_buf();
    let config_dir = proj_dirs.config_dir().to_path_buf();

    std::fs::create_dir_all(&data_dir)
        .map_err(|e| anyhow::anyhow!("Failed to create data directory ({}): {e}", data_dir.display()))?;
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| anyhow::anyhow!("Failed to create config directory ({}): {e}", config_dir.display()))?;

    Ok((data_dir, config_dir))
}

/// Initializes app environment directories on startup.
/// If directory creation fails, logs an error to `estus.log` and stores an initialization error in `AppState`.
pub fn init_app_environment(state: &AppState) {
    if let Err(e) = ensure_app_directories() {
        let err_msg = format!("Failed to create application directories: {e}");
        crate::logger::log_error(&err_msg);
        if let Ok(mut s) = state.lock() {
            s.initialization_error = Some(err_msg);
            s.mark_data_changed();
        }
    }
}

/// Self-heals the Windows autostart scheduled task based on `settings.start_with_windows`
/// and updates `SharedState::autostart_status` with the resulting task state and any error.
pub fn self_heal_autostart(state: &AppState) {
    let start_with_windows = state
        .lock()
        .map(|s| s.settings.start_with_windows)
        .unwrap_or(false);

    let heal_error = match crate::autostart::sync_task_with_settings(start_with_windows) {
        Ok(_) => None,
        Err(e) => {
            let msg = e.to_string();
            crate::logger::log_error(&format!("Autostart self-heal failed: {msg}"));
            Some(msg)
        }
    };

    let mut status = crate::autostart::status();
    status.self_heal_error = heal_error;

    if let Ok(mut s) = state.lock() {
        s.autostart_status = status;
        s.mark_data_changed();
    }
}

/// Unconditionally recreates the autostart scheduled task and refreshes `SharedState::autostart_status`.
pub fn repair_autostart(state: &AppState) -> Result<crate::autostart::AutostartStatus> {
    let result = crate::autostart::repair();
    let mut status = crate::autostart::status();

    match result {
        Ok(()) => {
            status.self_heal_error = None;
            if let Ok(mut s) = state.lock() {
                s.autostart_status = status.clone();
                s.mark_data_changed();
            }
            Ok(status)
        }
        Err(e) => {
            status.self_heal_error = Some(e.to_string());
            if let Ok(mut s) = state.lock() {
                s.autostart_status = status;
                s.mark_data_changed();
            }
            Err(e)
        }
    }
}

/// Queries current autostart scheduled task status and updates `SharedState::autostart_status`,
/// preserving any prior `self_heal_error` only while the task remains unhealthy or mismatched.
pub fn refresh_autostart_status(state: &AppState) {
    let mut status = crate::autostart::status();
    let is_healthy = status.exists
        && status.enabled
        && status.matches_current_exe
        && !status.has_battery_restrictions;

    if let Ok(mut s) = state.lock() {
        if !is_healthy {
            status.self_heal_error = s.autostart_status.self_heal_error.clone();
        } else {
            status.self_heal_error = None;
        }
        s.autostart_status = status;
        s.mark_data_changed();
    }
}

/// Performs startup initialization: prunes old records and pre-loads recent historical metrics from DB.
pub fn initialize_database_and_state(state: &AppState) -> Result<()> {
    let conn = match crate::db::init_db() {
        Ok(c) => c,
        Err(e) => {
            let err_msg = format!("Failed to initialize database: {e}");
            crate::logger::log_error(&err_msg);
            if let Ok(mut s) = state.lock()
                && s.initialization_error.is_none()
            {
                s.initialization_error = Some(err_msg);
                s.mark_data_changed();
            }
            return Err(e);
        }
    };

    let retention_days = state
        .lock()
        .map(|s| s.settings.retention_days)
        .unwrap_or(90);
    if let Err(e) = crate::db::prune(&conn, retention_days) {
        crate::logger::log_warn(&format!("Warning: Failed to prune old database records: {e}"));
    }

    let drives = crate::db::get_drives(&conn)?;
    let mut per_drive_snaps = std::collections::HashMap::new();
    let mut per_drive_writes: std::collections::HashMap<String, Vec<crate::db::DailyWrites>> =
        crate::db::daily_writes_per_drive(&conn, 30)
            .unwrap_or_default()
            .into_iter()
            .collect();
    let mut per_drive_intervals = std::collections::HashMap::new();
    let mut first_snap = None;

    for drive in &drives {
        if let Ok(Some(snap)) = crate::db::latest_snapshot(&conn, &drive.id) {
            if first_snap.is_none() {
                first_snap = Some(snap.clone());
            }
            per_drive_snaps.insert(drive.id.clone(), snap);
        }
        if !per_drive_writes.contains_key(&drive.id)
            && let Ok(daily) = crate::db::daily_writes(&conn, Some(&drive.id), 30)
        {
            per_drive_writes.insert(drive.id.clone(), daily);
        }
        if let Ok(intervals) = crate::db::get_intervals_24h(&conn, Some(&drive.id)) {
            per_drive_intervals.insert(drive.id.clone(), intervals);
        }
    }

    let daily_writes = crate::db::daily_writes(&conn, None, 30)?;
    let intervals_24h = crate::db::get_intervals_24h(&conn, None).unwrap_or_default();

    let today = current_local_date();
    let write_source = state
        .lock()
        .map(|s| s.write_source)
        .unwrap_or(crate::etw::WriteSource::Sysinfo);
    let attribution =
        AttributionSnapshot::load(&conn, &drives, &per_drive_writes, today, write_source);
    let alerts = crate::db::recent_alerts(&conn, 200).unwrap_or_default();
    let (unack_warnings, unack_critical) = crate::db::unacknowledged_alert_counts(&conn).unwrap_or((0, 0));

    if let Ok(mut s) = state.lock() {
        s.detected_drives = drives;
        s.per_drive_snapshots = per_drive_snaps;
        s.per_drive_daily_writes = per_drive_writes;
        s.per_drive_intervals = per_drive_intervals;
        s.latest_smart = first_snap;
        s.daily_writes = daily_writes;
        s.intervals_24h = intervals_24h;
        attribution.apply_to_state(&mut s);
        s.alerts = alerts;
        s.unack_warnings = unack_warnings;
        s.unack_critical = unack_critical;
        s.mark_data_changed();
    }

    Ok(())
}

pub const LOGON_INITIAL_DELAY_SECS: u64 = 20;
pub const LOGON_RETRY_INTERVAL_SECS: u64 = 5;
pub const LOGON_MAX_RETRIES: usize = 3;

/// Wall-clock jump threshold (in seconds) used to detect resume from sleep/hibernate.
pub const WALL_JUMP_WAKE_THRESHOLD_SECS: i64 = 60;

/// Returns the current local calendar date. Never cache across midnight.
pub fn current_local_date() -> NaiveDate {
    Local::now().date_naive()
}

/// Computes the number of seconds until the next local midnight (00:00:00),
/// handling DST transitions safely via `chrono::LocalResult` without panicking.
pub fn seconds_until_next_local_midnight(now: chrono::DateTime<Local>) -> i64 {
    let next_midnight = now
        .date_naive()
        .succ_opt()
        .and_then(|tomorrow| tomorrow.and_hms_opt(0, 0, 0))
        .and_then(|naive_dt| match naive_dt.and_local_timezone(Local) {
            chrono::LocalResult::Single(dt) => Some(dt),
            chrono::LocalResult::Ambiguous(earliest, _) => Some(earliest),
            chrono::LocalResult::None => naive_dt
                .checked_add_signed(chrono::Duration::hours(1))
                .and_then(|dt2| dt2.and_local_timezone(Local).earliest()),
        });

    match next_midnight {
        Some(target) => (target.timestamp() - now.timestamp()).max(0),
        None => {
            use chrono::Timelike;
            let elapsed_today =
                now.hour() as i64 * 3600 + now.minute() as i64 * 60 + now.second() as i64;
            (86_400 - elapsed_today).max(0)
        }
    }
}

/// Formats the countdown until the next local midnight daily reset
/// (e.g. `"next daily reset at 00:00 (in 4h 22m)"`).
pub fn format_time_until_midnight(now: chrono::DateTime<Local>) -> String {
    let secs = seconds_until_next_local_midnight(now);
    let total_mins = secs / 60;
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours > 0 {
        format!("next daily reset at 00:00 (in {hours}h {mins}m)")
    } else {
        format!("next daily reset at 00:00 (in {mins}m)")
    }
}

/// Refreshes daily write aggregates, per-drive maps, attribution, coverage, and unattributed bytes
/// for the current local date using an existing DB connection, then wakes the UI thread.
fn refresh_daily_dashboard_state_with_conn(conn: &rusqlite::Connection, state: &AppState) {
    let today = current_local_date();
    let drives = crate::db::get_drives(conn).unwrap_or_default();
    let mut per_drive_writes: std::collections::HashMap<String, Vec<crate::db::DailyWrites>> =
        crate::db::daily_writes_per_drive(conn, 30)
            .unwrap_or_default()
            .into_iter()
            .collect();
    for drive in &drives {
        if !per_drive_writes.contains_key(&drive.id)
            && let Ok(daily) = crate::db::daily_writes(conn, Some(&drive.id), 30)
        {
            per_drive_writes.insert(drive.id.clone(), daily);
        }
    }

    let daily_writes = crate::db::daily_writes(conn, None, 30).unwrap_or_default();
    let write_source = state
        .lock()
        .map(|s| s.write_source)
        .unwrap_or(crate::etw::WriteSource::Sysinfo);
    let attribution =
        AttributionSnapshot::load(conn, &drives, &per_drive_writes, today, write_source);

    if let Ok(mut s) = state.lock() {
        s.daily_writes = daily_writes;
        s.per_drive_daily_writes = per_drive_writes;
        attribution.apply_to_state(&mut s);
        s.mark_data_changed();
    }
}

/// Refreshes daily write aggregates, per-drive daily writes, top processes, top folders,
/// coverage, and unattributed bytes for the current local date, then wakes the UI thread.
pub fn refresh_daily_dashboard_state(state: &AppState) {
    let Ok(conn) = crate::db::init_db() else {
        return;
    };
    refresh_daily_dashboard_state_with_conn(&conn, state);
}

/// Executes a complete SMART scan and query cycle for all detected and enabled drives.
/// Returns `true` if drives were successfully discovered and queried, `false` otherwise.
pub fn poll_smart_cycle(state: &AppState) -> bool {
    crate::logger::log_debug("Beginning routine SMART polling cycle");
    let (custom_path, drives_config) = if let Ok(s) = state.lock() {
        (
            s.settings.custom_smartctl_path.clone(),
            s.settings.drives.clone(),
        )
    } else {
        (None, std::collections::HashMap::new())
    };

    let resolved_exe = crate::smart::resolve_smartctl(custom_path.as_deref());
    let version = resolved_exe.as_ref().and_then(|p| crate::smart::get_smartctl_version(p));
    let raw_out = crate::smart::get_last_raw_output();

    let exe = match resolved_exe {
        Some(p) => p,
        None => {
            let err = SmartError::SmartctlNotFound(
                "smartctl was not found in settings, PATH, %ProgramFiles%\\smartmontools\\bin, %ProgramFiles(x86)%\\smartmontools\\bin, or Windows Registry".to_string(),
            );
            if let Ok(mut s) = state.lock() {
                s.smart_error = Some(err);
                s.resolved_smartctl_path = None;
                s.smartctl_version = None;
                s.last_raw_output = raw_out;
                s.mark_data_changed();
            }
            return false;
        }
    };

    let resolved_path_str = exe.display().to_string();

    match crate::smart::discover_and_query_all_drives(custom_path.as_deref()) {
        Ok(discovered) => {
            let conn_res = crate::db::init_db();
            let today = chrono::Local::now().date_naive();
            let mut per_drive_snaps = std::collections::HashMap::new();
            let mut per_drive_writes = std::collections::HashMap::new();
            let mut per_drive_intervals = std::collections::HashMap::new();
            let mut active_drives = Vec::new();
            let mut cycle_ssd_delta: u64 = 0;

            for (drive_info, snapshot) in &discovered {
                let mut info = drive_info.clone();
                if let Some(cfg) = drives_config.get(&info.id) {
                    info.nickname = cfg.nickname.clone();
                    info.enabled = cfg.enabled;
                }

                if let Ok(ref conn) = conn_res {
                    let _ = crate::db::upsert_drive(conn, &info);
                    if info.enabled {
                        if let Ok(Some(prev)) = crate::db::latest_snapshot(conn, &info.id) {
                            let elapsed = snapshot.ts.saturating_sub(prev.ts);
                            if snapshot.data_units_written >= prev.data_units_written {
                                let delta_units = snapshot.data_units_written - prev.data_units_written;
                                let delta_bytes = delta_units.saturating_mul(512_000);
                                if delta_bytes > 5_000_000_000 {
                                    let delta_gb = delta_bytes as f64 / 1_000_000_000.0;
                                    crate::logger::log_info(&format!(
                                        "High write volume detected in single interval for drive '{}': delta = {:.2} GB, previous raw = {}, current raw = {}, interval = {}s",
                                        info.id, delta_gb, prev.data_units_written, snapshot.data_units_written, elapsed
                                    ));
                                }
                                if elapsed <= crate::db::GAP_THRESHOLD_SECS {
                                    cycle_ssd_delta = cycle_ssd_delta.saturating_add(delta_bytes);
                                }
                            }
                        }

                        let _ = crate::db::insert_snapshot(conn, &info.id, snapshot);
                        let daily = crate::db::daily_writes(conn, Some(&info.id), 30).unwrap_or_default();
                        let intervals = crate::db::get_intervals_24h(conn, Some(&info.id)).unwrap_or_default();

                        let today_bytes = daily
                            .iter()
                            .find(|dw| dw.date == today)
                            .map(|dw| dw.total_bytes())
                            .unwrap_or(0);

                        let drive_label = info
                            .nickname
                            .as_deref()
                            .unwrap_or(&info.model);
                        let _ = check_and_send_drive_alert(
                            state,
                            &info.id,
                            drive_label,
                            today_bytes,
                            today,
                        );

                        // Evaluate spike & health alerts (persisted to SQLite + optional toast/webhook)
                        let (etw_proc, etw_folder) = etw_window_culprits();
                        let (spike_gb, spike_cd, temp_warn, spare_warn, webhook_cfg, culprit_proc, culprit_folder) =
                            if let Ok(s) = state.lock() {
                                let proc_c = s
                                    .per_drive_processes_today
                                    .get(&info.id)
                                    .and_then(|v| v.first().map(|(n, _)| n.clone()))
                                    .or_else(|| etw_proc.map(|(n, _)| n))
                                    .or_else(|| s.top_processes_today.first().map(|(n, _)| n.clone()));
                                let folder_c = s
                                    .per_drive_folders_today
                                    .get(&info.id)
                                    .and_then(|v| v.first().map(|(f, _)| f.clone()))
                                    .or_else(|| etw_folder.map(|(f, _)| f))
                                    .or_else(|| s.top_folders_today.first().map(|(f, _)| f.clone()));
                                (
                                    s.settings.spike_alert_threshold_gb,
                                    s.settings.spike_alert_cooldown_mins,
                                    s.settings.temp_warning_c,
                                    s.settings.spare_warning_pct,
                                    crate::webhooks::WebhookConfig::from(&s.settings),
                                    proc_c,
                                    folder_c,
                                )
                            } else {
                                (10.0, 30, 70, 15, crate::webhooks::WebhookConfig::from(&Settings::default()), None, None)
                            };

                        if let Ok(Some(ev)) = crate::spike_alerts::evaluate_and_record(
                            conn,
                            &info.id,
                            drive_label,
                            snapshot.ts,
                            spike_gb,
                            spike_cd,
                            culprit_proc.as_deref(),
                            culprit_folder.as_deref(),
                        ) {
                            let _ = notify_rust::Notification::new()
                                .appname("Estus")
                                .summary(&format!("Write spike: {drive_label}"))
                                .body(&ev.message)
                                .show();
                            let wh_body = match ev.top_process.as_deref() {
                                Some(p) => format!(
                                    "{drive_label}: {:.1} GB in {} min (mostly {p})",
                                    ev.delta_bytes as f64 / crate::analytics::BYTES_PER_GB,
                                    ev.window_secs / 60
                                ),
                                None => format!(
                                    "{drive_label}: {:.1} GB in {} min",
                                    ev.delta_bytes as f64 / crate::analytics::BYTES_PER_GB,
                                    ev.window_secs / 60
                                ),
                            };
                            crate::webhooks::send_async(
                                webhook_cfg.clone(),
                                crate::webhooks::WebhookCategory::Spike,
                                "Estus Write Spike".to_string(),
                                wh_body,
                            );
                        }

                        if let Ok(health_events) = crate::health_alerts::evaluate_and_persist(
                            conn,
                            &info.id,
                            drive_label,
                            snapshot.ts,
                            snapshot,
                            temp_warn,
                            spare_warn,
                        ) {
                            for hev in health_events {
                                let _ = notify_rust::Notification::new()
                                    .appname("Estus")
                                    .summary(&format!("Health alert ({}): {drive_label}", hev.severity))
                                    .body(&hev.message)
                                    .show();
                                crate::webhooks::send_async(
                                    webhook_cfg.clone(),
                                    crate::webhooks::WebhookCategory::Health,
                                    format!("Estus Health Alert ({})", hev.severity),
                                    hev.message,
                                );
                            }
                        }

                        per_drive_writes.insert(info.id.clone(), daily);
                        per_drive_intervals.insert(info.id.clone(), intervals);
                        per_drive_snaps.insert(info.id.clone(), snapshot.clone());
                    }
                }
                active_drives.push(info);
            }

            let write_source = state
                .lock()
                .map(|s| s.write_source)
                .unwrap_or(crate::etw::WriteSource::Sysinfo);

            let (all_db_drives, aggregated_daily, aggregated_intervals, alerts, unack_w, unack_c, attribution) =
                if let Ok(ref conn) = conn_res {
                    let d = crate::db::get_drives(conn).unwrap_or_else(|_| active_drives.clone());
                    let db_per_drive_daily =
                        crate::db::daily_writes_per_drive(conn, 30).unwrap_or_default();
                    for (id, daily) in db_per_drive_daily {
                        per_drive_writes.entry(id).or_insert(daily);
                    }
                    let agg = crate::db::daily_writes(conn, None, 30).unwrap_or_default();
                    let agg_int = crate::db::get_intervals_24h(conn, None).unwrap_or_default();
                    let al = crate::db::recent_alerts(conn, 200).unwrap_or_default();
                    let (uw, uc) = crate::db::unacknowledged_alert_counts(conn).unwrap_or((0, 0));
                    let attr = AttributionSnapshot::load(
                        conn,
                        &d,
                        &per_drive_writes,
                        today,
                        write_source,
                    );
                    (d, agg, agg_int, al, uw, uc, Some(attr))
                } else {
                    (active_drives, Vec::new(), Vec::new(), Vec::new(), 0, 0, None)
                };

            // Rebuild ETW volume-to-drive map when drives are refreshed.
            update_etw_drives(&all_db_drives);

            let first_snap = per_drive_snaps.values().next().cloned();
            let active_dev = all_db_drives.first().map(|d| d.device_path.clone());
            let has_drives = !discovered.is_empty();

            crate::logger::log_debug(&format!(
                "Routine SMART polling cycle completed: {} drive(s) queried",
                discovered.len()
            ));

            if let Ok(mut s) = state.lock() {
                s.latest_ssd_delta_bytes = Some(cycle_ssd_delta);
                s.detected_drives = all_db_drives;
                s.per_drive_snapshots = per_drive_snaps;
                s.per_drive_daily_writes = per_drive_writes;
                s.per_drive_intervals = per_drive_intervals;
                s.daily_writes = aggregated_daily;
                s.intervals_24h = aggregated_intervals;
                s.alerts = alerts;
                s.unack_warnings = unack_w;
                s.unack_critical = unack_c;
                if let Some(attr) = attribution {
                    attr.apply_to_state(&mut s);
                }
                if s.latest_smart.is_none() || first_snap.is_some() {
                    s.latest_smart = first_snap;
                }
                s.smart_error = None;
                s.resolved_smartctl_path = Some(resolved_path_str);
                s.smartctl_version = version;
                s.last_raw_output = crate::smart::get_last_raw_output();
                s.active_device = active_dev;
                s.last_raw_error = None;
                s.mark_data_changed();
            }
            has_drives
        }
        Err(err) => {
            let raw_err = err.to_string();
            if let Ok(mut s) = state.lock() {
                s.smart_error = Some(err);
                s.resolved_smartctl_path = Some(resolved_path_str);
                s.smartctl_version = version;
                s.last_raw_output = crate::smart::get_last_raw_output();
                s.last_raw_error = Some(raw_err);
                s.mark_data_changed();
            }
            false
        }
    }
}

/// SMART polling interval: 5 minutes (300 seconds).
pub const SMART_POLL_INTERVAL_SECS: u64 = 300;

/// Forces an immediate synchronous SMART poll and snapshot cycle, recording snapshots for all enabled drives.
pub fn poll_smart_cycle_force(state: &AppState) -> bool {
    crate::logger::log_info("Executing forced SMART polling cycle...");
    poll_smart_cycle(state)
}

/// Takes a final SMART snapshot for all enabled drives before application shutdown to minimize gap times.
pub fn take_exit_snapshot(state: &AppState) {
    crate::logger::log_info("Taking exit SMART snapshot before shutdown...");
    poll_smart_cycle(state);
}

/// Atomic flags ensuring background pollers run as singletons.
pub static SMART_POLLER_RUNNING: AtomicBool = AtomicBool::new(false);
pub static PROCS_POLLER_RUNNING: AtomicBool = AtomicBool::new(false);

/// Spawns the SMART Poller thread. Runs immediately (or delayed at logon startup),
/// retries on early failure, and then repeats every 5 minutes.
/// Listens for manual rescan trigger via `rescan_requested`.
pub fn spawn_smart_poller(state: AppState, is_logon_startup: bool) -> std::thread::JoinHandle<()> {
    if SMART_POLLER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        crate::logger::log_warn(
            "spawn_smart_poller called while SMART poller is already running; returning no-op handle",
        );
        return std::thread::spawn(|| {});
    }

    std::thread::Builder::new()
        .name("estus-smart-poller".to_string())
        .spawn(move || {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    SMART_POLLER_RUNNING.store(false, Ordering::SeqCst);
                }
            }
            let _guard = Guard;

            if is_logon_startup {
                crate::logger::log_info(&format!(
                    "Startup was minimized (logon startup); delaying initial SMART poll by {} seconds for disk drivers to initialize",
                    LOGON_INITIAL_DELAY_SECS
                ));
                for _ in 0..LOGON_INITIAL_DELAY_SECS {
                    if let Ok(s) = state.lock() {
                        if s.should_quit {
                            return;
                        }
                        if s.rescan_requested {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }

            // Initial SMART query
            let mut success = poll_smart_cycle(&state);

            // If the first SMART query fails during logon startup, retry after 5 seconds up to 3 times
            if !success && is_logon_startup {
                for attempt in 1..=LOGON_MAX_RETRIES {
                    if let Ok(s) = state.lock()
                        && s.should_quit {
                            return;
                        }
                    crate::logger::log_warn(&format!(
                        "Initial logon SMART poll failed; retrying in {} seconds (attempt {}/{})",
                        LOGON_RETRY_INTERVAL_SECS, attempt, LOGON_MAX_RETRIES
                    ));
                    for _ in 0..LOGON_RETRY_INTERVAL_SECS {
                        if let Ok(s) = state.lock() {
                            if s.should_quit {
                                return;
                            }
                            if s.rescan_requested {
                                break;
                            }
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    success = poll_smart_cycle(&state);
                    if success {
                        crate::logger::log_info("SMART poll succeeded on retry.");
                        break;
                    }
                }
            }

            loop {
                // Sleep for up to 5 minutes (300s), checking rescan_requested and should_quit every 500ms
                for _ in 0..(SMART_POLL_INTERVAL_SECS * 2) {
                    if let Ok(mut s) = state.lock() {
                        if s.should_quit {
                            return;
                        }
                        if s.rescan_requested {
                            s.rescan_requested = false;
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }

                if let Ok(s) = state.lock()
                    && s.should_quit {
                        return;
                    }

                poll_smart_cycle(&state);
            }
        })
        .expect("Failed to spawn smart poller thread")
}

/// ETW aggregation flush interval: 45 seconds (never per event).
pub const ETW_FLUSH_INTERVAL_SECS: u64 = 45;

/// ETW diagnostic summary log interval: 60 seconds.
pub const ETW_DIAG_LOG_INTERVAL_SECS: i64 = 60;

/// Fallback `sysinfo` process I/O polling interval: 30 seconds.
pub const SYSINFO_POLL_INTERVAL_SECS: u64 = 30;

#[cfg(windows)]
fn query_is_elevated() -> bool {
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;

    #[repr(C)]
    struct TokenElevation {
        token_is_elevated: u32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: *mut std::ffi::c_void,
            desired_access: u32,
            token_handle: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut std::ffi::c_void,
            token_information_class: u32,
            token_information: *mut std::ffi::c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
    }

    // SAFETY: Standard Win32 token elevation query on the current process handle.
    unsafe {
        let mut token: *mut std::ffi::c_void = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TokenElevation {
            token_is_elevated: 0,
        };
        let mut return_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            (&mut elevation as *mut TokenElevation).cast(),
            std::mem::size_of::<TokenElevation>() as u32,
            &mut return_len,
        );
        CloseHandle(token);
        ok != 0 && elevation.token_is_elevated != 0
    }
}

#[cfg(not(windows))]
fn query_is_elevated() -> bool {
    false
}

fn compute_smart_delta_5m_bytes(conn: &rusqlite::Connection, now_ts: i64) -> u64 {
    let cutoff = now_ts - crate::etw_diag::STALL_WINDOW_SECS;
    let Ok(intervals) = crate::db::get_intervals_since(conn, None, cutoff) else {
        return 0;
    };
    intervals
        .into_iter()
        .filter(|iv| iv.attribution != "baseline" && iv.attribution != "app not running")
        .map(|iv| {
            if iv.delta_gb > 0.0 && iv.delta_gb.is_finite() {
                (iv.delta_gb * crate::analytics::BYTES_PER_GB).round() as u64
            } else {
                0
            }
        })
        .fold(0u64, u64::saturating_add)
}

fn update_etw_stalled_state(
    conn: &rusqlite::Connection,
    state: &AppState,
    etw_running: bool,
    now_ts: i64,
    etw_start_ts: i64,
) {
    let stalled = if etw_running {
        let quiet_secs = crate::etw_diag::seconds_since_last_attributed_write(now_ts, etw_start_ts);
        let measured_5m = if quiet_secs >= crate::etw_diag::STALL_WINDOW_SECS {
            0
        } else {
            1
        };
        let smart_delta_5m = compute_smart_delta_5m_bytes(conn, now_ts);
        crate::etw_diag::is_etw_stalled(true, measured_5m, smart_delta_5m)
    } else {
        false
    };

    if let Ok(mut s) = state.lock()
        && s.etw_stalled != stalled
    {
        s.etw_stalled = stalled;
        s.mark_data_changed();
    }
}

/// Spawns the Process / ETW Attribution Poller thread.
///
/// Attempts to start real-time ETW tracking (`EstusTrace`) first. When active, flushes
/// measured per-drive logical bytes to SQLite every 45 seconds without scaling.
/// When ETW cannot start (e.g. non-elevated), records raw `sysinfo` I/O deltas only
/// (never scaled to SMART GB and never written to `folder_writes_daily`).
pub fn spawn_procs_poller(state: AppState) -> std::thread::JoinHandle<()> {
    if PROCS_POLLER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        crate::logger::log_warn(
            "spawn_procs_poller called while procs poller is already running; returning no-op handle",
        );
        return std::thread::spawn(|| {});
    }

    std::thread::Builder::new()
        .name("estus-procs-poller".to_string())
        .spawn(move || {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    if is_etw_running()
                        && let Ok(conn) = crate::db::init_db()
                    {
                        let _ = flush_active_etw(&conn);
                    }
                    stop_active_etw();
                    PROCS_POLLER_RUNNING.store(false, Ordering::SeqCst);
                }
            }
            let _guard = Guard;

            // Record elevation status before attempting ETW start.
            crate::etw_diag::set_elevated(query_is_elevated());

            // Gather known drives for ETW volume-to-drive mapping.
            let drives = state
                .lock()
                .map(|s| s.detected_drives.clone())
                .unwrap_or_default();
            let drives = if drives.is_empty() {
                crate::db::init_db()
                    .and_then(|conn| crate::db::get_drives(&conn))
                    .unwrap_or_default()
            } else {
                drives
            };

            let etw_active = match crate::etw::EtwTracker::start_with_drives(&drives) {
                Ok(tracker) => {
                    if let Ok(mut slot) = ACTIVE_ETW.lock() {
                        *slot = Some(tracker);
                    }
                    crate::etw_diag::set_logman_active(crate::etw::is_session_listed_in_logman());
                    if let Ok(mut s) = state.lock() {
                        s.write_source = crate::etw::WriteSource::Etw;
                        s.etw_fallback_reason = None;
                        s.etw_stalled = false;
                        s.mark_data_changed();
                    }
                    crate::logger::log_info("ETW tracker active (EstusTrace)");
                    true
                }
                Err(e) => {
                    let reason = e.to_string();
                    crate::etw_diag::set_logman_active(false);
                    crate::logger::log_error(&format!(
                        "ETW tracker unavailable, falling back to sysinfo raw I/O deltas: {reason}"
                    ));
                    if let Ok(mut s) = state.lock() {
                        s.write_source = crate::etw::WriteSource::Sysinfo;
                        s.etw_fallback_reason = Some(reason);
                        s.etw_stalled = false;
                        s.mark_data_changed();
                    }
                    false
                }
            };

            let mut collector = if etw_active {
                None
            } else {
                Some(crate::procs::ProcCollector::new())
            };
            let poll_secs = if etw_active {
                ETW_FLUSH_INTERVAL_SECS
            } else {
                SYSINFO_POLL_INTERVAL_SECS
            };
            let etw_start_ts = chrono::Utc::now().timestamp();
            let mut last_seen_date = current_local_date();
            let mut last_wall_ts = etw_start_ts;
            let mut last_diag_log_ts = etw_start_ts;

            loop {
                for _ in 0..poll_secs {
                    if let Ok(s) = state.lock()
                        && s.should_quit
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));

                    let now_wall_ts = chrono::Utc::now().timestamp();
                    let wall_delta = now_wall_ts - last_wall_ts;
                    last_wall_ts = now_wall_ts;

                    if wall_delta > WALL_JUMP_WAKE_THRESHOLD_SECS {
                        crate::logger::log_info(&format!(
                            "System resume from sleep/hibernate detected (wall jump: {}s); taking immediate SMART snapshot",
                            wall_delta
                        ));
                        poll_smart_cycle(&state);
                        let new_date = current_local_date();
                        if new_date != last_seen_date {
                            crate::logger::log_info(&format!(
                                "Local midnight rollover detected: {last_seen_date} -> {new_date}; refreshing dashboard & alert counters"
                            ));
                            last_seen_date = new_date;
                        }
                        refresh_daily_dashboard_state(&state);
                    }

                    if now_wall_ts - last_diag_log_ts >= ETW_DIAG_LOG_INTERVAL_SECS {
                        last_diag_log_ts = now_wall_ts;
                        if etw_active {
                            crate::etw_diag::set_logman_active(
                                crate::etw::is_session_listed_in_logman(),
                            );
                        }
                        let diag_snap = crate::etw_diag::snapshot();
                        crate::logger::log_info(&crate::etw_diag::format_summary_line(&diag_snap));
                        if let Ok(conn) = crate::db::init_db() {
                            update_etw_stalled_state(
                                &conn,
                                &state,
                                etw_active && is_etw_running(),
                                now_wall_ts,
                                etw_start_ts,
                            );
                        }
                    }
                }

                if let Ok(s) = state.lock()
                    && s.should_quit
                {
                    return;
                }

                let current_date = current_local_date();
                if current_date != last_seen_date {
                    crate::logger::log_info(&format!(
                        "Local midnight rollover detected: {last_seen_date} -> {current_date}; refreshing dashboard & alert counters"
                    ));
                    if etw_active
                        && let Ok(conn) = crate::db::init_db()
                    {
                        let _ = flush_active_etw(&conn);
                    }
                    last_seen_date = current_date;
                    poll_smart_cycle(&state);
                    refresh_daily_dashboard_state(&state);
                }

                if etw_active {
                    // Flush measured per-drive ETW logical bytes every 45s (NO scaling!).
                    if let Ok(mut s) = state.lock() {
                        s.latest_ssd_delta_bytes.take();
                    }
                    if let Ok(conn) = crate::db::init_db() {
                        let _ = flush_active_etw(&conn);
                        refresh_daily_dashboard_state_with_conn(&conn, &state);
                        update_etw_stalled_state(
                            &conn,
                            &state,
                            is_etw_running(),
                            chrono::Utc::now().timestamp(),
                            etw_start_ts,
                        );

                        let today = current_local_date();
                        let today_bytes = state
                            .lock()
                            .ok()
                            .and_then(|s| {
                                s.daily_writes
                                    .iter()
                                    .find(|dw| dw.date == today)
                                    .map(|dw| dw.total_bytes())
                            })
                            .unwrap_or(0);
                        let _ = check_and_send_alert(&state, today_bytes, today);
                    }
                } else {
                    // Fallback: record raw sysinfo process I/O deltas ONLY (never scaled to SMART GB,
                    // never claiming physical disk writes, and never populating folder_writes_daily).
                    let raw_deltas = collector
                        .as_mut()
                        .map(|c| c.poll_deltas())
                        .unwrap_or_default();
                    let now_ts = chrono::Utc::now().timestamp();

                    if let Ok(conn) = crate::db::init_db() {
                        if !raw_deltas.is_empty() {
                            let _ = crate::db::insert_process_deltas(&conn, now_ts, &raw_deltas);
                        }
                        refresh_daily_dashboard_state_with_conn(&conn, &state);

                        let today = current_local_date();
                        let today_bytes = state
                            .lock()
                            .ok()
                            .and_then(|s| {
                                s.daily_writes
                                    .iter()
                                    .find(|dw| dw.date == today)
                                    .map(|dw| dw.total_bytes())
                            })
                            .unwrap_or(0);
                        let _ = check_and_send_alert(&state, today_bytes, today);
                    }
                }
            }
        })
        .expect("Failed to spawn procs poller thread")
}

/// Spawns both poller threads and performs startup pruning / state initialization.
/// If pollers are already running, logs a warning and returns no-op handles.
pub fn start_background_threads(
    state: AppState,
    is_logon_startup: bool,
) -> (std::thread::JoinHandle<()>, std::thread::JoinHandle<()>) {
    if SMART_POLLER_RUNNING.load(Ordering::SeqCst) && PROCS_POLLER_RUNNING.load(Ordering::SeqCst) {
        crate::logger::log_warn(
            "start_background_threads called while background pollers are already running; skipping initialization",
        );
        return (
            spawn_smart_poller(Arc::clone(&state), is_logon_startup),
            spawn_procs_poller(Arc::clone(&state)),
        );
    }

    if !is_logon_startup {
        poll_smart_cycle_force(&state);
    }
    let _ = initialize_database_and_state(&state);
    let smart_handle = spawn_smart_poller(Arc::clone(&state), is_logon_startup);
    let procs_handle = spawn_procs_poller(Arc::clone(&state));
    (smart_handle, procs_handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_settings_default() {
        let s = Settings::default();
        assert!((s.alert_threshold_gb - 100.0).abs() < 1e-6);
        assert!(!s.start_with_windows);
        assert_eq!(s.last_notified_date, None);
        assert_eq!(s.custom_smartctl_path, None);
        assert!(s.drives.is_empty());
        assert!(!s.verbose_logging);
    }

    #[test]
    fn test_settings_serialization() {
        let mut drives = std::collections::HashMap::new();
        drives.insert(
            "drive1".to_string(),
            DriveConfig {
                nickname: Some("OS SSD".to_string()),
                enabled: true,
            },
        );
        let test_smartctl_path = std::env::temp_dir()
            .join("bin")
            .join("smartctl.exe")
            .to_string_lossy()
            .to_string();
        let s = Settings {
            alert_threshold_gb: 250.0,
            start_with_windows: true,
            last_notified_date: NaiveDate::from_ymd_opt(2026, 11, 16),
            custom_smartctl_path: Some(test_smartctl_path),
            drives,
            verbose_logging: true,
            theme_mode: crate::theme::ThemeMode::default(),
            ..Default::default()
        };

        let json = serde_json::to_string(&s).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, loaded);
        assert_eq!(loaded.drives.get("drive1").unwrap().nickname, Some("OS SSD".to_string()));
        assert!(loaded.verbose_logging);
    }

    #[test]
    fn test_shared_state_initialization() {
        let settings = Settings::default();
        let state = SharedState::new(settings.clone());

        assert!(state.detected_drives.is_empty());
        assert_eq!(state.selected_drive_id, None);
        assert!(state.per_drive_snapshots.is_empty());
        assert!(state.per_drive_intervals.is_empty());
        assert!(state.per_drive_processes_today.is_empty());
        assert!(state.per_drive_processes_7d.is_empty());
        assert!(state.per_drive_processes_30d.is_empty());
        assert!(state.per_drive_folders_today.is_empty());
        assert!(state.per_drive_folders_7d.is_empty());
        assert!(state.per_drive_folders_30d.is_empty());
        assert!(state.all_processes_today.is_empty());
        assert!(state.all_processes_7d.is_empty());
        assert!(state.all_processes_30d.is_empty());
        assert!(state.all_folders_today.is_empty());
        assert!(state.all_folders_7d.is_empty());
        assert!(state.all_folders_30d.is_empty());
        assert!(state.per_drive_coverage.is_empty());
        assert!(state.per_drive_unattributed_bytes.is_empty());
        assert!(state.per_drive_hourly_writes.is_empty());
        assert!(state.per_drive_temperature_history.is_empty());
        assert!(state.latest_smart.is_none());
        assert!(state.smart_error.is_none());
        assert!(state.daily_writes.is_empty());
        assert!(state.intervals_24h.is_empty());
        assert!(state.top_processes_today.is_empty());
        assert!(state.top_processes_7d.is_empty());
        assert!(state.top_processes_30d.is_empty());
        assert_eq!(state.latest_ssd_delta_bytes, None);
        assert_eq!(state.settings, settings);
        assert!(!state.data_changed);
        assert!(state.show_window);
        assert!(!state.should_quit);
        assert_eq!(state.resolved_smartctl_path, None);
        assert_eq!(state.smartctl_version, None);
        assert_eq!(state.last_raw_error, None);
        assert_eq!(state.last_raw_output, None);
        assert_eq!(state.active_device, None);
        assert!(!state.rescan_requested);
        assert!(!state.is_logon_startup);
        assert_eq!(state.initialization_error, None);
        assert_eq!(
            state.autostart_status,
            crate::autostart::AutostartStatus::default()
        );
    }

    #[test]
    fn test_settings_save_and_load_from_path() {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join("estus_test_settings.json");

        let s = Settings {
            alert_threshold_gb: 50.0,
            start_with_windows: false,
            custom_smartctl_path: Some("custom_smartctl.exe".to_string()),
            ..Default::default()
        };

        s.save_to_path(&path).unwrap();
        let loaded = Settings::load_from_path(&path);
        assert_eq!(s, loaded);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_settings_load_nonexistent_file() {
        let path = std::env::temp_dir()
            .join("definitely_nonexistent_directory_xyz")
            .join("settings.json");
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded, Settings::default());
    }

    #[test]
    fn test_settings_load_corrupted_file() {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join("estus_corrupted_settings.json");

        std::fs::write(&path, "this is definitely not valid json").unwrap();
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded, Settings::default());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_check_and_send_alert_threshold_logic() {
        let settings = Settings {
            alert_threshold_gb: 10.0,
            start_with_windows: false,
            last_notified_date: None,
            custom_smartctl_path: None,
            drives: std::collections::HashMap::new(),
            verbose_logging: false,
            theme_mode: crate::theme::ThemeMode::default(),
            ..Default::default()
        };
        let state = new_app_state(settings);
        let today = NaiveDate::from_ymd_opt(2026, 11, 16).unwrap();

        // 5 GB: below 10 GB threshold -> no alert
        let res_below = check_and_send_alert(&state, 5_000_000_000, today).unwrap();
        assert!(!res_below);
        assert_eq!(state.lock().unwrap().settings.last_notified_date, None);

        // 15 GB: exceeds 10 GB threshold -> alert triggered
        let res_above = check_and_send_alert(&state, 15_000_000_000, today).unwrap();
        assert!(res_above);
        assert_eq!(
            state.lock().unwrap().settings.last_notified_date,
            Some(today)
        );

        // Second check on the same day -> should not fire again
        let res_duplicate = check_and_send_alert(&state, 20_000_000_000, today).unwrap();
        assert!(!res_duplicate);
    }

    #[test]
    fn test_logon_startup_constants() {
        assert_eq!(LOGON_INITIAL_DELAY_SECS, 20);
        assert_eq!(LOGON_RETRY_INTERVAL_SECS, 5);
        assert_eq!(LOGON_MAX_RETRIES, 3);
    }

    #[test]
    fn test_ensure_app_directories_and_init_environment() {
        let (data_dir, config_dir) = ensure_app_directories().expect("ensure_app_directories failed");
        assert!(data_dir.exists());
        assert!(config_dir.exists());

        let state = new_app_state(Settings::default());
        init_app_environment(&state);
        assert_eq!(state.lock().unwrap().initialization_error, None);
    }

    #[test]
    fn test_shared_state_logon_startup_flag() {
        let settings = Settings::default();
        let mut state = SharedState::new(settings);
        assert!(!state.is_logon_startup);
        assert!(state.show_window);

        state.is_logon_startup = true;
        state.show_window = false;
        assert!(state.is_logon_startup);
        assert!(!state.show_window);
    }

    #[test]
    fn test_verbose_logging_setting_sync() {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("estus_verbose_test_{}.json", std::process::id()));

        // Save with verbose_logging = true
        let mut s = Settings {
            verbose_logging: true,
            ..Default::default()
        };
        s.save_to_path(&path).unwrap();

        // Loading should automatically update the logger active level
        let loaded = Settings::load_from_path(&path);
        assert!(loaded.verbose_logging);
        assert!(crate::logger::is_verbose_logging());

        // Update to false and save
        s.verbose_logging = false;
        s.save_to_path(&path).unwrap();

        let loaded_false = Settings::load_from_path(&path);
        assert!(!loaded_false.verbose_logging);
        assert!(!crate::logger::is_verbose_logging());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_poller_double_spawn_guard() {
        let settings = Settings::default();
        let state = new_app_state(settings);
        state.lock().unwrap().should_quit = true;

        // Manually simulate SMART_POLLER_RUNNING flag
        SMART_POLLER_RUNNING.store(true, Ordering::SeqCst);
        let handle1 = spawn_smart_poller(Arc::clone(&state), false);
        // handle1 should be a no-op handle that finishes immediately
        handle1.join().unwrap();
        // Reset flag
        SMART_POLLER_RUNNING.store(false, Ordering::SeqCst);

        // Manually simulate PROCS_POLLER_RUNNING flag
        PROCS_POLLER_RUNNING.store(true, Ordering::SeqCst);
        let handle2 = spawn_procs_poller(Arc::clone(&state));
        // handle2 should be a no-op handle that finishes immediately
        handle2.join().unwrap();
        // Reset flag
        PROCS_POLLER_RUNNING.store(false, Ordering::SeqCst);
    }

    #[test]
    fn test_start_background_threads_double_call_guard() {
        let settings = Settings::default();
        let state = new_app_state(settings);
        state.lock().unwrap().should_quit = true;

        // Set both flags to true
        SMART_POLLER_RUNNING.store(true, Ordering::SeqCst);
        PROCS_POLLER_RUNNING.store(true, Ordering::SeqCst);

        let (h1, h2) = start_background_threads(Arc::clone(&state), false);
        h1.join().unwrap();
        h2.join().unwrap();

        SMART_POLLER_RUNNING.store(false, Ordering::SeqCst);
        PROCS_POLLER_RUNNING.store(false, Ordering::SeqCst);
    }

    #[test]
    fn test_settings_backwards_compat_v1_json() {
        let v1_json = r#"{
            "alert_threshold_gb": 80.0,
            "start_with_windows": true,
            "last_notified_date": null
        }"#;
        let loaded: Settings = serde_json::from_str(v1_json).unwrap();
        assert!((loaded.alert_threshold_gb - 80.0).abs() < 1e-6);
        assert!(loaded.start_with_windows);
        assert!((loaded.spike_alert_threshold_gb - 10.0).abs() < 1e-6);
        assert_eq!(loaded.spike_alert_cooldown_mins, 30);
        assert_eq!(loaded.temp_warning_c, 70);
        assert_eq!(loaded.spare_warning_pct, 15);
        assert_eq!(loaded.retention_days, 90);
        assert!(loaded.update_check_enabled);
        assert_eq!(loaded.last_update_check_ts, None);
        assert!(loaded.webhook_spikes);
        assert!(loaded.webhook_health);
        assert!(!loaded.webhook_daily_summary);
    }

    #[test]
    fn test_current_local_date_matches_chrono() {
        assert_eq!(current_local_date(), Local::now().date_naive());
    }

    #[test]
    fn test_seconds_until_next_local_midnight_bounds() {
        let now = Local::now();
        let secs = seconds_until_next_local_midnight(now);
        // Must be non-negative and at most 25 hours (DST fall-back transition).
        assert!((0..=90_000).contains(&secs), "unexpected seconds: {secs}");

        let noon_naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();
        if let Some(noon) = noon_naive.and_local_timezone(Local).single() {
            let secs_noon = seconds_until_next_local_midnight(noon);
            assert_eq!(secs_noon, 12 * 3600);
        }

        let late_naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(23, 59, 30)
            .unwrap();
        if let Some(late) = late_naive.and_local_timezone(Local).single() {
            let secs_late = seconds_until_next_local_midnight(late);
            assert_eq!(secs_late, 30);
        }
    }

    #[test]
    fn test_format_time_until_midnight_formatting() {
        let noon_naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(19, 37, 50)
            .unwrap();
        if let Some(dt) = noon_naive.and_local_timezone(Local).single() {
            let formatted = format_time_until_midnight(dt);
            assert_eq!(formatted, "next daily reset at 00:00 (in 4h 22m)");
        }

        let almost_naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(23, 45, 10)
            .unwrap();
        if let Some(dt) = almost_naive.and_local_timezone(Local).single() {
            let formatted = format_time_until_midnight(dt);
            assert_eq!(formatted, "next daily reset at 00:00 (in 14m)");
        }

        let live = format_time_until_midnight(Local::now());
        assert!(live.starts_with("next daily reset at 00:00 (in "));
        assert!(live.ends_with(')'));
    }

    #[test]
    fn test_compute_coverage_and_unattributed() {
        // Zero SMART delta returns (None, 0) regardless of measured bytes.
        assert_eq!(compute_coverage_and_unattributed(0, 0), (None, 0));
        assert_eq!(compute_coverage_and_unattributed(500, 0), (None, 0));

        // Partial attribution.
        let (ratio, unattributed) = compute_coverage_and_unattributed(250, 1_000);
        assert!((ratio.unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(unattributed, 750);

        // Exact attribution.
        let (ratio, unattributed) = compute_coverage_and_unattributed(1_000, 1_000);
        assert!((ratio.unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(unattributed, 0);

        // Measured > SMART delta (e.g. write caching / dedup / compression): unattributed saturates at 0.
        let (ratio, unattributed) = compute_coverage_and_unattributed(1_500, 1_000);
        assert!((ratio.unwrap() - 1.5).abs() < 1e-9);
        assert_eq!(unattributed, 0);

        // Zero measured with positive SMART delta.
        let (ratio, unattributed) = compute_coverage_and_unattributed(0, 2_048);
        assert!((ratio.unwrap() - 0.0).abs() < 1e-9);
        assert_eq!(unattributed, 2_048);
    }
}
