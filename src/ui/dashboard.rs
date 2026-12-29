use std::collections::HashMap;
use std::time::Instant;

use chrono::{DateTime, Duration, Local, NaiveDate, Timelike};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use egui_plot::{Bar, BarChart, GridInput, GridMark, HLine, HoverPosition, LineStyle, Plot};

use crate::analytics::{is_daily_threshold_exceeded, writes_per_power_on_hour_gb, BYTES_PER_GB};
use crate::db::{DailyWrites, DayDetail, HourlyWrites};
use crate::etw::WriteSource;
use crate::projection::{avg_14d_daily_bytes, project_lifespan, MAX_WHAT_IF_CUT_PCT};
use crate::smart::DriveInfo;
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_HERO, FONT_LABEL, FONT_MONO, RADIUS_MD,
    RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS,
};
use crate::ui::sidebar::{drive_display_name, wear_severity_color};
use crate::ui::{format_bytes, format_with_commas, SsdWatchApp, UiSnapshot};

const GAUGE_ANIM_DURATION_SECS: f32 = 0.45;
const CHART_DAYS: usize = 30;
const HEATMAP_MAX_DAYS: usize = 14;
const HEATMAP_MIN_DAYS: usize = 7;
const COVERAGE_TOOLTIP: &str = "Coverage compares logical file writes observed by Estus \
(ETW/sysinfo) against physical host writes reported by SMART. Logical and physical totals \
can differ due to write amplification, pagefile/metadata I/O, caching, or unattributed system writes.";
const PHYSICAL_ETW_TOOLTIP: &str = "Kernel ETW DiskIO physical writes recorded for this drive \
today (cross-check against SMART Written today).";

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
            if snap.selected_drive_id.is_some() {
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
            } else {
                render_all_drives_overview(ui, theme, app, snap);

                ui.add_space(SPACE_LG);
                paint_hairline_divider(ui, theme);
                ui.add_space(SPACE_LG);

                render_stacked_daily_writes_chart(ui, theme, app, snap);
            }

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
    let (title, subtitle, source_subtitle, icon) = if let Some(drive) = &snap.selected_drive {
        let name = drive_display_name(drive).to_string();
        let sub = format!(
            "{}  |  S/N: {}  |  {}  |  {}",
            drive.model,
            drive.serial,
            format_bytes(drive.capacity_bytes),
            drive.protocol
        );
        let source_sub = Some(single_drive_write_source_subtitle(snap.write_source, &name));
        let ic = if drive.protocol.eq_ignore_ascii_case("nvme") {
            AppIcon::DriveNvme
        } else {
            AppIcon::DriveSata
        };
        (name, sub, source_sub, ic)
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
        ("All Drives".to_string(), sub, None, AppIcon::DriveAll)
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
            if let Some(src_sub) = &source_subtitle {
                let src_color = if snap.write_source == WriteSource::Sysinfo {
                    theme.accent_text
                } else {
                    theme.text_muted
                };
                ui.label(
                    egui::RichText::new(src_sub)
                        .size(FONT_LABEL)
                        .color(src_color),
                );
            }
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

    let coverage_ratio = snap
        .selected_drive_id
        .as_deref()
        .and_then(|id| snap.per_drive_coverage.get(id).copied());
    let coverage_text = format_coverage(coverage_ratio);
    let physical_etw_bytes = snap
        .selected_drive_id
        .as_deref()
        .and_then(|id| snap.per_drive_physical_etw_bytes.get(id).copied())
        .filter(|&b| b > 0);
    let physical_etw_text = format_physical_etw(physical_etw_bytes);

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
    } else {
        Some(format!("{}% remaining", 100u8.saturating_sub(wear_pct)))
    };

    let writes_val = if has_snapshot {
        format_bytes(total_written)
    } else {
        "N/A".to_string()
    };
    let writes_sub = Some(format!("Read: {}", format_bytes(total_read)));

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
        ("WRITTEN TODAY", today_val.clone(), today_sub, today_color),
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
        "AVAILABLE SPARE: {spare_text}  |  POWER-ON: {hours_text}  |  POWER CYCLES: {cycles_text}  |  WRITES/HR: {rate_text}  |  "
    );
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(
            egui::RichText::new(meta_line)
                .size(FONT_MONO)
                .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                .color(theme.text_secondary),
        );
        ui.label(
            egui::RichText::new(format!("COVERAGE: {coverage_text}"))
                .size(FONT_MONO)
                .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                .color(if coverage_ratio.is_some() {
                    theme.text_primary
                } else {
                    theme.text_muted
                }),
        )
        .on_hover_text(COVERAGE_TOOLTIP);
        ui.label(
            egui::RichText::new("  |  ")
                .size(FONT_MONO)
                .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                .color(theme.text_secondary),
        );
        let physical_tooltip = format!(
            "{PHYSICAL_ETW_TOOLTIP}\nSMART Written today: {today_val}\nPhysical (ETW) today: {physical_etw_text}"
        );
        ui.label(
            egui::RichText::new(format!("PHYSICAL (ETW): {physical_etw_text}"))
                .size(FONT_MONO)
                .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                .color(if physical_etw_bytes.is_some() {
                    theme.text_primary
                } else {
                    theme.text_muted
                }),
        )
        .on_hover_text(physical_tooltip);
    });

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

fn render_all_drives_overview(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let enabled_drives: Vec<&DriveInfo> =
        snap.detected_drives.iter().filter(|d| d.enabled).collect();
    let today = Local::now().date_naive();
    let threshold_gb = snap.settings.alert_threshold_gb;

    theme::section_header(
        ui,
        theme,
        "Per-Drive Overview",
        Some("Click a drive row to inspect details"),
    );
    ui.add_space(SPACE_SM);

    if enabled_drives.is_empty() {
        ui.label(
            egui::RichText::new("No enabled drives configured. Enable a drive in Settings.")
                .size(FONT_BODY)
                .color(theme.text_secondary),
        );
        return;
    }

    let avail_w = ui.available_width().max(260.0);
    let show_sparkline = avail_w >= 480.0;
    let wear_w = 68.0_f32;
    let today_w = 88.0_f32;
    let spark_w = if show_sparkline { 92.0_f32 } else { 0.0_f32 };
    let cov_w = 72.0_f32;
    let col_gap = SPACE_MD;
    let num_gaps = if show_sparkline { 4.0 } else { 3.0 };
    let drive_w =
        (avail_w - wear_w - today_w - spark_w - cov_w - col_gap * num_gaps - SPACE_SM * 2.0)
            .max(96.0);

    // Table column headers
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(SPACE_SM);
        ui.allocate_ui_with_layout(
            Vec2::new(drive_w, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(
                    egui::RichText::new("DRIVE")
                        .size(FONT_LABEL)
                        .font(theme::ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                );
            },
        );
        ui.add_space(col_gap);
        ui.allocate_ui_with_layout(
            Vec2::new(wear_w, 18.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.label(
                    egui::RichText::new("WEAR")
                        .size(FONT_LABEL)
                        .font(theme::ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                );
            },
        );
        ui.add_space(col_gap);
        ui.allocate_ui_with_layout(
            Vec2::new(today_w, 18.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.label(
                    egui::RichText::new("TODAY")
                        .size(FONT_LABEL)
                        .font(theme::ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                );
            },
        );
        if show_sparkline {
            ui.add_space(col_gap);
            ui.allocate_ui_with_layout(
                Vec2::new(spark_w, 18.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.label(
                        egui::RichText::new("30-DAY")
                            .size(FONT_LABEL)
                            .font(theme::ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    );
                },
            );
        }
        ui.add_space(col_gap);
        ui.allocate_ui_with_layout(
            Vec2::new(cov_w, 18.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.label(
                    egui::RichText::new("COVERAGE")
                        .size(FONT_LABEL)
                        .font(theme::ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                )
                .on_hover_text(COVERAGE_TOOLTIP);
            },
        );
    });
    ui.add_space(SPACE_XS);
    paint_hairline_divider(ui, theme);

    let mut combined_total_bytes = 0u64;
    let mut combined_today_bytes = 0u64;
    let mut any_snapshot = false;
    let mut clicked_drive_id: Option<String> = None;

    for (idx, drive) in enabled_drives.iter().enumerate() {
        let drive_color = drive_series_color(theme, idx);
        let name = drive_display_name(drive);
        let smart_snap = snap.per_drive_snapshots.get(&drive.id);
        let wear_opt = smart_snap.map(|s| s.percent_used);
        if let Some(s) = smart_snap {
            any_snapshot = true;
            combined_total_bytes = combined_total_bytes.saturating_add(s.host_bytes_written());
        }

        let daily = snap
            .per_drive_daily_writes
            .get(&drive.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let series = build_30_day_series(daily, today);
        let today_bytes = series.last().map(|d| d.total_bytes()).unwrap_or(0);
        combined_today_bytes = combined_today_bytes.saturating_add(today_bytes);
        let exceeded = is_daily_threshold_exceeded(today_bytes, threshold_gb);

        let coverage_opt = snap.per_drive_coverage.get(&drive.id).copied();
        let coverage_text = format_coverage(coverage_opt);

        let row_h = 38.0_f32;
        let (row_rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::click());
        let hovered = row_resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if ui.is_rect_visible(row_rect) {
                ui.painter()
                    .rect_filled(row_rect, CornerRadius::same(RADIUS_XS as u8), theme.bg_surface);
            }
        }

        if ui.is_rect_visible(row_rect) {
            let painter = ui.painter();
            let center_y = row_rect.center().y;
            let mono_font = egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace);

            let mut x = row_rect.left() + SPACE_SM;

            // Color swatch + Drive nickname
            let swatch_rect = Rect::from_center_size(
                Pos2::new(x + 4.0, center_y),
                Vec2::new(8.0, 12.0),
            );
            painter.rect_filled(swatch_rect, CornerRadius::same(RADIUS_XS as u8), drive_color);

            let text_left = x + 16.0;
            let name_galley = painter.layout_no_wrap(
                name.to_string(),
                theme::ui_medium(FONT_BODY),
                theme.text_primary,
            );
            let name_pos = Pos2::new(text_left, center_y - name_galley.size().y * 0.5);
            painter
                .with_clip_rect(Rect::from_min_max(
                    Pos2::new(text_left, row_rect.top()),
                    Pos2::new(x + drive_w, row_rect.bottom()),
                ))
                .galley(name_pos, name_galley, theme.text_primary);

            x += drive_w + col_gap;

            // Wear %
            let (wear_text, wear_color) = match wear_opt {
                Some(w) => (format!("{w}%"), wear_severity_color(theme, w)),
                None => ("N/A".to_string(), theme.text_muted),
            };
            painter.text(
                Pos2::new(x + wear_w, center_y),
                egui::Align2::RIGHT_CENTER,
                wear_text,
                mono_font.clone(),
                wear_color,
            );

            x += wear_w + col_gap;

            // Written today
            let today_color = if exceeded {
                theme.health_red
            } else {
                theme.text_primary
            };
            painter.text(
                Pos2::new(x + today_w, center_y),
                egui::Align2::RIGHT_CENTER,
                format_bytes(today_bytes),
                mono_font.clone(),
                today_color,
            );

            if show_sparkline {
                x += today_w + col_gap;
                let spark_rect = Rect::from_min_size(
                    Pos2::new(x + 2.0, center_y - 8.0),
                    Vec2::new(spark_w - 2.0, 16.0),
                );
                paint_30d_sparkline(painter, theme, spark_rect, &series, drive_color);
                x += spark_w + col_gap;
            } else {
                x += today_w + col_gap;
            }

            // Coverage %
            let cov_color = if coverage_opt.is_some() {
                theme.text_secondary
            } else {
                theme.text_muted
            };
            painter.text(
                Pos2::new(x + cov_w, center_y),
                egui::Align2::RIGHT_CENTER,
                coverage_text.clone(),
                mono_font,
                cov_color,
            );

            // 1px bottom hairline
            painter.line_segment(
                [
                    Pos2::new(row_rect.left(), row_rect.bottom()),
                    Pos2::new(row_rect.right(), row_rect.bottom()),
                ],
                Stroke::new(1.0, theme.border_subtle),
            );
        }

        let total_30d: u64 = series.iter().map(|d| d.total_bytes()).sum();
        let tooltip = format!(
            "{name}\n{}  ·  {}  ·  {}\n30-day writes: {}\nCoverage: {} (logical vs physical SMART)",
            drive.model,
            format_bytes(drive.capacity_bytes),
            drive.protocol,
            format_bytes(total_30d),
            coverage_text,
        );
        if row_resp.on_hover_text(tooltip).clicked() {
            clicked_drive_id = Some(drive.id.clone());
        }
    }

    if let Some(drive_id) = clicked_drive_id {
        if let Ok(mut s) = app.state.lock() {
            s.selected_drive_id = Some(drive_id);
            s.mark_data_changed();
        }
        app.selected_day = None;
        app.selected_day_detail = None;
    }

    ui.add_space(SPACE_SM);
    let summary = if any_snapshot {
        format_combined_summary(
            enabled_drives.len(),
            combined_total_bytes,
            combined_today_bytes,
        )
    } else {
        let drive_word = if enabled_drives.len() == 1 {
            "drive"
        } else {
            "drives"
        };
        format!(
            "Combined across {} {drive_word}: N/A total · {} today",
            enabled_drives.len(),
            format_bytes(combined_today_bytes)
        )
    };
    ui.label(
        egui::RichText::new(summary)
            .size(FONT_MONO)
            .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
            .color(theme.text_secondary),
    );

    let drive_labels: Vec<(String, String)> = enabled_drives
        .iter()
        .map(|d| (d.id.clone(), drive_display_name(d).to_string()))
        .collect();
    if let Some(etw_summary) =
        format_all_drives_physical_etw_summary(&drive_labels, &snap.per_drive_physical_etw_bytes)
    {
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(etw_summary)
                .size(FONT_MONO)
                .font(egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace))
                .color(theme.text_muted),
        )
        .on_hover_text(PHYSICAL_ETW_TOOLTIP);
    }
}

fn paint_30d_sparkline(
    painter: &egui::Painter,
    theme: &Theme,
    rect: Rect,
    series: &[DailyWrites],
    today_color: Color32,
) {
    let baseline_y = rect.bottom() - 1.0;
    if series.is_empty() {
        painter.line_segment(
            [
                Pos2::new(rect.left(), baseline_y),
                Pos2::new(rect.right(), baseline_y),
            ],
            Stroke::new(1.0, theme.border_subtle),
        );
        return;
    }

    let n = series.len();
    let max_bytes = series.iter().map(|d| d.total_bytes()).max().unwrap_or(0);
    if max_bytes == 0 {
        painter.line_segment(
            [
                Pos2::new(rect.left(), baseline_y),
                Pos2::new(rect.right(), baseline_y),
            ],
            Stroke::new(1.0, theme.border_subtle),
        );
        return;
    }

    let gap = 1.0_f32;
    let total_gap = gap * (n.saturating_sub(1) as f32);
    let bar_w = ((rect.width() - total_gap) / n as f32).max(1.0);
    let max_h = (rect.height() - 2.0).max(2.0);
    let prior_bar_color = lerp_opaque(theme.text_secondary, theme.border_strong, 0.45);

    for (i, dw) in series.iter().enumerate() {
        let is_today = i + 1 == n;
        let bytes = dw.total_bytes();
        let x = rect.left() + i as f32 * (bar_w + gap);
        let bar_h = if bytes > 0 {
            ((bytes as f32 / max_bytes as f32) * max_h).max(2.0)
        } else {
            1.0
        };
        let color = if is_today {
            today_color
        } else if bytes > 0 {
            prior_bar_color
        } else {
            theme.border_subtle
        };
        let bar_rect = Rect::from_min_max(
            Pos2::new(x, rect.bottom() - bar_h),
            Pos2::new(x + bar_w, rect.bottom()),
        );
        painter.rect_filled(bar_rect, CornerRadius::ZERO, color);
    }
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

    let prior_color = lerp_opaque(theme.text_secondary, theme.border_strong, 0.35);
    let today_color = theme.accent;
    let gap_stroke = Stroke::new(1.0, theme.health_amber);
    let gap_fill = theme.bg_base;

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

fn render_stacked_daily_writes_chart(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let today = Local::now().date_naive();
    let enabled_drives: Vec<(String, String)> = snap
        .detected_drives
        .iter()
        .filter(|d| d.enabled)
        .map(|d| (d.id.clone(), drive_display_name(d).to_string()))
        .collect();
    let stacked = build_stacked_30_day_series(&enabled_drives, &snap.per_drive_daily_writes, today);
    let threshold_gb = snap.settings.alert_threshold_gb;

    let gap_stroke = Stroke::new(1.0, theme.health_amber);
    let gap_fill = theme.bg_base;

    theme::section_header(
        ui,
        theme,
        "30-Day Host Writes (Stacked)",
        Some("Click a bar for combined day breakdown"),
    );
    ui.add_space(SPACE_XS);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_MD;
        for (idx, drive_series) in stacked.iter().enumerate() {
            paint_legend_item(
                ui,
                theme,
                &drive_series.label,
                drive_series_color(theme, idx),
                None,
                false,
            );
        }
        paint_legend_item(ui, theme, "Offline gap", gap_fill, Some(gap_stroke), false);
        if threshold_gb > 0.0 {
            paint_legend_item(ui, theme, "Alert limit", theme.health_red, None, true);
        }
    });

    ui.add_space(SPACE_SM);

    let totals = stacked_daily_totals(&stacked);
    let data_max_gb = totals
        .iter()
        .map(|&b| b as f64 / BYTES_PER_GB)
        .fold(0.0_f64, f64::max);

    let raw_max = data_max_gb.max(threshold_gb) * 1.15;
    let y_max = nice_axis_max(raw_max);

    let start = today - Duration::days((CHART_DAYS - 1) as i64);
    let dates: Vec<NaiveDate> = (0..CHART_DAYS)
        .map(|offset| start + Duration::days(offset as i64))
        .collect();

    let mut per_drive_charts: Vec<(String, Vec<Bar>)> = stacked
        .iter()
        .map(|s| (s.label.clone(), Vec::with_capacity(CHART_DAYS)))
        .collect();
    let mut gap_bars = Vec::new();
    let mut tooltip_active: Vec<Vec<(String, f64)>> = Vec::with_capacity(CHART_DAYS);
    let mut tooltip_gaps: Vec<f64> = Vec::with_capacity(CHART_DAYS);

    for (day_idx, &date) in dates.iter().enumerate() {
        let is_selected = app.selected_day == Some(date);
        let x = day_idx as f64;
        let mut base_offset = 0.0_f64;
        let mut day_gap_gb = 0.0_f64;
        let mut day_entries = Vec::with_capacity(stacked.len());

        for (drive_idx, drive_series) in stacked.iter().enumerate() {
            let dw = drive_series.days[day_idx];
            let active_gb = dw.active_bytes as f64 / BYTES_PER_GB;
            let gap_gb = dw.gap_bytes as f64 / BYTES_PER_GB;
            day_gap_gb += gap_gb;
            day_entries.push((drive_series.label.clone(), active_gb));

            let bar_stroke = if is_selected && active_gb > 0.0 {
                Stroke::new(1.5, theme.text_primary)
            } else {
                Stroke::NONE
            };
            per_drive_charts[drive_idx].1.push(
                Bar::new(x, active_gb)
                    .base_offset(base_offset)
                    .width(0.68)
                    .fill(drive_series_color(theme, drive_idx))
                    .stroke(bar_stroke),
            );
            base_offset += active_gb;
        }

        if day_gap_gb > 0.0 {
            gap_bars.push(
                Bar::new(x, day_gap_gb)
                    .base_offset(base_offset)
                    .width(0.68)
                    .fill(gap_fill)
                    .stroke(if is_selected {
                        Stroke::new(1.5, theme.text_primary)
                    } else {
                        gap_stroke
                    }),
            );
        }

        tooltip_active.push(day_entries);
        tooltip_gaps.push(day_gap_gb);
    }

    let dates_for_axis = dates.clone();
    let dates_for_tooltip = dates.clone();
    let chart_height = 210.0;
    let tick_step = (y_max / 3.0).max(0.5);

    let plot_resp = Plot::new("estus_30d_stacked_writes_plot")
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
            if idx >= 0 && (idx as usize) < dates_for_tooltip.len() {
                let i = idx as usize;
                let entries: Vec<(&str, f64)> = tooltip_active[i]
                    .iter()
                    .map(|(label, gb)| (label.as_str(), *gb))
                    .collect();
                Some(format_stacked_day_tooltip(
                    dates_for_tooltip[i],
                    i + 1 == dates_for_tooltip.len(),
                    &entries,
                    tooltip_gaps[i],
                ))
            } else {
                None
            }
        })
        .show(ui, |plot_ui| {
            for (label, bars) in per_drive_charts {
                plot_ui.bar_chart(BarChart::new(label, bars));
            }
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
        if idx >= 0 && (idx as usize) < dates.len() {
            let date = dates[idx as usize];
            app.selected_day = Some(date);
            app.selected_day_detail = crate::db::init_db()
                .ok()
                .and_then(|conn| crate::db::day_detail(&conn, None, date).ok());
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

/// Linearly interpolates two colors into a strictly opaque `Color32` (alpha = 255).
fn lerp_opaque(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        ((x as f32) + ((y as f32) - (x as f32)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Returns the opaque flat chart fill color for a drive index in the stacked `"All Drives"` chart.
/// First drive is `theme.accent` (amber); second drive is muted light grey derived from
/// `theme.text_secondary`/`theme.border_strong`; additional drives use restrained muted tones.
pub fn drive_series_color(theme: &Theme, index: usize) -> Color32 {
    match index % 5 {
        0 => theme.accent,
        1 => lerp_opaque(theme.text_secondary, theme.border_strong, 0.25),
        2 => lerp_opaque(theme.border_strong, theme.text_secondary, 0.20),
        3 => lerp_opaque(theme.accent, theme.text_secondary, 0.48),
        _ => lerp_opaque(theme.health_green_fill, theme.text_secondary, 0.35),
    }
}

/// Returns the honest write-source subtitle for a single selected drive.
pub fn single_drive_write_source_subtitle(write_source: WriteSource, drive_name: &str) -> String {
    match write_source {
        WriteSource::Etw => format!("Measured file writes to {drive_name} (ETW)"),
        WriteSource::Sysinfo => {
            "Relative I/O activity (sysinfo fallback — run as Administrator for ETW)".to_string()
        }
    }
}

/// Formats an attribution coverage ratio (`0.0..=2.0`) as a percentage string or `"N/A"`.
pub fn format_coverage(ratio: Option<f64>) -> String {
    match ratio {
        Some(r) if r.is_finite() && r >= 0.0 => format!("{:.0}%", (r * 100.0).clamp(0.0, 200.0)),
        _ => "N/A".to_string(),
    }
}

/// Formats per-drive ETW physical writes for cross-checking against SMART host writes.
pub fn format_physical_etw(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) if b > 0 => format_bytes(b),
        _ => "N/A".to_string(),
    }
}

/// Formats a compact secondary `"PHYSICAL (ETW) today"` cross-check line for the `"All drives"`
/// view. Returns `None` when no non-zero ETW physical write totals are present.
pub fn format_all_drives_physical_etw_summary(
    enabled_drives: &[(String, String)],
    per_drive_physical_etw_bytes: &HashMap<String, u64>,
) -> Option<String> {
    let mut total = 0u64;
    let mut parts = Vec::new();
    for (drive_id, label) in enabled_drives {
        if let Some(&bytes) = per_drive_physical_etw_bytes.get(drive_id)
            && bytes > 0
        {
            total = total.saturating_add(bytes);
            parts.push(format!("{label}: {}", format_bytes(bytes)));
        }
    }
    if total == 0 {
        return None;
    }
    if parts.len() == 1 {
        Some(format!("PHYSICAL (ETW) today: {}", parts[0]))
    } else {
        Some(format!(
            "PHYSICAL (ETW) today: {} total ({})",
            format_bytes(total),
            parts.join(" · ")
        ))
    }
}

/// Formats the compact secondary combined total summary line shown below the Per-Drive Overview table.
pub fn format_combined_summary(
    drive_count: usize,
    total_written_bytes: u64,
    today_written_bytes: u64,
) -> String {
    let drive_word = if drive_count == 1 { "drive" } else { "drives" };
    format!(
        "Combined across {drive_count} {drive_word}: {} total · {} today",
        format_bytes(total_written_bytes),
        format_bytes(today_written_bytes)
    )
}

/// One drive's contiguous 30-day write series for the stacked `"All Drives"` chart.
#[derive(Debug, Clone, PartialEq)]
pub struct StackedDriveSeries {
    pub drive_id: String,
    pub label: String,
    pub days: Vec<DailyWrites>,
}

/// Builds per-drive contiguous 30-day series ending on `today`, preserving `enabled_drives` order.
pub fn build_stacked_30_day_series(
    enabled_drives: &[(String, String)],
    per_drive_daily: &HashMap<String, Vec<DailyWrites>>,
    today: NaiveDate,
) -> Vec<StackedDriveSeries> {
    enabled_drives
        .iter()
        .map(|(drive_id, label)| {
            let daily = per_drive_daily
                .get(drive_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            StackedDriveSeries {
                drive_id: drive_id.clone(),
                label: label.clone(),
                days: build_30_day_series(daily, today),
            }
        })
        .collect()
}

/// Computes the combined total bytes (active + gap) per day across all stacked drive series.
pub fn stacked_daily_totals(series: &[StackedDriveSeries]) -> Vec<u64> {
    let len = series.first().map(|s| s.days.len()).unwrap_or(0);
    let mut totals = vec![0u64; len];
    for drive in series {
        for (i, dw) in drive.days.iter().enumerate().take(len) {
            totals[i] = totals[i].saturating_add(dw.total_bytes());
        }
    }
    totals
}

/// Formats the hover tooltip for a day in the stacked `"All Drives"` 30-day chart.
pub fn format_stacked_day_tooltip(
    date: NaiveDate,
    is_today: bool,
    drive_entries: &[(&str, f64)],
    gap_gb: f64,
) -> String {
    let header = if is_today {
        format!("Today ({})", date.format("%Y-%m-%d"))
    } else {
        date.format("%Y-%m-%d").to_string()
    };
    let mut lines = Vec::with_capacity(drive_entries.len() + 4);
    lines.push(header);
    let mut active_total = 0.0_f64;
    for &(label, gb) in drive_entries {
        active_total += gb;
        lines.push(format!("{label}: {gb:.2} GB"));
    }
    if gap_gb > 0.0 {
        lines.push(format!("Offline gap: {gap_gb:.2} GB"));
    }
    lines.push(format!("Total: {:.2} GB", active_total + gap_gb));
    lines.push("(Click for detail)".to_string());
    lines.join("\n")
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

    #[test]
    fn test_drive_series_color_opaque_and_distinct() {
        let dark = Theme::dark();
        let c0 = drive_series_color(&dark, 0);
        let c1 = drive_series_color(&dark, 1);
        let c2 = drive_series_color(&dark, 2);
        let c3 = drive_series_color(&dark, 3);
        let c4 = drive_series_color(&dark, 4);

        assert_eq!(c0, dark.accent);
        for c in [c0, c1, c2, c3, c4] {
            assert_eq!(c.a(), 255);
        }
        assert_ne!(c0, c1);
        assert_ne!(c1, c2);
        assert_ne!(c0, c2);
        assert_ne!(c2, c3);
        assert_ne!(c3, c4);
        assert_eq!(drive_series_color(&dark, 5), c0);

        let light = Theme::light();
        assert_eq!(drive_series_color(&light, 0), light.accent);
        assert_eq!(drive_series_color(&light, 1).a(), 255);
        assert_ne!(
            drive_series_color(&light, 0),
            drive_series_color(&light, 1)
        );
    }

    #[test]
    fn test_single_drive_write_source_subtitle() {
        assert_eq!(
            single_drive_write_source_subtitle(WriteSource::Etw, "OS Drive"),
            "Measured file writes to OS Drive (ETW)"
        );
        assert_eq!(
            single_drive_write_source_subtitle(WriteSource::Sysinfo, "OS Drive"),
            "Relative I/O activity (sysinfo fallback — run as Administrator for ETW)"
        );
    }

    #[test]
    fn test_format_coverage() {
        assert_eq!(format_coverage(None), "N/A");
        assert_eq!(format_coverage(Some(f64::NAN)), "N/A");
        assert_eq!(format_coverage(Some(-0.1)), "N/A");
        assert_eq!(format_coverage(Some(0.0)), "0%");
        assert_eq!(format_coverage(Some(0.842)), "84%");
        assert_eq!(format_coverage(Some(1.0)), "100%");
        assert_eq!(format_coverage(Some(2.5)), "200%");
    }

    #[test]
    fn test_format_physical_etw_and_all_drives_summary() {
        assert_eq!(format_physical_etw(None), "N/A");
        assert_eq!(format_physical_etw(Some(0)), "N/A");
        assert_eq!(format_physical_etw(Some(14_200_000_000)), "14.2 GB");

        let drives = vec![
            ("d1".to_string(), "OS Drive".to_string()),
            ("d2".to_string(), "Games NVMe".to_string()),
        ];
        let mut map = HashMap::new();
        assert_eq!(format_all_drives_physical_etw_summary(&drives, &map), None);

        map.insert("d1".to_string(), 0);
        assert_eq!(format_all_drives_physical_etw_summary(&drives, &map), None);

        map.insert("d1".to_string(), 10_100_000_000);
        assert_eq!(
            format_all_drives_physical_etw_summary(&drives, &map),
            Some("PHYSICAL (ETW) today: OS Drive: 10.1 GB".to_string())
        );

        map.insert("d2".to_string(), 4_100_000_000);
        assert_eq!(
            format_all_drives_physical_etw_summary(&drives, &map),
            Some(
                "PHYSICAL (ETW) today: 14.2 GB total (OS Drive: 10.1 GB · Games NVMe: 4.1 GB)"
                    .to_string()
            )
        );
    }

    #[test]
    fn test_format_combined_summary() {
        assert_eq!(
            format_combined_summary(1, 1_500_000_000_000, 12_300_000_000),
            "Combined across 1 drive: 1.5 TB total · 12.3 GB today"
        );
        assert_eq!(
            format_combined_summary(2, 18_400_000_000_000, 42_100_000_000),
            "Combined across 2 drives: 18.4 TB total · 42.1 GB today"
        );
    }

    #[test]
    fn test_build_stacked_30_day_series_and_totals() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let yesterday = today - Duration::days(1);
        let drives = vec![
            ("d1".to_string(), "OS Drive".to_string()),
            ("d2".to_string(), "Games NVMe".to_string()),
        ];
        let mut per_drive = HashMap::new();
        per_drive.insert(
            "d1".to_string(),
            vec![
                DailyWrites {
                    date: yesterday,
                    active_bytes: 10_000_000_000,
                    gap_bytes: 2_000_000_000,
                },
                DailyWrites {
                    date: today,
                    active_bytes: 25_000_000_000,
                    gap_bytes: 0,
                },
            ],
        );
        per_drive.insert(
            "d2".to_string(),
            vec![DailyWrites {
                date: today,
                active_bytes: 15_000_000_000,
                gap_bytes: 3_000_000_000,
            }],
        );

        let stacked = build_stacked_30_day_series(&drives, &per_drive, today);
        assert_eq!(stacked.len(), 2);
        assert_eq!(stacked[0].drive_id, "d1");
        assert_eq!(stacked[0].label, "OS Drive");
        assert_eq!(stacked[0].days.len(), 30);
        assert_eq!(stacked[1].drive_id, "d2");
        assert_eq!(stacked[1].label, "Games NVMe");
        assert_eq!(stacked[1].days.len(), 30);

        let totals = stacked_daily_totals(&stacked);
        assert_eq!(totals.len(), 30);
        assert_eq!(totals[0], 0);
        assert_eq!(totals[28], 12_000_000_000);
        assert_eq!(totals[29], 43_000_000_000);
    }

    #[test]
    fn test_format_stacked_day_tooltip() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let tip = format_stacked_day_tooltip(
            day,
            true,
            &[("OS Drive", 25.0), ("Games NVMe", 15.0)],
            3.5,
        );
        assert_eq!(
            tip,
            "Today (2026-12-26)\nOS Drive: 25.00 GB\nGames NVMe: 15.00 GB\nOffline gap: 3.50 GB\nTotal: 43.50 GB\n(Click for detail)"
        );

        let prev_tip = format_stacked_day_tooltip(day, false, &[("OS Drive", 10.5)], 0.0);
        assert_eq!(
            prev_tip,
            "2026-12-26\nOS Drive: 10.50 GB\nTotal: 10.50 GB\n(Click for detail)"
        );
    }
}
