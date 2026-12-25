use egui::{Align, CornerRadius, Layout, Rect, RichText, Stroke, Ui, Vec2};

use crate::advisor::{self, AdvisorFinding, ImpactLevel};
use crate::theme::{
    self, mono_medium, ui_medium, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, FONT_MONO,
    RADIUS_MD, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{SsdWatchApp, UiSnapshot};

pub fn render(ui: &mut Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    // Lazily populate advisor findings once so the UI never shells out every frame.
    if app.advisor_findings.is_none() {
        app.advisor_findings = Some(advisor::run_audit(
            &snap.top_folders_30d,
            &snap.detected_drives,
            &snap.per_drive_snapshots,
        ));
    }

    let mut rerun_requested = false;

    egui::ScrollArea::vertical()
        .id_salt("advisor_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                theme::section_header(
                    ui,
                    theme,
                    "Reduce-Writes Advisor",
                    Some(
                        "Read-only audit of Windows settings and drive placement. Nothing is changed automatically.",
                    ),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill_button(
                        ui,
                        theme,
                        "Re-run audit",
                        Some(AppIcon::Refresh),
                        false,
                    )
                    .clicked()
                    {
                        rerun_requested = true;
                    }
                });
            });

            ui.add_space(SPACE_LG);

            let findings = app.advisor_findings.as_deref().unwrap_or(&[]);
            if findings.is_empty() {
                egui::Frame::new()
                    .fill(theme.bg_surface)
                    .stroke(Stroke::new(1.0, theme.border_subtle))
                    .corner_radius(CornerRadius::same(RADIUS_MD as u8))
                    .inner_margin(egui::Margin::same(SPACE_LG as i8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("No write-amplification findings detected.")
                                .size(FONT_BODY)
                                .color(theme.text_secondary),
                        );
                    });
                return;
            }

            for finding in findings {
                render_finding_card(ui, theme, finding);
                ui.add_space(SPACE_MD);
            }
        });

    if rerun_requested {
        app.advisor_findings = Some(advisor::run_audit(
            &snap.top_folders_30d,
            &snap.detected_drives,
            &snap.per_drive_snapshots,
        ));
    }
}

/// Returns `(badge_label, badge_text_color, left_stripe_color)` for an `ImpactLevel`.
fn impact_meta(theme: &Theme, impact: &ImpactLevel) -> (&'static str, egui::Color32, egui::Color32) {
    match impact {
        ImpactLevel::High => ("HIGH", theme.health_red, theme.health_red_fill),
        ImpactLevel::Medium => ("MEDIUM", theme.accent_text, theme.accent),
        ImpactLevel::Low => ("LOW", theme.text_secondary, theme.border_strong),
    }
}

fn render_finding_card(ui: &mut Ui, theme: &Theme, finding: &AdvisorFinding) {
    let (badge_text, badge_color, stripe_color) = impact_meta(theme, &finding.estimated_impact);

    ui.push_id(&finding.id, |ui| {
        let inner = egui::Frame::new()
            .fill(theme.bg_surface)
            .stroke(Stroke::new(1.0, theme.border_subtle))
            .corner_radius(CornerRadius::same(RADIUS_MD as u8))
            .inner_margin(egui::Margin {
                left: (SPACE_LG + 3.0) as i8,
                right: SPACE_LG as i8,
                top: SPACE_LG as i8,
                bottom: SPACE_LG as i8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&finding.title)
                            .size(FONT_HEADING)
                            .font(ui_medium(FONT_HEADING))
                            .color(theme.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::badge(ui, theme, badge_text, badge_color);
                    });
                });

                ui.add_space(SPACE_SM);
                render_labeled_section(ui, theme, "FOUND:", &finding.found, theme.text_primary);

                ui.add_space(SPACE_SM);
                render_labeled_section(
                    ui,
                    theme,
                    "WHY IT MATTERS:",
                    &finding.why_it_matters,
                    theme.text_secondary,
                );

                ui.add_space(SPACE_SM);
                render_labeled_section(
                    ui,
                    theme,
                    "MANUAL STEPS:",
                    &finding.manual_steps,
                    theme.text_secondary,
                );

                if let Some(ref cmd) = finding.command {
                    ui.add_space(SPACE_MD);
                    render_command_box(ui, theme, cmd);
                }
            });

        let r = inner.response.rect;
        let stripe_rect = Rect::from_min_size(r.min, Vec2::new(3.0, r.height()));
        let stripe_radius = CornerRadius {
            nw: RADIUS_MD as u8,
            sw: RADIUS_MD as u8,
            ne: 0,
            se: 0,
        };
        ui.painter()
            .rect_filled(stripe_rect, stripe_radius, stripe_color);
    });
}

fn render_labeled_section(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    body: &str,
    body_color: egui::Color32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_XS * 0.5;
        ui.label(
            RichText::new(label)
                .size(FONT_LABEL)
                .font(ui_medium(FONT_LABEL))
                .color(theme.text_muted),
        );
        ui.label(RichText::new(body).size(FONT_BODY).color(body_color));
    });
}

fn render_command_box(ui: &mut Ui, theme: &Theme, cmd: &str) {
    egui::Frame::new()
        .fill(theme.bg_base)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_SM as u8))
        .inner_margin(egui::Margin::same(SPACE_SM as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill_button(ui, theme, "Copy command", None, false).clicked() {
                        ui.ctx().copy_text(cmd.to_string());
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(cmd)
                                    .size(FONT_MONO)
                                    .font(mono_medium(FONT_MONO))
                                    .color(theme.text_primary),
                            )
                            .selectable(true)
                            .wrap(),
                        );
                    });
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_impact_meta_colors_and_labels() {
        let theme = Theme::dark();

        let (label, badge_col, stripe_col) = impact_meta(&theme, &ImpactLevel::High);
        assert_eq!(label, "HIGH");
        assert_eq!(badge_col, theme.health_red);
        assert_eq!(stripe_col, theme.health_red_fill);

        let (label, badge_col, stripe_col) = impact_meta(&theme, &ImpactLevel::Medium);
        assert_eq!(label, "MEDIUM");
        assert_eq!(badge_col, theme.accent_text);
        assert_eq!(stripe_col, theme.accent);

        let (label, badge_col, stripe_col) = impact_meta(&theme, &ImpactLevel::Low);
        assert_eq!(label, "LOW");
        assert_eq!(badge_col, theme.text_secondary);
        assert_eq!(stripe_col, theme.border_strong);
    }
}
