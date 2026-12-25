use std::collections::HashMap;
use std::time::Instant;

use chrono::{DateTime, Duration, Local, NaiveDate, Timelike};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use egui_plot::{Bar, BarChart, GridInput, GridMark, HLine, HoverPosition, LineStyle, Plot};

use crate::analytics::{is_daily_threshold_exceeded, writes_per_power_on_hour_gb, BYTES_PER_GB};
use crate::db::{DailyWrites, DayDetail, HourlyWrites};
use crate::projection::{avg_14d_daily_bytes, project_lifespan, MAX_WHAT_IF_CUT_PCT};
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_HERO, FONT_LABEL, FONT_MONO, RADIUS_MD,
    RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS,
};
use crate::ui::{format_bytes, format_with_commas, SsdWatchApp, UiSnapshot};

const GAUGE_ANIM_DURATION_SECS: f32 = 0.45;
const CHART_DAYS: usize = 30;
const HEATMAP_MAX_DAYS: usize = 14;
const HEATMAP_MIN_DAYS: usize = 7;

/// Renders the main Dashboard detail pane:
/// header, segmented life bar, open key-figures strip, What-If projection slider,
/// flat `egui_plot` 30-day bar chart with click-to-drill-down Day Detail,
/// flat "When" heatmap, and embedded compact process table.
pub fn render(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    render_header(ui, theme, app, snap);
    ui.add_space(SPACE_MD);

    if snap.detected_drives.is_empty() {
        if snap.smart_error.is_some() {
            super::onboarding::render_empty_state(ui, theme, app, snap);
        } else {
            super::onboarding::render_skeleton(ui, theme, app);
        }
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("dashboard_detail_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let anim_fraction = compute_life_bar_animation(app, snap, ui.ctx());
            super::widgets::segmented_life_bar(
                ui,
                theme,
                snap.selected_snapshot.as_ref().map(|s| s.percent_used),
                anim_fraction,
            );

            ui.add_space(SPACE_XL);
            render_key_figures_strip(ui, theme, app, snap);

            ui.add_space(SPACE_LG);
            paint_hairline_divider(ui, theme);
            ui.add_space(SPACE_LG);

            render_daily_writes_chart(ui, theme, app, snap);

            let mut close_detail = false;
            if let Some(detail) = app.selected_day_detail.as_ref() {
                ui.add_space(SPACE_MD);
                close_detail = render_day_detail_panel(ui, theme, detail);
            }
            if close_detail {
                app.selected_day = None;
                app.selected_day_detail = None;
            }

            ui.add_space(SPACE_LG);
            paint_hairline_divider(ui, theme);
            ui.add_space(SPACE_LG);

            render_when_heatmap(ui, theme, snap);

            ui.add_space(SPACE_LG);
            paint_hairline_divider(ui, theme);
            ui.add_space(SPACE_LG);

            super::processes::render_embedded(ui, theme, app, snap, Some(8));
            ui.add_space(SPACE_SM);
        });
}

fn compute_life_bar_animation(
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    ctx: &egui::Context,
) -> f32 {
    let wear_pct = snap
        .selected_snapshot
        .as_ref()
        .map(|s| s.percent_used)
        .unwrap_or(0);
    let anim_key = (snap.selected_drive_id.clone(), wear_pct);
    if app.prev_anim_key.as_ref() != Some(&anim_key) {
        app.prev_anim_key = Some(anim_key);
        app.gauge_anim_start = Some(Instant::now());
    }

    let t = app
        .gauge_anim_start
        .map_or(1.0, |s| (s.elapsed().as_secs_f32() / GAUGE_ANIM_DURATION_SECS).clamp(0.0, 1.0));
    if t < 1.0 {
        ctx.request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

fn render_header(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let (title, subtitle, icon) = if let Some(drive) = &snap.selected_drive {
        let name = drive
            .nickname
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&drive.model)
            .to_string();
        let sub = format!(
            "{}  |  S/N: {}  |  {}  |  {}",
            drive.model,
            drive.serial,
            format_bytes(drive.capacity_bytes),
            drive.protocol
        );
        let ic = if drive.protocol.eq_ignore_ascii_case("nvme") {
            AppIcon::DriveNvme
        } else {
            AppIcon::DriveSata
        };
        (name, sub, ic)
    } else {
        let enabled_drives: Vec<_> = snap.detected_drives.iter().filter(|d| d.enabled).collect();
        let total_cap: u64 = enabled_drives.iter().map(|d| d.capacity_bytes).sum();
        let sub = if enabled_drives.is_empty() {
            "Scanning connected storage devices...".to_string()
        } else {
            format!(
                "{} monitored {}  |  Total capacity: {}",
                enabled_drives.len(),
                if enabled_drives.len() == 1 {
                    "drive"
                } else {
                    "drives"
                },
                format_bytes(total_cap)
            )
        };
        ("All Drives".to_string(), sub, AppIcon::DriveAll)
    };

    ui.horizontal_wrapped(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        theme::paint_icon(ui.painter(), icon_rect, icon, theme.accent_text);
        ui.add_space(SPACE_SM);

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new(&title)
                    .size(FONT_HERO)
                    .font(theme::ui_medium(FONT_HERO))
                    .color(theme.text_primary),
            );
            ui.label(
                egui::RichText::new(&subtitle)
                    .size(FONT_MONO)
                    .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                    .color(theme.text_secondary),
            );
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::pill_button(ui, theme, "Refresh", Some(AppIcon::Refresh), false).clicked() {
                app.trigger_refresh();
            }
            ui.add_space(SPACE_XS);
            if theme::pill_button(ui, theme, "Export CSV", Some(AppIcon::Export), false).clicked() {
                export_daily_writes_csv(app, snap);
            }
            ui.add_space(SPACE_XS);
            if !snap.detected_drives.is_empty()
                && theme::pill_button(ui, theme, "Report card", Some(AppIcon::Dashboard), false)
                    .clicked()
            {
                export_report_card(app, snap);
            }
            ui.add_space(SPACE_SM);
            ui.checkbox(
                &mut app.include_serial_in_report,
                egui::RichText::new("Include serial")
                    .size(FONT_LABEL)
                    .color(theme.text_secondary),
            );
        });
    });

    if let Some((msg, is_error)) = &app.csv_status_msg {
        ui.add_space(SPACE_XS);
        let color = if *is_error {
            theme.health_red
        } else {
            theme.health_green
        };
        ui.label(
            egui::RichText::new(msg)
                .size(FONT_LABEL)
                .color(color),
        );
    }
}

fn render_key_figures_strip(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let snapshot = snap.selected_snapshot.as_ref();
    let has_snapshot = snapshot.is_some();
    let wear_pct = snapshot.map(|s| s.percent_used).unwrap_or(0);
    let total_written = snapshot.map(|s| s.host_bytes_written()).unwrap_or(0);
    let total_read = snapshot.map(|s| s.host_bytes_read()).unwrap_or(0);
    let avail_spare = snapshot.map(|s| s.available_spare);
    let power_on_hours = snapshot.map(|s| s.power_on_hours).unwrap_or(0);
    let power_cycles = snapshot.map(|s| s.power_cycles).unwrap_or(0);

    let today = Local::now().date_naive();
    let today_dw = snap
        .selected_daily_writes
        .iter()
        .find(|dw| dw.date == today)
        .copied()
        .unwrap_or_default();
    let today_bytes = today_dw.total_bytes();
    let threshold_gb = snap.settings.alert_threshold_gb;
    let exceeded = is_daily_threshold_exceeded(today_bytes, threshold_gb);

    let avg_14d_bytes = avg_14d_daily_bytes(&snap.selected_daily_writes);
    let proj = project_lifespan(
        wear_pct,
        total_written,
        avg_14d_bytes,
        app.what_if_cut_pct,
        today,
    );

    let enabled_count = snap.detected_drives.iter().filter(|d| d.enabled).count();
    let is_all_drives = snap.selected_drive_id.is_none();

    let pct_val = if has_snapshot {
        format!("{wear_pct}%")
    } else {
        "N/A".to_string()
    };
    let pct_color = if !has_snapshot {
        theme.text_muted
    } else if wear_pct >= 50 {
        theme.health_color(wear_pct)
    } else {
        theme.text_primary
    };
    let pct_sub = if !has_snapshot {
        Some("Awaiting SMART".to_string())
    } else if is_all_drives {
        Some(format!(
            "Max across {enabled_count} {}",
            if enabled_count == 1 { "drive" } else { "drives" }
        ))
    } else {
        Some(format!("{}% remaining", 100u8.saturating_sub(wear_pct)))
    };

    let writes_val = if has_snapshot {
        format_bytes(total_written)
    } else {
        "N/A".to_string()
    };
    let writes_sub = if is_all_drives {
        Some(format!(
            "{enabled_count} {}  |  Read: {}",
            if enabled_count == 1 { "drive" } else { "drives" },
            format_bytes(total_read)
        ))
    } else {
        Some(format!("Read: {}", format_bytes(total_read)))
    };

    let today_val = format_bytes(today_bytes);
    let today_sub = if today_dw.gap_bytes > 0 {
        Some(format!(
            "Active {} / Offline {}",
            format_bytes(today_dw.active_bytes),
            format_bytes(today_dw.gap_bytes)
        ))
    } else if threshold_gb > 0.0 {
        Some(format!("of {:.0} GB limit", threshold_gb))
    } else {
        Some("Active / Offline".to_string())
    };
    let today_color = if exceeded {
        theme.health_red
    } else {
        theme.accent_text
    };

    let lifespan_val = if !has_snapshot {
        "Unavailable".to_string()
    } else if let Some(days) = proj.days_left {
        if days == 0 {
            "Reached 100%".to_string()
        } else if proj.projected_date.is_none() {
            "> 30 years".to_string()
        } else {
            format!("~{} d", format_with_commas(days))
        }
    } else {
        "Indefinite".to_string()
    };
    let lifespan_color = if !has_snapshot {
        theme.text_muted
    } else if proj.days_left == Some(0) || wear_pct >= 80 {
        theme.health_red
    } else {
        theme.text_primary
    };
    let lifespan_sub = if has_snapshot {
        match proj.projected_date {
            Some(date) if proj.days_left != Some(0) => {
                Some(format!("reaches 100% around {}", date.format("%B %Y")))
            }
            _ => Some(format!(
                "14d avg: {:.1} GB/day",
                proj.effective_daily_bytes as f64 / BYTES_PER_GB
            )),
        }
    } else {
        None
    };

    let figures = [
        ("PERCENTAGE USED", pct_val, pct_sub, pct_color),
        ("TOTAL HOST WRITES", writes_val, writes_sub, theme.text_primary),
        ("WRITTEN TODAY", today_val, today_sub, today_color),
        ("PROJECTED LIFESPAN", lifespan_val, lifespan_sub, lifespan_color),
    ];

    super::widgets::key_figures_row(ui, theme, &figures);

    ui.add_space(SPACE_SM);
    paint_hairline_divider(ui, theme);
    ui.add_space(SPACE_XS);

    let writes_per_hr = writes_per_power_on_hour_gb(total_written, power_on_hours);
    let spare_text = avail_spare
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "N/A".to_string());
    let hours_text = if has_snapshot {
        format!("{} h", format_with_commas(power_on_hours))
    } else {
        "N/A".to_string()
    };
    let cycles_text = if has_snapshot {
        format_with_commas(power_cycles)
    } else {
        "N/A".to_string()
    };
    let rate_text = if has_snapshot {
        format!("{writes_per_hr:.2} GB")
    } else {
        "N/A".to_string()
    };

    let meta_line = format!(
        "AVAILABLE SPARE: {spare_text}  |  POWER-ON: {hours_text}  |  POWER CYCLES: {cycles_text}  |  WRITES/HR: {rate_text}"
    );
    ui.label(
        egui::RichText::new(meta_line)
            .size(FONT_MONO)
            .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
            .color(theme.text_secondary),
    );

    if has_snapshot {
        ui.add_space(SPACE_SM);
        render_what_if_bar(ui, theme, app, &proj);
    }
}

fn render_what_if_bar(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    proj: &crate::projection::LifespanProjection,
) {
    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::symmetric(SPACE_MD as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_SM;
                ui.label(
                    egui::RichText::new(format!(
                        "What if I cut writes by {:.0}%",
                        app.what_if_cut_pct
                    ))
                    .size(FONT_BODY)
                    .font(theme::ui_medium(FONT_BODY))
                    .color(theme.text_primary),
                );
                ui.add(
                    egui::Slider::new(&mut app.what_if_cut_pct, 0.0..=MAX_WHAT_IF_CUT_PCT)
                        .step_by(5.0)
                        .show_value(false),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{:.1} GB/day",
                        proj.effective_daily_bytes as f64 / BYTES_PER_GB
                    ))
                    .size(FONT_MONO)
                    .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                    .color(theme.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(&proj.label)
                            .size(FONT_MONO)
                            .font(theme::mono_medium(FONT_MONO))
                            .color(if app.what_if_cut_pct > 0.0 {
                                theme.accent_text
                            } else {
                                theme.text_primary
                            }),
                    );
                });
            });
        });
}

fn render_daily_writes_chart(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let today = Local::now().date_naive();
    let series = build_30_day_series(&snap.selected_daily_writes, today);
    let threshold_gb = snap.settings.alert_threshold_gb;

    let prior_color = theme.text_muted.gamma_multiply(0.55);
    let today_color = theme.accent;
    let gap_stroke = Stroke::new(1.0, theme.health_amber);
    let gap_fill = Color32::from_rgba_unmultiplied(
        theme.bg_base.r(),
        theme.bg_base.g(),
        theme.bg_base.b(),
        140,
    );

    ui.horizontal_wrapped(|ui| {
        theme::section_header(
            ui,
            theme,
            "30-Day Host Writes",
            Some("Click a bar for day breakdown"),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if threshold_gb > 0.0 {
                paint_legend_item(ui, theme, "Alert limit", theme.health_red, None, true);
                ui.add_space(SPACE_MD);
            }
            paint_legend_item(
                ui,
                theme,
                "Offline gap",
                gap_fill,
                Some(gap_stroke),
                false,
            );
            ui.add_space(SPACE_MD);
            paint_legend_item(ui, theme, "Prior days", prior_color, None, false);
            ui.add_space(SPACE_MD);
            paint_legend_item(ui, theme, "Today", today_color, None, false);
        });
    });

    ui.add_space(SPACE_SM);

    let data_max_gb = series
        .iter()
        .map(|d| d.total_bytes() as f64 / BYTES_PER_GB)
        .fold(0.0_f64, f64::max);

    let raw_max = data_max_gb.max(threshold_gb) * 1.15;
    let y_max = nice_axis_max(raw_max);

    let mut active_bars = Vec::with_capacity(series.len());
    let mut gap_bars = Vec::with_capacity(series.len());

    for (i, day) in series.iter().enumerate() {
        let is_today = i + 1 == series.len();
        let is_selected = app.selected_day == Some(day.date);
        let active_gb = day.active_bytes as f64 / BYTES_PER_GB;
        let gap_gb = day.gap_bytes as f64 / BYTES_PER_GB;
        let x = i as f64;

        let active_fill = if is_today { today_color } else { prior_color };
        let active_stroke = if is_selected {
            Stroke::new(1.5, theme.text_primary)
        } else {
            Stroke::NONE
        };
        let active_bar = Bar::new(x, active_gb)
            .width(0.68)
            .fill(active_fill)
            .stroke(active_stroke);
        active_bars.push(active_bar);

        if gap_gb > 0.0 {
            let gap_bar = Bar::new(x, gap_gb)
                .base_offset(active_gb)
                .width(0.68)
                .fill(gap_fill)
                .stroke(if is_selected {
                    Stroke::new(1.5, theme.text_primary)
                } else {
                    gap_stroke
                });
            gap_bars.push(gap_bar);
        }
    }

    let dates: Vec<NaiveDate> = series.iter().map(|d| d.date).collect();
    let active_gbs: Vec<f64> = series
        .iter()
        .map(|d| d.active_bytes as f64 / BYTES_PER_GB)
        .collect();
    let gap_gbs: Vec<f64> = series
        .iter()
        .map(|d| d.gap_bytes as f64 / BYTES_PER_GB)
        .collect();

    let dates_for_axis = dates.clone();
    let chart_height = 210.0;
    let tick_step = (y_max / 3.0).max(0.5);

    let plot_resp = Plot::new("estus_30d_writes_plot")
        .height(chart_height)
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .show_background(false)
        .show_axes([true, true])
        .show_grid([false, true])
        .include_x(-0.6)
        .include_x((CHART_DAYS as f64) - 0.4)
        .include_y(0.0)
        .include_y(y_max)
        .y_grid_spacer(move |_input: GridInput| {
            (0..=3)
                .map(|k| GridMark {
                    value: (k as f64) * tick_step,
                    step_size: tick_step,
                })
                .collect()
        })
        .x_axis_formatter(move |mark: GridMark, _range| {
            let idx = mark.value.round() as isize;
            if (mark.value - idx as f64).abs() > 0.05 || idx < 0 || idx >= CHART_DAYS as isize {
                return String::new();
            }
            let i = idx as usize;
            if i + 1 == CHART_DAYS {
                "Today".to_string()
            } else if i.is_multiple_of(5) {
                dates_for_axis[i].format("%m/%d").to_string()
            } else {
                String::new()
            }
        })
        .y_axis_formatter(move |mark: GridMark, _range| {
            if mark.value < 0.0 {
                String::new()
            } else if y_max >= 10.0 {
                format!("{:.0} GB", mark.value)
            } else {
                format!("{:.1} GB", mark.value)
            }
        })
        .label_formatter(move |pos: &HoverPosition<'_>| {
            let x = match pos {
                HoverPosition::NearDataPoint { position, .. } => position.x,
                HoverPosition::Elsewhere { position } => position.x,
            };
            let idx = x.round() as isize;
            if idx >= 0 && (idx as usize) < dates.len() {
                let i = idx as usize;
                let date_label = if i + 1 == dates.len() {
                    format!("Today ({})", dates[i].format("%Y-%m-%d"))
                } else {
                    dates[i].format("%Y-%m-%d").to_string()
                };
                let active = active_gbs[i];
                let gap = gap_gbs[i];
                let total = active + gap;
                Some(format!(
                    "{date_label}\nActive:      {active:.2} GB\nOffline gap: {gap:.2} GB\nTotal:       {total:.2} GB\n(Click for detail)"
                ))
            } else {
                None
            }
        })
        .show(ui, |plot_ui| {
            plot_ui.bar_chart(BarChart::new("Active", active_bars));
            if !gap_bars.is_empty() {
                plot_ui.bar_chart(BarChart::new("Offline gap", gap_bars));
            }
            if threshold_gb > 0.0 {
                plot_ui.hline(
                    HLine::new("Alert limit", threshold_gb)
                        .color(theme.health_red)
                        .width(1.0)
                        .style(LineStyle::Dashed { length: 6.0 }),
                );
            }
        });

    if plot_resp.response.clicked()
        && let Some(pointer_pos) = plot_resp.response.interact_pointer_pos()
    {
        let plot_pos = plot_resp.transform.value_from_position(pointer_pos);
        let idx = plot_pos.x.round() as isize;
        if idx >= 0 && (idx as usize) < series.len() {
            let date = series[idx as usize].date;
            app.selected_day = Some(date);
            app.selected_day_detail = crate::db::init_db()
                .ok()
                .and_then(|conn| {
                    crate::db::day_detail(&conn, snap.selected_drive_id.as_deref(), date).ok()
                });
        }
    }
}

/// Renders the flat Day Detail breakdown panel. Returns `true` when the close button is clicked.
fn render_day_detail_panel(ui: &mut Ui, theme: &Theme, detail: &DayDetail) -> bool {
    let mut should_close = false;

    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::same(SPACE_LG as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        egui::RichText::new(format!(
                            "DAY DETAIL  ·  {}",
                            detail.day.format("%A, %B %d, %Y")
                        ))
                        .size(FONT_LABEL)
                        .font(theme::ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} written", format_bytes(detail.total_bytes)))
                            .size(FONT_HEADING)
                            .font(theme::mono_medium(FONT_HEADING))
                            .color(theme.text_primary),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, theme, AppIcon::Close, "Close day detail").clicked() {
                        should_close = true;
                    }
                });
            });

            ui.add_space(SPACE_MD);

            // Flat 24-hour bar strip
            ui.label(
                egui::RichText::new("HOURLY WRITES (00–23)")
                    .size(FONT_LABEL)
                    .font(theme::ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.add_space(SPACE_XS);
            paint_hourly_bar_strip(ui, theme, &detail.hourly_writes);

            ui.add_space(SPACE_MD);
            paint_hairline_divider(ui, theme);
            ui.add_space(SPACE_MD);

            // Two-column breakdown: top processes | top folders
            let avail_w = ui.available_width().max(200.0);
            if avail_w >= 520.0 {
                let col_w = (avail_w - SPACE_LG) * 0.5;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_LG;
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            render_detail_list(
                                ui,
                                theme,
                                "TOP PROCESSES",
                                &detail.top_processes,
                                "No process writes recorded for this day.",
                            );
                        },
                    );
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            render_detail_list(
                                ui,
                                theme,
                                "TOP FOLDERS",
                                &detail.top_folders,
                                "No folder writes recorded for this day.",
                            );
                        },
                    );
                });
            } else {
                render_detail_list(
                    ui,
                    theme,
                    "TOP PROCESSES",
                    &detail.top_processes,
                    "No process writes recorded for this day.",
                );
                ui.add_space(SPACE_MD);
                render_detail_list(
                    ui,
                    theme,
                    "TOP FOLDERS",
                    &detail.top_folders,
                    "No folder writes recorded for this day.",
                );
            }
        });

    should_close
}

fn paint_hourly_bar_strip(ui: &mut Ui, theme: &Theme, hourly: &[HourlyWrites]) {
    let mut buckets = [0u64; 24];
    for hw in hourly {
        if let Some(dt) = DateTime::from_timestamp(hw.hour_ts, 0) {
            let h = dt.hour() as usize;
            if h < 24 {
                buckets[h] = buckets[h].saturating_add(hw.bytes);
            }
        }
    }
    let max_bytes = buckets.iter().copied().max().unwrap_or(0);
    let avail_w = ui.available_width().max(120.0);
    let strip_h = 40.0;
    let gap = 2.0_f32;
    let bar_w = ((avail_w - gap * 23.0) / 24.0).max(2.0);

    let (strip_rect, _resp) = ui.allocate_exact_size(Vec2::new(avail_w, strip_h), Sense::hover());
    if ui.is_rect_visible(strip_rect) {
        let painter = ui.painter();
        for (h, &bytes) in buckets.iter().enumerate() {
            let x = strip_rect.left() + h as f32 * (bar_w + gap);
            let track_rect = Rect::from_min_max(
                Pos2::new(x, strip_rect.top()),
                Pos2::new(x + bar_w, strip_rect.bottom()),
            );
            painter.rect_filled(track_rect, CornerRadius::same(1), theme.bg_elevated);
            if max_bytes > 0 && bytes > 0 {
                let frac = (bytes as f32 / max_bytes as f32).clamp(0.0, 1.0);
                let h_px = (frac * strip_h).max(2.0);
                let fill_rect = Rect::from_min_max(
                    Pos2::new(x, strip_rect.bottom() - h_px),
                    Pos2::new(x + bar_w, strip_rect.bottom()),
                );
                painter.rect_filled(fill_rect, CornerRadius::same(1), theme.accent);
            }
            let cell_resp = ui.interact(
                track_rect,
                ui.scope_id().with(("day_detail_hour", h)),
                Sense::hover(),
            );
            cell_resp.on_hover_text(format!(
                "{h:02}:00  —  {:.2} GB",
                bytes as f64 / BYTES_PER_GB
            ));
        }
    }

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("00:00")
                .size(FONT_LABEL)
                .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
                .color(theme.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new("23:00")
                    .size(FONT_LABEL)
                    .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
                    .color(theme.text_muted),
            );
        });
    });
}

fn render_detail_list(
    ui: &mut Ui,
    theme: &Theme,
    title: &str,
    items: &[(String, u64)],
    empty_msg: &str,
) {
    ui.label(
        egui::RichText::new(title)
            .size(FONT_LABEL)
            .font(theme::ui_medium(FONT_LABEL))
            .color(theme.text_muted),
    );
    ui.add_space(SPACE_XS);
    if items.is_empty() {
        ui.label(
            egui::RichText::new(empty_msg)
                .size(FONT_BODY)
                .color(theme.text_secondary),
        );
        return;
    }
    for (name, bytes) in items.iter().take(8) {
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(name)
                        .size(FONT_BODY)
                        .color(theme.text_primary),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format_bytes(*bytes))
                        .size(FONT_MONO)
                        .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                        .color(theme.text_secondary),
                );
            });
        });
    }
}

/// Renders a flat "When" heatmap (`days x 24 hours`) built from `snap.hourly_writes`.
fn render_when_heatmap(ui: &mut Ui, theme: &Theme, snap: &UiSnapshot) {
    ui.horizontal_wrapped(|ui| {
        theme::section_header(
            ui,
            theme,
            "When",
            Some("Hourly write intensity across recent days"),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new("More")
                    .size(FONT_LABEL)
                    .color(theme.text_muted),
            );
            let steps = [
                theme.accent,
                theme.accent.gamma_multiply(0.75),
                theme.accent.gamma_multiply(0.50),
                theme.accent.gamma_multiply(0.25),
                theme.bg_elevated,
            ];
            for color in steps {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(RADIUS_XS as u8), color);
            }
            ui.label(
                egui::RichText::new("Less")
                    .size(FONT_LABEL)
                    .color(theme.text_muted),
            );
        });
    });

    ui.add_space(SPACE_SM);

    let today = Local::now().date_naive();
    let mut map: HashMap<(NaiveDate, u32), u64> = HashMap::new();
    let mut earliest_date: Option<NaiveDate> = None;

    for hw in &snap.hourly_writes {
        if let Some(dt_utc) = DateTime::from_timestamp(hw.hour_ts, 0) {
            let local_dt = dt_utc.with_timezone(&Local);
            let date = local_dt.date_naive();
            let hour = local_dt.hour();
            *map.entry((date, hour)).or_insert(0) += hw.bytes;
            earliest_date = Some(match earliest_date {
                Some(prev) => prev.min(date),
                None => date,
            });
        }
    }

    let num_days = match earliest_date {
        Some(earliest) => {
            let span = (today - earliest).num_days().max(0) as usize + 1;
            span.clamp(HEATMAP_MIN_DAYS, HEATMAP_MAX_DAYS)
        }
        None => HEATMAP_MIN_DAYS,
    };

    let start_date = today - Duration::days((num_days - 1) as i64);
    let max_bytes = map.values().copied().max().unwrap_or(0);

    let label_w = 50.0_f32;
    let avail_w = ui.available_width().max(240.0);
    let gap = 2.0_f32;
    let cell_w = ((avail_w - label_w - gap * 23.0) / 24.0).max(6.0);
    let cell_h = 14.0_f32;

    // Hour axis header
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(label_w);
        for h in 0..24u32 {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(cell_w, 14.0), Sense::hover());
            if h.is_multiple_of(3) {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{h:02}"),
                    egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace),
                    theme.text_muted,
                );
            }
            if h < 23 {
                ui.add_space(gap);
            }
        }
    });

    ui.add_space(2.0);

    for d_idx in 0..num_days {
        let date = start_date + Duration::days(d_idx as i64);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let date_label = if date == today {
                "Today".to_string()
            } else {
                date.format("%m/%d").to_string()
            };
            ui.add_sized(
                [label_w, cell_h],
                egui::Label::new(
                    egui::RichText::new(date_label)
                        .size(FONT_LABEL)
                        .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
                        .color(if date == today {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        }),
                ),
            );

            for h in 0..24u32 {
                let bytes = map.get(&(date, h)).copied().unwrap_or(0);
                let fill = heatmap_cell_color(theme, bytes, max_bytes);
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(cell_w, cell_h), Sense::hover());
                if ui.is_rect_visible(rect) {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(RADIUS_XS as u8), fill);
                }
                resp.on_hover_text(format!(
                    "{} {h:02}:00  —  {:.2} GB",
                    date.format("%Y-%m-%d"),
                    bytes as f64 / BYTES_PER_GB
                ));
                if h < 23 {
                    ui.add_space(gap);
                }
            }
        });
        ui.add_space(gap);
    }
}

fn heatmap_cell_color(theme: &Theme, bytes: u64, max_bytes: u64) -> Color32 {
    if bytes == 0 || max_bytes == 0 {
        return theme.bg_elevated;
    }
    let ratio = bytes as f32 / max_bytes as f32;
    if ratio <= 0.25 {
        theme.accent.gamma_multiply(0.25)
    } else if ratio <= 0.50 {
        theme.accent.gamma_multiply(0.50)
    } else if ratio <= 0.75 {
        theme.accent.gamma_multiply(0.75)
    } else {
        theme.accent
    }
}

fn export_report_card(app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let Some(drive) = snap
        .selected_drive
        .as_ref()
        .or_else(|| snap.detected_drives.first())
    else {
        app.csv_status_msg = Some(("No drive available for report card.".to_string(), true));
        return;
    };

    let safe_name = drive
        .nickname
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&drive.model)
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>();
    let default_filename = format!("estus_report_{}.html", safe_name.to_lowercase());

    if let Some(path) = rfd::FileDialog::new()
        .add_filter("HTML files", &["html"])
        .set_file_name(&default_filename)
        .set_title("Save Drive Report Card")
        .save_file()
    {
        let html = crate::export::generate_report_card_html(
            drive,
            snap.selected_snapshot.as_ref(),
            &snap.selected_daily_writes,
            &snap.top_30d,
            app.include_serial_in_report,
        );
        match crate::export::write_text_file(&path, &html) {
            Ok(()) => {
                let _ = crate::export::open_in_default_browser(&path);
                app.csv_status_msg =
                    Some((format!("Saved report card to {}", path.display()), false));
            }
            Err(e) => {
                app.csv_status_msg =
                    Some((format!("Failed to save report card: {e}"), true));
            }
        }
    }
}

fn export_daily_writes_csv(app: &mut SsdWatchApp, snap: &UiSnapshot) {
    if let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV files", &["csv"])
        .set_file_name("estus_daily_writes.csv")
        .set_title("Export Daily Writes CSV")
        .save_file()
    {
        let csv = crate::export::format_daily_writes_csv(&snap.selected_daily_writes);
        match crate::export::write_text_file(&path, &csv) {
            Ok(()) => {
                app.csv_status_msg = Some((
                    format!(
                        "Exported {} days to {}",
                        snap.selected_daily_writes.len(),
                        path.display()
                    ),
                    false,
                ));
            }
            Err(e) => {
                app.csv_status_msg = Some((format!("Failed to export CSV: {e}"), true));
            }
        }
    }
}

fn paint_legend_item(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    color: Color32,
    border: Option<Stroke>,
    dashed: bool,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_XS;
        let (swatch, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
        if dashed {
            let y = swatch.center().y;
            ui.painter().line_segment(
                [Pos2::new(swatch.left(), y), Pos2::new(swatch.left() + 5.0, y)],
                Stroke::new(1.5, color),
            );
            ui.painter().line_segment(
                [Pos2::new(swatch.left() + 7.0, y), Pos2::new(swatch.right(), y)],
                Stroke::new(1.5, color),
            );
        } else {
            let inner = swatch.shrink(2.0);
            let radius = CornerRadius::same(RADIUS_XS as u8);
            ui.painter().rect_filled(inner, radius, color);
            if let Some(stroke) = border {
                ui.painter()
                    .rect_stroke(inner, radius, stroke, StrokeKind::Inside);
            }
        }
        ui.label(
            egui::RichText::new(label)
                .size(FONT_LABEL)
                .color(theme.text_secondary),
        );
    });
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

/// Builds a contiguous 30-day series ending on `today`, filling missing dates with zero writes.
pub fn build_30_day_series(daily_writes: &[DailyWrites], today: NaiveDate) -> Vec<DailyWrites> {
    let by_date: HashMap<NaiveDate, DailyWrites> =
        daily_writes.iter().map(|dw| (dw.date, *dw)).collect();
    let start = today - Duration::days((CHART_DAYS - 1) as i64);
    (0..CHART_DAYS)
        .map(|offset| {
            let date = start + Duration::days(offset as i64);
            by_date.get(&date).copied().unwrap_or(DailyWrites {
                date,
                active_bytes: 0,
                gap_bytes: 0,
            })
        })
        .collect()
}

/// Rounds an axis maximum up to a clean human-readable tick ceiling.
pub fn nice_axis_max(raw_max: f64) -> f64 {
    if raw_max <= 0.0 || raw_max.is_nan() {
        return 10.0;
    }
    let exp = raw_max.log10().floor();
    let base = 10.0_f64.powf(exp);
    let frac = raw_max / base;
    let nice_frac = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    (nice_frac * base).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_30_day_series_fills_gaps() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        let d_prev = today - Duration::days(3);
        let input = vec![
            DailyWrites {
                date: d_prev,
                active_bytes: 5_000_000_000,
                gap_bytes: 1_000_000_000,
            },
            DailyWrites {
                date: today,
                active_bytes: 12_000_000_000,
                gap_bytes: 0,
            },
        ];

        let series = build_30_day_series(&input, today);
        assert_eq!(series.len(), 30);
        assert_eq!(series.first().unwrap().date, today - Duration::days(29));
        assert_eq!(series.last().unwrap().date, today);
        assert_eq!(series.last().unwrap().active_bytes, 12_000_000_000);
        assert_eq!(series[26].active_bytes, 5_000_000_000);
        assert_eq!(series[26].gap_bytes, 1_000_000_000);
        assert_eq!(series[0].total_bytes(), 0);
    }

    #[test]
    fn test_nice_axis_max() {
        assert_eq!(nice_axis_max(0.0), 10.0);
        assert_eq!(nice_axis_max(f64::NAN), 10.0);
        assert_eq!(nice_axis_max(7.5), 10.0);
        assert_eq!(nice_axis_max(14.0), 20.0);
        assert_eq!(nice_axis_max(42.0), 50.0);
        assert_eq!(nice_axis_max(85.0), 100.0);
        assert_eq!(nice_axis_max(135.0), 200.0);
    }
}
