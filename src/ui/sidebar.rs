use egui::{
    Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::app_core::DriveConfig;
use crate::db::DailyWrites;
use crate::smart::DriveInfo;
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_HEADING, FONT_LABEL, RADIUS_MD, RADIUS_SM, RADIUS_XS,
    SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::widgets::mini_sparkline;
use crate::ui::{format_bytes, NavTab, SsdWatchApp, UiSnapshot};

const VIEW_NAV_ITEMS: [(NavTab, AppIcon, &str); 5] = [
    (NavTab::Dashboard, AppIcon::Dashboard, "Dashboard"),
    (NavTab::Processes, AppIcon::Processes, "Processes"),
    (NavTab::Health, AppIcon::Check, "Health"),
    (NavTab::Advisor, AppIcon::Search, "Advisor"),
    (NavTab::Alerts, AppIcon::Warning, "Alerts"),
];

const FOOTER_NAV_ITEMS: [(NavTab, AppIcon, &str); 2] = [
    (NavTab::Settings, AppIcon::Settings, "Settings"),
    (NavTab::Diagnostics, AppIcon::Diagnostics, "Diagnostics"),
];

const SPARKLINE_DAYS: usize = 14;
const NAV_ROW_HEIGHT: f32 = 30.0;
const DRIVE_ROW_HEIGHT: f32 = 46.0;

/// Returns the display name for a drive (trimmed nickname if non-empty, otherwise model).
pub fn drive_display_name(drive: &DriveInfo) -> &str {
    drive
        .nickname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&drive.model)
}

/// Returns the appropriate vector icon for a drive protocol.
pub fn drive_icon(protocol: &str) -> AppIcon {
    if protocol.to_ascii_lowercase().contains("nvme") {
        AppIcon::DriveNvme
    } else {
        AppIcon::DriveSata
    }
}

/// Formats an optional wear percentage as a compact monospace label (`"3% used"` or `"--"`).
pub fn format_wear_short(wear_pct: Option<u8>) -> String {
    match wear_pct {
        Some(pct) => format!("{pct}% used"),
        None => "--".to_string(),
    }
}

/// Maps a wear percentage to a semantic severity color:
/// - `< 20%`: `theme.health_green`
/// - `20..=80%`: `theme.health_amber`
/// - `> 80%`: `theme.health_red`
pub fn wear_severity_color(theme: &Theme, wear_pct: u8) -> Color32 {
    if wear_pct < 20 {
        theme.health_green
    } else if wear_pct <= 80 {
        theme.health_amber
    } else {
        theme.health_red
    }
}

/// Formats the hover tooltip for a drive row showing nickname (if set), model, and capacity.
fn drive_hover_tooltip(drive: &DriveInfo, wear_pct: Option<u8>) -> String {
    let nickname = drive
        .nickname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cap = format_bytes(drive.capacity_bytes);
    let mut lines = Vec::with_capacity(3);
    if let Some(nick) = nickname {
        lines.push(nick.to_string());
        lines.push(format!("{} · {}", drive.model, cap));
    } else {
        lines.push(format!("{} · {}", drive.model, cap));
    }
    if !drive.enabled {
        lines.push("Disabled".to_string());
    } else if let Some(w) = wear_pct {
        lines.push(format!("{w}% used"));
    }
    lines.join("\n")
}

/// Extracts the most recent `max_days` daily total write values in decimal GB for sparklines.
pub fn recent_daily_writes_gb(daily: &[DailyWrites], max_days: usize) -> Vec<f64> {
    if max_days == 0 || daily.is_empty() {
        return Vec::new();
    }
    let start = daily.len().saturating_sub(max_days);
    daily[start..]
        .iter()
        .map(|d| d.total_bytes() as f64 / 1_000_000_000.0)
        .collect()
}

fn select_drive(app: &mut SsdWatchApp, drive_id: Option<String>) {
    if let Ok(mut s) = app.state.lock()
        && s.selected_drive_id != drive_id
    {
        s.selected_drive_id = drive_id;
        s.mark_data_changed();
    }
}

fn commit_drive_nickname(app: &mut SsdWatchApp, drive: &DriveInfo) {
    let trimmed = app.editing_nickname_buf.trim();
    let new_nickname = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };

    if let Ok(mut s) = app.state.lock() {
        let entry = s
            .settings
            .drives
            .entry(drive.id.clone())
            .or_insert_with(|| DriveConfig {
                nickname: None,
                enabled: drive.enabled,
            });
        entry.nickname = new_nickname.clone();
        let _ = s.settings.save();

        if let Some(d) = s.detected_drives.iter_mut().find(|d| d.id == drive.id) {
            d.nickname = new_nickname.clone();
        }
        s.mark_data_changed();
    }

    if let Ok(conn) = crate::db::init_db() {
        let _ = crate::db::update_drive_settings(
            &conn,
            &drive.id,
            new_nickname.as_deref(),
            drive.enabled,
        );
    }

    app.temp_drive_nicknames
        .insert(drive.id.clone(), new_nickname.unwrap_or_default());
    app.editing_drive_id = None;
    app.editing_nickname_buf.clear();
}

/// Renders the flat charcoal left sidebar (brand header, VIEW nav, DRIVES list, and pinned footer).
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let collapsed = app.sidebar_collapsed;

    let scroll_tracking_id = Id::unique("sidebar_last_scrolled_drive");
    let prev_selected: Option<String> = ui
        .data(|d| d.get_temp::<Option<String>>(scroll_tracking_id))
        .flatten();
    let selection_changed = prev_selected != snap.selected_drive_id;
    if selection_changed {
        ui.data_mut(|d| d.insert_temp(scroll_tracking_id, snap.selected_drive_id.clone()));
    }

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_XS;

        // 1. Brand header
        render_header(ui, theme, app, collapsed);
        ui.add_space(SPACE_SM);

        // 2. Primary VIEW navigation
        render_view_nav(ui, theme, app, snap, collapsed);
        ui.add_space(SPACE_SM);
        paint_divider(ui, theme);
        ui.add_space(SPACE_SM);

        // 3. Drives section (fills remaining space above pinned footer)
        let update_extra = if snap.available_update.is_some() {
            if collapsed { 28.0 } else { 24.0 }
        } else {
            0.0
        };
        let footer_reserve = (if collapsed { 114.0 } else { 112.0 }) + update_extra;
        let header_and_all_h = if collapsed { 46.0 } else { 74.0 };
        let drives_max_h = (ui.available_height() - footer_reserve - header_and_all_h).max(60.0);

        if collapsed {
            render_drives_collapsed(ui, theme, app, snap, drives_max_h, selection_changed);
        } else {
            render_drives_expanded(ui, theme, app, snap, drives_max_h, selection_changed);
        }

        // Push pinned footer to bottom edge
        let remaining = (ui.available_height() - footer_reserve).max(0.0);
        if remaining > 0.0 {
            ui.add_space(remaining);
        }

        // 4. Pinned bottom section: divider + Settings/Diagnostics + smartctl status
        render_pinned_footer(ui, theme, app, snap, collapsed);
    });
}

fn render_header(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, collapsed: bool) {
    if collapsed {
        ui.vertical_centered(|ui| {
            let (flame_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            theme::paint_icon(ui.painter(), flame_rect, AppIcon::Flame, theme.accent);
            if theme::icon_button(ui, theme, AppIcon::ChevronRight, "Expand sidebar").clicked() {
                app.sidebar_collapsed = false;
            }
        });
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            let (flame_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            theme::paint_icon(ui.painter(), flame_rect, AppIcon::Flame, theme.accent);
            ui.label(
                egui::RichText::new("ESTUS")
                    .size(FONT_HEADING)
                    .font(theme::ui_medium(FONT_HEADING))
                    .color(theme.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, theme, AppIcon::ChevronLeft, "Collapse sidebar")
                    .clicked()
                {
                    app.sidebar_collapsed = true;
                    app.editing_drive_id = None;
                }
            });
        });
    }
}

fn render_section_label(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(label)
            .size(FONT_LABEL)
            .font(theme::ui_medium(FONT_LABEL))
            .color(theme.text_muted),
    );
}

fn render_view_nav(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    collapsed: bool,
) {
    if !collapsed {
        render_section_label(ui, theme, "VIEW");
    }
    let unack_total = snap.unack_warnings.saturating_add(snap.unack_critical);
    let has_critical = snap.unack_critical > 0;
    for (tab, icon, label) in VIEW_NAV_ITEMS {
        let selected = app.active_tab == tab;
        let badge = if tab == NavTab::Alerts && unack_total > 0 {
            Some((unack_total, has_critical))
        } else {
            None
        };
        if render_nav_row(ui, theme, icon, label, selected, collapsed, badge).clicked() {
            app.active_tab = tab;
        }
    }
}

fn render_nav_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: AppIcon,
    label: &str,
    selected: bool,
    collapsed: bool,
    badge: Option<(u32, bool)>,
) -> egui::Response {
    if collapsed {
        let dot_color = badge.map(|(_, critical)| {
            if critical {
                theme.health_red_fill
            } else {
                theme.accent
            }
        });
        let tooltip = match badge {
            Some((count, _)) => format!("{label} ({count})"),
            None => label.to_string(),
        };
        let mut clicked_resp = None;
        ui.vertical_centered(|ui| {
            clicked_resp = Some(collapsed_icon_tile(ui, theme, icon, selected, dot_color, &tooltip));
        });
        clicked_resp.expect("vertical_centered runs closure once")
    } else {
        let desired = Vec2::new(ui.available_width(), NAV_ROW_HEIGHT);
        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
        if ui.is_rect_visible(rect) {
            let fill = if selected {
                theme.accent_muted
            } else if resp.hovered() {
                theme.bg_elevated
            } else {
                Color32::TRANSPARENT
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(RADIUS_MD as u8), fill);

            if selected {
                let bar = Rect::from_min_size(rect.left_top(), Vec2::new(1.5, rect.height()));
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(0), theme.accent);
            }

            let fg = if selected || resp.hovered() {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            let icon_color = if selected { theme.accent_text } else { fg };
            let icon_rect = Rect::from_center_size(
                Pos2::new(rect.left() + SPACE_MD + 4.0, rect.center().y),
                Vec2::splat(14.0),
            );
            theme::paint_icon(ui.painter(), icon_rect, icon, icon_color);
            ui.painter().text(
                Pos2::new(rect.left() + SPACE_MD + 20.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                if selected {
                    theme::ui_medium(FONT_BODY)
                } else {
                    egui::FontId::new(FONT_BODY, egui::FontFamily::Proportional)
                },
                fg,
            );

            if let Some((count, critical)) = badge {
                let count_text = if count > 99 {
                    "99+".to_string()
                } else {
                    count.to_string()
                };
                let badge_bg = if critical {
                    theme.health_red_fill
                } else {
                    theme.accent
                };
                let badge_fg = if critical {
                    if theme.is_dark {
                        theme.text_primary
                    } else {
                        theme.accent_on_fill
                    }
                } else {
                    theme.accent_on_fill
                };
                let galley = ui.painter().layout_no_wrap(
                    count_text,
                    theme::mono_medium(FONT_LABEL - 1.0),
                    badge_fg,
                );
                let pad_x = 5.0;
                let badge_w = (galley.size().x + pad_x * 2.0).max(18.0);
                let badge_h = 16.0;
                let badge_rect = Rect::from_center_size(
                    Pos2::new(rect.right() - SPACE_SM - badge_w * 0.5, rect.center().y),
                    Vec2::new(badge_w, badge_h),
                );
                ui.painter().rect_filled(
                    badge_rect,
                    CornerRadius::same(RADIUS_XS as u8),
                    badge_bg,
                );
                let text_pos = Pos2::new(
                    badge_rect.center().x - galley.size().x * 0.5,
                    badge_rect.center().y - galley.size().y * 0.5,
                );
                ui.painter().galley(text_pos, galley, badge_fg);
            }
        }
        resp
    }
}

fn render_drives_expanded(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    max_height: f32,
    selection_changed: bool,
) {
    ui.horizontal(|ui| {
        render_section_label(ui, theme, "DRIVES");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::icon_button(ui, theme, AppIcon::Rescan, "Rescan connected drives").clicked() {
                app.trigger_rescan();
            }
        });
    });

    let total_cap: u64 = snap
        .detected_drives
        .iter()
        .filter(|d| d.enabled)
        .map(|d| d.capacity_bytes)
        .sum();
    let drive_count = snap.detected_drives.len();
    let count_label = if drive_count == 1 {
        "1 drive".to_string()
    } else {
        format!("{drive_count} drives")
    };
    let all_subtitle = if total_cap > 0 {
        format!("{} · {}", format_bytes(total_cap), count_label)
    } else {
        count_label
    };
    let all_selected = snap.selected_drive_id.is_none();

    if render_all_drives_row(ui, theme, all_selected, &all_subtitle).clicked() {
        select_drive(app, None);
    }

    ui.add_space(2.0);

    egui::ScrollArea::vertical()
        .id_salt("sidebar_drives_scroll")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = SPACE_XS;
            for drive in &snap.detected_drives {
                render_drive_row_expanded(ui, theme, app, snap, drive, selection_changed);
            }
        });
}

fn render_all_drives_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    selected: bool,
    subtitle: &str,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), DRIVE_ROW_HEIGHT - 2.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let fill = if selected {
            theme.accent_muted
        } else if resp.hovered() {
            theme.bg_elevated
        } else {
            Color32::TRANSPARENT
        };

        let radius = CornerRadius::same(RADIUS_MD as u8);
        ui.painter().rect_filled(rect, radius, fill);
        if selected {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme.border_strong),
                StrokeKind::Inside,
            );
            let bar = Rect::from_min_size(rect.left_top(), Vec2::new(2.0, rect.height()));
            ui.painter()
                .rect_filled(bar, CornerRadius::same(0), theme.accent);
        }

        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + SPACE_MD + 4.0, rect.center().y),
            Vec2::splat(15.0),
        );
        let icon_color = if selected {
            theme.accent_text
        } else {
            theme.text_secondary
        };
        theme::paint_icon(ui.painter(), icon_rect, AppIcon::DriveAll, icon_color);

        let text_x = rect.left() + SPACE_MD + 20.0;
        ui.painter().text(
            Pos2::new(text_x, rect.top() + 8.0),
            Align2::LEFT_TOP,
            "All drives",
            theme::ui_medium(FONT_BODY),
            theme.text_primary,
        );
        ui.painter().text(
            Pos2::new(text_x, rect.top() + 25.0),
            Align2::LEFT_TOP,
            subtitle,
            egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace),
            theme.text_secondary,
        );
    }

    resp
}

fn render_drive_row_expanded(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    drive: &DriveInfo,
    selection_changed: bool,
) {
    let selected = snap.selected_drive_id.as_deref() == Some(drive.id.as_str());
    let is_editing = app.editing_drive_id.as_deref() == Some(drive.id.as_str());
    let drive_snap = snap.per_drive_snapshots.get(&drive.id);
    let wear_pct = drive_snap.map(|s| s.percent_used);
    let wear_text = format_wear_short(wear_pct);
    let wear_color = if !drive.enabled {
        theme.text_muted
    } else if let Some(wear) = wear_pct {
        wear_severity_color(theme, wear)
    } else {
        theme.text_muted
    };

    let recent_gb = snap
        .per_drive_daily_writes
        .get(&drive.id)
        .map(|days| recent_daily_writes_gb(days, SPARKLINE_DAYS))
        .unwrap_or_default();

    let row_id = ui.scope_id().with(("drive_row", &drive.id));
    let hovered = ui
        .ctx()
        .read_response(row_id)
        .is_some_and(|r| r.hovered());

    let fill = if selected {
        theme.accent_muted
    } else if hovered && !is_editing {
        theme.bg_elevated
    } else {
        Color32::TRANSPARENT
    };
    let border = if selected {
        Stroke::new(1.0, theme.border_strong)
    } else {
        Stroke::NONE
    };

    let frame_resp = egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::symmetric(SPACE_SM as i8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if is_editing {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_XS;
                    let edit_w = (ui.available_width() - 60.0).max(60.0);
                    let resp = ui.add_sized(
                        Vec2::new(edit_w, 24.0),
                        egui::TextEdit::singleline(&mut app.editing_nickname_buf)
                            .hint_text("Drive nickname"),
                    );
                    resp.request_focus();
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));

                    if theme::icon_button(ui, theme, AppIcon::Check, "Save nickname").clicked()
                        || enter
                    {
                        commit_drive_nickname(app, drive);
                    } else if theme::icon_button(ui, theme, AppIcon::Close, "Cancel").clicked()
                        || escape
                    {
                        app.editing_drive_id = None;
                        app.editing_nickname_buf.clear();
                    }
                });
            } else {
                ui.spacing_mut().item_spacing.y = 2.0;

                // Top line: nickname (or model if no nickname) + right-aligned pencil icon
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_XS;
                    let name = drive_display_name(drive);
                    let name_color = if !drive.enabled {
                        theme.text_muted
                    } else {
                        theme.text_primary
                    };

                    let right_reserve = 26.0;
                    let name_w = (ui.available_width() - right_reserve).max(40.0);
                    ui.add_sized(
                        Vec2::new(name_w, 18.0),
                        egui::Label::new(
                            egui::RichText::new(name)
                                .size(FONT_BODY)
                                .font(theme::ui_medium(FONT_BODY))
                                .color(name_color),
                        )
                        .truncate(),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if theme::icon_button(ui, theme, AppIcon::Pencil, "Rename drive").clicked()
                        {
                            app.editing_drive_id = Some(drive.id.clone());
                            app.editing_nickname_buf = drive
                                .nickname
                                .clone()
                                .filter(|n| !n.trim().is_empty())
                                .unwrap_or_else(|| drive.model.clone());
                        }
                    });
                });

                // Bottom line: capacity + "{pct}% used" (never duplicating model) + inline sparkline
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_XS;
                    let cap_text = if drive.enabled {
                        format_bytes(drive.capacity_bytes)
                    } else {
                        format!("{} (off)", format_bytes(drive.capacity_bytes))
                    };
                    ui.label(
                        egui::RichText::new(cap_text)
                            .size(FONT_LABEL)
                            .font(egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace))
                            .color(theme.text_secondary),
                    );
                    if drive.enabled && wear_pct.is_some() {
                        ui.label(
                            egui::RichText::new("·")
                                .size(FONT_LABEL)
                                .color(theme.text_muted),
                        );
                        ui.label(
                            egui::RichText::new(&wear_text)
                                .size(FONT_LABEL)
                                .font(theme::mono_medium(FONT_LABEL))
                                .color(wear_color),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        mini_sparkline(ui, theme, &recent_gb, true);
                    });
                });
            }
        });

    let rect = frame_resp.response.rect;
    if selected && !is_editing && ui.is_rect_visible(rect) {
        let bar = Rect::from_min_size(rect.left_top(), Vec2::new(2.0, rect.height()));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(0), theme.accent);
    }

    if !is_editing {
        let click_resp = ui
            .interact(rect, row_id, Sense::click())
            .on_hover_text(drive_hover_tooltip(drive, wear_pct));
        if selected && selection_changed {
            click_resp.scroll_to_me(None);
        }
        if click_resp.clicked() {
            select_drive(app, Some(drive.id.clone()));
        }
    }
}

fn render_drives_collapsed(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    max_height: f32,
    selection_changed: bool,
) {
    let all_selected = snap.selected_drive_id.is_none();
    ui.vertical_centered(|ui| {
        if collapsed_icon_tile(
            ui,
            theme,
            AppIcon::DriveAll,
            all_selected,
            None,
            &format!("All drives ({})", snap.detected_drives.len()),
        )
        .clicked()
        {
            select_drive(app, None);
        }

        egui::ScrollArea::vertical()
            .id_salt("sidebar_drives_collapsed_scroll")
            .max_height(max_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = SPACE_XS;
                    for drive in &snap.detected_drives {
                        let selected =
                            snap.selected_drive_id.as_deref() == Some(drive.id.as_str());
                        let wear_pct =
                            snap.per_drive_snapshots.get(&drive.id).map(|s| s.percent_used);
                        let dot_color = if !drive.enabled {
                            theme.text_muted
                        } else if let Some(w) = wear_pct {
                            theme.health_fill_color(w)
                        } else {
                            theme.text_muted
                        };
                        let tooltip = drive_hover_tooltip(drive, wear_pct);

                        let resp = collapsed_icon_tile(
                            ui,
                            theme,
                            drive_icon(&drive.protocol),
                            selected,
                            Some(dot_color),
                            &tooltip,
                        );
                        if selected && selection_changed {
                            resp.scroll_to_me(None);
                        }
                        if resp.clicked() {
                            select_drive(app, Some(drive.id.clone()));
                        }
                    }
                });
            });
    });
}

fn collapsed_icon_tile(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: AppIcon,
    selected: bool,
    dot_color: Option<Color32>,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            theme.accent_muted
        } else if resp.hovered() {
            theme.bg_elevated
        } else {
            Color32::TRANSPARENT
        };
        let radius = CornerRadius::same(RADIUS_SM as u8);
        ui.painter().rect_filled(rect, radius, fill);
        if selected {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme.border_strong),
                StrokeKind::Inside,
            );
            let bar = Rect::from_min_size(rect.left_top(), Vec2::new(2.0, rect.height()));
            ui.painter()
                .rect_filled(bar, CornerRadius::same(0), theme.accent);
        }
        let icon_color = if selected {
            theme.accent_text
        } else if resp.hovered() {
            theme.text_primary
        } else {
            theme.text_secondary
        };
        theme::paint_icon(ui.painter(), rect.shrink(8.0), icon, icon_color);
        if let Some(dot) = dot_color {
            let dot_rect = Rect::from_center_size(
                Pos2::new(rect.right() - 6.0, rect.top() + 6.0),
                Vec2::splat(5.0),
            );
            ui.painter()
                .rect_filled(dot_rect, CornerRadius::same(RADIUS_XS as u8), dot);
        }
    }
    resp.on_hover_text(tooltip)
}

fn render_pinned_footer(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    collapsed: bool,
) {
    paint_divider(ui, theme);
    ui.add_space(SPACE_XS);

    for (tab, icon, label) in FOOTER_NAV_ITEMS {
        let selected = app.active_tab == tab;
        if render_nav_row(ui, theme, icon, label, selected, collapsed, None).clicked() {
            app.active_tab = tab;
        }
    }

    ui.add_space(SPACE_XS);
    if let Some(ref info) = snap.available_update {
        render_update_link(ui, theme, info, collapsed);
        ui.add_space(2.0);
    }
    render_smartctl_status(ui, theme, app, snap, collapsed);
}

fn render_update_link(
    ui: &mut egui::Ui,
    theme: &Theme,
    info: &crate::update_check::UpdateInfo,
    collapsed: bool,
) {
    let ver = info.version.trim_start_matches(['v', 'V']);
    let link_text = format!("Update available: v{ver}");

    if collapsed {
        ui.vertical_centered(|ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            if ui.is_rect_visible(rect) {
                if resp.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(RADIUS_SM as u8),
                        theme.bg_elevated,
                    );
                }
                theme::paint_icon(ui.painter(), rect.shrink(5.0), AppIcon::Export, theme.accent_text);
            }
            if resp.on_hover_text(&link_text).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&info.html_url));
            }
        });
    } else {
        let desired = Vec2::new(ui.available_width(), 22.0);
        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
        if ui.is_rect_visible(rect) {
            if resp.hovered() {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(RADIUS_SM as u8),
                    theme.bg_elevated,
                );
            }
            let text_pos = Pos2::new(rect.left() + SPACE_MD, rect.center().y);
            ui.painter().text(
                text_pos,
                Align2::LEFT_CENTER,
                &link_text,
                theme::ui_medium(FONT_LABEL),
                theme.accent_text,
            );
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(&info.html_url));
        }
    }
}

fn render_smartctl_status(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    collapsed: bool,
) {
    let found = snap.resolved_smartctl_path.is_some();
    let status_text_color = if found {
        theme.health_green
    } else {
        theme.health_red
    };
    let status_fill_color = if found {
        theme.health_green_fill
    } else {
        theme.health_red_fill
    };
    let status_text = if found {
        "smartctl OK"
    } else {
        "smartctl missing"
    };

    if collapsed {
        ui.vertical_centered(|ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            if ui.is_rect_visible(rect) {
                if resp.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(RADIUS_SM as u8),
                        theme.bg_elevated,
                    );
                }
                let tick = Rect::from_center_size(rect.center(), Vec2::splat(6.0));
                ui.painter().rect_filled(
                    tick,
                    CornerRadius::same(RADIUS_XS as u8),
                    status_fill_color,
                );
            }
            if resp.on_hover_text(status_text).clicked() {
                app.active_tab = NavTab::Diagnostics;
            }
        });
    } else {
        let desired = Vec2::new(ui.available_width(), 22.0);
        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
        if ui.is_rect_visible(rect) {
            if resp.hovered() {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(RADIUS_SM as u8),
                    theme.bg_elevated,
                );
            }
            let tick = Rect::from_center_size(
                Pos2::new(rect.left() + SPACE_MD + 2.0, rect.center().y),
                Vec2::splat(6.0),
            );
            ui.painter().rect_filled(
                tick,
                CornerRadius::same(RADIUS_XS as u8),
                status_fill_color,
            );
            ui.painter().text(
                Pos2::new(rect.left() + SPACE_MD + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                status_text,
                egui::FontId::new(FONT_LABEL, egui::FontFamily::Monospace),
                status_text_color,
            );
        }
        if resp.on_hover_text("Open Diagnostics").clicked() {
            app.active_tab = NavTab::Diagnostics;
        }
    }
}

fn paint_divider(ui: &mut egui::Ui, theme: &Theme) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn sample_drive(nickname: Option<&str>, protocol: &str) -> DriveInfo {
        DriveInfo {
            id: "S1_Samsung".to_string(),
            serial: "S1".to_string(),
            model: "Samsung 990 Pro".to_string(),
            capacity_bytes: 2_000_000_000_000,
            protocol: protocol.to_string(),
            device_path: "/dev/nvme0".to_string(),
            nickname: nickname.map(str::to_string),
            enabled: true,
        }
    }

    #[test]
    fn test_drive_display_name_prefers_non_empty_nickname() {
        let with_nick = sample_drive(Some("OS Drive"), "NVMe");
        assert_eq!(drive_display_name(&with_nick), "OS Drive");

        let blank_nick = sample_drive(Some("   "), "NVMe");
        assert_eq!(drive_display_name(&blank_nick), "Samsung 990 Pro");

        let no_nick = sample_drive(None, "SATA");
        assert_eq!(drive_display_name(&no_nick), "Samsung 990 Pro");
    }

    #[test]
    fn test_drive_icon_protocol_mapping() {
        assert_eq!(drive_icon("NVMe"), AppIcon::DriveNvme);
        assert_eq!(drive_icon("nvme"), AppIcon::DriveNvme);
        assert_eq!(drive_icon("SATA"), AppIcon::DriveSata);
        assert_eq!(drive_icon("ATA"), AppIcon::DriveSata);
    }

    #[test]
    fn test_format_wear_short() {
        assert_eq!(format_wear_short(Some(0)), "0% used");
        assert_eq!(format_wear_short(Some(3)), "3% used");
        assert_eq!(format_wear_short(Some(100)), "100% used");
        assert_eq!(format_wear_short(None), "--");
    }

    #[test]
    fn test_wear_severity_color_thresholds() {
        let theme = Theme::dark();
        assert_eq!(wear_severity_color(&theme, 0), theme.health_green);
        assert_eq!(wear_severity_color(&theme, 19), theme.health_green);
        assert_eq!(wear_severity_color(&theme, 20), theme.health_amber);
        assert_eq!(wear_severity_color(&theme, 50), theme.health_amber);
        assert_eq!(wear_severity_color(&theme, 80), theme.health_amber);
        assert_eq!(wear_severity_color(&theme, 81), theme.health_red);
        assert_eq!(wear_severity_color(&theme, 100), theme.health_red);
    }

    #[test]
    fn test_nav_items_order() {
        let tabs: Vec<NavTab> = VIEW_NAV_ITEMS.iter().map(|(t, _, _)| *t).collect();
        assert_eq!(
            tabs,
            vec![
                NavTab::Dashboard,
                NavTab::Processes,
                NavTab::Health,
                NavTab::Advisor,
                NavTab::Alerts,
            ]
        );
        let footer_tabs: Vec<NavTab> = FOOTER_NAV_ITEMS.iter().map(|(t, _, _)| *t).collect();
        assert_eq!(footer_tabs, vec![NavTab::Settings, NavTab::Diagnostics]);
    }

    #[test]
    fn test_recent_daily_writes_gb_truncates_to_tail() {
        let base_date = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let days: Vec<DailyWrites> = (0..5)
            .map(|i| DailyWrites {
                date: base_date + chrono::Days::new(i),
                active_bytes: (i + 1) * 1_000_000_000,
                gap_bytes: 500_000_000,
            })
            .collect();

        let tail = recent_daily_writes_gb(&days, 3);
        assert_eq!(tail.len(), 3);
        assert!((tail[0] - 3.5).abs() < 1e-6);
        assert!((tail[1] - 4.5).abs() < 1e-6);
        assert!((tail[2] - 5.5).abs() < 1e-6);

        assert!(recent_daily_writes_gb(&[], 14).is_empty());
        assert!(recent_daily_writes_gb(&days, 0).is_empty());
    }
}
