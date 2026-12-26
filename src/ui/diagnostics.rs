use crate::theme::{
    self, ui_medium, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO, RADIUS_MD,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{format_intervals_csv, format_with_commas, SsdWatchApp, UiSnapshot};

/// Renders the Diagnostics view (`smartctl` status, log file, raw output, and 24-hour intervals).
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    theme::section_header(
        ui,
        theme,
        "Diagnostics",
        Some("smartctl resolution, log file, raw telemetry output, and 24-hour write intervals"),
    );
    ui.add_space(SPACE_LG);

    egui::ScrollArea::vertical()
        .id_salt("diagnostics_scroll_area")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_smartctl_status_card(ui, theme, app, snap);
            ui.add_space(SPACE_MD);

            render_log_file_card(ui, theme);
            ui.add_space(SPACE_MD);

            render_runtime_clock_card(ui, theme);
            ui.add_space(SPACE_MD);

            render_raw_output_card(ui, theme, app, snap);
            ui.add_space(SPACE_MD);

            render_intervals_card(ui, theme, app, snap);
            ui.add_space(SPACE_LG);
        });
}

fn render_smartctl_status_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("smartctl Status")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);

            if snap.resolved_smartctl_path.is_some() {
                theme::badge(ui, theme, "Found", theme.health_green);
            } else {
                theme::badge(ui, theme, "Not found", theme.health_red);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Re-detect", Some(AppIcon::Rescan), false)
                    .clicked()
                {
                    app.trigger_redetect();
                }
                ui.add_space(SPACE_XS);
                if theme::pill_button(
                    ui,
                    theme,
                    "Browse for smartctl.exe",
                    Some(AppIcon::Folder),
                    false,
                )
                .clicked()
                {
                    app.browse_for_smartctl();
                }
            });
        });

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);

        render_kv_row(
            ui,
            theme,
            "Resolved path",
            snap.resolved_smartctl_path
                .as_deref()
                .unwrap_or("Not resolved"),
            theme.text_primary,
        );
        render_kv_row(
            ui,
            theme,
            "Version",
            snap.smartctl_version.as_deref().unwrap_or("Unknown"),
            theme.text_secondary,
        );
        render_kv_row(
            ui,
            theme,
            "Active device",
            snap.active_device.as_deref().unwrap_or("None"),
            theme.text_secondary,
        );
        if let Some(err) = &snap.last_raw_error {
            render_kv_row(ui, theme, "Last error", err, theme.health_red);
        }
    });
}

fn render_log_file_card(ui: &mut egui::Ui, theme: &Theme) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Log File")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Open log folder", Some(AppIcon::Folder), false)
                    .clicked()
                {
                    let log_dir = crate::logger::get_log_dir();
                    let _ = crate::process_util::create_no_window_command("explorer")
                        .arg(log_dir)
                        .spawn();
                }
            });
        });

        ui.add_space(SPACE_SM);
        let log_path = crate::logger::get_log_file_path();
        render_kv_row(
            ui,
            theme,
            "Location",
            &log_path.display().to_string(),
            theme.text_primary,
        );
    });
}

fn render_runtime_clock_card(ui: &mut egui::Ui, theme: &Theme) {
    let now = chrono::Local::now();
    let launched_with = if crate::launched_minimized() {
        "--minimized"
    } else {
        "normal"
    };
    let local_time = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let utc_offset = now.format("%:z").to_string();
    let daily_reset = crate::app_core::format_time_until_midnight(now);

    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            egui::RichText::new("Runtime & Clock")
                .size(FONT_HEADING)
                .font(ui_medium(FONT_HEADING))
                .color(theme.text_primary),
        );

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);

        render_kv_row(ui, theme, "Launched with", launched_with, theme.text_primary);
        render_kv_row(ui, theme, "Local time", &local_time, theme.text_primary);
        render_kv_row(ui, theme, "UTC offset", &utc_offset, theme.text_secondary);
        render_kv_row(ui, theme, "Daily reset", &daily_reset, theme.text_secondary);
    });
}

fn render_raw_output_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let toggle_resp = ui.horizontal(|ui| {
                let icon = if app.raw_output_expanded {
                    AppIcon::ChevronLeft
                } else {
                    AppIcon::ChevronRight
                };
                let (icon_rect, icon_resp) =
                    ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::click());
                theme::paint_icon(ui.painter(), icon_rect, icon, theme.text_secondary);
                let title_resp = ui.add(
                    egui::Label::new(
                        egui::RichText::new("Raw Output (Last Call)")
                            .size(FONT_HEADING)
                            .font(ui_medium(FONT_HEADING))
                            .color(theme.text_primary),
                    )
                    .sense(egui::Sense::click()),
                );
                icon_resp.union(title_resp)
            });
            if toggle_resp.inner.clicked() {
                app.raw_output_expanded = !app.raw_output_expanded;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(raw) = &snap.last_raw_output
                    && theme::pill_button(ui, theme, "Copy", None, false).clicked()
                {
                    ui.ctx().copy_text(raw.clone());
                }
            });
        });

        if app.raw_output_expanded {
            ui.add_space(SPACE_MD);
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.border_subtle))
                .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
                .inner_margin(egui::Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = snap
                        .last_raw_output
                        .as_deref()
                        .unwrap_or("No raw smartctl output captured yet.");
                    egui::ScrollArea::both()
                        .id_salt("diagnostics_raw_output_scroll")
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(text)
                                        .size(FONT_MONO)
                                        .monospace()
                                        .color(theme.text_secondary),
                                )
                                .selectable(true),
                            );
                        });
                });
        }
    });
}

fn render_intervals_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("24-Hour Write Intervals")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Export CSV", Some(AppIcon::Export), false)
                    .clicked()
                {
                    export_intervals_csv(app, &snap.selected_intervals_24h);
                }
            });
        });

        if let Some((msg, is_error)) = &app.csv_status_msg {
            ui.add_space(SPACE_XS);
            let color = if *is_error {
                theme.health_red
            } else {
                theme.health_green
            };
            ui.label(egui::RichText::new(msg).size(FONT_BODY).color(color));
        }

        ui.add_space(SPACE_MD);

        if snap.selected_intervals_24h.is_empty() {
            ui.label(
                egui::RichText::new(
                    "No 24-hour interval snapshots recorded yet for the current selection.",
                )
                .size(FONT_BODY)
                .color(theme.text_muted),
            );
            return;
        }

        let total_w = ui.available_width();
        let col_time = (total_w * 0.30).max(145.0);
        let col_raw = (total_w * 0.24).max(105.0);
        let col_delta = (total_w * 0.20).max(90.0);
        let col_attr = (total_w - col_time - col_raw - col_delta - SPACE_LG * 3.0).max(90.0);

        // Table header row
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_LG;
            ui.add_sized(
                [col_time, 20.0],
                egui::Label::new(
                    egui::RichText::new("LOCAL TIME")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_sized(
                    [col_attr, 20.0],
                    egui::Label::new(
                        egui::RichText::new("ATTRIBUTION")
                            .size(FONT_LABEL)
                            .font(ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    ),
                );
                ui.add_sized(
                    [col_delta, 20.0],
                    egui::Label::new(
                        egui::RichText::new("DELTA (GB)")
                            .size(FONT_LABEL)
                            .font(ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    ),
                );
                ui.add_sized(
                    [col_raw, 20.0],
                    egui::Label::new(
                        egui::RichText::new("RAW UNITS")
                            .size(FONT_LABEL)
                            .font(ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    ),
                );
            });
        });
        paint_hairline(ui, theme);

        egui::ScrollArea::vertical()
            .id_salt("diagnostics_intervals_scroll")
            .max_height(320.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for interval in &snap.selected_intervals_24h {
                    let row_rect = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::Vec2::new(ui.available_width(), 28.0),
                    );
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    if row_hovered {
                        ui.painter()
                            .rect_filled(row_rect, egui::CornerRadius::ZERO, theme.bg_elevated);
                    }

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = SPACE_LG;
                        let local_time = format_local_timestamp(interval.timestamp);
                        ui.add_sized(
                            [col_time, 27.0],
                            egui::Label::new(
                                egui::RichText::new(local_time)
                                    .size(FONT_MONO)
                                    .monospace()
                                    .color(theme.text_primary),
                            ),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.allocate_ui_with_layout(
                                egui::Vec2::new(col_attr, 27.0),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let badge_color =
                                        attribution_badge_color(theme, &interval.attribution);
                                    theme::badge(ui, theme, &interval.attribution, badge_color);
                                },
                            );
                            ui.add_sized(
                                [col_delta, 27.0],
                                egui::Label::new(
                                    egui::RichText::new(format!("{:.4}", interval.delta_gb))
                                        .size(FONT_MONO)
                                        .monospace()
                                        .color(theme.text_primary),
                                ),
                            );
                            ui.add_sized(
                                [col_raw, 27.0],
                                egui::Label::new(
                                    egui::RichText::new(format_with_commas(
                                        interval.raw_data_units_written,
                                    ))
                                    .size(FONT_MONO)
                                    .monospace()
                                    .color(theme.text_secondary),
                                ),
                            );
                        });
                    });
                    paint_hairline(ui, theme);
                }
            });
    });
}

fn render_kv_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &str,
    value_color: egui::Color32,
) {
    ui.add_space(SPACE_XS);
    ui.horizontal(|ui| {
        ui.add_sized(
            [140.0, 20.0],
            egui::Label::new(
                egui::RichText::new(label.to_uppercase())
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            ),
        );
        ui.add(
            egui::Label::new(
                egui::RichText::new(value)
                    .size(FONT_MONO)
                    .monospace()
                    .color(value_color),
            )
            .selectable(true)
            .wrap(),
        );
    });
    ui.add_space(SPACE_XS);
    paint_hairline(ui, theme);
}

fn paint_hairline(ui: &mut egui::Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(
        egui::Vec2::new(ui.available_width(), 1.0),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::ZERO, theme.border_subtle);
}

fn export_intervals_csv(app: &mut SsdWatchApp, intervals: &[crate::db::SnapshotInterval]) {
    if let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV files", &["csv"])
        .set_file_name("estus_intervals_24h.csv")
        .set_title("Export 24-Hour Write Intervals")
        .save_file()
    {
        let csv = format_intervals_csv(intervals);
        match std::fs::write(&path, csv) {
            Ok(()) => {
                app.csv_status_msg = Some((
                    format!("Exported {} intervals to {}", intervals.len(), path.display()),
                    false,
                ));
            }
            Err(e) => {
                app.csv_status_msg = Some((format!("Failed to export CSV: {e}"), true));
            }
        }
    }
}

fn format_local_timestamp(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| ts.to_string())
}

fn attribution_badge_color(theme: &Theme, attribution: &str) -> egui::Color32 {
    match attribution {
        "app not running" => theme.health_amber,
        "baseline" => theme.text_muted,
        _ => theme.accent_text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_attribution_badge_color_variants() {
        let dark = Theme::dark();
        assert_eq!(attribution_badge_color(&dark, "app not running"), dark.health_amber);
        assert_eq!(attribution_badge_color(&dark, "baseline"), dark.text_muted);
        assert_eq!(attribution_badge_color(&dark, "2026-11-26"), dark.accent_text);

        let light = Theme::light();
        assert_eq!(attribution_badge_color(&light, "app not running"), light.health_amber);
        assert_eq!(attribution_badge_color(&light, "baseline"), light.text_muted);
        assert_eq!(attribution_badge_color(&light, "2026-11-26"), light.accent_text);
    }
}
