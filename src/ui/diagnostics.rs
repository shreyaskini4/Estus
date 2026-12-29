use crate::etw::{WriteSource, ETW_SESSION_NAME, KERNEL_FILE_PROVIDER_GUID};
use crate::smart::DriveInfo;
use crate::theme::{
    self, ui_medium, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO, RADIUS_LG,
    RADIUS_MD, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{format_bytes, format_intervals_csv, format_with_commas, SsdWatchApp, UiSnapshot};

const LOGMAN_CHECK_CACHE_ID: &str = "estus_logman_check_cache";

/// Renders the Diagnostics view (`smartctl` status, ETW health, accuracy check, log file,
/// raw output, and 24-hour intervals).
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    theme::section_header(
        ui,
        theme,
        "Diagnostics",
        Some("smartctl resolution, ETW write tracking, accuracy checks, logs, and 24-hour intervals"),
    );
    ui.add_space(SPACE_LG);

    egui::ScrollArea::vertical()
        .id_salt("diagnostics_scroll_area")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_smartctl_status_card(ui, theme, app, snap);
            ui.add_space(SPACE_MD);

            render_etw_health_card(ui, theme, snap);
            ui.add_space(SPACE_MD);

            render_etw_pipeline_counters_card(ui, theme);
            ui.add_space(SPACE_MD);

            render_accuracy_check_card(ui, theme, app, snap);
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

    if app.accuracy_confirm_open {
        render_accuracy_confirm_dialog(ui.ctx(), theme, app, snap);
    }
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

fn render_etw_health_card(ui: &mut egui::Ui, theme: &Theme, snap: &UiSnapshot) {
    let session_listed = get_or_refresh_logman_status(ui.ctx(), false);
    let (source_label, source_color) = etw_source_badge(theme, snap.write_source);

    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("ETW Write Tracking")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            theme::badge(ui, theme, source_label, source_color);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(
                    ui,
                    theme,
                    "Re-check session",
                    Some(AppIcon::Refresh),
                    false,
                )
                .clicked()
                {
                    let _ = get_or_refresh_logman_status(ui.ctx(), true);
                }
            });
        });

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);

        let (logman_text, logman_color) = if session_listed {
            (
                format!("{ETW_SESSION_NAME} listed in logman query -ets"),
                theme.health_green,
            )
        } else {
            (
                format!("{ETW_SESSION_NAME} not listed in logman query -ets"),
                theme.health_amber,
            )
        };

        render_kv_row(ui, theme, "logman session", &logman_text, logman_color);
        render_kv_row(ui, theme, "Session name", ETW_SESSION_NAME, theme.text_primary);
        render_kv_row(
            ui,
            theme,
            "Provider GUID",
            KERNEL_FILE_PROVIDER_GUID,
            theme.text_secondary,
        );

        if let Some(reason) = &snap.etw_fallback_reason {
            render_kv_row(ui, theme, "Fallback reason", reason, theme.health_red);
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(
                    "Hint: Run Estus as Administrator to enable kernel ETW write tracking.",
                )
                .size(FONT_BODY)
                .color(theme.health_amber),
            );
        }
    });
}

fn get_or_refresh_logman_status(ctx: &egui::Context, force_refresh: bool) -> bool {
    let cache_id = egui::Id::unique(LOGMAN_CHECK_CACHE_ID);
    if !force_refresh
        && let Some(cached) = ctx.data(|d| d.get_temp::<bool>(cache_id))
    {
        return cached;
    }
    let listed = crate::etw::is_session_listed_in_logman();
    crate::etw_diag::set_logman_active(listed);
    ctx.data_mut(|d| d.insert_temp(cache_id, listed));
    listed
}

fn render_etw_pipeline_counters_card(ui: &mut egui::Ui, theme: &Theme) {
    let diag = crate::etw_diag::snapshot();
    let has_losses = diag.events_lost > 0 || diag.buffers_lost > 0;
    let (status_label, status_color) = if has_losses {
        ("LOSSES DETECTED", theme.health_red)
    } else if diag.session_active_in_logman {
        ("ACTIVE", theme.health_green)
    } else {
        ("IDLE", theme.text_muted)
    };

    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("ETW Pipeline Counters")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            theme::badge(ui, theme, status_label, status_color);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new("Live (1s refresh)")
                        .size(FONT_LABEL)
                        .color(theme.text_muted),
                );
            });
        });

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);

        let elevated_color = if diag.is_elevated {
            theme.health_green
        } else {
            theme.health_amber
        };
        let logman_color = if diag.session_active_in_logman {
            theme.health_green
        } else {
            theme.health_amber
        };
        let rundown_text = if diag.last_rundown_ts > 0 {
            format_local_timestamp(diag.last_rundown_ts)
        } else {
            String::from("Never")
        };

        render_metric_row(
            ui,
            theme,
            "Elevated",
            if diag.is_elevated { "Yes" } else { "No" },
            elevated_color,
        );
        render_metric_row(
            ui,
            theme,
            "Session active in logman",
            if diag.session_active_in_logman {
                "Yes"
            } else {
                "No"
            },
            logman_color,
        );
        render_metric_row(
            ui,
            theme,
            "Last rundown",
            &rundown_text,
            theme.text_secondary,
        );
        render_metric_row(
            ui,
            theme,
            "Events lost",
            &format_with_commas(diag.events_lost),
            if diag.events_lost > 0 {
                theme.health_red
            } else {
                theme.text_primary
            },
        );
        render_metric_row(
            ui,
            theme,
            "Buffers lost",
            &format_with_commas(diag.buffers_lost),
            if diag.buffers_lost > 0 {
                theme.health_red
            } else {
                theme.text_primary
            },
        );
        if let Some(err) = &diag.last_error {
            render_kv_row(ui, theme, "Last error", err, theme.health_red);
        }

        ui.add_space(SPACE_SM);
        let counter_rows: [(&str, String); 16] = [
            (
                "Kernel-File events",
                format_with_commas(diag.kernel_file_events),
            ),
            (
                "Kernel-Disk events",
                format_with_commas(diag.kernel_disk_events),
            ),
            (
                "Kernel-Process events",
                format_with_commas(diag.kernel_process_events),
            ),
            (
                "Write events seen",
                format_with_commas(diag.write_events_seen),
            ),
            (
                "Write events resolved",
                format_with_commas(diag.write_events_resolved_name),
            ),
            (
                "Disk write events",
                format_with_commas(diag.disk_write_events_seen),
            ),
            ("Disk write bytes", format_bytes(diag.disk_write_bytes)),
            (
                "Dropped (unresolved name)",
                format_with_commas(diag.dropped_unresolved_name),
            ),
            (
                "Dropped (non-local path)",
                format_with_commas(diag.dropped_non_local_path),
            ),
            (
                "Dropped (unmapped volume)",
                format_with_commas(diag.dropped_unmapped_volume),
            ),
            (
                "Dropped (unknown process)",
                format_with_commas(diag.dropped_unknown_process),
            ),
            (
                "Dropped (zero bytes)",
                format_with_commas(diag.dropped_zero_bytes),
            ),
            ("Rows flushed", format_with_commas(diag.rows_flushed)),
            (
                "Rows flushed (null drive)",
                format_with_commas(diag.rows_flushed_null_drive),
            ),
            ("File cache size", format_with_commas(diag.file_cache_size)),
            (
                "Pending unresolved writes",
                format_with_commas(diag.pending_unresolved_writes),
            ),
        ];

        for (label, value) in &counter_rows {
            render_metric_row(ui, theme, label, value, theme.text_primary);
        }

        ui.add_space(SPACE_MD);
        ui.label(
            egui::RichText::new("EVENTS BY PROVIDER & ID")
                .size(FONT_LABEL)
                .font(ui_medium(FONT_LABEL))
                .color(theme.text_muted),
        );
        ui.add_space(SPACE_XS);

        if diag.provider_event_counts.is_empty() {
            ui.label(
                egui::RichText::new("No ETW events received yet.")
                    .size(FONT_BODY)
                    .color(theme.text_muted),
            );
            return;
        }

        let total_w = ui.available_width();
        let col_count = 110.0;
        let col_id = 90.0;
        let col_provider = (total_w - col_count - col_id - SPACE_LG * 2.0).max(140.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_LG;
            ui.add_sized(
                [col_provider, 20.0],
                egui::Label::new(
                    egui::RichText::new("PROVIDER")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_sized(
                    [col_count, 20.0],
                    egui::Label::new(
                        egui::RichText::new("COUNT")
                            .size(FONT_LABEL)
                            .font(ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    ),
                );
                ui.add_sized(
                    [col_id, 20.0],
                    egui::Label::new(
                        egui::RichText::new("EVENT ID")
                            .size(FONT_LABEL)
                            .font(ui_medium(FONT_LABEL))
                            .color(theme.text_muted),
                    ),
                );
            });
        });
        paint_hairline(ui, theme);

        egui::ScrollArea::vertical()
            .id_salt("diagnostics_etw_event_counts_scroll")
            .max_height(240.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (provider, event_id, count) in &diag.provider_event_counts {
                    let row_rect = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::Vec2::new(ui.available_width(), 24.0),
                    );
                    if ui.rect_contains_pointer(row_rect) {
                        ui.painter().rect_filled(
                            row_rect,
                            egui::CornerRadius::ZERO,
                            theme.bg_elevated,
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = SPACE_LG;
                        ui.add_sized(
                            [col_provider, 23.0],
                            egui::Label::new(
                                egui::RichText::new(provider)
                                    .size(FONT_MONO)
                                    .monospace()
                                    .color(theme.text_primary),
                            ),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_sized(
                                [col_count, 23.0],
                                egui::Label::new(
                                    egui::RichText::new(format_with_commas(*count))
                                        .size(FONT_MONO)
                                        .monospace()
                                        .color(theme.text_primary),
                                ),
                            );
                            ui.add_sized(
                                [col_id, 23.0],
                                egui::Label::new(
                                    egui::RichText::new(event_id.to_string())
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

fn etw_source_badge(theme: &Theme, source: WriteSource) -> (&'static str, egui::Color32) {
    match source {
        WriteSource::Etw => ("ETW", theme.health_green),
        WriteSource::Sysinfo => ("SYSINFO FALLBACK", theme.health_amber),
    }
}

fn render_accuracy_check_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let needs_default = match &app.accuracy_target_drive_id {
        Some(id) => !snap.detected_drives.iter().any(|d| d.id == *id),
        None => true,
    };
    if needs_default {
        app.accuracy_target_drive_id = default_accuracy_drive_id(snap);
    }

    let selected_drive = app
        .accuracy_target_drive_id
        .as_deref()
        .and_then(|id| snap.detected_drives.iter().find(|d| d.id == id));

    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Write Attribution Accuracy Check")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            if let Some(Ok(res)) = &app.accuracy_result {
                ui.add_space(SPACE_SM);
                let (label, color) = if res.passed {
                    ("PASS", theme.health_green)
                } else {
                    ("FAIL", theme.health_red)
                };
                theme::badge(ui, theme, label, color);
            }
        });

        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new(
                "Verify ETW per-drive write attribution by writing a temporary random-filled file and comparing measured bytes against the expected payload.",
            )
            .size(FONT_BODY)
            .color(theme.text_secondary),
        );

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        let selected_text = selected_drive
            .map(format_drive_option_label)
            .unwrap_or_else(|| "No drives detected".to_string());
        let can_run = !app.accuracy_running && selected_drive.is_some();

        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("DRIVE")
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            egui::ComboBox::from_id_salt("accuracy_drive_selector")
                .width(240.0)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for drive in &snap.detected_drives {
                        let label = format_drive_option_label(drive);
                        ui.selectable_value(
                            &mut app.accuracy_target_drive_id,
                            Some(drive.id.clone()),
                            label,
                        );
                    }
                });

            ui.add_space(SPACE_SM);
            ui.label(
                egui::RichText::new("TEST SIZE")
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.add_enabled_ui(!app.accuracy_running, |ui| {
                ui.add(
                    egui::DragValue::new(&mut app.accuracy_size_gb)
                        .range(0.1..=crate::accuracy_check::MAX_TEST_SIZE_GB)
                        .speed(0.5)
                        .fixed_decimals(1)
                        .suffix(" GB"),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(can_run, |ui| {
                    if theme::pill_button(ui, theme, "Run accuracy check", None, true).clicked() {
                        app.accuracy_confirm_open = true;
                    }
                });
            });
        });

        if app.accuracy_running {
            ui.add_space(SPACE_MD);
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.border_subtle))
                .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
                .inner_margin(egui::Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter().rect_filled(
                            dot_rect,
                            egui::CornerRadius::same(RADIUS_XS as u8),
                            theme.accent,
                        );
                        ui.label(
                            egui::RichText::new(
                                "Running accuracy check - writing, flushing, and deleting temp file...",
                            )
                            .size(FONT_BODY)
                            .color(theme.text_primary),
                        );
                    });
                });
        } else if let Some(result) = &app.accuracy_result {
            ui.add_space(SPACE_MD);
            match result {
                Ok(res) => render_accuracy_result(ui, theme, res),
                Err(err) => render_accuracy_error(ui, theme, err),
            }
        }
    });
}

fn render_accuracy_confirm_dialog(
    ctx: &egui::Context,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let mut cancel_clicked = false;
    let mut confirm_clicked = false;

    let target_label = app
        .accuracy_target_drive_id
        .as_deref()
        .and_then(|id| snap.detected_drives.iter().find(|d| d.id == id))
        .map(format_drive_option_label)
        .unwrap_or_else(|| "Selected drive".to_string());

    let frame = egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(egui::Stroke::new(1.0, theme.border_strong))
        .corner_radius(egui::CornerRadius::same(RADIUS_LG as u8))
        .inner_margin(egui::Margin::same(SPACE_LG as i8));

    egui::Window::new("Confirm Accuracy Check")
        .id(egui::Id::unique("estus_accuracy_confirm_window"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .min_width(380.0)
        .max_width(440.0)
        .frame(frame)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "Estus will write a {:.1} GB random-filled temporary file to the chosen drive, flush it to disk, wait briefly for ETW buffers, and delete it immediately. Free space is checked first.",
                    app.accuracy_size_gb
                ))
                .size(FONT_BODY)
                .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            render_kv_row(ui, theme, "Target drive", &target_label, theme.accent_text);
            ui.add_space(SPACE_MD);

            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::pill_button(ui, theme, "Confirm & Run", None, true).clicked() {
                        confirm_clicked = true;
                    }
                    ui.add_space(SPACE_XS);
                    if theme::pill_button(ui, theme, "Cancel", None, false).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        });

    if cancel_clicked {
        app.accuracy_confirm_open = false;
    } else if confirm_clicked {
        start_accuracy_check(ctx, app, snap);
    }
}

fn start_accuracy_check(ctx: &egui::Context, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let target_id = app
        .accuracy_target_drive_id
        .clone()
        .or_else(|| default_accuracy_drive_id(snap));
    let Some(target_drive) = target_id
        .as_deref()
        .and_then(|id| snap.detected_drives.iter().find(|d| d.id == id))
    else {
        app.accuracy_confirm_open = false;
        return;
    };

    app.accuracy_confirm_open = false;
    app.accuracy_running = true;
    app.accuracy_result = None;

    let drives = snap.detected_drives.clone();
    let custom_smartctl = snap.settings.custom_smartctl_path.clone();
    let target_id = target_drive.id.clone();
    let target_label = drive_short_label(target_drive);
    let size_gb = app.accuracy_size_gb;
    let ctx_clone = ctx.clone();

    let (tx, rx) = std::sync::mpsc::channel();
    app.accuracy_rx = Some(rx);

    std::thread::spawn(move || {
        let result = match crate::accuracy_check::find_mount_for_drive(&target_id, &drives) {
            None => Err(
                "Could not map selected drive to a mounted fixed volume (ensure Estus is running as Administrator and drive has a drive letter)."
                    .to_string(),
            ),
            Some(mount) => crate::accuracy_check::run_accuracy_check(
                &target_id,
                &target_label,
                &mount,
                size_gb,
                &drives,
                custom_smartctl.as_deref(),
            )
            .map_err(|e| e.to_string()),
        };
        let _ = tx.send(result);
        ctx_clone.request_repaint();
    });
}

fn render_accuracy_result(
    ui: &mut egui::Ui,
    theme: &Theme,
    res: &crate::accuracy_check::AccuracyCheckResult,
) {
    let summary_color = if res.passed {
        theme.health_green
    } else {
        theme.health_red
    };
    ui.label(
        egui::RichText::new(&res.summary)
            .size(FONT_BODY)
            .color(summary_color),
    );
    ui.add_space(SPACE_SM);
    paint_hairline(ui, theme);

    let target_ok = res.etw_error_pct <= crate::accuracy_check::ETW_PASS_TOLERANCE_PCT;
    let other_ok = res.other_drive_pct < crate::accuracy_check::OTHER_DRIVE_MAX_PCT;

    render_metric_row(
        ui,
        theme,
        "Target drive & mount",
        &format!("{} ({})", res.drive_label, res.target_mount),
        theme.text_primary,
    );
    render_metric_row(
        ui,
        theme,
        "Expected bytes",
        &format_bytes(res.expected_bytes),
        theme.text_primary,
    );
    render_metric_row(
        ui,
        theme,
        "ETW measured (target drive)",
        &format!(
            "{}  ({:.2}% error, pass <= {:.1}%)",
            format_bytes(res.etw_target_bytes),
            res.etw_error_pct,
            crate::accuracy_check::ETW_PASS_TOLERANCE_PCT
        ),
        if target_ok {
            theme.health_green
        } else {
            theme.health_red
        },
    );
    render_metric_row(
        ui,
        theme,
        "ETW measured (other drives)",
        &format!(
            "{}  ({:.2}% bleed, pass < {:.1}%)",
            format_bytes(res.etw_other_bytes),
            res.other_drive_pct,
            crate::accuracy_check::OTHER_DRIVE_MAX_PCT
        ),
        if other_ok {
            theme.health_green
        } else {
            theme.health_red
        },
    );
    render_metric_row(
        ui,
        theme,
        "SMART delta (target drive)",
        &res.smart_target_delta_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "N/A".to_string()),
        theme.text_secondary,
    );
    render_metric_row(
        ui,
        theme,
        "SMART delta (other drives)",
        &res.smart_other_delta_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "N/A".to_string()),
        theme.text_secondary,
    );
}

fn render_accuracy_error(ui: &mut egui::Ui, theme: &Theme, err: &str) {
    egui::Frame::new()
        .fill(theme.bg_elevated)
        .stroke(egui::Stroke::new(1.0, theme.health_red_fill))
        .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::same(SPACE_MD as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::badge(ui, theme, "ERROR", theme.health_red);
                ui.add_space(SPACE_SM);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(err)
                            .size(FONT_BODY)
                            .color(theme.health_red),
                    )
                    .wrap(),
                );
            });
        });
}

fn render_metric_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &str,
    value_color: egui::Color32,
) {
    ui.add_space(SPACE_XS);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label.to_uppercase())
                .size(FONT_LABEL)
                .font(ui_medium(FONT_LABEL))
                .color(theme.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(value)
                        .size(FONT_MONO)
                        .monospace()
                        .color(value_color),
                )
                .selectable(true),
            );
        });
    });
    ui.add_space(SPACE_XS);
    paint_hairline(ui, theme);
}

fn default_accuracy_drive_id(snap: &UiSnapshot) -> Option<String> {
    if let Some(sel) = &snap.selected_drive_id
        && snap.detected_drives.iter().any(|d| d.id == *sel)
    {
        return Some(sel.clone());
    }
    snap.detected_drives.first().map(|d| d.id.clone())
}

fn drive_short_label(drive: &DriveInfo) -> String {
    drive
        .nickname
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&drive.model)
        .to_string()
}

fn format_drive_option_label(drive: &DriveInfo) -> String {
    let name = drive_short_label(drive);
    if drive.capacity_bytes > 0 {
        format!("{name} ({})", format_bytes(drive.capacity_bytes))
    } else {
        name
    }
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
            [156.0, 20.0],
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

    fn sample_drive(id: &str, model: &str, nickname: Option<&str>, capacity_bytes: u64) -> DriveInfo {
        DriveInfo {
            id: id.to_string(),
            serial: format!("SER-{id}"),
            model: model.to_string(),
            capacity_bytes,
            protocol: "NVMe".to_string(),
            device_path: format!("\\\\.\\PhysicalDrive{id}"),
            nickname: nickname.map(str::to_string),
            enabled: true,
        }
    }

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

    #[test]
    fn test_etw_source_badge_colors_and_labels() {
        let dark = Theme::dark();
        assert_eq!(etw_source_badge(&dark, WriteSource::Etw), ("ETW", dark.health_green));
        assert_eq!(
            etw_source_badge(&dark, WriteSource::Sysinfo),
            ("SYSINFO FALLBACK", dark.health_amber)
        );
    }

    #[test]
    fn test_format_drive_option_label_prefers_nickname_and_includes_capacity() {
        let nicknamed = sample_drive("0", "Samsung 980 PRO", Some("OS Drive"), 1_000_000_000_000);
        assert_eq!(format_drive_option_label(&nicknamed), "OS Drive (1.0 TB)");

        let blank_nick = sample_drive("1", "WD Black SN850", Some("   "), 2_000_000_000_000);
        assert_eq!(format_drive_option_label(&blank_nick), "WD Black SN850 (2.0 TB)");

        let no_cap = sample_drive("2", "Crucial MX500", None, 0);
        assert_eq!(format_drive_option_label(&no_cap), "Crucial MX500");
    }
}
