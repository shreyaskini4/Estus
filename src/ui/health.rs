use std::sync::Mutex;

use chrono::{DateTime, Local, Utc};
use egui::{CornerRadius, FontFamily, FontId, Pos2, Sense, Stroke, StrokeKind, Ui, Vec2};
use egui_plot::{GridMark, HLine, HoverPosition, Line, LineStyle, Plot, PlotPoints};

use crate::db::TemperaturePoint;
use crate::smart::{SmartError, SmartSnapshot};
use crate::smart_health::{
    fetch_health_details, run_short_selftest, DeviceHealthDetails, NvmeErrorEntry, SelfTestState,
    SmartAttributeRow,
};
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_HERO, FONT_LABEL, FONT_METRIC, FONT_MONO, RADIUS_LG,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS,
};
use crate::ui::{format_with_commas, SsdWatchApp, UiSnapshot};

enum HealthJobResult {
    Details {
        device_path: String,
        result: Result<DeviceHealthDetails, SmartError>,
    },
    SelfTest {
        device_path: String,
        result: Result<SelfTestState, SmartError>,
    },
}

static PENDING_RESULTS: Mutex<Vec<HealthJobResult>> = Mutex::new(Vec::new());

/// Renders the Health view:
/// 1. Temperature history line chart (`24h | 7d | 30d`) with warning threshold line & thermal counters.
/// 2. Self-test controls/status and NVMe error log table.
/// 3. Full raw SMART attribute table (with snapshot fallback before full details load).
pub fn render(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    drain_pending_results(app);

    let device_path = active_device_path(snap);
    render_header(ui, theme, app, snap, device_path.as_deref());
    ui.add_space(SPACE_MD);

    egui::ScrollArea::vertical()
        .id_salt("health_view_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_temperature_section(ui, theme, app, snap);

            ui.add_space(SPACE_XL);
            render_selftest_and_errors_section(ui, theme, app, snap, device_path.as_deref());

            ui.add_space(SPACE_XL);
            render_attributes_section(ui, theme, app, snap);

            ui.add_space(SPACE_SM);
        });
}

fn drain_pending_results(app: &mut SsdWatchApp) {
    let drained: Vec<HealthJobResult> = match PENDING_RESULTS.try_lock() {
        Ok(mut guard) => std::mem::take(&mut *guard),
        Err(_) => return,
    };

    for item in drained {
        match item {
            HealthJobResult::Details {
                device_path,
                result,
            } => {
                app.health_details_loading = false;
                match result {
                    Ok(details) => {
                        let note = details.raw_error.clone();
                        app.health_details_device = Some(device_path);
                        app.health_details = Some(details);
                        if let Some(msg) = note {
                            app.selftest_message = Some(msg);
                        }
                    }
                    Err(err) => {
                        app.selftest_message = Some(format!("Failed to load details: {err}"));
                    }
                }
            }
            HealthJobResult::SelfTest {
                device_path,
                result,
            } => {
                app.health_details_loading = false;
                match result {
                    Ok(state) => {
                        let message = match &state {
                            SelfTestState::NotSupported => {
                                "Short self-test is not supported by this drive.".to_string()
                            }
                            SelfTestState::InProgress { percent_remaining } => {
                                format!("Short self-test started ({percent_remaining}% remaining).")
                            }
                            SelfTestState::CompletedPassed(detail) => {
                                format!("Self-test passed: {detail}")
                            }
                            SelfTestState::CompletedFailed(detail) => {
                                format!("Self-test failed: {detail}")
                            }
                            SelfTestState::Idle => "Self-test returned to idle.".to_string(),
                            SelfTestState::Unknown(msg) => msg.clone(),
                        };
                        app.selftest_message = Some(message);
                        let details = app.health_details.get_or_insert_with(Default::default);
                        app.health_details_device = Some(device_path);
                        details.selftest_state = Some(state);
                    }
                    Err(err) => {
                        app.selftest_message = Some(format!("Self-test failed to start: {err}"));
                    }
                }
            }
        }
    }
}

fn active_device_path(snap: &UiSnapshot) -> Option<String> {
    if let Some(drive) = &snap.selected_drive {
        let path = drive.device_path.trim();
        if !path.is_empty() {
            return Some(path.to_string());
        }
    }
    if let Some(path) = &snap.active_device {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    snap.detected_drives
        .iter()
        .find(|d| d.enabled && !d.device_path.trim().is_empty())
        .map(|d| d.device_path.clone())
}

fn spawn_fetch_details(
    ctx: egui::Context,
    device_path: String,
    custom_smartctl: Option<String>,
    app: &mut SsdWatchApp,
) {
    app.health_details_loading = true;
    app.selftest_message = Some(format!("Refreshing SMART health details for {device_path}..."));

    std::thread::spawn(move || {
        let result = fetch_health_details(&device_path, custom_smartctl.as_deref());
        if let Ok(mut guard) = PENDING_RESULTS.lock() {
            guard.push(HealthJobResult::Details {
                device_path,
                result,
            });
        }
        ctx.request_repaint();
    });
}

fn spawn_run_selftest(
    ctx: egui::Context,
    device_path: String,
    custom_smartctl: Option<String>,
    app: &mut SsdWatchApp,
) {
    app.health_details_loading = true;
    app.selftest_message = Some(format!("Starting short self-test on {device_path}..."));

    std::thread::spawn(move || {
        let result = run_short_selftest(&device_path, custom_smartctl.as_deref());
        if let Ok(mut guard) = PENDING_RESULTS.lock() {
            guard.push(HealthJobResult::SelfTest {
                device_path,
                result,
            });
        }
        ctx.request_repaint();
    });
}

fn render_header(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    device_path: Option<&str>,
) {
    let subtitle = if let Some(drive) = &snap.selected_drive {
        let label = drive
            .nickname
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&drive.model);
        let path_disp = device_path.unwrap_or("No device path");
        format!("{label}  |  {path_disp}  |  {}", drive.protocol)
    } else if let Some(path) = device_path {
        format!("Thermal history, self-tests & raw SMART telemetry  |  {path}")
    } else {
        "Thermal history, self-tests & raw SMART telemetry".to_string()
    };

    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new("Health")
                    .size(FONT_HERO)
                    .font(theme::ui_medium(FONT_HERO))
                    .color(theme.text_primary),
            );
            ui.label(
                egui::RichText::new(subtitle)
                    .size(FONT_LABEL)
                    .font(FontId::new(FONT_LABEL, FontFamily::Monospace))
                    .color(theme.text_secondary),
            );
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            let has_device = device_path.is_some();
            let busy = app.health_details_loading;

            let can_act = has_device && !busy;
            if ui
                .add_enabled_ui(can_act, |ui| {
                    theme::pill_button(ui, theme, "Run short self-test", Some(AppIcon::Flame), false)
                })
                .inner
                .clicked()
                && let Some(path) = device_path
            {
                spawn_run_selftest(
                    ui.ctx().clone(),
                    path.to_string(),
                    snap.settings.custom_smartctl_path.clone(),
                    app,
                );
            }

            if ui
                .add_enabled_ui(can_act, |ui| {
                    theme::pill_button(ui, theme, "Refresh details", Some(AppIcon::Refresh), false)
                })
                .inner
                .clicked()
                && let Some(path) = device_path
            {
                spawn_fetch_details(
                    ui.ctx().clone(),
                    path.to_string(),
                    snap.settings.custom_smartctl_path.clone(),
                    app,
                );
            }
        });
    });
}

fn render_temperature_section(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    surface_frame(ui, theme, |ui| {
        ui.horizontal_wrapped(|ui| {
            theme::section_header(
                ui,
                theme,
                "Temperature History",
                Some("Composite controller temperature over time"),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::segmented_control(
                    ui,
                    theme,
                    "health_temp_range",
                    &mut app.temp_range_days,
                    &[(1, "24h"), (7, "7d"), (30, "30d")],
                );
            });
        });

        ui.add_space(SPACE_MD);
        render_thermal_counters(ui, theme, snap);
        ui.add_space(SPACE_MD);
        render_temperature_chart(ui, theme, app.temp_range_days, snap);
    });
}

fn render_thermal_counters(ui: &mut Ui, theme: &Theme, snap: &UiSnapshot) {
    let snapshot = snap.selected_snapshot.as_ref();
    let warn_limit = snap.settings.temp_warning_c;
    let current_temp = snapshot.and_then(|s| s.temperature_c);
    let warn_time = snapshot.and_then(|s| s.warning_temp_time);
    let crit_time = snapshot.and_then(|s| s.critical_temp_time);

    let temp_str = match current_temp {
        Some(t) => format!("{t} C"),
        None => "N/A".to_string(),
    };
    let temp_color = match current_temp {
        Some(t) if t >= warn_limit => theme.health_red,
        Some(t) if t >= warn_limit.saturating_sub(5) => theme.health_amber,
        Some(_) => theme.text_primary,
        None => theme.text_muted,
    };

    let warn_color = if warn_time.unwrap_or(0) > 0 {
        theme.health_amber
    } else {
        theme.text_primary
    };
    let crit_color = if crit_time.unwrap_or(0) > 0 {
        theme.health_red
    } else {
        theme.text_primary
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_XL;
        render_metric_item(
            ui,
            theme,
            "CURRENT TEMPERATURE",
            &temp_str,
            &format!("Alert threshold: {warn_limit} C"),
            temp_color,
        );
        paint_vertical_hairline(ui, theme, 44.0);
        render_metric_item(
            ui,
            theme,
            "WARNING COMPOSITE TEMPERATURE TIME",
            &format_temp_time(warn_time),
            "Cumulative minutes at/above warning",
            warn_color,
        );
        paint_vertical_hairline(ui, theme, 44.0);
        render_metric_item(
            ui,
            theme,
            "CRITICAL COMPOSITE TEMPERATURE TIME",
            &format_temp_time(crit_time),
            "Cumulative minutes at/above critical",
            crit_color,
        );
    });
}

fn render_metric_item(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    value: &str,
    sub: &str,
    value_color: egui::Color32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(
            egui::RichText::new(label)
                .size(FONT_LABEL)
                .font(theme::ui_medium(FONT_LABEL))
                .color(theme.text_muted),
        );
        ui.label(
            egui::RichText::new(value)
                .size(FONT_METRIC)
                .font(theme::mono_medium(FONT_METRIC))
                .color(value_color),
        );
        ui.label(
            egui::RichText::new(sub)
                .size(FONT_LABEL)
                .color(theme.text_secondary),
        );
    });
}

fn render_temperature_chart(ui: &mut Ui, theme: &Theme, range_days: u32, snap: &UiSnapshot) {
    let now_ts = Utc::now().timestamp();
    let filtered = filter_temperature_points(&snap.temperature_history, range_days, now_ts);
    let warn_limit = snap.settings.temp_warning_c as f64;

    if filtered.is_empty() {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
        if ui.is_rect_visible(rect) {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(RADIUS_LG as u8),
                Stroke::new(1.0, theme.border_subtle),
                StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "No temperature samples recorded in the selected range.",
                FontId::new(FONT_BODY, FontFamily::Proportional),
                theme.text_secondary,
            );
        }
        return;
    }

    let cutoff_ts = now_ts - (range_days as i64) * 86_400;
    let first_ts = filtered.first().map(|p| p.ts).unwrap_or(cutoff_ts);
    let last_ts = filtered.last().map(|p| p.ts).unwrap_or(now_ts);
    let x_min = first_ts.min(now_ts - 3600) as f64;
    let x_max = last_ts.max(x_min as i64 + 60) as f64;

    let min_t = filtered
        .iter()
        .map(|p| p.temperature_c as f64)
        .fold(f64::INFINITY, f64::min);
    let max_t = filtered
        .iter()
        .map(|p| p.temperature_c as f64)
        .fold(f64::NEG_INFINITY, f64::max);

    let y_min = (min_t.min(20.0) - 5.0).max(0.0);
    let y_max = max_t.max(warn_limit).max(50.0) + 5.0;
    let span_y = (y_max - y_min).max(10.0);
    let grid_step_y = (span_y / 3.5).ceil().max(5.0);

    let plot_points: Vec<[f64; 2]> = filtered
        .iter()
        .map(|p| [p.ts as f64, p.temperature_c as f64])
        .collect();
    let is_short_range = range_days <= 1;

    Plot::new("estus_temperature_history_plot")
        .height(210.0)
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .show_background(false)
        .show_axes([true, true])
        .show_grid([false, true])
        .y_grid_spacer(move |_input| {
            let mut marks = Vec::new();
            let mut v = (y_min / grid_step_y).ceil() * grid_step_y;
            while v <= y_max + 0.01 && marks.len() < 5 {
                marks.push(GridMark {
                    value: v,
                    step_size: grid_step_y,
                });
                v += grid_step_y;
            }
            marks
        })
        .include_x(x_min)
        .include_x(x_max)
        .include_y(y_min)
        .include_y(y_max)
        .x_axis_formatter(move |mark: GridMark, _range| {
            let ts = mark.value.round() as i64;
            DateTime::from_timestamp(ts, 0)
                .map(|dt| {
                    let local = dt.with_timezone(&Local);
                    if is_short_range {
                        local.format("%H:%M").to_string()
                    } else {
                        local.format("%m/%d").to_string()
                    }
                })
                .unwrap_or_default()
        })
        .y_axis_formatter(|mark: GridMark, _range| format!("{:.0} C", mark.value))
        .label_formatter(move |pos: &HoverPosition<'_>| {
            let point = match pos {
                HoverPosition::NearDataPoint { position, .. } => position,
                HoverPosition::Elsewhere { position } => position,
            };
            let ts = point.x.round() as i64;
            let time_str = DateTime::from_timestamp(ts, 0)
                .map(|dt| {
                    dt.with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| ts.to_string());
            Some(format!("{time_str}\nTemperature: {:.0} C", point.y))
        })
        .show(ui, |plot_ui| {
            plot_ui.line(
                Line::new("Temperature", PlotPoints::new(plot_points))
                    .color(theme.accent)
                    .width(1.75),
            );
            plot_ui.hline(
                HLine::new("Warning threshold", warn_limit)
                    .color(theme.health_red)
                    .width(1.0)
                    .style(LineStyle::Dashed { length: 6.0 }),
            );
        });
}

fn render_selftest_and_errors_section(
    ui: &mut Ui,
    theme: &Theme,
    app: &SsdWatchApp,
    snap: &UiSnapshot,
    device_path: Option<&str>,
) {
    surface_frame(ui, theme, |ui| {
        ui.horizontal_wrapped(|ui| {
            theme::section_header(
                ui,
                theme,
                "Self-Test & Error Log",
                Some("On-demand short self-test status and NVMe error information entries"),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.health_details_loading {
                    theme::badge(ui, theme, "Working...", theme.accent_text);
                } else if let Some(state) = app
                    .health_details
                    .as_ref()
                    .and_then(|d| d.selftest_state.as_ref())
                {
                    let (label, color) = selftest_badge(theme, state);
                    theme::badge(ui, theme, &label, color);
                } else {
                    theme::badge(ui, theme, "Not queried", theme.text_muted);
                }
            });
        });

        ui.add_space(SPACE_SM);

        let status_line = match app
            .health_details
            .as_ref()
            .and_then(|d| d.selftest_state.as_ref())
        {
            Some(state) => format_selftest_state(state),
            None if device_path.is_none() => "No storage device path available.".to_string(),
            None => "Click \"Refresh details\" to query self-test status and NVMe error log."
                .to_string(),
        };

        ui.label(
            egui::RichText::new(status_line)
                .size(FONT_BODY)
                .color(theme.text_primary),
        );

        if let Some(msg) = &app.selftest_message {
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(msg)
                    .size(FONT_LABEL)
                    .font(FontId::new(FONT_LABEL, FontFamily::Monospace))
                    .color(theme.text_secondary),
            );
        }

        ui.add_space(SPACE_MD);
        paint_hairline_divider(ui, theme);
        ui.add_space(SPACE_MD);

        let entries: &[NvmeErrorEntry] = app
            .health_details
            .as_ref()
            .map(|d| d.error_log.as_slice())
            .unwrap_or(&[]);

        if entries.is_empty() {
            let count_note = snap
                .selected_snapshot
                .as_ref()
                .and_then(|s| s.error_log_entries)
                .map(|c| {
                    if c == 0 {
                        "No NVMe error log entries reported.".to_string()
                    } else {
                        format!(
                            "SMART reports {c} lifetime error log {}; click \"Refresh details\" to inspect.",
                            if c == 1 { "entry" } else { "entries" }
                        )
                    }
                })
                .unwrap_or_else(|| "No error log entries loaded.".to_string());
            ui.label(
                egui::RichText::new(count_note)
                    .size(FONT_BODY)
                    .color(theme.text_secondary),
            );
        } else {
            render_error_log_table(ui, theme, entries);
        }
    });
}

fn render_error_log_table(ui: &mut Ui, theme: &Theme, entries: &[NvmeErrorEntry]) {
    let col_widths = error_log_col_widths(ui.available_width());

    // Header row
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_SM;
        header_cell(ui, theme, "ERROR #", col_widths[0]);
        header_cell(ui, theme, "SQ", col_widths[1]);
        header_cell(ui, theme, "CMD", col_widths[2]);
        header_cell(ui, theme, "STATUS", col_widths[3]);
        header_cell(ui, theme, "LBA", col_widths[4]);
    });
    paint_hairline_divider(ui, theme);

    for entry in entries {
        let sq = entry
            .sq_id
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        let cmd = entry
            .cmd_id
            .map(|v| format!("0x{v:04x}"))
            .unwrap_or_else(|| "-".to_string());
        let lba = entry
            .lba
            .map(format_with_commas)
            .unwrap_or_else(|| "-".to_string());

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            mono_cell(ui, theme, &entry.error_count.to_string(), col_widths[0], theme.text_primary);
            mono_cell(ui, theme, &sq, col_widths[1], theme.text_secondary);
            mono_cell(ui, theme, &cmd, col_widths[2], theme.text_secondary);
            mono_cell(ui, theme, &entry.status_field, col_widths[3], theme.health_red);
            mono_cell(ui, theme, &lba, col_widths[4], theme.text_secondary);
        });
        paint_hairline_divider(ui, theme);
    }
}

fn error_log_col_widths(total_width: f32) -> [f32; 5] {
    let usable = (total_width - SPACE_SM * 4.0).max(320.0);
    let err_w = 72.0;
    let sq_w = 56.0;
    let cmd_w = 76.0;
    let lba_w = 110.0;
    let status_w = (usable - err_w - sq_w - cmd_w - lba_w).max(120.0);
    [err_w, sq_w, cmd_w, status_w, lba_w]
}

fn render_attributes_section(ui: &mut Ui, theme: &Theme, app: &SsdWatchApp, snap: &UiSnapshot) {
    let fallback_rows: Vec<SmartAttributeRow>;
    let (rows, is_fallback): (&[SmartAttributeRow], bool) = match app.health_details.as_ref() {
        Some(details) if !details.attributes.is_empty() => (details.attributes.as_slice(), false),
        _ => {
            fallback_rows = snap
                .selected_snapshot
                .as_ref()
                .map(fallback_attributes_from_snapshot)
                .unwrap_or_default();
            (fallback_rows.as_slice(), true)
        }
    };

    surface_frame(ui, theme, |ui| {
        let subtitle = if is_fallback {
            "Summary from latest cached snapshot (click \"Refresh details\" for full smartctl attributes)"
        } else {
            "Full raw SMART attributes from smartctl"
        };
        theme::section_header(ui, theme, "SMART Attributes", Some(subtitle));
        ui.add_space(SPACE_MD);

        if rows.is_empty() {
            ui.label(
                egui::RichText::new("No SMART attributes available yet.")
                    .size(FONT_BODY)
                    .color(theme.text_secondary),
            );
            return;
        }

        let usable = (ui.available_width() - SPACE_SM * 2.0).max(360.0);
        let attr_w = (usable * 0.28).clamp(150.0, 260.0);
        let raw_w = (usable * 0.20).clamp(100.0, 180.0);
        let desc_w = (usable - attr_w - raw_w).max(160.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            header_cell(ui, theme, "ATTRIBUTE", attr_w);
            header_cell(ui, theme, "RAW VALUE", raw_w);
            header_cell(ui, theme, "DESCRIPTION", desc_w);
        });
        paint_hairline_divider(ui, theme);

        for row in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_SM;
                mono_cell(ui, theme, &row.name, attr_w, theme.text_primary);
                mono_cell(ui, theme, &row.raw_value, raw_w, theme.accent_text);
                ui.allocate_ui_with_layout(
                    Vec2::new(desc_w, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&row.description)
                                    .size(FONT_LABEL)
                                    .color(theme.text_secondary),
                            )
                            .wrap(),
                        );
                    },
                );
            });
            paint_hairline_divider(ui, theme);
        }
    });
}

fn surface_frame(ui: &mut Ui, theme: &Theme, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_LG as u8))
        .inner_margin(egui::Margin::same(SPACE_LG as i8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

fn header_cell(ui: &mut Ui, theme: &Theme, text: &str, width: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 22.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(FONT_LABEL)
                    .font(theme::ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
        },
    );
}

fn mono_cell(ui: &mut Ui, theme: &Theme, text: &str, width: f32, color: egui::Color32) {
    let _ = theme;
    ui.allocate_ui_with_layout(
        Vec2::new(width, 22.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(FONT_MONO)
                        .font(FontId::new(FONT_MONO, FontFamily::Monospace))
                        .color(color),
                )
                .truncate(),
            );
        },
    );
}

fn paint_hairline_divider(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().line_segment(
            [
                Pos2::new(rect.left(), rect.center().y),
                Pos2::new(rect.right(), rect.center().y),
            ],
            Stroke::new(1.0, theme.border_subtle),
        );
    }
}

fn paint_vertical_hairline(ui: &mut Ui, theme: &Theme, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().line_segment(
            [
                Pos2::new(rect.center().x, rect.top()),
                Pos2::new(rect.center().x, rect.bottom()),
            ],
            Stroke::new(1.0, theme.border_subtle),
        );
    }
}

fn selftest_badge(theme: &Theme, state: &SelfTestState) -> (String, egui::Color32) {
    match state {
        SelfTestState::NotSupported => ("Not supported".to_string(), theme.text_muted),
        SelfTestState::Idle => ("Idle".to_string(), theme.text_secondary),
        SelfTestState::InProgress { percent_remaining } => (
            format!("{percent_remaining}% remaining"),
            theme.accent_text,
        ),
        SelfTestState::CompletedPassed(_) => ("Passed".to_string(), theme.health_green),
        SelfTestState::CompletedFailed(_) => ("Failed".to_string(), theme.health_red),
        SelfTestState::Unknown(_) => ("Unknown".to_string(), theme.text_muted),
    }
}

/// Formats a `SelfTestState` into a concise human-readable status string.
pub fn format_selftest_state(state: &SelfTestState) -> String {
    match state {
        SelfTestState::NotSupported => "Not supported by this drive".to_string(),
        SelfTestState::Idle => "Idle".to_string(),
        SelfTestState::InProgress { percent_remaining } => {
            format!("In progress: {percent_remaining}% remaining")
        }
        SelfTestState::CompletedPassed(detail) if detail.trim().is_empty() => "Passed".to_string(),
        SelfTestState::CompletedPassed(detail) => format!("Passed ({detail})"),
        SelfTestState::CompletedFailed(detail) if detail.trim().is_empty() => "Failed".to_string(),
        SelfTestState::CompletedFailed(detail) => format!("Failed ({detail})"),
        SelfTestState::Unknown(detail) => format!("Unknown ({detail})"),
    }
}

/// Formats optional cumulative temperature threshold minutes.
pub fn format_temp_time(minutes: Option<u64>) -> String {
    match minutes {
        Some(m) => format!("{} min", format_with_commas(m)),
        None => "N/A".to_string(),
    }
}

/// Filters temperature samples to those within the last `range_days` days ending at `now_ts`.
pub fn filter_temperature_points(
    points: &[TemperaturePoint],
    range_days: u32,
    now_ts: i64,
) -> Vec<TemperaturePoint> {
    let cutoff = now_ts.saturating_sub((range_days.max(1) as i64) * 86_400);
    let mut out: Vec<TemperaturePoint> = points
        .iter()
        .filter(|p| p.ts >= cutoff)
        .cloned()
        .collect();
    out.sort_by_key(|p| p.ts);
    out
}

/// Builds a summary SMART attribute list from the cached `SmartSnapshot` before full details load.
pub fn fallback_attributes_from_snapshot(snap: &SmartSnapshot) -> Vec<SmartAttributeRow> {
    let mut rows = vec![
        SmartAttributeRow {
            name: "percentage_used".to_string(),
            raw_value: format!("{}%", snap.percent_used),
            description: "Vendor estimate of drive endurance consumed.".to_string(),
        },
        SmartAttributeRow {
            name: "available_spare".to_string(),
            raw_value: format!("{}%", snap.available_spare),
            description: "Normalized percentage of remaining spare capacity.".to_string(),
        },
        SmartAttributeRow {
            name: "data_units_written".to_string(),
            raw_value: format_with_commas(snap.data_units_written),
            description: "Total data written in 512,000-byte units.".to_string(),
        },
        SmartAttributeRow {
            name: "data_units_read".to_string(),
            raw_value: format_with_commas(snap.data_units_read),
            description: "Total data read in 512,000-byte units.".to_string(),
        },
        SmartAttributeRow {
            name: "power_on_hours".to_string(),
            raw_value: format_with_commas(snap.power_on_hours),
            description: "Total hours the drive has been powered on.".to_string(),
        },
        SmartAttributeRow {
            name: "power_cycles".to_string(),
            raw_value: format_with_commas(snap.power_cycles),
            description: "Total number of power-on cycles.".to_string(),
        },
    ];

    if let Some(temp) = snap.temperature_c {
        rows.push(SmartAttributeRow {
            name: "temperature".to_string(),
            raw_value: format!("{temp} C"),
            description: "Composite controller/drive temperature in degrees Celsius.".to_string(),
        });
    }
    if let Some(wt) = snap.warning_temp_time {
        rows.push(SmartAttributeRow {
            name: "warning_temp_time".to_string(),
            raw_value: format!("{wt} min"),
            description: "Time spent at or above the warning temperature threshold.".to_string(),
        });
    }
    if let Some(ct) = snap.critical_temp_time {
        rows.push(SmartAttributeRow {
            name: "critical_temp_time".to_string(),
            raw_value: format!("{ct} min"),
            description: "Time spent at or above the critical temperature threshold.".to_string(),
        });
    }
    if let Some(me) = snap.media_errors {
        rows.push(SmartAttributeRow {
            name: "media_errors".to_string(),
            raw_value: format_with_commas(me),
            description: "Unrecovered data integrity or media errors detected.".to_string(),
        });
    }
    if let Some(us) = snap.unsafe_shutdowns {
        rows.push(SmartAttributeRow {
            name: "unsafe_shutdowns".to_string(),
            raw_value: format_with_commas(us),
            description: "Power losses without a normal shutdown notification.".to_string(),
        });
    }
    if let Some(cw) = snap.critical_warning {
        rows.push(SmartAttributeRow {
            name: "critical_warning".to_string(),
            raw_value: format!("0x{cw:02x}"),
            description: "Bitmask of critical health warnings (0 means healthy).".to_string(),
        });
    }
    if let Some(el) = snap.error_log_entries {
        rows.push(SmartAttributeRow {
            name: "num_err_log_entries".to_string(),
            raw_value: format_with_commas(el),
            description: "Total lifetime error information log entries recorded.".to_string(),
        });
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_temperature_points_by_range() {
        let now = 10_000_000;
        let pts = vec![
            TemperaturePoint {
                ts: now - 35 * 86_400,
                temperature_c: 30,
                warning_temp_time: None,
                critical_temp_time: None,
            },
            TemperaturePoint {
                ts: now - 10 * 86_400,
                temperature_c: 35,
                warning_temp_time: None,
                critical_temp_time: None,
            },
            TemperaturePoint {
                ts: now - 3 * 86_400,
                temperature_c: 40,
                warning_temp_time: None,
                critical_temp_time: None,
            },
            TemperaturePoint {
                ts: now - 3_600,
                temperature_c: 44,
                warning_temp_time: None,
                critical_temp_time: None,
            },
        ];

        assert_eq!(filter_temperature_points(&pts, 1, now).len(), 1);
        assert_eq!(filter_temperature_points(&pts, 7, now).len(), 2);
        assert_eq!(filter_temperature_points(&pts, 30, now).len(), 3);
    }

    #[test]
    fn test_format_selftest_state_variants() {
        assert_eq!(
            format_selftest_state(&SelfTestState::NotSupported),
            "Not supported by this drive"
        );
        assert_eq!(format_selftest_state(&SelfTestState::Idle), "Idle");
        assert_eq!(
            format_selftest_state(&SelfTestState::InProgress {
                percent_remaining: 42
            }),
            "In progress: 42% remaining"
        );
        assert_eq!(
            format_selftest_state(&SelfTestState::CompletedPassed("".to_string())),
            "Passed"
        );
        assert_eq!(
            format_selftest_state(&SelfTestState::CompletedFailed("read error".to_string())),
            "Failed (read error)"
        );
    }

    #[test]
    fn test_format_temp_time() {
        assert_eq!(format_temp_time(None), "N/A");
        assert_eq!(format_temp_time(Some(0)), "0 min");
        assert_eq!(format_temp_time(Some(1245)), "1,245 min");
    }

    #[test]
    fn test_fallback_attributes_from_snapshot() {
        let snap = SmartSnapshot {
            ts: 1_700_000_000,
            data_units_written: 1000,
            data_units_read: 2000,
            percent_used: 4,
            available_spare: 100,
            power_on_hours: 120,
            power_cycles: 15,
            temperature_c: Some(39),
            warning_temp_time: Some(5),
            critical_temp_time: Some(0),
            media_errors: Some(0),
            unsafe_shutdowns: Some(1),
            critical_warning: Some(0),
            error_log_entries: Some(2),
        };

        let rows = fallback_attributes_from_snapshot(&snap);
        assert_eq!(rows.len(), 13);
        assert!(rows.iter().any(|r| r.name == "temperature" && r.raw_value == "39 C"));
        assert!(rows
            .iter()
            .any(|r| r.name == "warning_temp_time" && r.raw_value == "5 min"));
    }
}
