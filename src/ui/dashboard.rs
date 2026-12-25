use std::collections::HashMap;
use std::time::Instant;

use chrono::{Duration, Local, NaiveDate};
use egui::{Color32, CornerRadius, Pos2, Sense, Stroke, Ui, Vec2};
use egui_plot::{Bar, BarChart, GridMark, HLine, HoverPosition, LineStyle, Plot};

use crate::analytics::{
    average_daily_writes_gb, historical_daily_writes_gb, is_daily_threshold_exceeded,
    projected_days_to_depletion, writes_per_power_on_hour_gb, BYTES_PER_GB,
};
use crate::db::DailyWrites;
use crate::theme::{
    self, AppIcon, Theme, FONT_HERO, FONT_LABEL, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_SM,
    SPACE_XL, SPACE_XS,
};
use crate::ui::{
    format_bytes, format_projected_lifespan, format_with_commas, SsdWatchApp, UiSnapshot,
};

const GAUGE_ANIM_DURATION_SECS: f32 = 0.45;
const CHART_DAYS: usize = 30;

/// Renders the main Dashboard detail pane:
/// header, segmented life bar, open key-figures strip, flat `egui_plot` 30-day bar chart,
/// and embedded compact process table.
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
            render_key_figures_strip(ui, theme, snap);

            ui.add_space(SPACE_LG);
            paint_hairline_divider(ui, theme);
            ui.add_space(SPACE_LG);

            render_daily_writes_chart(ui, theme, snap);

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
                    .size(FONT_LABEL)
                    .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
                    .color(theme.text_secondary),
            );
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::pill_button(ui, theme, "Refresh", Some(AppIcon::Refresh), false).clicked() {
                app.trigger_refresh();
            }
        });
    });
}

fn render_key_figures_strip(ui: &mut Ui, theme: &Theme, snap: &UiSnapshot) {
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

    let avg_7d_gb = average_daily_writes_gb(&snap.selected_daily_writes);
    let lifetime_avg_gb = historical_daily_writes_gb(total_written, power_on_hours);
    let effective_rate_gb = if avg_7d_gb > 0.0 {
        avg_7d_gb
    } else {
        lifetime_avg_gb
    };
    let avg_daily_bytes = (avg_7d_gb * BYTES_PER_GB).round() as u64;
    let projected_days = snapshot.and_then(|s| {
        projected_days_to_depletion(s.percent_used, avg_daily_bytes, s.host_bytes_written())
    });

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

    let lifespan_val = if has_snapshot {
        format_projected_lifespan(projected_days)
    } else {
        "Unavailable".to_string()
    };
    let lifespan_color = if !has_snapshot {
        theme.text_muted
    } else if projected_days == Some(0) || wear_pct >= 80 {
        theme.health_red
    } else {
        theme.text_primary
    };
    let lifespan_sub = Some(format!("Rate: {:.1} GB/day", effective_rate_gb));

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
            .size(FONT_LABEL)
            .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
            .color(theme.text_muted),
    );
}

fn render_daily_writes_chart(ui: &mut Ui, theme: &Theme, snap: &UiSnapshot) {
    let today = Local::now().date_naive();
    let series = build_30_day_series(&snap.selected_daily_writes, today);
    let threshold_gb = snap.settings.alert_threshold_gb;

    let prior_color = theme.text_muted.gamma_multiply(0.55);
    let today_color = theme.accent;
    let gap_color = theme.health_amber.gamma_multiply(0.45);

    ui.horizontal_wrapped(|ui| {
        theme::section_header(
            ui,
            theme,
            "30-Day Host Writes",
            Some("Flat daily active writes and offline gap"),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if threshold_gb > 0.0 {
                paint_legend_item(ui, theme, "Alert limit", theme.health_red, true);
                ui.add_space(SPACE_MD);
            }
            paint_legend_item(ui, theme, "Offline gap", gap_color, false);
            ui.add_space(SPACE_MD);
            paint_legend_item(ui, theme, "Prior days", prior_color, false);
            ui.add_space(SPACE_MD);
            paint_legend_item(ui, theme, "Today", today_color, false);
        });
    });

    ui.add_space(SPACE_SM);

    let data_max_gb = series
        .iter()
        .map(|d| d.total_bytes() as f64 / BYTES_PER_GB)
        .fold(0.0_f64, f64::max);

    let effective_max = if threshold_gb > 0.0 && threshold_gb <= data_max_gb * 2.2 {
        data_max_gb.max(threshold_gb * 1.1)
    } else if data_max_gb == 0.0 && threshold_gb > 0.0 {
        threshold_gb * 1.1
    } else {
        data_max_gb
    };
    let y_max = nice_axis_max(effective_max);

    let mut active_bars = Vec::with_capacity(series.len());
    let mut gap_bars = Vec::with_capacity(series.len());

    for (i, day) in series.iter().enumerate() {
        let is_today = i + 1 == series.len();
        let active_gb = day.active_bytes as f64 / BYTES_PER_GB;
        let gap_gb = day.gap_bytes as f64 / BYTES_PER_GB;
        let x = i as f64;

        let active_fill = if is_today { today_color } else { prior_color };
        let active_bar = Bar::new(x, active_gb)
            .width(0.68)
            .fill(active_fill)
            .stroke(Stroke::NONE);
        active_bars.push(active_bar);

        if gap_gb > 0.0 {
            let gap_bar = Bar::new(x, gap_gb)
                .base_offset(active_gb)
                .width(0.68)
                .fill(gap_color)
                .stroke(Stroke::NONE);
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

    Plot::new("estus_30d_writes_plot")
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
                    "{date_label}\nActive:      {active:.2} GB\nOffline gap: {gap:.2} GB\nTotal:       {total:.2} GB"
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
}

fn paint_legend_item(ui: &mut Ui, theme: &Theme, label: &str, color: Color32, dashed: bool) {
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
            ui.painter()
                .rect_filled(swatch.shrink(2.0), CornerRadius::same(RADIUS_XS as u8), color);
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
