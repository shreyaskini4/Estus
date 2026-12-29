use std::path::PathBuf;

use crate::app_core::DriveConfig;
use crate::theme::{
    self, ui_medium, AppIcon, Theme, ThemeMode, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO,
    RADIUS_MD, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{format_bytes, SsdWatchApp, UiSnapshot};
use crate::webhooks::{self, WebhookCategory, WebhookConfig};

fn pending_restore_id() -> egui::Id {
    egui::Id::unique("settings_pending_restore_path")
}

fn non_empty_trimmed(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Renders the Settings view organized into 4 flat hairline-framed sections
/// (Alerts, Notifications, Data, General) plus Connected Drives and Save bar.
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    theme::section_header(
        ui,
        theme,
        "Settings",
        Some("Alert thresholds, webhook notifications, data retention & backup, general options, and drives"),
    );
    ui.add_space(SPACE_LG);

    egui::ScrollArea::vertical()
        .id_salt("settings_scroll_area")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_alerts_card(ui, theme, app);
            ui.add_space(SPACE_MD);

            render_notifications_card(ui, theme, app);
            ui.add_space(SPACE_MD);

            render_data_card(ui, theme, app);
            ui.add_space(SPACE_MD);

            render_general_card(ui, theme, app, snap);
            ui.add_space(SPACE_MD);

            render_drives_card(ui, theme, app, snap);
            ui.add_space(SPACE_MD);

            render_save_bar(ui, theme, app, snap);
            ui.add_space(SPACE_LG);
        });
}

fn render_alerts_card(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            egui::RichText::new("Alerts")
                .size(FONT_HEADING)
                .font(ui_medium(FONT_HEADING))
                .color(theme.text_primary),
        );
        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new(
                "Configure daily write, short-term spike, temperature, and available spare warning thresholds.",
            )
            .size(FONT_BODY)
            .color(theme.text_secondary),
        );
        ui.add_space(SPACE_MD);

        render_slider_row_f64(
            ui,
            theme,
            "DAILY WRITE THRESHOLD",
            &mut app.temp_alert_threshold,
            1.0..=1000.0,
            1.0,
            " GB",
        );
        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        render_slider_row_f64(
            ui,
            theme,
            "SPIKE ALERT THRESHOLD",
            &mut app.temp_spike_threshold_gb,
            1.0..=100.0,
            0.5,
            " GB / 10m",
        );
        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        render_slider_row_u32(
            ui,
            theme,
            "SPIKE ALERT COOLDOWN",
            &mut app.temp_spike_cooldown_mins,
            5..=180,
            " min",
        );
        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        render_slider_row_i64(
            ui,
            theme,
            "TEMPERATURE WARNING",
            &mut app.temp_temp_warning_c,
            40..=95,
            " °C",
        );
        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        render_slider_row_u8(
            ui,
            theme,
            "AVAILABLE SPARE WARNING",
            &mut app.temp_spare_warning_pct,
            5..=50,
            " %",
        );
    });
}

fn render_slider_row_f64(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 20.0],
            egui::Label::new(
                egui::RichText::new(label)
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            ),
        );
        ui.add_space(SPACE_SM);

        let slider_width = (ui.available_width() - 130.0).clamp(100.0, 340.0);
        ui.add_sized(
            [slider_width, 20.0],
            egui::Slider::new(value, range.clone()).show_value(false),
        );
        ui.add_space(SPACE_SM);

        ui.add(
            egui::DragValue::new(value)
                .range(range)
                .speed(speed)
                .fixed_decimals(0)
                .suffix(suffix),
        );
    });
}

fn render_slider_row_u32(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 20.0],
            egui::Label::new(
                egui::RichText::new(label)
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            ),
        );
        ui.add_space(SPACE_SM);

        let slider_width = (ui.available_width() - 130.0).clamp(100.0, 340.0);
        ui.add_sized(
            [slider_width, 20.0],
            egui::Slider::new(value, range.clone()).show_value(false),
        );
        ui.add_space(SPACE_SM);

        ui.add(
            egui::DragValue::new(value)
                .range(range)
                .speed(1.0)
                .suffix(suffix),
        );
    });
}

fn render_slider_row_i64(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut i64,
    range: std::ops::RangeInclusive<i64>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 20.0],
            egui::Label::new(
                egui::RichText::new(label)
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            ),
        );
        ui.add_space(SPACE_SM);

        let slider_width = (ui.available_width() - 130.0).clamp(100.0, 340.0);
        ui.add_sized(
            [slider_width, 20.0],
            egui::Slider::new(value, range.clone()).show_value(false),
        );
        ui.add_space(SPACE_SM);

        ui.add(
            egui::DragValue::new(value)
                .range(range)
                .speed(1.0)
                .suffix(suffix),
        );
    });
}

fn render_slider_row_u8(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [190.0, 20.0],
            egui::Label::new(
                egui::RichText::new(label)
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            ),
        );
        ui.add_space(SPACE_SM);

        let slider_width = (ui.available_width() - 130.0).clamp(100.0, 340.0);
        ui.add_sized(
            [slider_width, 20.0],
            egui::Slider::new(value, range.clone()).show_value(false),
        );
        ui.add_space(SPACE_SM);

        ui.add(
            egui::DragValue::new(value)
                .range(range)
                .speed(1.0)
                .suffix(suffix),
        );
    });
}

fn render_notifications_card(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Notifications")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            theme::badge(ui, theme, "Webhooks", theme.text_secondary);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Send test", Some(AppIcon::Refresh), false)
                    .clicked()
                {
                    let cfg = WebhookConfig {
                        discord_url: non_empty_trimmed(&app.temp_webhook_discord_url),
                        telegram_token: non_empty_trimmed(&app.temp_webhook_telegram_token),
                        telegram_chat_id: non_empty_trimmed(&app.temp_webhook_telegram_chat_id),
                        spikes: app.temp_webhook_spikes,
                        health: app.temp_webhook_health,
                        daily_summary: app.temp_webhook_daily_summary,
                    };
                    if !cfg.has_any_destination() {
                        app.webhook_test_status = Some((
                            "Configure a Discord webhook URL or Telegram bot token and chat ID first."
                                .to_string(),
                            true,
                        ));
                    } else {
                        webhooks::send_async(
                            cfg,
                            WebhookCategory::Test,
                            "Estus Test Notification".to_string(),
                            "Webhook delivery is configured and reachable.".to_string(),
                        );
                        app.webhook_test_status =
                            Some(("Test notification sent asynchronously.".to_string(), false));
                    }
                }
            });
        });

        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new(
                "Optional Discord or Telegram alerts. Payloads include only drive nickname, numeric metrics, and process name — never serial numbers or personal paths.",
            )
            .size(FONT_BODY)
            .color(theme.text_secondary),
        );
        ui.add_space(SPACE_MD);

        // Discord webhook URL (masked, never logged)
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [170.0, 22.0],
                egui::Label::new(
                    egui::RichText::new("DISCORD WEBHOOK URL")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            let input_width = (ui.available_width() - 180.0).clamp(180.0, 380.0);
            ui.add_sized(
                [input_width, 24.0],
                egui::TextEdit::singleline(&mut app.temp_webhook_discord_url)
                    .password(true)
                    .hint_text("https://discord.com/api/webhooks/..."),
            );
            if !app.temp_webhook_discord_url.trim().is_empty() {
                ui.label(
                    egui::RichText::new(webhooks::mask_secret(&app.temp_webhook_discord_url))
                        .size(FONT_MONO)
                        .monospace()
                        .color(theme.text_muted),
                );
            }
        });

        ui.add_space(SPACE_SM);

        // Telegram bot token (masked, never logged)
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [170.0, 22.0],
                egui::Label::new(
                    egui::RichText::new("TELEGRAM BOT TOKEN")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            let input_width = (ui.available_width() - 180.0).clamp(180.0, 380.0);
            ui.add_sized(
                [input_width, 24.0],
                egui::TextEdit::singleline(&mut app.temp_webhook_telegram_token)
                    .password(true)
                    .hint_text("123456789:ABC..."),
            );
            if !app.temp_webhook_telegram_token.trim().is_empty() {
                ui.label(
                    egui::RichText::new(webhooks::mask_secret(&app.temp_webhook_telegram_token))
                        .size(FONT_MONO)
                        .monospace()
                        .color(theme.text_muted),
                );
            }
        });

        ui.add_space(SPACE_SM);

        // Telegram chat ID
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [170.0, 22.0],
                egui::Label::new(
                    egui::RichText::new("TELEGRAM CHAT ID")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            ui.add_sized(
                [220.0, 24.0],
                egui::TextEdit::singleline(&mut app.temp_webhook_telegram_chat_id)
                    .hint_text("-1001234567890"),
            );
        });

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("CATEGORIES")
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.add_space(SPACE_MD);

            theme::toggle_switch(ui, theme, &mut app.temp_webhook_spikes);
            ui.label(
                egui::RichText::new("Spikes")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_MD);

            theme::toggle_switch(ui, theme, &mut app.temp_webhook_health);
            ui.label(
                egui::RichText::new("Health")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_MD);

            theme::toggle_switch(ui, theme, &mut app.temp_webhook_daily_summary);
            ui.label(
                egui::RichText::new("Daily summary")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
        });

        if let Some((msg, is_error)) = &app.webhook_test_status {
            ui.add_space(SPACE_SM);
            let color = if *is_error {
                theme.health_red
            } else {
                theme.health_green
            };
            ui.label(egui::RichText::new(msg).size(FONT_BODY).color(color));
        }
    });
}

fn render_data_card(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            egui::RichText::new("Data")
                .size(FONT_HEADING)
                .font(ui_medium(FONT_HEADING))
                .color(theme.text_primary),
        );
        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new(
                "Manage hourly/process data retention, database backups, restore, and history resets.",
            )
            .size(FONT_BODY)
            .color(theme.text_secondary),
        );
        ui.add_space(SPACE_MD);

        render_slider_row_u32(
            ui,
            theme,
            "RETENTION PERIOD",
            &mut app.temp_retention_days,
            7..=365,
            " days",
        );

        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        let db_size = format_bytes(crate::db::db_file_size_bytes());
        let db_path = crate::db::get_db_path().ok();
        let data_folder = db_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf());
        let folder_display = data_folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Unavailable".to_string());

        render_kv_row(ui, theme, "Database size", &db_size, theme.text_primary, false);
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [170.0, 20.0],
                egui::Label::new(
                    egui::RichText::new("DATA FOLDER")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                ),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&folder_display)
                        .size(FONT_MONO)
                        .monospace()
                        .color(theme.text_primary),
                )
                .selectable(true)
                .wrap(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Open folder", Some(AppIcon::Folder), false)
                    .clicked()
                    && let Some(dir) = &data_folder
                {
                    let _ = crate::process_util::create_no_window_command("explorer.exe")
                        .arg(dir)
                        .spawn();
                }
            });
        });
        paint_hairline(ui, theme);
        ui.add_space(SPACE_MD);

        ui.horizontal_wrapped(|ui| {
            if theme::pill_button(
                ui,
                theme,
                "Back up database",
                Some(AppIcon::Export),
                false,
            )
            .clicked()
                && let Some(dest) = rfd::FileDialog::new()
                    .add_filter("SQLite database", &["db", "sqlite"])
                    .set_file_name("estus-backup.db")
                    .set_title("Back up Estus database")
                    .save_file()
            {
                match crate::db::init_db().and_then(|conn| crate::db::backup_to(&conn, &dest)) {
                    Ok(()) => {
                        app.backup_status_msg = Some((
                            format!("Backup saved to {}", dest.display()),
                            false,
                        ));
                    }
                    Err(e) => {
                        app.backup_status_msg = Some((format!("Backup failed: {e}"), true));
                    }
                }
            }

            ui.add_space(SPACE_SM);

            if theme::pill_button(
                ui,
                theme,
                "Restore from backup",
                Some(AppIcon::Folder),
                false,
            )
            .clicked()
                && let Some(src) = rfd::FileDialog::new()
                    .add_filter("SQLite database", &["db", "sqlite"])
                    .set_title("Select Estus backup to restore")
                    .pick_file()
            {
                match crate::db::validate_backup_file(&src) {
                    Ok(()) => {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(pending_restore_id(), src);
                        });
                        app.backup_status_msg = Some((
                            "Backup validated. Confirm restore below to replace the database."
                                .to_string(),
                            false,
                        ));
                    }
                    Err(e) => {
                        ui.ctx().data_mut(|d| {
                            d.remove::<PathBuf>(pending_restore_id());
                        });
                        app.backup_status_msg =
                            Some((format!("Invalid backup file: {e}"), true));
                    }
                }
            }

            ui.add_space(SPACE_SM);

            if !app.confirm_reset_history
                && theme::pill_button(ui, theme, "Reset history", None, false).clicked()
            {
                app.confirm_reset_history = true;
            }
        });

        if let Some((msg, is_error)) = &app.backup_status_msg {
            ui.add_space(SPACE_SM);
            let color = if *is_error {
                theme.health_red
            } else {
                theme.health_green
            };
            ui.label(egui::RichText::new(msg).size(FONT_BODY).color(color));
        }

        let pending_restore: Option<PathBuf> =
            ui.ctx().data(|d| d.get_temp(pending_restore_id()));
        if let Some(pending_path) = pending_restore {
            ui.add_space(SPACE_MD);
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.health_amber))
                .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
                .inner_margin(egui::Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let (warn_rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                        theme::paint_icon(
                            ui.painter(),
                            warn_rect,
                            AppIcon::Warning,
                            theme.health_amber,
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "Replace the current database with validated backup {}?",
                                pending_path.display()
                            ))
                            .size(FONT_BODY)
                            .color(theme.text_primary),
                        );
                    });
                    ui.add_space(SPACE_SM);
                    ui.horizontal(|ui| {
                        if theme::pill_button(
                            ui,
                            theme,
                            "Confirm restore",
                            Some(AppIcon::Check),
                            true,
                        )
                        .clicked()
                        {
                            match crate::db::get_db_path()
                                .and_then(|target| crate::db::restore_from(&pending_path, &target))
                            {
                                Ok(()) => {
                                    ui.ctx().data_mut(|d| {
                                        d.remove::<PathBuf>(pending_restore_id());
                                    });
                                    app.backup_status_msg = Some((
                                        "Database restored from backup. Refreshing data..."
                                            .to_string(),
                                        false,
                                    ));
                                    app.trigger_refresh();
                                }
                                Err(e) => {
                                    app.backup_status_msg =
                                        Some((format!("Restore failed: {e}"), true));
                                }
                            }
                        }
                        ui.add_space(SPACE_SM);
                        if theme::pill_button(ui, theme, "Cancel", Some(AppIcon::Close), false)
                            .clicked()
                        {
                            ui.ctx().data_mut(|d| {
                                d.remove::<PathBuf>(pending_restore_id());
                            });
                            app.backup_status_msg = None;
                        }
                    });
                });
        }

        if app.confirm_reset_history {
            ui.add_space(SPACE_MD);
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.health_red_fill))
                .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
                .inner_margin(egui::Margin::same(SPACE_MD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let (warn_rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                        theme::paint_icon(
                            ui.painter(),
                            warn_rect,
                            AppIcon::Warning,
                            theme.health_red,
                        );
                        ui.label(
                            egui::RichText::new(
                                "Purge all process write history and prune SSD snapshots to the latest baseline per drive?",
                            )
                            .size(FONT_BODY)
                            .color(theme.text_primary),
                        );
                    });
                    ui.add_space(SPACE_SM);
                    ui.horizontal(|ui| {
                        if theme::pill_button(
                            ui,
                            theme,
                            "Confirm reset",
                            Some(AppIcon::Check),
                            true,
                        )
                        .clicked()
                        {
                            execute_reset_history(app);
                        }
                        ui.add_space(SPACE_SM);
                        if theme::pill_button(ui, theme, "Cancel", Some(AppIcon::Close), false)
                            .clicked()
                        {
                            app.confirm_reset_history = false;
                        }
                    });
                });
        }
    });
}

fn render_general_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("General")
                    .size(FONT_HEADING)
                    .font(ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);

            let is_healthy = snap.autostart_status.exists
                && snap.autostart_status.enabled
                && snap.autostart_status.matches_current_exe
                && snap.autostart_status.matches_arguments
                && !snap.autostart_status.has_battery_restrictions;
            if is_healthy {
                theme::badge(ui, theme, "Autostart healthy", theme.health_green);
            } else if snap.autostart_status.exists {
                theme::badge(ui, theme, "Needs repair", theme.health_amber);
            } else {
                theme::badge(ui, theme, "Not registered", theme.text_muted);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_button(ui, theme, "Refresh status", Some(AppIcon::Refresh), false)
                    .clicked()
                {
                    crate::app_core::refresh_autostart_status(&app.state);
                    app.sync_autostart_with_system();
                }
                ui.add_space(SPACE_XS);
                if theme::pill_button(ui, theme, "Repair autostart", Some(AppIcon::Rescan), false)
                    .clicked()
                {
                    match crate::app_core::repair_autostart(&app.state) {
                        Ok(_) => {
                            app.sync_autostart_with_system();
                            app.settings_status_msg =
                                Some(("Autostart task repaired.".to_string(), false));
                        }
                        Err(e) => {
                            app.sync_autostart_with_system();
                            app.settings_status_msg =
                                Some((format!("Failed to repair autostart: {e}"), true));
                        }
                    }
                }
            });
        });

        ui.add_space(SPACE_MD);

        // Appearance
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Appearance")
                        .size(FONT_BODY)
                        .font(ui_medium(FONT_BODY))
                        .color(theme.text_primary),
                );
                ui.label(
                    egui::RichText::new("Choose Dark, Light, or follow your Windows theme.")
                        .size(FONT_LABEL)
                        .color(theme.text_muted),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let options = [
                    (ThemeMode::Dark, "Dark"),
                    (ThemeMode::Light, "Light"),
                    (ThemeMode::System, "System"),
                ];
                if theme::segmented_control(
                    ui,
                    theme,
                    "settings_theme_mode",
                    &mut app.temp_theme_mode,
                    &options,
                ) && let Ok(mut s) = app.state.lock()
                {
                    s.settings.theme_mode = app.temp_theme_mode;
                    let _ = s.settings.save();
                    s.mark_data_changed();
                }
            });
        });

        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        // Update check daily toggle
        ui.horizontal_wrapped(|ui| {
            theme::toggle_switch(ui, theme, &mut app.temp_update_check_enabled);
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new("Check for updates daily")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            ui.label(
                egui::RichText::new("Checks GitHub releases once per day in the background")
                    .size(FONT_LABEL)
                    .color(theme.text_muted),
            );
        });

        ui.add_space(SPACE_SM);

        // Verbose logging toggle
        ui.horizontal_wrapped(|ui| {
            theme::toggle_switch(ui, theme, &mut app.temp_verbose_logging);
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new("Verbose logging")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
            ui.add_space(SPACE_SM);
            ui.label(
                egui::RichText::new("Include debug traces in estus.log")
                    .size(FONT_LABEL)
                    .color(theme.text_muted),
            );
        });

        ui.add_space(SPACE_MD);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        // Autostart toggle
        ui.horizontal_wrapped(|ui| {
            theme::toggle_switch(ui, theme, &mut app.temp_start_with_windows);
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new("Start with Windows (minimized to tray)")
                    .size(FONT_BODY)
                    .color(theme.text_primary),
            );
        });

        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new(
                "Synchronized with Windows Task Scheduler. Save settings to apply toggle changes.",
            )
            .size(FONT_LABEL)
            .color(theme.text_muted),
        );

        ui.add_space(SPACE_SM);
        paint_hairline(ui, theme);
        ui.add_space(SPACE_SM);

        let st = &snap.autostart_status;
        render_kv_row(
            ui,
            theme,
            "Task exists",
            if st.exists { "Yes" } else { "No" },
            if st.exists {
                theme.health_green
            } else {
                theme.text_secondary
            },
            false,
        );
        render_kv_row(
            ui,
            theme,
            "Matches current exe",
            if st.matches_current_exe { "Yes" } else { "No" },
            if st.matches_current_exe {
                theme.health_green
            } else if st.exists {
                theme.health_amber
            } else {
                theme.text_secondary
            },
            false,
        );
        render_kv_row(
            ui,
            theme,
            "Battery restrictions",
            if st.has_battery_restrictions {
                "Restricted"
            } else {
                "None (OK)"
            },
            if st.has_battery_restrictions {
                theme.health_amber
            } else {
                theme.health_green
            },
            false,
        );
        render_kv_row(
            ui,
            theme,
            "Stored exe path",
            st.stored_exe_path.as_deref().unwrap_or("None"),
            theme.text_primary,
            true,
        );
        render_kv_row(
            ui,
            theme,
            "Stored arguments",
            st.stored_arguments.as_deref().unwrap_or("None (missing)"),
            if st.matches_arguments {
                theme.health_green
            } else {
                theme.health_red
            },
            true,
        );
        render_kv_row(
            ui,
            theme,
            "Working directory",
            st.working_directory.as_deref().unwrap_or("None"),
            theme.text_primary,
            true,
        );
        render_kv_row(
            ui,
            theme,
            "Last run time",
            st.last_run_time.as_deref().unwrap_or("N/A"),
            theme.text_secondary,
            false,
        );
        render_kv_row(
            ui,
            theme,
            "Last run result",
            st.last_result.as_deref().unwrap_or("N/A"),
            theme.text_secondary,
            false,
        );

        if let Some(err) = &st.self_heal_error {
            ui.add_space(SPACE_SM);
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.health_red_fill))
                .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
                .inner_margin(egui::Margin::same(SPACE_SM as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let (warn_rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                        theme::paint_icon(
                            ui.painter(),
                            warn_rect,
                            AppIcon::Warning,
                            theme.health_red,
                        );
                        ui.label(
                            egui::RichText::new("Self-heal error:")
                                .size(FONT_LABEL)
                                .font(ui_medium(FONT_LABEL))
                                .color(theme.health_red),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(err)
                                    .size(FONT_MONO)
                                    .monospace()
                                    .color(theme.health_red),
                            )
                            .selectable(true),
                        );
                    });
                });
        }
    });
}

fn render_drives_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            egui::RichText::new("Connected Drives")
                .size(FONT_HEADING)
                .font(ui_medium(FONT_HEADING))
                .color(theme.text_primary),
        );
        ui.add_space(SPACE_XS);
        ui.label(
            egui::RichText::new("Enable or disable SMART polling and assign custom drive nicknames.")
                .size(FONT_BODY)
                .color(theme.text_secondary),
        );
        ui.add_space(SPACE_MD);

        if snap.detected_drives.is_empty() {
            ui.label(
                egui::RichText::new("No drives detected yet. Use Rescan in the sidebar to scan.")
                    .size(FONT_BODY)
                    .color(theme.text_muted),
            );
            return;
        }

        for (idx, drive) in snap.detected_drives.iter().enumerate() {
            let enabled_val = app.temp_drive_enabled.entry(drive.id.clone()).or_insert_with(|| {
                snap.settings
                    .drives
                    .get(&drive.id)
                    .map(|c| c.enabled)
                    .unwrap_or(drive.enabled)
            });
            let nickname_buf = app
                .temp_drive_nicknames
                .entry(drive.id.clone())
                .or_insert_with(|| {
                    snap.settings
                        .drives
                        .get(&drive.id)
                        .and_then(|c| c.nickname.clone())
                        .or_else(|| drive.nickname.clone())
                        .unwrap_or_default()
                });

            if idx > 0 {
                paint_hairline(ui, theme);
                ui.add_space(SPACE_SM);
            }

            ui.horizontal_wrapped(|ui| {
                theme::toggle_switch(ui, theme, enabled_val);
                ui.add_space(SPACE_XS);

                let icon = if drive.protocol.eq_ignore_ascii_case("nvme") {
                    AppIcon::DriveNvme
                } else {
                    AppIcon::DriveSata
                };
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                theme::paint_icon(ui.painter(), icon_rect, icon, theme.accent_text);

                ui.label(
                    egui::RichText::new(&drive.model)
                        .size(FONT_BODY)
                        .font(ui_medium(FONT_BODY))
                        .color(theme.text_primary),
                );
                theme::badge(ui, theme, &drive.protocol, theme.accent_text);
                theme::badge(
                    ui,
                    theme,
                    &format_bytes(drive.capacity_bytes),
                    theme.text_secondary,
                );
            });

            ui.add_space(SPACE_XS);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("NICKNAME")
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                );
                ui.add_sized(
                    [200.0, 24.0],
                    egui::TextEdit::singleline(nickname_buf).hint_text("Optional nickname"),
                );
                ui.add_space(SPACE_MD);

                ui.label(
                    egui::RichText::new(format!(
                        "Serial: {}  |  Device: {}",
                        if drive.serial.is_empty() {
                            "N/A"
                        } else {
                            &drive.serial
                        },
                        drive.device_path
                    ))
                    .size(FONT_MONO)
                    .monospace()
                    .color(theme.text_secondary),
                );
            });

            if idx + 1 < snap.detected_drives.len() {
                ui.add_space(SPACE_SM);
            }
        }
    });
}

fn render_save_bar(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    theme::card(ui, theme, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if theme::pill_button(ui, theme, "Save settings", Some(AppIcon::Check), true).clicked()
            {
                save_all_settings(app, snap);
            }

            if let Some((msg, is_error)) = &app.settings_status_msg {
                ui.add_space(SPACE_SM);
                let color = if *is_error {
                    theme.health_red
                } else {
                    theme.health_green
                };
                ui.label(egui::RichText::new(msg).size(FONT_BODY).color(color));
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
    selectable: bool,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [170.0, 20.0],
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
            .selectable(selectable)
            .wrap(),
        );
    });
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

fn save_all_settings(app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let custom_path = non_empty_trimmed(&app.temp_custom_smartctl_path);

    let mut drive_updates: Vec<(String, Option<String>, bool)> = Vec::new();
    for drive in &snap.detected_drives {
        let nick = app
            .temp_drive_nicknames
            .get(&drive.id)
            .and_then(|s| non_empty_trimmed(s));
        let enabled = app
            .temp_drive_enabled
            .get(&drive.id)
            .copied()
            .unwrap_or(drive.enabled);
        drive_updates.push((drive.id.clone(), nick, enabled));
    }

    let mut errors: Vec<String> = Vec::new();

    if let Ok(mut s) = app.state.lock() {
        s.settings.theme_mode = app.temp_theme_mode;
        s.settings.alert_threshold_gb = app.temp_alert_threshold.clamp(1.0, 1000.0);
        s.settings.spike_alert_threshold_gb = app.temp_spike_threshold_gb.clamp(1.0, 100.0);
        s.settings.spike_alert_cooldown_mins = app.temp_spike_cooldown_mins.clamp(5, 180);
        s.settings.temp_warning_c = app.temp_temp_warning_c.clamp(40, 95);
        s.settings.spare_warning_pct = app.temp_spare_warning_pct.clamp(5, 50);
        s.settings.retention_days = app.temp_retention_days.clamp(7, 365);
        s.settings.update_check_enabled = app.temp_update_check_enabled;
        s.settings.webhook_discord_url = non_empty_trimmed(&app.temp_webhook_discord_url);
        s.settings.webhook_telegram_token = non_empty_trimmed(&app.temp_webhook_telegram_token);
        s.settings.webhook_telegram_chat_id = non_empty_trimmed(&app.temp_webhook_telegram_chat_id);
        s.settings.webhook_spikes = app.temp_webhook_spikes;
        s.settings.webhook_health = app.temp_webhook_health;
        s.settings.webhook_daily_summary = app.temp_webhook_daily_summary;
        s.settings.start_with_windows = app.temp_start_with_windows;
        s.settings.verbose_logging = app.temp_verbose_logging;
        s.settings.custom_smartctl_path = custom_path;

        for (id, nick, enabled) in &drive_updates {
            s.settings.drives.insert(
                id.clone(),
                DriveConfig {
                    nickname: nick.clone(),
                    enabled: *enabled,
                },
            );
            if let Some(d) = s.detected_drives.iter_mut().find(|d| &d.id == id) {
                d.nickname = nick.clone();
                d.enabled = *enabled;
            }
        }

        if let Err(e) = s.settings.save() {
            errors.push(format!("save settings: {e}"));
        }
        if let Err(e) = s.settings.apply_autostart() {
            errors.push(format!("autostart: {e}"));
        }
        s.mark_data_changed();
    } else {
        errors.push("failed to lock application state".to_string());
    }

    if !drive_updates.is_empty() {
        match crate::db::init_db() {
            Ok(conn) => {
                for (id, nick, enabled) in &drive_updates {
                    if let Err(e) =
                        crate::db::update_drive_settings(&conn, id, nick.as_deref(), *enabled)
                    {
                        errors.push(format!("drive {id}: {e}"));
                    }
                }
            }
            Err(e) => errors.push(format!("database open: {e}")),
        }
    }

    #[cfg(not(test))]
    {
        crate::app_core::refresh_autostart_status(&app.state);
        app.autostart_system_configured = crate::autostart::is_enabled();
    }
    #[cfg(test)]
    {
        app.autostart_system_configured = app.temp_start_with_windows;
    }

    if errors.is_empty() {
        app.settings_status_msg = Some(("Settings saved.".to_string(), false));
    } else {
        app.settings_status_msg = Some((format!("Partial save error: {}", errors.join("; ")), true));
    }
}

fn execute_reset_history(app: &mut SsdWatchApp) {
    app.confirm_reset_history = false;
    match crate::db::init_db().and_then(|conn| crate::db::reset_history(&conn)) {
        Ok(()) => {
            if let Ok(mut s) = app.state.lock() {
                s.daily_writes.clear();
                s.intervals_24h.clear();
                s.per_drive_daily_writes.clear();
                s.per_drive_intervals.clear();
                s.top_processes_today.clear();
                s.top_processes_7d.clear();
                s.top_processes_30d.clear();
                s.latest_ssd_delta_bytes = None;
                s.mark_data_changed();
            }
            app.settings_status_msg =
                Some(("Write history reset to latest baseline.".to_string(), false));
            app.trigger_refresh();
        }
        Err(e) => {
            app.settings_status_msg = Some((format!("Failed to reset history: {e}"), true));
        }
    }
}
