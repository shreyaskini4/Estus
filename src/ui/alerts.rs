use chrono::{DateTime, Local};
use egui::{
    Align, Color32, CornerRadius, Id, Layout, Pos2, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
};

use crate::db::AlertRecord;
use crate::smart::DriveInfo;
use crate::theme::{
    self, mono_medium, ui_medium, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO,
    RADIUS_MD, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{SsdWatchApp, UiSnapshot};

const EXPORT_STATUS_ID: &str = "estus_alerts_export_status";

/// Local severity filter enum mapped to `SsdWatchApp::alerts_severity_filter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeverityFilter {
    All,
    Info,
    Warning,
    Critical,
}

impl SeverityFilter {
    fn from_option(opt: Option<&str>) -> Self {
        match opt.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("info") => Self::Info,
            Some("warning") => Self::Warning,
            Some("critical") => Self::Critical,
            _ => Self::All,
        }
    }

    fn to_option(self) -> Option<String> {
        match self {
            Self::All => None,
            Self::Info => Some("info".to_string()),
            Self::Warning => Some("warning".to_string()),
            Self::Critical => Some("critical".to_string()),
        }
    }
}

/// Filters alerts matching the optional severity string (case-insensitive).
pub fn filter_alerts<'a>(
    alerts: &'a [AlertRecord],
    severity_filter: Option<&str>,
) -> Vec<&'a AlertRecord> {
    let Some(target) = severity_filter.map(str::trim).filter(|s| !s.is_empty()) else {
        return alerts.iter().collect();
    };
    alerts
        .iter()
        .filter(|alert| alert.severity.eq_ignore_ascii_case(target))
        .collect()
}

/// Formats a Unix timestamp (seconds) as a local `YYYY-MM-DD HH:MM:SS` string.
pub fn format_alert_timestamp(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| ts.to_string())
}

/// Resolves a human-readable drive label for an alert's `drive_id`.
pub fn resolve_drive_label(drive_id: Option<&str>, drives: &[DriveInfo]) -> String {
    let Some(id) = drive_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return "All drives".to_string();
    };
    if let Some(drive) = drives.iter().find(|d| d.id == id) {
        if let Some(nick) = drive
            .nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return nick.to_string();
        }
        if !drive.model.trim().is_empty() {
            return drive.model.trim().to_string();
        }
    }
    id.to_string()
}

/// Returns the uppercase badge label and semantic color for an alert severity.
pub fn severity_badge_style(severity: &str, theme: &Theme) -> (&'static str, Color32) {
    if severity.eq_ignore_ascii_case("critical") {
        ("CRITICAL", theme.health_red)
    } else if severity.eq_ignore_ascii_case("warning") {
        ("WARNING", theme.health_amber)
    } else {
        ("INFO", theme.text_muted)
    }
}

/// Formats the unacknowledged alert summary string for the view header.
pub fn format_unack_summary(warnings: u32, critical: u32) -> String {
    format!("{warnings} warning, {critical} critical unacknowledged")
}

/// Formats an alert `kind` identifier into a concise display label.
pub fn format_kind_label(kind: &str) -> String {
    kind.trim().replace('_', " ")
}

/// Renders the Alerts history, filtering, acknowledgement, and CSV export view.
pub fn render(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    render_header(ui, theme, app, snap);
    render_export_status(ui, theme);

    ui.add_space(SPACE_MD);

    let filtered = filter_alerts(&snap.alerts, app.alerts_severity_filter.as_deref());
    render_filter_bar(ui, theme, app, filtered.len(), snap.alerts.len());

    ui.add_space(SPACE_SM);
    draw_hairline(ui, theme);

    if filtered.is_empty() {
        ui.add_space(SPACE_LG);
        let is_filtered = app.alerts_severity_filter.is_some();
        render_empty_state(ui, theme, is_filtered);
        return;
    }

    let mut ack_id: Option<i64> = None;
    ScrollArea::vertical()
        .id_salt("estus_alerts_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for alert in &filtered {
                if render_alert_row(ui, theme, alert, &snap.detected_drives) {
                    ack_id = Some(alert.id);
                }
            }
        });

    if let Some(id) = ack_id {
        acknowledge_one(app, id);
    }
}

fn render_header(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let summary = format_unack_summary(snap.unack_warnings, snap.unack_critical);
    let has_unack = snap.alerts.iter().any(|a| !a.acknowledged);

    ui.horizontal(|ui| {
        theme::section_header(ui, theme, "Alerts", Some(&summary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            if theme::pill_button(ui, theme, "Export CSV", Some(AppIcon::Export), false).clicked() {
                export_alerts_csv(ui.ctx(), &snap.alerts);
            }
            ui.add_enabled_ui(has_unack, |ui| {
                if theme::pill_button(
                    ui,
                    theme,
                    "Acknowledge all",
                    Some(AppIcon::Check),
                    has_unack,
                )
                .clicked()
                {
                    acknowledge_all(app);
                }
            });
        });
    });
}

fn render_export_status(ui: &mut Ui, theme: &Theme) {
    let status_id = Id::unique(EXPORT_STATUS_ID);
    let status: Option<(String, bool)> = ui.ctx().data(|d| d.get_temp(status_id));
    let Some((msg, is_error)) = status else {
        return;
    };
    ui.add_space(SPACE_XS);
    ui.horizontal(|ui| {
        let color = if is_error {
            theme.health_red
        } else {
            theme.health_green
        };
        ui.label(
            RichText::new(msg)
                .size(FONT_LABEL)
                .font(mono_medium(FONT_LABEL))
                .color(color),
        );
        if theme::icon_button(ui, theme, AppIcon::Close, "Dismiss message").clicked() {
            ui.ctx().data_mut(|d| d.remove::<(String, bool)>(status_id));
        }
    });
}

fn render_filter_bar(
    ui: &mut Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    visible_count: usize,
    total_count: usize,
) {
    ui.horizontal(|ui| {
        let mut current = SeverityFilter::from_option(app.alerts_severity_filter.as_deref());
        let options = [
            (SeverityFilter::All, "All"),
            (SeverityFilter::Info, "Info"),
            (SeverityFilter::Warning, "Warning"),
            (SeverityFilter::Critical, "Critical"),
        ];
        if theme::segmented_control(ui, theme, "alerts_severity_filter", &mut current, &options) {
            app.alerts_severity_filter = current.to_option();
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let count_text = if visible_count == total_count {
                format!("{total_count} total")
            } else {
                format!("{visible_count} of {total_count}")
            };
            ui.label(
                RichText::new(count_text)
                    .size(FONT_LABEL)
                    .font(mono_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
        });
    });
}

/// Renders a single dense flat alert row. Returns `true` if `"Acknowledge"` was clicked.
fn render_alert_row(ui: &mut Ui, theme: &Theme, alert: &AlertRecord, drives: &[DriveInfo]) -> bool {
    let mut ack_clicked = false;
    let width = ui.available_width().max(100.0);

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let inner = ui.allocate_ui_with_layout(
        Vec2::new(width, 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.add_space(SPACE_SM);
            ui.horizontal(|ui| {
                ui.add_space(SPACE_SM);
                ui.spacing_mut().item_spacing.x = SPACE_MD;

                ui.label(
                    RichText::new(format_alert_timestamp(alert.ts))
                        .size(FONT_MONO)
                        .font(mono_medium(FONT_MONO))
                        .color(theme.text_secondary),
                );

                let (badge_text, badge_color) = severity_badge_style(&alert.severity, theme);
                theme::badge(ui, theme, badge_text, badge_color);

                let kind_label = format_kind_label(&alert.kind).to_uppercase();
                ui.label(
                    RichText::new(kind_label)
                        .size(FONT_LABEL)
                        .font(ui_medium(FONT_LABEL))
                        .color(theme.text_muted),
                );

                let drive_label = resolve_drive_label(alert.drive_id.as_deref(), drives);
                ui.label(
                    RichText::new(drive_label)
                        .size(FONT_BODY)
                        .color(theme.text_secondary),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(SPACE_SM);
                    if alert.acknowledged {
                        ui.label(
                            RichText::new("Acknowledged")
                                .size(FONT_LABEL)
                                .color(theme.text_muted),
                        );
                    } else if theme::pill_button(ui, theme, "Acknowledge", None, false).clicked() {
                        ack_clicked = true;
                    }
                });
            });

            ui.add_space(SPACE_XS);
            ui.horizontal(|ui| {
                ui.add_space(SPACE_SM);
                let msg_color = if alert.acknowledged {
                    theme.text_secondary
                } else {
                    theme.text_primary
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(&alert.message)
                            .size(FONT_BODY)
                            .color(msg_color),
                    )
                    .wrap(),
                );
                ui.add_space(SPACE_SM);
            });
            ui.add_space(SPACE_SM);
        },
    );

    let row_rect = inner.response.rect;
    let hovered = ui.interact(row_rect, ui.scope_id().with(("alert_row", alert.id)), Sense::hover()).hovered();
    if hovered {
        ui.painter().set(
            bg_idx,
            egui::Shape::rect_filled(row_rect, CornerRadius::ZERO, theme.bg_surface),
        );
    }

    let y = row_rect.bottom();
    ui.painter().line_segment(
        [Pos2::new(row_rect.left(), y), Pos2::new(row_rect.right(), y)],
        Stroke::new(1.0, theme.border_subtle),
    );

    ack_clicked
}

fn render_empty_state(ui: &mut Ui, theme: &Theme, is_filtered: bool) {
    let (title, body) = if is_filtered {
        (
            "No matching alerts",
            "No alerts match the selected severity filter. Switch back to All to see the full history.",
        )
    } else {
        (
            "No alerts recorded",
            "Spike, thermal, spare capacity, and SMART health alerts will appear here when triggered.",
        )
    };

    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::same(SPACE_LG as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.add_space(SPACE_MD);
                ui.label(
                    RichText::new(title)
                        .size(FONT_HEADING)
                        .font(ui_medium(FONT_HEADING))
                        .color(theme.text_primary),
                );
                ui.add_space(SPACE_XS);
                ui.label(
                    RichText::new(body)
                        .size(FONT_BODY)
                        .color(theme.text_secondary),
                );
                ui.add_space(SPACE_MD);
            });
        });
}

fn draw_hairline(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.center().y),
            Pos2::new(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0, theme.border_subtle),
    );
}

fn acknowledge_one(app: &SsdWatchApp, alert_id: i64) {
    if let Ok(conn) = crate::db::init_db() {
        let _ = crate::db::mark_alert_acknowledged(&conn, alert_id);
    }
    crate::app_core::refresh_alerts_state(&app.state);
}

fn acknowledge_all(app: &SsdWatchApp) {
    if let Ok(conn) = crate::db::init_db() {
        let _ = crate::db::acknowledge_all_alerts(&conn);
    }
    crate::app_core::refresh_alerts_state(&app.state);
}

fn export_alerts_csv(ctx: &egui::Context, alerts: &[AlertRecord]) {
    let status_id = Id::unique(EXPORT_STATUS_ID);
    if let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV files", &["csv"])
        .set_file_name("estus_alerts.csv")
        .set_title("Export Alerts History")
        .save_file()
    {
        let csv = crate::export::format_alerts_csv(alerts);
        let status = match crate::export::write_text_file(&path, &csv) {
            Ok(()) => (
                format!("Exported {} alerts to {}", alerts.len(), path.display()),
                false,
            ),
            Err(err) => (format!("Failed to export alerts CSV: {err}"), true),
        };
        ctx.data_mut(|d| d.insert_temp(status_id, status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_alerts() -> Vec<AlertRecord> {
        vec![
            AlertRecord {
                id: 1,
                ts: 1_700_000_000,
                drive_id: Some("drv0".to_string()),
                kind: "spike".to_string(),
                severity: "warning".to_string(),
                message: "High write volume".to_string(),
                acknowledged: false,
            },
            AlertRecord {
                id: 2,
                ts: 1_700_000_100,
                drive_id: Some("drv1".to_string()),
                kind: "critical_warning".to_string(),
                severity: "critical".to_string(),
                message: "Media error detected".to_string(),
                acknowledged: false,
            },
            AlertRecord {
                id: 3,
                ts: 1_700_000_200,
                drive_id: None,
                kind: "info_note".to_string(),
                severity: "info".to_string(),
                message: "Baseline recorded".to_string(),
                acknowledged: true,
            },
        ]
    }

    fn sample_drives() -> Vec<DriveInfo> {
        vec![
            DriveInfo {
                id: "drv0".to_string(),
                serial: "SER0".to_string(),
                model: "Samsung 980 PRO".to_string(),
                capacity_bytes: 1_000_000_000_000,
                nickname: Some("OS Drive".to_string()),
                enabled: true,
                protocol: "NVMe".to_string(),
                device_path: r"\\.\PhysicalDrive0".to_string(),
            },
            DriveInfo {
                id: "drv1".to_string(),
                serial: "SER1".to_string(),
                model: "WD Black SN850".to_string(),
                capacity_bytes: 2_000_000_000_000,
                nickname: None,
                enabled: true,
                protocol: "NVMe".to_string(),
                device_path: r"\\.\PhysicalDrive1".to_string(),
            },
        ]
    }

    #[test]
    fn test_filter_alerts_by_severity() {
        let alerts = sample_alerts();
        assert_eq!(filter_alerts(&alerts, None).len(), 3);
        assert_eq!(filter_alerts(&alerts, Some("")).len(), 3);

        let warnings = filter_alerts(&alerts, Some("warning"));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].id, 1);

        let critical = filter_alerts(&alerts, Some("CRITICAL"));
        assert_eq!(critical.len(), 1);
        assert_eq!(critical[0].id, 2);

        let info = filter_alerts(&alerts, Some("info"));
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].id, 3);
    }

    #[test]
    fn test_resolve_drive_label() {
        let drives = sample_drives();
        assert_eq!(resolve_drive_label(Some("drv0"), &drives), "OS Drive");
        assert_eq!(resolve_drive_label(Some("drv1"), &drives), "WD Black SN850");
        assert_eq!(resolve_drive_label(Some("unknown"), &drives), "unknown");
        assert_eq!(resolve_drive_label(None, &drives), "All drives");
    }

    #[test]
    fn test_severity_badge_style() {
        let theme = Theme::dark();
        assert_eq!(severity_badge_style("critical", &theme), ("CRITICAL", theme.health_red));
        assert_eq!(severity_badge_style("warning", &theme), ("WARNING", theme.health_amber));
        assert_eq!(severity_badge_style("info", &theme), ("INFO", theme.text_muted));
        assert_eq!(severity_badge_style("other", &theme), ("INFO", theme.text_muted));
    }

    #[test]
    fn test_format_helpers() {
        assert_eq!(format_unack_summary(2, 1), "2 warning, 1 critical unacknowledged");
        assert_eq!(format_kind_label("critical_warning"), "critical warning");
        let ts_str = format_alert_timestamp(1_700_000_000);
        assert_eq!(ts_str.len(), 19);
        assert!(ts_str.contains('-'));
        assert!(ts_str.contains(':'));
    }

    #[test]
    fn test_severity_filter_roundtrip() {
        assert_eq!(SeverityFilter::from_option(None), SeverityFilter::All);
        assert_eq!(SeverityFilter::All.to_option(), None);
        assert_eq!(SeverityFilter::from_option(Some("info")), SeverityFilter::Info);
        assert_eq!(SeverityFilter::Info.to_option().as_deref(), Some("info"));
        assert_eq!(SeverityFilter::from_option(Some("warning")), SeverityFilter::Warning);
        assert_eq!(SeverityFilter::Warning.to_option().as_deref(), Some("warning"));
        assert_eq!(SeverityFilter::from_option(Some("critical")), SeverityFilter::Critical);
        assert_eq!(SeverityFilter::Critical.to_option().as_deref(), Some("critical"));
    }
}
