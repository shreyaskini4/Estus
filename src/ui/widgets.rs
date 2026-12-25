use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::theme::{
    self, Theme, FONT_LABEL, FONT_METRIC, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_XS,
};

/// Renders a flat, thin segmented "life remaining" bar in the style of a Dark Souls health bar.
/// - Flat fill (`health_red_fill` when `wear_pct >= 80`, otherwise `accent`).
/// - 1px hairline outline (`border_strong`).
/// - Crisp 1px vertical tick marks every 10% across the bar width.
pub fn segmented_life_bar(
    ui: &mut Ui,
    theme: &Theme,
    wear_pct: Option<u8>,
    animate_fraction: f32,
) {
    let clamped_anim = animate_fraction.clamp(0.0, 1.0);
    let avail_w = ui.available_width().max(80.0);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_XS;

        // Metadata line directly above the bar.
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("LIFE REMAINING")
                    .size(FONT_LABEL)
                    .font(theme::ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match wear_pct {
                    Some(raw_wear) => {
                        let wear = raw_wear.min(100);
                        let remaining = 100u8.saturating_sub(wear);
                        let readout_color = if wear >= 80 {
                            theme.health_red
                        } else {
                            theme.text_secondary
                        };
                        ui.label(
                            egui::RichText::new(format!("{remaining}%  ({wear}% used)"))
                                .size(FONT_LABEL)
                                .font(theme::mono_medium(FONT_LABEL))
                                .color(readout_color),
                        );
                    }
                    None => {
                        ui.label(
                            egui::RichText::new("NO DATA")
                                .size(FONT_LABEL)
                                .font(theme::mono_medium(FONT_LABEL))
                                .color(theme.text_muted),
                        );
                    }
                }
            });
        });

        // Segmented life bar track.
        let bar_height = 14.0;
        let (rect, _resp) =
            ui.allocate_exact_size(Vec2::new(avail_w, bar_height), Sense::hover());

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let radius = CornerRadius::same(RADIUS_XS as u8);

            // Empty flat track.
            painter.rect_filled(rect, radius, theme.bg_elevated);

            // Flat remaining-life fill (no gradient, no glow).
            if let Some(raw_wear) = wear_pct {
                let wear = raw_wear.min(100);
                let remaining_frac = (100u8.saturating_sub(wear) as f32) / 100.0;
                let fill_frac = (remaining_frac * clamped_anim).clamp(0.0, 1.0);
                let inner_w = (rect.width() - 2.0).max(0.0);
                let fill_w = inner_w * fill_frac;
                if fill_w > 0.5 {
                    let fill_color = if wear >= 80 {
                        theme.health_red_fill
                    } else {
                        theme.accent
                    };
                    let fill_rect = Rect::from_min_size(
                        Pos2::new(rect.left() + 1.0, rect.top() + 1.0),
                        Vec2::new(fill_w, (rect.height() - 2.0).max(0.0)),
                    );
                    painter.rect_filled(fill_rect, CornerRadius::same(1), fill_color);
                }
            }

            // Crisp 1px vertical tick marks every 10% (10, 20, ..., 90%).
            let ppp = ui.ctx().pixels_per_point().max(1.0);
            let tick_stroke = Stroke::new(1.0, theme.bg_base);
            for step in 1..10 {
                let raw_x = rect.left() + rect.width() * (step as f32 / 10.0);
                let x = (raw_x * ppp).round() / ppp;
                painter.line_segment(
                    [
                        Pos2::new(x, rect.top() + 1.0),
                        Pos2::new(x, rect.bottom() - 1.0),
                    ],
                    tick_stroke,
                );
            }

            // Outer 1px hairline border.
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme.border_strong),
                StrokeKind::Inside,
            );
        }
    });
}

/// Renders a plain uppercase-label / large-monospace-value pair (no boxed card).
pub fn label_value(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    value: &str,
    subtext: Option<&str>,
    value_color: Color32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_XS;
        ui.label(
            egui::RichText::new(label.to_uppercase())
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
        if let Some(sub) = subtext {
            ui.label(
                egui::RichText::new(sub)
                    .size(FONT_LABEL)
                    .color(theme.text_secondary),
            );
        }
    });
}

/// Renders a horizontal row of key figures separated by subtle 1px vertical hairlines (not 4 cards).
/// Wraps cleanly into a 2-column open layout when available width is `< 680px`.
pub fn key_figures_row(
    ui: &mut Ui,
    theme: &Theme,
    figures: &[(&str, String, Option<String>, Color32)],
) {
    if figures.is_empty() {
        return;
    }

    let avail_w = ui.available_width().max(120.0);
    let divider_stroke = Stroke::new(1.0, theme.border_subtle);

    if avail_w >= 680.0 {
        let count = figures.len();
        let divider_space = SPACE_LG * 2.0;
        let col_w = ((avail_w - divider_space * (count.saturating_sub(1) as f32)) / count as f32)
            .max(100.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (idx, (label, value, subtext, color)) in figures.iter().enumerate() {
                if idx > 0 {
                    let (div_rect, _) = ui.allocate_exact_size(
                        Vec2::new(divider_space, 54.0),
                        Sense::hover(),
                    );
                    if ui.is_rect_visible(div_rect) {
                        let x = div_rect.center().x;
                        ui.painter().line_segment(
                            [
                                Pos2::new(x, div_rect.top() + 2.0),
                                Pos2::new(x, div_rect.bottom() - 2.0),
                            ],
                            divider_stroke,
                        );
                    }
                }
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        label_value(ui, theme, label, value, subtext.as_deref(), *color);
                    },
                );
            }
        });
    } else {
        // Narrow viewport (< 680px): wrap cleanly into 2 columns with subtle hairline dividers.
        let divider_space = SPACE_MD * 2.0;
        let col_w = ((avail_w - divider_space) * 0.5).max(100.0);

        for (row_idx, pair) in figures.chunks(2).enumerate() {
            if row_idx > 0 {
                ui.add_space(SPACE_MD);
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (col_idx, (label, value, subtext, color)) in pair.iter().enumerate() {
                    if col_idx > 0 {
                        let (div_rect, _) = ui.allocate_exact_size(
                            Vec2::new(divider_space, 54.0),
                            Sense::hover(),
                        );
                        if ui.is_rect_visible(div_rect) {
                            let x = div_rect.center().x;
                            ui.painter().line_segment(
                                [
                                    Pos2::new(x, div_rect.top() + 2.0),
                                    Pos2::new(x, div_rect.bottom() - 2.0),
                                ],
                                divider_stroke,
                            );
                        }
                    }
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            label_value(ui, theme, label, value, subtext.as_deref(), *color);
                        },
                    );
                }
            });
        }
    }
}

/// Renders a tiny flat sparkline (`36×14` px) of recent daily writes for sidebar drive entries.
pub fn mini_sparkline(ui: &mut Ui, theme: &Theme, values: &[f64], highlight_last: bool) {
    let size = Vec2::new(36.0, 14.0);
    let (rect, _resp) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let baseline_y = rect.bottom() - 1.0;

    if values.is_empty() {
        painter.line_segment(
            [
                Pos2::new(rect.left(), baseline_y),
                Pos2::new(rect.right(), baseline_y),
            ],
            Stroke::new(1.0, theme.border_subtle),
        );
        return;
    }

    // Show at most the last 12 points so bars stay legible inside 36px.
    let max_bars = 12usize;
    let slice = if values.len() > max_bars {
        &values[values.len() - max_bars..]
    } else {
        values
    };
    let n = slice.len();

    let max_val = slice
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);

    let gap = 1.0_f32;
    let total_gap = gap * (n.saturating_sub(1) as f32);
    let bar_w = ((rect.width() - total_gap) / n as f32).clamp(1.5, 4.0);
    let content_w = bar_w * n as f32 + total_gap;
    let start_x = rect.right() - content_w;
    let max_h = (rect.height() - 2.0).max(2.0);

    for (idx, &raw_v) in slice.iter().enumerate() {
        let is_last = idx + 1 == n;
        let x = start_x + idx as f32 * (bar_w + gap);
        let val = if raw_v.is_finite() && raw_v > 0.0 {
            raw_v
        } else {
            0.0
        };

        let bar_h = if max_val > 0.0 && val > 0.0 {
            ((val / max_val) as f32 * max_h).max(1.5)
        } else {
            1.0
        };

        let color = if max_val <= 0.0 {
            theme.border_subtle
        } else if highlight_last && is_last {
            theme.accent
        } else {
            theme.text_muted
        };

        let bar_rect = Rect::from_min_max(
            Pos2::new(x, rect.bottom() - bar_h),
            Pos2::new(x + bar_w, rect.bottom()),
        );
        painter.rect_filled(bar_rect, CornerRadius::ZERO, color);
    }
}
