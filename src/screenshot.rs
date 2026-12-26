use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{Duration, Local, Utc};

use crate::app_core::{new_app_state, AppState, Settings};
use crate::autostart::AutostartStatus;
use crate::db::{DailyWrites, SnapshotInterval};
use crate::smart::{DriveInfo, SmartSnapshot};
use crate::theme::{self, ThemeMode};
use crate::ui::{EstusApp, NavTab};

/// Parses `--screenshot <path.png>` and optional `--tab <dashboard|processes|settings|diagnostics>`.
pub fn parse_screenshot_args(args: &[String]) -> Option<(PathBuf, NavTab)> {
    let idx = args.iter().position(|a| a == "--screenshot")?;
    let path = args.get(idx + 1).map(PathBuf::from)?;

    let tab = args
        .iter()
        .position(|a| a == "--tab")
        .and_then(|i| args.get(i + 1))
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "processes" => NavTab::Processes,
            "health" => NavTab::Health,
            "advisor" => NavTab::Advisor,
            "alerts" => NavTab::Alerts,
            "settings" => NavTab::Settings,
            "diagnostics" => NavTab::Diagnostics,
            _ => NavTab::Dashboard,
        })
        .unwrap_or(NavTab::Dashboard);

    Some((path, tab))
}

/// Builds a realistic sample `AppState` with anonymized data for `--screenshot` previews.
pub fn build_sample_state() -> AppState {
    let now = Utc::now().timestamp();
    let today = Local::now().date_naive();

    let drive1 = DriveInfo {
        id: "DEMO_NVME_001".to_string(),
        serial: "SAMPLE-SN-0001".to_string(),
        model: "NVMe SSD 980 PRO 1TB".to_string(),
        capacity_bytes: 1_000_204_886_016,
        nickname: Some("OS Drive".to_string()),
        enabled: true,
        protocol: "NVMe".to_string(),
        device_path: "/dev/nvme0".to_string(),
    };
    let drive2 = DriveInfo {
        id: "DEMO_NVME_002".to_string(),
        serial: "SAMPLE-SN-0002".to_string(),
        model: "NVMe SSD SN850X 2TB".to_string(),
        capacity_bytes: 2_000_398_934_016,
        nickname: Some("Games".to_string()),
        enabled: true,
        protocol: "NVMe".to_string(),
        device_path: "/dev/nvme1".to_string(),
    };

    let snap1 = SmartSnapshot {
        ts: now,
        data_units_written: 68_420_000, // ~35.0 TB
        data_units_read: 54_110_000,    // ~27.7 TB
        percent_used: 14,
        available_spare: 100,
        power_on_hours: 3_420,
        power_cycles: 482,
        temperature_c: Some(41),
        ..Default::default()
    };
    let snap2 = SmartSnapshot {
        ts: now,
        data_units_written: 18_600_000, // ~9.5 TB
        data_units_read: 42_900_000,    // ~22.0 TB
        percent_used: 4,
        available_spare: 100,
        power_on_hours: 1_890,
        power_cycles: 215,
        temperature_c: Some(36),
        ..Default::default()
    };

    let mut daily1 = Vec::with_capacity(30);
    let mut daily2 = Vec::with_capacity(30);
    let mut agg_daily = Vec::with_capacity(30);

    for offset in (0..30).rev() {
        let date = today - Duration::days(offset);
        let pattern1: u64 = match offset {
            0 => 42,
            1 => 68,
            2 => 25,
            3 => 112,
            5 => 54,
            8 => 79,
            12 => 31,
            15 => 95,
            20 => 48,
            24 => 63,
            _ => 22 + ((offset as u64 * 17) % 41),
        };
        let gap1: u64 = if offset == 4 {
            14_000_000_000
        } else if offset == 11 {
            8_000_000_000
        } else {
            0
        };
        let active1 = pattern1 * 1_000_000_000;
        let active2 = (8 + ((offset as u64 * 13) % 24)) * 1_000_000_000;

        daily1.push(DailyWrites {
            date,
            active_bytes: active1,
            gap_bytes: gap1,
        });
        daily2.push(DailyWrites {
            date,
            active_bytes: active2,
            gap_bytes: 0,
        });
        agg_daily.push(DailyWrites {
            date,
            active_bytes: active1 + active2,
            gap_bytes: gap1,
        });
    }

    let intervals = vec![
        SnapshotInterval {
            timestamp: now - 3600 * 6,
            raw_data_units_written: 68_390_000,
            delta_gb: 0.0,
            attribution: "baseline".to_string(),
        },
        SnapshotInterval {
            timestamp: now - 3600 * 5,
            raw_data_units_written: 68_394_200,
            delta_gb: 2.15,
            attribution: today.format("%Y-%m-%d").to_string(),
        },
        SnapshotInterval {
            timestamp: now - 3600 * 2,
            raw_data_units_written: 68_408_000,
            delta_gb: 7.07,
            attribution: "app not running".to_string(),
        },
        SnapshotInterval {
            timestamp: now - 600,
            raw_data_units_written: 68_414_500,
            delta_gb: 3.33,
            attribution: today.format("%Y-%m-%d").to_string(),
        },
        SnapshotInterval {
            timestamp: now - 300,
            raw_data_units_written: 68_417_800,
            delta_gb: 1.69,
            attribution: today.format("%Y-%m-%d").to_string(),
        },
        SnapshotInterval {
            timestamp: now,
            raw_data_units_written: 68_420_000,
            delta_gb: 1.13,
            attribution: today.format("%Y-%m-%d").to_string(),
        },
    ];

    let top_procs = vec![
        ("cargo.exe".to_string(), 14_200_000_000),
        ("chrome.exe".to_string(), 9_800_000_000),
        ("Code.exe".to_string(), 6_100_000_000),
        ("System".to_string(), 4_400_000_000),
        ("steam.exe".to_string(), 3_200_000_000),
        ("MsMpEng.exe".to_string(), 2_100_000_000),
        ("Discord.exe".to_string(), 1_450_000_000),
        ("svchost.exe".to_string(), 980_000_000),
    ];

    let settings = Settings {
        alert_threshold_gb: 100.0,
        start_with_windows: true,
        last_notified_date: None,
        custom_smartctl_path: None,
        drives: HashMap::new(),
        verbose_logging: false,
        theme_mode: ThemeMode::Dark,
        ..Default::default()
    };

    let state = new_app_state(settings);
    if let Ok(mut s) = state.lock() {
        let mut snaps = HashMap::new();
        snaps.insert(drive1.id.clone(), snap1.clone());
        snaps.insert(drive2.id.clone(), snap2);

        let mut per_daily = HashMap::new();
        per_daily.insert(drive1.id.clone(), daily1);
        per_daily.insert(drive2.id.clone(), daily2);

        let mut per_intervals = HashMap::new();
        per_intervals.insert(drive1.id.clone(), intervals.clone());

        s.detected_drives = vec![drive1.clone(), drive2];
        s.selected_drive_id = Some(drive1.id.clone());
        s.per_drive_snapshots = snaps;
        s.per_drive_daily_writes = per_daily;
        s.per_drive_intervals = per_intervals;
        s.latest_smart = Some(snap1);
        s.daily_writes = agg_daily;
        s.intervals_24h = intervals;
        s.top_processes_today = top_procs.clone();
        s.top_processes_7d = top_procs
            .iter()
            .map(|(n, b)| (n.clone(), b * 5))
            .collect();
        s.top_processes_30d = top_procs
            .iter()
            .map(|(n, b)| (n.clone(), b * 18))
            .collect();
        let sample_folders = vec![
            ("D:\\projects\\estus".to_string(), 14_200_000_000),
            ("C:\\Users\\Demo\\AppData".to_string(), 8_100_000_000),
            ("D:\\Games\\Steam".to_string(), 3_200_000_000),
        ];
        s.top_folders_today = sample_folders.clone();
        s.top_folders_7d = sample_folders.iter().map(|(f, b)| (f.clone(), b * 5)).collect();
        s.top_folders_30d = sample_folders.iter().map(|(f, b)| (f.clone(), b * 18)).collect();
        s.temperature_history = (0..24)
            .map(|h| crate::db::TemperaturePoint {
                ts: now - (23 - h) * 3600,
                temperature_c: 38 + ((h * 7) % 14),
                warning_temp_time: Some(0),
                critical_temp_time: Some(0),
            })
            .collect();
        s.hourly_writes = (0..7 * 24)
            .map(|h| crate::db::HourlyWrites {
                hour_ts: ((now / 3600) - (7 * 24 - 1 - h)) * 3600,
                bytes: ((h as u64 * 19) % 7) * 800_000_000,
            })
            .collect();
        s.alerts = vec![
            crate::db::AlertRecord {
                id: 1,
                ts: now - 1800,
                drive_id: Some(drive1.id.clone()),
                kind: "spike".to_string(),
                severity: "warning".to_string(),
                message: "12.4 GB in 10 min, mostly cargo.exe in D:\\projects\\estus".to_string(),
                acknowledged: false,
            },
            crate::db::AlertRecord {
                id: 2,
                ts: now - 86_400,
                drive_id: Some(drive1.id.clone()),
                kind: "wear".to_string(),
                severity: "info".to_string(),
                message: "OS Drive reached 10% wear.".to_string(),
                acknowledged: true,
            },
        ];
        s.unack_warnings = 1;
        s.unack_critical = 0;
        s.resolved_smartctl_path = Some("smartmontools\\bin\\smartctl.exe".to_string());
        s.smartctl_version = Some("smartctl 7.5 2025-04-30 r5714".to_string());
        s.active_device = Some("/dev/nvme0".to_string());
        s.last_raw_output = Some(
            "{\n  \"json_format_version\": [1, 0],\n  \"model_name\": \"NVMe SSD 980 PRO 1TB\",\n  \"nvme_smart_health_information_log\": {\n    \"percentage_used\": 14,\n    \"available_spare\": 100,\n    \"data_units_written\": 68420000,\n    \"power_on_hours\": 3420\n  }\n}"
                .to_string(),
        );
        s.autostart_status = AutostartStatus {
            exists: true,
            enabled: true,
            stored_exe_path: Some("C:\\Program Files\\Estus\\estus.exe".to_string()),
            stored_arguments: Some("--minimized".to_string()),
            working_directory: Some("C:\\Program Files\\Estus".to_string()),
            has_battery_restrictions: false,
            last_run_time: Some("2026-12-26 00:10:30".to_string()),
            last_result: Some("0".to_string()),
            matches_current_exe: true,
            matches_arguments: true,
            self_heal_error: None,
        };
    }

    state
}

fn save_color_image_as_png(path: &Path, image: &egui::ColorImage) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, image.width() as u32, image.height() as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;

    let mut rgba = Vec::with_capacity(image.pixels.len() * 4);
    for p in &image.pixels {
        rgba.extend_from_slice(&p.to_array());
    }
    writer.write_image_data(&rgba)?;
    Ok(())
}

struct ScreenshotApp {
    inner: EstusApp,
    output_path: PathBuf,
    frames_rendered: u32,
    screenshot_requested: bool,
}

impl eframe::App for ScreenshotApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.inner.ui(ui, frame);
        self.frames_rendered += 1;

        if !self.screenshot_requested && self.frames_rendered >= 4 {
            self.screenshot_requested = true;
            // Force gauge animation to settle before capture
            self.inner.gauge_anim_start = None;
            let out_path = self.output_path.clone();
            ui.ctx().request_screenshot(move |image| {
                match save_color_image_as_png(&out_path, &image) {
                    Ok(()) => crate::logger::log_info(&format!(
                        "Saved screenshot to {}",
                        out_path.display()
                    )),
                    Err(e) => crate::logger::log_error(&format!(
                        "Failed to save screenshot to {}: {e}",
                        out_path.display()
                    )),
                }
                std::process::exit(0);
            });
        }

        if self.frames_rendered < 10 {
            ui.ctx().request_repaint();
        }
    }
}

/// Runs Estus in headless-friendly screenshot capture mode with sample data at 1000x680.
pub fn run_screenshot(output_path: PathBuf, tab: NavTab) -> eframe::Result<()> {
    let state = build_sample_state();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Estus")
            .with_visible(true)
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Estus",
        native_options,
        Box::new(move |cc| {
            theme::configure_fonts(&cc.egui_ctx);
            let mut inner = EstusApp::new(Arc::clone(&state));
            inner.active_tab = tab;
            // Keep sample autostart state intact instead of overwriting from system Task Scheduler
            inner.autostart_system_configured = true;
            inner.temp_start_with_windows = true;
            Ok(Box::new(ScreenshotApp {
                inner,
                output_path,
                frames_rendered: 0,
                screenshot_requested: false,
            }))
        }),
    )
}
