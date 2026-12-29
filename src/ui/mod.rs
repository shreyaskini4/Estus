pub mod advisor;
pub mod alerts;
pub mod dashboard;
pub mod diagnostics;
pub mod health;
pub mod onboarding;
pub mod processes;
pub mod settings;
pub mod sidebar;
pub mod widgets;

use std::sync::Arc;
use std::time::Instant;

use crate::app_core::{AppState, Settings};
use crate::smart::{DriveInfo, SmartError, SmartSnapshot};
use crate::theme::{self, ThemeMode, SPACE_XL};

/// Primary navigation views in the Estus workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    #[default]
    Dashboard,
    Processes,
    Health,
    Advisor,
    Alerts,
    Settings,
    Diagnostics,
}

impl std::fmt::Display for NavTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dashboard => write!(f, "Dashboard"),
            Self::Processes => write!(f, "Processes"),
            Self::Health => write!(f, "Health"),
            Self::Advisor => write!(f, "Advisor"),
            Self::Alerts => write!(f, "Alerts"),
            Self::Settings => write!(f, "Settings"),
            Self::Diagnostics => write!(f, "Diagnostics"),
        }
    }
}

/// Active time filter for top process writes ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeFilter {
    #[default]
    Today,
    SevenDays,
    ThirtyDays,
}

impl std::fmt::Display for TimeFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Today => write!(f, "Today"),
            Self::SevenDays => write!(f, "7 Days"),
            Self::ThirtyDays => write!(f, "30 Days"),
        }
    }
}

/// Decoupled read-only snapshot of `SharedState` passed to UI view renderers.
pub struct UiSnapshot {
    pub detected_drives: Vec<DriveInfo>,
    pub selected_drive_id: Option<String>,
    pub selected_drive: Option<DriveInfo>,
    pub selected_snapshot: Option<SmartSnapshot>,
    pub selected_daily_writes: Vec<crate::db::DailyWrites>,
    pub selected_intervals_24h: Vec<crate::db::SnapshotInterval>,
    pub per_drive_snapshots: std::collections::HashMap<String, SmartSnapshot>,
    pub per_drive_daily_writes: std::collections::HashMap<String, Vec<crate::db::DailyWrites>>,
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
    pub smart_error: Option<SmartError>,
    pub top_today: Vec<(String, u64)>,
    pub top_7d: Vec<(String, u64)>,
    pub top_30d: Vec<(String, u64)>,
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
    pub settings: Settings,
    pub autostart_status: crate::autostart::AutostartStatus,
    pub resolved_smartctl_path: Option<String>,
    pub smartctl_version: Option<String>,
    pub active_device: Option<String>,
    pub last_raw_error: Option<String>,
    pub last_raw_output: Option<String>,
    pub initialization_error: Option<String>,
}

/// Formats a byte quantity into human-readable storage units (B, KB, MB, GB, TB, PB)
/// using standard decimal representation (1 KB = 1,000 B) matching NVMe SMART specifications.
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;
    const PB: f64 = 1_000_000_000_000_000.0;

    let b = bytes as f64;
    if b >= PB {
        format!("{:.2} PB", b / PB)
    } else if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

/// Formats an integer with thousands separator commas (e.g. 1420 -> "1,420").
pub fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + (len / 3));
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Formats projected lifespan in days and approximate years.
/// Caps extremely long estimates (e.g. > 20 or > 30 years) to realistic hardware wear summaries.
pub fn format_projected_lifespan(projected: Option<u64>) -> String {
    match projected {
        None => "Indefinite".to_string(),
        Some(0) => "0 days (Depleted)".to_string(),
        Some(days) => {
            let years = days as f64 / 365.25;
            if years >= 30.0 {
                "> 30 years (Low wear)".to_string()
            } else if years >= 20.0 {
                "> 20 years (Healthy)".to_string()
            } else if days >= 365 {
                let formatted_days = format_with_commas(days);
                format!("{formatted_days} days (~{years:.1} years)")
            } else if days == 1 {
                "1 day".to_string()
            } else {
                let formatted_days = format_with_commas(days);
                format!("{formatted_days} days")
            }
        }
    }
}

/// Returns a display name for an optional `drive_id`, using `UNKNOWN_DRIVE_LABEL` for legacy `None` rows.
pub fn drive_display_name(drives: &[DriveInfo], drive_id: Option<&str>) -> String {
    match drive_id {
        None => crate::db::UNKNOWN_DRIVE_LABEL.to_string(),
        Some(id) if id.trim().is_empty() => crate::db::UNKNOWN_DRIVE_LABEL.to_string(),
        Some(id) => drives
            .iter()
            .find(|d| d.id == id)
            .map(|d| {
                d.nickname
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&d.model)
                    .to_string()
            })
            .unwrap_or_else(|| id.to_string()),
    }
}

/// Formats wear percentage option into a string (e.g. "3%" or "N/A").
pub fn format_percentage(pct: Option<u8>) -> String {
    match pct {
        Some(val) => format!("{val}%"),
        None => "N/A".to_string(),
    }
}

/// Formats a list of 24h snapshot intervals into CSV format with standard headers.
pub fn format_intervals_csv(intervals: &[crate::db::SnapshotInterval]) -> String {
    let mut csv = String::from("timestamp,formatted_time,raw_data_units_written,delta_gb,attribution\n");
    for interval in intervals {
        let formatted_time = chrono::DateTime::from_timestamp(interval.timestamp, 0)
            .map(|dt| dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_else(|| interval.timestamp.to_string());
        csv.push_str(&format!(
            "{},{},{},{:.4},{}\n",
            interval.timestamp,
            formatted_time,
            interval.raw_data_units_written,
            interval.delta_gb,
            interval.attribution,
        ));
    }
    csv
}

/// The main Estus UI application.
pub type EstusApp = SsdWatchApp;

pub struct SsdWatchApp {
    pub state: AppState,
    pub active_tab: NavTab,
    pub sidebar_collapsed: bool,
    pub time_filter: TimeFilter,
    pub process_filter: String,
    pub editing_drive_id: Option<String>,
    pub editing_nickname_buf: String,
    pub temp_theme_mode: ThemeMode,
    pub temp_alert_threshold: f64,
    pub temp_start_with_windows: bool,
    pub autostart_system_configured: bool,
    pub temp_custom_smartctl_path: String,
    pub temp_verbose_logging: bool,
    pub temp_drive_nicknames: std::collections::HashMap<String, String>,
    pub temp_drive_enabled: std::collections::HashMap<String, bool>,
    pub confirm_reset_history: bool,
    pub settings_status_msg: Option<(String, bool)>,
    pub csv_status_msg: Option<(String, bool)>,
    pub raw_output_expanded: bool,
    pub gauge_anim_start: Option<Instant>,
    pub prev_anim_key: Option<(Option<String>, u8)>,
    pub shimmer_active: bool,
    pub last_tray_wear: Option<Option<u8>>,
    pub last_tray_key: Option<(Option<u8>, u64, u8)>,
    pub what_if_cut_pct: f64,
    pub selected_day: Option<chrono::NaiveDate>,
    pub selected_day_detail: Option<crate::db::DayDetail>,
    pub temp_range_days: u32,
    pub include_serial_in_report: bool,
    pub alerts_severity_filter: Option<String>,
    pub health_details: Option<crate::smart_health::DeviceHealthDetails>,
    pub health_details_device: Option<String>,
    pub health_details_loading: bool,
    pub selftest_message: Option<String>,
    pub advisor_findings: Option<Vec<crate::advisor::AdvisorFinding>>,
    pub temp_spike_threshold_gb: f64,
    pub temp_spike_cooldown_mins: u32,
    pub temp_temp_warning_c: i64,
    pub temp_spare_warning_pct: u8,
    pub temp_retention_days: u32,
    pub temp_update_check_enabled: bool,
    pub temp_webhook_discord_url: String,
    pub temp_webhook_telegram_token: String,
    pub temp_webhook_telegram_chat_id: String,
    pub temp_webhook_spikes: bool,
    pub temp_webhook_health: bool,
    pub temp_webhook_daily_summary: bool,
    pub webhook_test_status: Option<(String, bool)>,
    pub backup_status_msg: Option<(String, bool)>,
    pub accuracy_target_drive_id: Option<String>,
    pub accuracy_size_gb: f64,
    pub accuracy_confirm_open: bool,
    pub accuracy_running: bool,
    pub accuracy_result: Option<Result<crate::accuracy_check::AccuracyCheckResult, String>>,
    pub accuracy_rx:
        Option<std::sync::mpsc::Receiver<Result<crate::accuracy_check::AccuracyCheckResult, String>>>,
    pub _tray: Option<tray_icon::TrayIcon>,
    pub _show_id: Option<tray_icon::menu::MenuId>,
    pub _quit_id: Option<tray_icon::menu::MenuId>,
    last_visible: bool,
}

impl SsdWatchApp {
    pub fn new(state: AppState) -> Self {
        let (threshold, _start_with_win, custom_path, verbose_logging, theme_mode, s_copy, initial_visible) =
            if let Ok(s) = state.lock() {
                (
                    s.settings.alert_threshold_gb,
                    s.settings.start_with_windows,
                    s.settings.custom_smartctl_path.clone().unwrap_or_default(),
                    s.settings.verbose_logging,
                    s.settings.theme_mode,
                    s.settings.clone(),
                    s.show_window,
                )
            } else {
                let d = Settings::default();
                (d.alert_threshold_gb, false, String::new(), false, ThemeMode::default(), d, true)
            };

        // Query actual system state from Windows Task Scheduler rather than solely trusting JSON
        #[cfg(not(test))]
        let system_autostart = crate::autostart::is_enabled();
        #[cfg(test)]
        let system_autostart = _start_with_win;

        // Keep settings synchronized if they differ from the actual system state
        if let Ok(mut s) = state.lock()
            && s.settings.start_with_windows != system_autostart
        {
            s.settings.start_with_windows = system_autostart;
        }

        Self {
            state,
            active_tab: NavTab::Dashboard,
            sidebar_collapsed: false,
            time_filter: TimeFilter::Today,
            process_filter: String::new(),
            editing_drive_id: None,
            editing_nickname_buf: String::new(),
            temp_theme_mode: theme_mode,
            temp_alert_threshold: threshold,
            temp_start_with_windows: system_autostart,
            autostart_system_configured: system_autostart,
            temp_custom_smartctl_path: custom_path,
            temp_verbose_logging: verbose_logging,
            temp_drive_nicknames: std::collections::HashMap::new(),
            temp_drive_enabled: std::collections::HashMap::new(),
            confirm_reset_history: false,
            settings_status_msg: None,
            csv_status_msg: None,
            raw_output_expanded: false,
            gauge_anim_start: None,
            prev_anim_key: None,
            shimmer_active: false,
            last_tray_wear: None,
            last_tray_key: None,
            what_if_cut_pct: 0.0,
            selected_day: None,
            selected_day_detail: None,
            temp_range_days: 7,
            include_serial_in_report: false,
            alerts_severity_filter: None,
            health_details: None,
            health_details_device: None,
            health_details_loading: false,
            selftest_message: None,
            advisor_findings: None,
            temp_spike_threshold_gb: s_copy.spike_alert_threshold_gb,
            temp_spike_cooldown_mins: s_copy.spike_alert_cooldown_mins,
            temp_temp_warning_c: s_copy.temp_warning_c,
            temp_spare_warning_pct: s_copy.spare_warning_pct,
            temp_retention_days: s_copy.retention_days,
            temp_update_check_enabled: s_copy.update_check_enabled,
            temp_webhook_discord_url: s_copy.webhook_discord_url.unwrap_or_default(),
            temp_webhook_telegram_token: s_copy.webhook_telegram_token.unwrap_or_default(),
            temp_webhook_telegram_chat_id: s_copy.webhook_telegram_chat_id.unwrap_or_default(),
            temp_webhook_spikes: s_copy.webhook_spikes,
            temp_webhook_health: s_copy.webhook_health,
            temp_webhook_daily_summary: s_copy.webhook_daily_summary,
            webhook_test_status: None,
            backup_status_msg: None,
            accuracy_target_drive_id: None,
            accuracy_size_gb: crate::accuracy_check::DEFAULT_TEST_SIZE_GB,
            accuracy_confirm_open: false,
            accuracy_running: false,
            accuracy_result: None,
            accuracy_rx: None,
            _tray: None,
            _show_id: None,
            _quit_id: None,
            last_visible: initial_visible,
        }
    }

    /// Synchronizes the in-memory autostart toggle and status indicator with Windows Task Scheduler.
    pub fn sync_autostart_with_system(&mut self) {
        #[cfg(not(test))]
        let is_sys = crate::autostart::is_enabled();
        #[cfg(test)]
        let is_sys = self.autostart_system_configured;

        self.temp_start_with_windows = is_sys;
        self.autostart_system_configured = is_sys;
        if let Ok(mut s) = self.state.lock() {
            s.settings.start_with_windows = is_sys;
        }
    }

    /// Opens a file dialog allowing the user to select smartctl.exe, saving the choice to settings.
    pub fn browse_for_smartctl(&mut self) {
        if let Some(file_path) = rfd::FileDialog::new()
            .add_filter("smartctl executable", &["exe"])
            .set_title("Locate smartctl.exe")
            .pick_file()
        {
            let path_str = file_path.to_string_lossy().to_string();
            self.temp_custom_smartctl_path = path_str.clone();
            if let Ok(mut s) = self.state.lock() {
                s.settings.custom_smartctl_path = Some(path_str.clone());
                let _ = s.settings.save();
                s.resolved_smartctl_path = Some(path_str.clone());
                s.mark_data_changed();
            }
            crate::smart::set_cached_smartctl_path(Some(file_path));
            self.trigger_refresh();
        }
    }

    pub fn set_tray(
        &mut self,
        tray: tray_icon::TrayIcon,
        show_id: tray_icon::menu::MenuId,
        quit_id: tray_icon::menu::MenuId,
    ) {
        self._tray = Some(tray);
        self._show_id = Some(show_id);
        self._quit_id = Some(quit_id);
    }

    /// Clears the cached smartctl path, re-runs candidate resolution, and refreshes metrics.
    pub fn trigger_redetect(&mut self) {
        crate::smart::clear_cached_smartctl_path();
        self.trigger_refresh();
    }

    /// Triggers an immediate rescan for connected drives.
    pub fn trigger_rescan(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.rescan_requested = true;
        }
        self.trigger_refresh();
    }

    /// Spawns an asynchronous background refresh of SMART metrics and database queries.
    pub fn trigger_refresh(&mut self) {
        let state_clone = Arc::clone(&self.state);
        std::thread::spawn(move || {
            crate::app_core::poll_smart_cycle(&state_clone);
        });
    }

    /// Builds a read-only `UiSnapshot` from `SharedState` without holding the mutex during rendering.
    fn take_snapshot(&self) -> Option<UiSnapshot> {
        let mut s = self.state.lock().ok()?;
        s.data_changed = false;
        let selected_drive = s.get_selected_drive().cloned();
        let selected_id = s.selected_drive_id.clone();
        let hourly_writes = match selected_id.as_deref() {
            Some(id) => s
                .per_drive_hourly_writes
                .get(id)
                .cloned()
                .unwrap_or_default(),
            None => s.hourly_writes.clone(),
        };
        let temperature_history = match selected_id.as_deref() {
            Some(id) => s
                .per_drive_temperature_history
                .get(id)
                .cloned()
                .unwrap_or_default(),
            None => s.temperature_history.clone(),
        };
        Some(UiSnapshot {
            detected_drives: s.detected_drives.clone(),
            selected_drive_id: selected_id,
            selected_drive,
            selected_snapshot: s.get_selected_snapshot().cloned(),
            selected_daily_writes: s.get_selected_daily_writes().to_vec(),
            selected_intervals_24h: s.get_selected_intervals_24h().to_vec(),
            per_drive_snapshots: s.per_drive_snapshots.clone(),
            per_drive_daily_writes: s.per_drive_daily_writes.clone(),
            per_drive_processes_today: s.per_drive_processes_today.clone(),
            per_drive_processes_7d: s.per_drive_processes_7d.clone(),
            per_drive_processes_30d: s.per_drive_processes_30d.clone(),
            per_drive_folders_today: s.per_drive_folders_today.clone(),
            per_drive_folders_7d: s.per_drive_folders_7d.clone(),
            per_drive_folders_30d: s.per_drive_folders_30d.clone(),
            all_processes_today: s.all_processes_today.clone(),
            all_processes_7d: s.all_processes_7d.clone(),
            all_processes_30d: s.all_processes_30d.clone(),
            all_folders_today: s.all_folders_today.clone(),
            all_folders_7d: s.all_folders_7d.clone(),
            all_folders_30d: s.all_folders_30d.clone(),
            per_drive_coverage: s.per_drive_coverage.clone(),
            per_drive_unattributed_bytes: s.per_drive_unattributed_bytes.clone(),
            per_drive_physical_etw_bytes: s.per_drive_physical_etw_bytes.clone(),
            per_drive_hourly_writes: s.per_drive_hourly_writes.clone(),
            per_drive_temperature_history: s.per_drive_temperature_history.clone(),
            smart_error: s.smart_error.clone(),
            top_today: s.top_processes_today.clone(),
            top_7d: s.top_processes_7d.clone(),
            top_30d: s.top_processes_30d.clone(),
            top_folders_today: s.top_folders_today.clone(),
            top_folders_7d: s.top_folders_7d.clone(),
            top_folders_30d: s.top_folders_30d.clone(),
            hourly_writes,
            temperature_history,
            alerts: s.alerts.clone(),
            unack_warnings: s.unack_warnings,
            unack_critical: s.unack_critical,
            write_source: s.write_source,
            etw_fallback_reason: s.etw_fallback_reason.clone(),
            etw_stalled: s.etw_stalled,
            available_update: s.available_update.clone(),
            settings: s.settings.clone(),
            autostart_status: s.autostart_status.clone(),
            resolved_smartctl_path: s.resolved_smartctl_path.clone(),
            smartctl_version: s.smartctl_version.clone(),
            active_device: s.active_device.clone(),
            last_raw_error: s.last_raw_error.clone(),
            last_raw_output: s.last_raw_output.clone(),
            initialization_error: s.initialization_error.clone(),
        })
    }
}

impl eframe::App for SsdWatchApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Drain any pending tray events during UI rendering
        if let (Some(show_id), Some(quit_id)) = (&self._show_id, &self._quit_id) {
            let show = crate::app_core::handle_tray_events(&self.state, show_id, quit_id);
            if show {
                self.last_visible = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }

        // Check background accuracy-check completion without blocking the UI thread
        if let Some(rx) = &self.accuracy_rx
            && let Ok(result) = rx.try_recv()
        {
            self.accuracy_result = Some(result);
            self.accuracy_running = false;
            self.accuracy_rx = None;
            ui.ctx().request_repaint();
        }

        // Check if an exit was requested
        if let Ok(s) = self.state.lock()
            && s.should_quit
        {
            crate::app_core::take_exit_snapshot(&self.state);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            std::process::exit(0);
        }

        // Handle window close: cancel close and hide to system tray unless quitting
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            if let Ok(s) = self.state.lock()
                && s.should_quit
            {
                return;
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.last_visible = false;
            if let Ok(mut s) = self.state.lock() {
                s.show_window = false;
            }
        }

        // Only send ViewportCommand::Visible(true) on hidden -> visible transition
        let want_visible = self
            .state
            .lock()
            .map(|s| s.show_window)
            .unwrap_or(self.last_visible);
        if want_visible != self.last_visible {
            if want_visible {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            self.last_visible = want_visible;
        }

        let Some(snap) = self.take_snapshot() else {
            return;
        };

        let max_wear = snap
            .per_drive_snapshots
            .values()
            .map(|s| s.percent_used)
            .max();
        let today = chrono::Local::now().date_naive();
        let today_bytes: u64 = snap
            .selected_daily_writes
            .iter()
            .find(|dw| dw.date == today)
            .map(|dw| dw.total_bytes())
            .unwrap_or(0);
        let alert_level: u8 = if snap.unack_critical > 0 {
            2
        } else if snap.unack_warnings > 0 {
            1
        } else {
            0
        };
        let tray_key = (max_wear, today_bytes / 100_000_000, alert_level);
        if self.last_tray_key != Some(tray_key) {
            self.last_tray_key = Some(tray_key);
            self.last_tray_wear = Some(max_wear);
            if let Some(ref tray) = self._tray {
                if let Ok(icon) = crate::app_core::build_tray_icon_with_alert(max_wear, alert_level) {
                    let _ = tray.set_icon(Some(icon));
                }
                let tooltip = crate::app_core::format_tray_tooltip(max_wear, today_bytes);
                let _ = tray.set_tooltip(Some(tooltip));
            }
        }

        let theme = theme::apply_theme(ui.ctx(), snap.settings.theme_mode);

        // Keyboard navigation: Up/Down switches drives when no text input is focused
        if !ui.ctx().egui_wants_keyboard_input() && !snap.detected_drives.is_empty() {
            let up = ui.ctx().input(|i| i.key_pressed(egui::Key::ArrowUp));
            let down = ui.ctx().input(|i| i.key_pressed(egui::Key::ArrowDown));
            if up || down {
                let mut entries: Vec<Option<String>> = Vec::with_capacity(snap.detected_drives.len() + 1);
                entries.push(None);
                for d in &snap.detected_drives {
                    entries.push(Some(d.id.clone()));
                }
                let cur_idx = entries
                    .iter()
                    .position(|id| *id == snap.selected_drive_id)
                    .unwrap_or(0);
                let next_idx = if up {
                    if cur_idx == 0 { entries.len() - 1 } else { cur_idx - 1 }
                } else {
                    (cur_idx + 1) % entries.len()
                };
                if let Ok(mut s) = self.state.lock() {
                    s.selected_drive_id = entries[next_idx].clone();
                    s.mark_data_changed();
                }
            }
        }

        let sidebar_panel = if self.sidebar_collapsed {
            egui::Panel::left("estus_sidebar")
                .exact_size(56.0)
                .resizable(false)
        } else {
            egui::Panel::left("estus_sidebar")
                .default_size(240.0)
                .min_size(200.0)
                .max_size(320.0)
                .resizable(true)
        };
        sidebar_panel
            .frame(
                egui::Frame::new()
                    .fill(theme.bg_sidebar)
                    .stroke(egui::Stroke::new(1.0, theme.border_subtle))
                    .inner_margin(egui::Margin::same(theme::SPACE_SM as i8)),
            )
            .show(ui, |ui| {
                sidebar::render(ui, &theme, self, &snap);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme.bg_base)
                    .inner_margin(egui::Margin::same(SPACE_XL as i8)),
            )
            .show(ui, |ui| {
                onboarding::render_banner(ui, &theme, self, &snap);
                match self.active_tab {
                    NavTab::Dashboard => dashboard::render(ui, &theme, self, &snap),
                    NavTab::Processes => processes::render(ui, &theme, self, &snap),
                    NavTab::Health => health::render(ui, &theme, self, &snap),
                    NavTab::Advisor => advisor::render(ui, &theme, self, &snap),
                    NavTab::Alerts => alerts::render(ui, &theme, self, &snap),
                    NavTab::Settings => settings::render(ui, &theme, self, &snap),
                    NavTab::Diagnostics => diagnostics::render(ui, &theme, self, &snap),
                }
            });

        // Idle-CPU repaint contract: only request repaint while an active animation is running.
        let gauge_animating = self
            .gauge_anim_start
            .is_some_and(|start| start.elapsed().as_secs_f32() < 0.45);
        if gauge_animating || self.shimmer_active {
            ui.ctx().request_repaint();
        } else if self.accuracy_running {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        } else if self.active_tab == NavTab::Diagnostics {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_core::{new_app_state, Settings};

    #[test]
    fn test_format_bytes_exact_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_000), "1.0 KB");
        assert_eq!(format_bytes(1_500), "1.5 KB");
        assert_eq!(format_bytes(1_000_000), "1.0 MB");
        assert_eq!(format_bytes(450_200_000), "450.2 MB");
        assert_eq!(format_bytes(1_000_000_000), "1.0 GB");
        assert_eq!(format_bytes(18_400_000_000), "18.4 GB");
        assert_eq!(format_bytes(1_000_000_000_000), "1.0 TB");
        assert_eq!(format_bytes(14_200_000_000_000), "14.2 TB");
        assert_eq!(format_bytes(2_500_000_000_000_000), "2.50 PB");
    }

    #[test]
    fn test_format_with_commas() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(7), "7");
        assert_eq!(format_with_commas(999), "999");
        assert_eq!(format_with_commas(1000), "1,000");
        assert_eq!(format_with_commas(1420), "1,420");
        assert_eq!(format_with_commas(123456), "123,456");
        assert_eq!(format_with_commas(1000000), "1,000,000");
        assert_eq!(format_with_commas(123456789), "123,456,789");
    }

    #[test]
    fn test_format_projected_lifespan() {
        assert_eq!(format_projected_lifespan(None), "Indefinite");
        assert_eq!(format_projected_lifespan(Some(0)), "0 days (Depleted)");
        assert_eq!(format_projected_lifespan(Some(1)), "1 day");
        assert_eq!(format_projected_lifespan(Some(100)), "100 days");
        assert_eq!(
            format_projected_lifespan(Some(1420)),
            "1,420 days (~3.9 years)"
        );
        assert_eq!(
            format_projected_lifespan(Some(3650)),
            "3,650 days (~10.0 years)"
        );
        assert_eq!(
            format_projected_lifespan(Some(8000)),
            "> 20 years (Healthy)"
        );
        assert_eq!(
            format_projected_lifespan(Some(15000)),
            "> 30 years (Low wear)"
        );
    }

    #[test]
    fn test_format_percentage() {
        assert_eq!(format_percentage(Some(0)), "0%");
        assert_eq!(format_percentage(Some(3)), "3%");
        assert_eq!(format_percentage(Some(99)), "99%");
        assert_eq!(format_percentage(Some(100)), "100%");
        assert_eq!(format_percentage(None), "N/A");
    }

    #[test]
    fn test_time_filter_display_and_default() {
        assert_eq!(TimeFilter::default(), TimeFilter::Today);
        assert_eq!(TimeFilter::Today.to_string(), "Today");
        assert_eq!(TimeFilter::SevenDays.to_string(), "7 Days");
        assert_eq!(TimeFilter::ThirtyDays.to_string(), "30 Days");
    }

    #[test]
    fn test_nav_tab_display_and_default() {
        assert_eq!(NavTab::default(), NavTab::Dashboard);
        assert_eq!(NavTab::Dashboard.to_string(), "Dashboard");
        assert_eq!(NavTab::Processes.to_string(), "Processes");
        assert_eq!(NavTab::Settings.to_string(), "Settings");
        assert_eq!(NavTab::Diagnostics.to_string(), "Diagnostics");
    }

    #[test]
    fn test_ssd_watch_app_creation() {
        let settings = Settings {
            alert_threshold_gb: 75.0,
            start_with_windows: true,
            last_notified_date: None,
            custom_smartctl_path: None,
            drives: std::collections::HashMap::new(),
            verbose_logging: true,
            theme_mode: ThemeMode::Light,
            ..Default::default()
        };
        let state = new_app_state(settings);
        let app = SsdWatchApp::new(state);

        assert_eq!(app.active_tab, NavTab::Dashboard);
        assert!(!app.sidebar_collapsed);
        assert_eq!(app.temp_theme_mode, ThemeMode::Light);
        assert_eq!(app.time_filter, TimeFilter::Today);
        assert!((app.temp_alert_threshold - 75.0).abs() < 1e-6);
        assert!(app.temp_start_with_windows);
        assert!(app.autostart_system_configured);
        assert!(app.temp_verbose_logging);
        assert_eq!(app.settings_status_msg, None);
        assert_eq!(app.csv_status_msg, None);
    }

    #[test]
    fn test_ssd_watch_app_creation_autostart_disabled() {
        let settings = Settings {
            alert_threshold_gb: 50.0,
            start_with_windows: false,
            last_notified_date: None,
            custom_smartctl_path: None,
            drives: std::collections::HashMap::new(),
            verbose_logging: false,
            theme_mode: ThemeMode::Dark,
            ..Default::default()
        };
        let state = new_app_state(settings);
        let app = SsdWatchApp::new(state);

        assert_eq!(app.time_filter, TimeFilter::Today);
        assert!((app.temp_alert_threshold - 50.0).abs() < 1e-6);
        assert!(!app.temp_start_with_windows);
        assert!(!app.autostart_system_configured);
        assert!(!app.temp_verbose_logging);
        assert_eq!(app.settings_status_msg, None);
        assert_eq!(app.csv_status_msg, None);
    }

    #[test]
    fn test_ssd_watch_app_autostart_sync() {
        let settings = Settings {
            alert_threshold_gb: 75.0,
            start_with_windows: false,
            last_notified_date: None,
            custom_smartctl_path: None,
            drives: std::collections::HashMap::new(),
            verbose_logging: false,
            theme_mode: ThemeMode::System,
            ..Default::default()
        };
        let state = new_app_state(settings);
        let mut app = SsdWatchApp::new(state);

        assert!(!app.temp_start_with_windows);
        assert!(!app.autostart_system_configured);
        assert!(!app.temp_verbose_logging);

        app.temp_start_with_windows = true;
        app.autostart_system_configured = true;
        app.temp_verbose_logging = true;
        assert!(app.temp_start_with_windows);
        assert!(app.autostart_system_configured);
        assert!(app.temp_verbose_logging);

        app.sync_autostart_with_system();
        assert_eq!(app.temp_start_with_windows, app.autostart_system_configured);
    }

    #[test]
    fn test_ssd_watch_app_confirm_reset_history_lifecycle() {
        let settings = Settings::default();
        let state = new_app_state(settings);
        let mut app = SsdWatchApp::new(state);

        assert!(!app.confirm_reset_history);
        app.confirm_reset_history = true;
        assert!(app.confirm_reset_history);

        app.confirm_reset_history = false;
        assert!(!app.confirm_reset_history);
    }

    #[test]
    fn test_format_intervals_csv_empty() {
        let csv = format_intervals_csv(&[]);
        assert_eq!(
            csv,
            "timestamp,formatted_time,raw_data_units_written,delta_gb,attribution\n"
        );
    }

    #[test]
    fn test_format_intervals_csv_populated() {
        let intervals = vec![
            crate::db::SnapshotInterval {
                timestamp: 1700000000,
                raw_data_units_written: 10000,
                delta_gb: 0.0,
                attribution: "baseline".to_string(),
            },
            crate::db::SnapshotInterval {
                timestamp: 1700000300,
                raw_data_units_written: 10500,
                delta_gb: 0.2560,
                attribution: "2026-11-24".to_string(),
            },
            crate::db::SnapshotInterval {
                timestamp: 1700002000,
                raw_data_units_written: 11000,
                delta_gb: 0.2560,
                attribution: "app not running".to_string(),
            },
        ];

        let csv = format_intervals_csv(&intervals);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(
            lines[0],
            "timestamp,formatted_time,raw_data_units_written,delta_gb,attribution"
        );

        assert!(lines[1].starts_with("1700000000,"));
        assert!(lines[1].ends_with(",10000,0.0000,baseline"));

        assert!(lines[2].starts_with("1700000300,"));
        assert!(lines[2].ends_with(",10500,0.2560,2026-11-24"));

        assert!(lines[3].starts_with("1700002000,"));
        assert!(lines[3].ends_with(",11000,0.2560,app not running"));
    }
}
