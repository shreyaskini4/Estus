use crate::smart::SmartError;
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO, RADIUS_MD, RADIUS_SM,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{SsdWatchApp, UiSnapshot};

const WINGET_INSTALL_CMD: &str = "winget install smartmontools.smartmontools";

/// Renders initialization or SMART error banners at the top of the main workspace.
pub fn render_banner(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    if let Some(init_err) = &snap.initialization_error {
        render_alert_frame(
            ui,
            theme,
            theme.health_red_fill,
            theme.health_red,
            "Initialization Error",
            init_err,
            None,
        );
        ui.add_space(SPACE_MD);
    }

    if let Some(smart_err) = &snap.smart_error {
        match smart_err {
            SmartError::SmartctlNotFound(detail) => {
                render_smartctl_missing_banner(ui, theme, app, detail);
                ui.add_space(SPACE_MD);
            }
            SmartError::PermissionDenied(detail) => {
                render_alert_frame(
                    ui,
                    theme,
                    theme.accent,
                    theme.accent_text,
                    "Administrator Privileges Required",
                    detail,
                    Some("SMART hardware queries on Windows require elevated access. Close Estus and relaunch as Administrator."),
                );
                ui.add_space(SPACE_MD);
            }
            SmartError::DeviceNotFound(detail) => {
                render_alert_frame(
                    ui,
                    theme,
                    theme.accent,
                    theme.accent_text,
                    "Storage Device Not Found",
                    detail,
                    Some("Verify the drive is connected or click Rescan drives."),
                );
                ui.add_space(SPACE_MD);
            }
            SmartError::SpawnError(detail)
            | SmartError::ParseError(detail)
            | SmartError::CommandFailed(detail) => {
                render_alert_frame(
                    ui,
                    theme,
                    theme.health_red_fill,
                    theme.health_red,
                    "SMART Telemetry Error",
                    detail,
                    Some("Check the Diagnostics view for raw smartctl output."),
                );
                ui.add_space(SPACE_MD);
            }
        }
    }
}

/// Renders a flat, restrained loading skeleton while the first data fetch is in flight.
/// Pulse animation runs strictly between `bg_surface` and `bg_elevated` and stops immediately
/// once `app.shimmer_active` is false so idle CPU stays near 0%.
pub fn render_skeleton(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp) {
    let fill = if app.shimmer_active {
        let time = ui.ctx().input(|i| i.time);
        let pulse = ((time * 2.2).sin() * 0.5 + 0.5) as f32;
        ui.ctx().request_repaint();
        theme.bg_surface.lerp_to_gamma(theme.bg_elevated, pulse)
    } else {
        theme.bg_elevated
    };

    // Header + segmented life bar skeleton.
    skeleton_block(ui, fill, 220.0, 26.0);
    ui.add_space(SPACE_XS);
    skeleton_block(ui, fill, 340.0, 12.0);
    ui.add_space(SPACE_LG);
    skeleton_block(ui, fill, 120.0, 10.0);
    ui.add_space(SPACE_XS);
    skeleton_block(ui, fill, ui.available_width(), 14.0);
    ui.add_space(SPACE_LG);

    // Open horizontal key-figures strip skeleton (hairline dividers, no boxed cards).
    let avail = ui.available_width().max(160.0);
    let cols = if avail >= 680.0 { 4 } else { 2 };
    let col_w = ((avail - SPACE_LG * (cols - 1) as f32) / cols as f32).max(80.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for idx in 0..cols {
            if idx > 0 {
                let (div_rect, _) =
                    ui.allocate_exact_size(egui::Vec2::new(SPACE_LG, 52.0), egui::Sense::hover());
                if ui.is_rect_visible(div_rect) {
                    let x = div_rect.center().x;
                    ui.painter().line_segment(
                        [
                            egui::Pos2::new(x, div_rect.top() + 2.0),
                            egui::Pos2::new(x, div_rect.bottom() - 2.0),
                        ],
                        egui::Stroke::new(1.0, theme.border_subtle),
                    );
                }
            }
            ui.allocate_ui_with_layout(
                egui::Vec2::new(col_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    skeleton_block(ui, fill, 76.0, 10.0);
                    ui.add_space(SPACE_XS);
                    skeleton_block(ui, fill, 104.0, 24.0);
                    ui.add_space(SPACE_XS);
                    skeleton_block(ui, fill, 64.0, 10.0);
                },
            );
        }
    });

    ui.add_space(SPACE_LG);
    let sep_y = ui.cursor().top();
    ui.painter().line_segment(
        [
            egui::Pos2::new(ui.cursor().left(), sep_y),
            egui::Pos2::new(ui.cursor().left() + avail, sep_y),
        ],
        egui::Stroke::new(1.0, theme.border_subtle),
    );
    ui.add_space(SPACE_LG);

    // Flat chart area skeleton.
    skeleton_block(ui, fill, 160.0, 14.0);
    ui.add_space(SPACE_MD);
    skeleton_block(ui, fill, avail, 150.0);
}

/// Renders an actionable flat empty state when no drives are detected or `smartctl` is missing.
pub fn render_empty_state(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
) {
    let missing_smartctl = snap.resolved_smartctl_path.is_none()
        || matches!(snap.smart_error, Some(SmartError::SmartctlNotFound(_)));

    let (accent_fill, icon, icon_color, title, subtitle) = if missing_smartctl {
        (
            theme.accent,
            AppIcon::Warning,
            theme.accent_text,
            "smartctl not found",
            "Estus requires smartmontools (smartctl) to read NVMe and SATA SSD wear telemetry.",
        )
    } else {
        (
            theme.border_strong,
            AppIcon::DriveAll,
            theme.text_secondary,
            "No drives detected",
            "No supported SSD drives were returned by the latest scan. Check drive connections or rescan.",
        )
    };

    flat_left_accent_frame(ui, theme, accent_fill, |ui| {
        ui.horizontal(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
            theme::paint_icon(ui.painter(), icon_rect, icon, icon_color);
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(title)
                    .size(FONT_HEADING)
                    .font(theme::ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
        });

        ui.add_space(SPACE_SM);
        ui.label(
            egui::RichText::new(subtitle)
                .size(FONT_BODY)
                .color(theme.text_secondary),
        );

        ui.add_space(SPACE_MD);

        if missing_smartctl {
            ui.label(
                egui::RichText::new("Install smartmontools via Windows Package Manager:")
                    .size(FONT_LABEL)
                    .font(theme::ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.add_space(SPACE_XS);

            ui.horizontal_wrapped(|ui| {
                egui::Frame::new()
                    .fill(theme.bg_elevated)
                    .stroke(egui::Stroke::new(1.0, theme.border_subtle))
                    .corner_radius(egui::CornerRadius::same(RADIUS_SM as u8))
                    .inner_margin(egui::Margin::symmetric(SPACE_SM as i8, SPACE_XS as i8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(WINGET_INSTALL_CMD)
                                .size(FONT_MONO)
                                .monospace()
                                .color(theme.text_primary),
                        );
                    });
                ui.add_space(SPACE_XS);
                if theme::pill_button(ui, theme, "Copy", None, false).clicked() {
                    ui.ctx().copy_text(WINGET_INSTALL_CMD.to_string());
                }
            });

            ui.add_space(SPACE_MD);

            ui.horizontal_wrapped(|ui| {
                if theme::pill_button(
                    ui,
                    theme,
                    "Browse for smartctl.exe",
                    Some(AppIcon::Folder),
                    true,
                )
                .clicked()
                {
                    app.browse_for_smartctl();
                }
                ui.add_space(SPACE_XS);
                if theme::pill_button(ui, theme, "Re-detect", Some(AppIcon::Rescan), false)
                    .clicked()
                {
                    app.trigger_redetect();
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                if theme::pill_button(ui, theme, "Rescan drives", Some(AppIcon::Refresh), true)
                    .clicked()
                {
                    app.trigger_rescan();
                }
                ui.add_space(SPACE_XS);
                if theme::pill_button(ui, theme, "Re-detect", Some(AppIcon::Rescan), false)
                    .clicked()
                {
                    app.trigger_redetect();
                }
            });
        }
    });
}

fn render_smartctl_missing_banner(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    detail: &str,
) {
    flat_left_accent_frame(ui, theme, theme.accent, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
            theme::paint_icon(ui.painter(), icon_rect, AppIcon::Warning, theme.accent_text);
            ui.label(
                egui::RichText::new("smartctl not found")
                    .size(FONT_BODY)
                    .font(theme::ui_medium(FONT_BODY))
                    .color(theme.text_primary),
            );
            ui.label(
                egui::RichText::new(detail)
                    .size(FONT_LABEL)
                    .color(theme.text_secondary),
            );
        });

        ui.add_space(SPACE_SM);

        ui.horizontal_wrapped(|ui| {
            egui::Frame::new()
                .fill(theme.bg_elevated)
                .stroke(egui::Stroke::new(1.0, theme.border_subtle))
                .corner_radius(egui::CornerRadius::same(RADIUS_SM as u8))
                .inner_margin(egui::Margin::symmetric(SPACE_SM as i8, SPACE_XS as i8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(WINGET_INSTALL_CMD)
                            .size(FONT_MONO)
                            .monospace()
                            .color(theme.text_primary),
                    );
                });

            if theme::pill_button(ui, theme, "Copy", None, false).clicked() {
                ui.ctx().copy_text(WINGET_INSTALL_CMD.to_string());
            }
            if theme::pill_button(
                ui,
                theme,
                "Browse for smartctl.exe",
                Some(AppIcon::Folder),
                true,
            )
            .clicked()
            {
                app.browse_for_smartctl();
            }
            if theme::pill_button(ui, theme, "Re-detect", Some(AppIcon::Rescan), false).clicked() {
                app.trigger_redetect();
            }
        });
    });
}

fn render_alert_frame(
    ui: &mut egui::Ui,
    theme: &Theme,
    left_border_color: egui::Color32,
    icon_color: egui::Color32,
    title: &str,
    detail: &str,
    guidance: Option<&str>,
) {
    flat_left_accent_frame(ui, theme, left_border_color, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
            theme::paint_icon(ui.painter(), icon_rect, AppIcon::Warning, icon_color);
            ui.label(
                egui::RichText::new(title)
                    .size(FONT_BODY)
                    .font(theme::ui_medium(FONT_BODY))
                    .color(theme.text_primary),
            );
            ui.label(
                egui::RichText::new(detail)
                    .size(FONT_BODY)
                    .color(theme.text_secondary),
            );
        });
        if let Some(note) = guidance {
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(note)
                    .size(FONT_LABEL)
                    .color(theme.text_muted),
            );
        }
    });
}

/// Renders a flat `bg_surface` container with a 1px `border_subtle` outline, 4px corner radius,
/// and a crisp 2px left accent bar painted along the inside left edge.
fn flat_left_accent_frame(
    ui: &mut egui::Ui,
    theme: &Theme,
    left_accent: egui::Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let response = egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(egui::Stroke::new(1.0, theme.border_subtle))
        .corner_radius(egui::CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin {
            left: (SPACE_MD + 3.0) as i8,
            right: SPACE_MD as i8,
            top: SPACE_MD as i8,
            bottom: SPACE_MD as i8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });

    let rect = response.response.rect;
    if ui.is_rect_visible(rect) {
        let bar_rect = egui::Rect::from_min_max(
            egui::Pos2::new(rect.left(), rect.top() + 1.0),
            egui::Pos2::new(rect.left() + 3.0, rect.bottom() - 1.0),
        );
        ui.painter()
            .rect_filled(bar_rect, egui::CornerRadius::same(1), left_accent);
    }
}

fn skeleton_block(ui: &mut egui::Ui, fill: egui::Color32, width: f32, height: f32) {
    let clamped_w = width.min(ui.available_width()).max(16.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::Vec2::new(clamped_w, height), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(RADIUS_SM as u8), fill);
    }
}
