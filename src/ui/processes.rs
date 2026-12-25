use egui::{
    Align2, CornerRadius, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_LABEL, FONT_MONO, RADIUS_SM, RADIUS_XS, SPACE_LG,
    SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{format_bytes, SsdWatchApp, TimeFilter, UiSnapshot};

const ROW_HEIGHT: f32 = 26.0;
const HEADER_HEIGHT: f32 = 26.0;
const MAX_SHARE_BAR_WIDTH: f32 = 140.0;
const SIDE_BY_SIDE_MIN_WIDTH: f32 = 820.0;
const SORT_STATE_ID: &str = "estus_process_sort_state";
const FOLDER_SORT_STATE_ID: &str = "estus_folder_sort_state";

/// Active sort column for the process table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Share,
    Written,
}

/// Persisted sort state stored in `egui::Context` data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortState {
    pub column: SortColumn,
    pub ascending: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self {
            column: SortColumn::Written,
            ascending: false,
        }
    }
}

impl SortState {
    fn toggle(&mut self, column: SortColumn) {
        if self.column == column {
            self.ascending = !self.ascending;
        } else {
            self.column = column;
            self.ascending = matches!(column, SortColumn::Name);
        }
    }

    fn indicator(self, column: SortColumn) -> &'static str {
        if self.column != column {
            ""
        } else if self.ascending {
            " ^"
        } else {
            " v"
        }
    }
}

/// A single filtered process row with precomputed rank and share percentage.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRow {
    pub rank: usize,
    pub name: String,
    pub bytes: u64,
    pub share_pct: f64,
}

/// Filters process write entries by case-insensitive substring while preserving original rank
/// and computing share percentage against the unfiltered period total.
pub fn filter_process_rows(entries: &[(String, u64)], query: &str) -> (Vec<ProcessRow>, u64) {
    let total_bytes: u64 = entries.iter().map(|(_, b)| *b).sum();
    let needle = query.trim().to_ascii_lowercase();

    let rows = entries
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
        .map(|(idx, (name, bytes))| {
            let share_pct = if total_bytes > 0 {
                (*bytes as f64 / total_bytes as f64) * 100.0
            } else {
                0.0
            };
            ProcessRow {
                rank: idx + 1,
                name: name.clone(),
                bytes: *bytes,
                share_pct,
            }
        })
        .collect();

    (rows, total_bytes)
}

/// Sorts process rows in place according to `state`, using name as a stable tiebreaker.
pub fn sort_process_rows(rows: &mut [ProcessRow], state: SortState) {
    rows.sort_by(|a, b| {
        let ord = match state.column {
            SortColumn::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            SortColumn::Share => a
                .share_pct
                .partial_cmp(&b.share_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
            SortColumn::Written => a
                .bytes
                .cmp(&b.bytes)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
        };
        if state.ascending {
            ord
        } else {
            ord.reverse()
        }
    });
}

/// Renders the full searchable Processes & Top Folders view with time-range filter,
/// honest write-source notice, and sortable dense tables.
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_MD;

        render_section_header(ui, theme, app, "processes_time_filter");
        render_source_notice(ui, theme, snap);
        render_search_bar(ui, theme, app);

        let proc_source = active_source(app.time_filter, snap);
        let (mut proc_rows, proc_total_bytes) =
            filter_process_rows(proc_source, &app.process_filter);
        let proc_sort_state = load_sort_state(ui, SORT_STATE_ID);
        sort_process_rows(&mut proc_rows, proc_sort_state);

        let folder_source = active_folder_source(app.time_filter, snap);
        let (mut folder_rows, folder_total_bytes) =
            filter_process_rows(folder_source, &app.process_filter);
        let folder_sort_state = load_sort_state(ui, FOLDER_SORT_STATE_ID);
        sort_process_rows(&mut folder_rows, folder_sort_state);

        let folder_empty_subtitle = match snap.write_source {
            crate::etw::WriteSource::Sysinfo => {
                "Per-folder attribution requires ETW (run as Administrator)."
            }
            crate::etw::WriteSource::Etw => {
                "Folder write deltas will appear here after the next ETW flush cycle."
            }
        };

        egui::ScrollArea::vertical()
            .id_salt("processes_list_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                if avail_w >= SIDE_BY_SIDE_MIN_WIDTH {
                    let col_gap = SPACE_LG;
                    let col_w = ((avail_w - col_gap) * 0.5).floor();
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, ui.available_height()),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = SPACE_XS;
                                render_table_sub_header(ui, theme, "PROCESSES");
                                render_table_body(
                                    ui,
                                    theme,
                                    TableConfig {
                                        name_header: "PROCESS",
                                        sort_state_id: SORT_STATE_ID,
                                        id_prefix: "proc",
                                        empty_icon: AppIcon::Processes,
                                        empty_title: "No process write activity recorded yet",
                                        empty_subtitle: "Process I/O deltas will appear here after the next background polling cycle.",
                                        no_match_title: "No matching processes",
                                        mono_name: false,
                                    },
                                    proc_source.is_empty(),
                                    &proc_rows,
                                    proc_total_bytes,
                                    proc_sort_state,
                                );
                            },
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, ui.available_height()),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = SPACE_XS;
                                render_table_sub_header(ui, theme, "TOP FOLDERS");
                                render_table_body(
                                    ui,
                                    theme,
                                    TableConfig {
                                        name_header: "FOLDER",
                                        sort_state_id: FOLDER_SORT_STATE_ID,
                                        id_prefix: "folder",
                                        empty_icon: AppIcon::Folder,
                                        empty_title: "No folder write activity recorded yet",
                                        empty_subtitle: folder_empty_subtitle,
                                        no_match_title: "No matching folders",
                                        mono_name: true,
                                    },
                                    folder_source.is_empty(),
                                    &folder_rows,
                                    folder_total_bytes,
                                    folder_sort_state,
                                );
                            },
                        );
                    });
                } else {
                    ui.spacing_mut().item_spacing.y = SPACE_LG;
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = SPACE_XS;
                        render_table_sub_header(ui, theme, "PROCESSES");
                        render_table_body(
                            ui,
                            theme,
                            TableConfig {
                                name_header: "PROCESS",
                                sort_state_id: SORT_STATE_ID,
                                id_prefix: "proc",
                                empty_icon: AppIcon::Processes,
                                empty_title: "No process write activity recorded yet",
                                empty_subtitle: "Process I/O deltas will appear here after the next background polling cycle.",
                                no_match_title: "No matching processes",
                                mono_name: false,
                            },
                            proc_source.is_empty(),
                            &proc_rows,
                            proc_total_bytes,
                            proc_sort_state,
                        );
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = SPACE_XS;
                        render_table_sub_header(ui, theme, "TOP FOLDERS");
                        render_table_body(
                            ui,
                            theme,
                            TableConfig {
                                name_header: "FOLDER",
                                sort_state_id: FOLDER_SORT_STATE_ID,
                                id_prefix: "folder",
                                empty_icon: AppIcon::Folder,
                                empty_title: "No folder write activity recorded yet",
                                empty_subtitle: folder_empty_subtitle,
                                no_match_title: "No matching folders",
                                mono_name: true,
                            },
                            folder_source.is_empty(),
                            &folder_rows,
                            folder_total_bytes,
                            folder_sort_state,
                        );
                    });
                }
            });
    });
}

/// Renders a compact, non-scrolling process table section suitable for embedding inside Dashboard.
pub fn render_embedded(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    max_rows: Option<usize>,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_MD;

        render_section_header(ui, theme, app, "dashboard_processes_time_filter");

        let source = active_source(app.time_filter, snap);
        let (mut rows, total_bytes) = filter_process_rows(source, "");
        let sort_state = load_sort_state(ui, SORT_STATE_ID);
        sort_process_rows(&mut rows, sort_state);
        if let Some(limit) = max_rows {
            rows.truncate(limit);
        }

        render_table_body(
            ui,
            theme,
            TableConfig {
                name_header: "PROCESS",
                sort_state_id: SORT_STATE_ID,
                id_prefix: "emb_proc",
                empty_icon: AppIcon::Processes,
                empty_title: "No process write activity recorded yet",
                empty_subtitle: "Process I/O deltas will appear here after the next background polling cycle.",
                no_match_title: "No matching processes",
                mono_name: false,
            },
            source.is_empty(),
            &rows,
            total_bytes,
            sort_state,
        );
    });
}

fn active_source(filter: TimeFilter, snap: &UiSnapshot) -> &[(String, u64)] {
    match filter {
        TimeFilter::Today => &snap.top_today,
        TimeFilter::SevenDays => &snap.top_7d,
        TimeFilter::ThirtyDays => &snap.top_30d,
    }
}

fn active_folder_source(filter: TimeFilter, snap: &UiSnapshot) -> &[(String, u64)] {
    match filter {
        TimeFilter::Today => &snap.top_folders_today,
        TimeFilter::SevenDays => &snap.top_folders_7d,
        TimeFilter::ThirtyDays => &snap.top_folders_30d,
    }
}

fn render_source_notice(ui: &mut egui::Ui, theme: &Theme, snap: &UiSnapshot) {
    let is_fallback = matches!(snap.write_source, crate::etw::WriteSource::Sysinfo);
    let accent_color = if is_fallback {
        theme.accent
    } else {
        theme.text_muted
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_XS + 2.0;
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(6.0, 14.0), Sense::hover());
        let square = Rect::from_center_size(dot_rect.center(), Vec2::splat(5.0));
        ui.painter()
            .rect_filled(square, CornerRadius::same(1), accent_color);

        ui.label(
            egui::RichText::new(snap.write_source.honest_label())
                .size(FONT_LABEL)
                .color(theme.text_muted),
        );

        if let Some(reason) = snap.etw_fallback_reason.as_deref() {
            let trimmed = reason.trim();
            if !trimmed.is_empty() {
                ui.label(
                    egui::RichText::new(format!("({trimmed})"))
                        .size(FONT_LABEL)
                        .color(theme.text_secondary),
                );
            }
        }
    });
}

fn render_table_sub_header(ui: &mut egui::Ui, theme: &Theme, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .size(FONT_LABEL)
            .font(theme::ui_medium(FONT_LABEL))
            .color(theme.text_muted),
    );
}

fn render_section_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    control_id: &str,
) {
    ui.horizontal_wrapped(|ui| {
        theme::section_header(
            ui,
            theme,
            "Top Writing Processes",
            Some("Estimated share of SSD writes (system-wide)"),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            theme::segmented_control(
                ui,
                theme,
                control_id,
                &mut app.time_filter,
                &[
                    (TimeFilter::Today, "Today"),
                    (TimeFilter::SevenDays, "7d"),
                    (TimeFilter::ThirtyDays, "30d"),
                ],
            );
        });
    });
}

fn load_sort_state(ui: &egui::Ui, state_id: &str) -> SortState {
    ui.ctx()
        .data(|d| d.get_temp::<SortState>(Id::unique(state_id)))
        .unwrap_or_default()
}

fn store_sort_state(ui: &egui::Ui, state_id: &str, state: SortState) {
    ui.ctx()
        .data_mut(|d| d.insert_temp(Id::unique(state_id), state));
}

struct TableConfig<'a> {
    name_header: &'a str,
    sort_state_id: &'a str,
    id_prefix: &'a str,
    empty_icon: AppIcon,
    empty_title: &'a str,
    empty_subtitle: &'a str,
    no_match_title: &'a str,
    mono_name: bool,
}

fn render_table_body(
    ui: &mut egui::Ui,
    theme: &Theme,
    cfg: TableConfig<'_>,
    source_empty: bool,
    rows: &[ProcessRow],
    total_bytes: u64,
    mut sort_state: SortState,
) {
    if source_empty {
        render_empty_state(
            ui,
            theme,
            cfg.empty_icon,
            cfg.empty_title,
            cfg.empty_subtitle,
        );
        return;
    }

    if rows.is_empty() {
        render_empty_state(
            ui,
            theme,
            cfg.empty_icon,
            cfg.no_match_title,
            "Try clearing or adjusting your search filter.",
        );
        return;
    }

    if let Some(clicked_col) =
        render_table_header(ui, theme, sort_state, cfg.name_header, cfg.id_prefix)
    {
        sort_state.toggle(clicked_col);
        store_sort_state(ui, cfg.sort_state_id, sort_state);
    }
    paint_row_divider(ui, theme);

    for row in rows {
        render_process_row(ui, theme, row, total_bytes, cfg.mono_name);
        paint_row_divider(ui, theme);
    }
}

fn render_search_bar(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp) {
    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_SM as u8))
        .inner_margin(egui::Margin::symmetric(SPACE_MD as i8, SPACE_XS as i8 + 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_SM;
                let (search_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                theme::paint_icon(ui.painter(), search_rect, AppIcon::Search, theme.text_muted);

                let clear_reserve = if app.process_filter.is_empty() {
                    0.0
                } else {
                    32.0
                };
                let edit_w = (ui.available_width() - clear_reserve).max(120.0);
                ui.add_sized(
                    Vec2::new(edit_w, 24.0),
                    egui::TextEdit::singleline(&mut app.process_filter)
                        .hint_text("Filter processes & folders...")
                        .frame(egui::Frame::NONE),
                );

                if !app.process_filter.is_empty()
                    && theme::icon_button(ui, theme, AppIcon::Close, "Clear filter").clicked()
                {
                    app.process_filter.clear();
                }
            });
        });
}

fn render_table_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    sort_state: SortState,
    name_header: &str,
    id_prefix: &str,
) -> Option<SortColumn> {
    let available_w = ui.available_width().max(240.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(available_w, HEADER_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }

    let layout = RowColumns::compute(rect);
    let mut clicked = None;

    let name_rect = Rect::from_min_max(
        Pos2::new(layout.name_left, rect.top()),
        Pos2::new(
            (layout.name_left + layout.name_width).max(layout.name_left + 40.0),
            rect.bottom(),
        ),
    );
    let share_left = if layout.bar_width > 24.0 {
        layout.bar_left
    } else {
        layout.pct_right - 56.0
    };
    let share_rect = Rect::from_min_max(
        Pos2::new(share_left, rect.top()),
        Pos2::new(layout.pct_right, rect.bottom()),
    );
    let written_rect = Rect::from_min_max(
        Pos2::new(layout.size_right - 96.0, rect.top()),
        Pos2::new(layout.size_right, rect.bottom()),
    );

    if header_cell(
        ui,
        theme,
        name_rect,
        &format!("{name_header}{}", sort_state.indicator(SortColumn::Name)),
        Align2::LEFT_CENTER,
        sort_state.column == SortColumn::Name,
        &format!("{id_prefix}_sort_col_name"),
    ) {
        clicked = Some(SortColumn::Name);
    }

    if header_cell(
        ui,
        theme,
        share_rect,
        &format!("SHARE{}", sort_state.indicator(SortColumn::Share)),
        Align2::RIGHT_CENTER,
        sort_state.column == SortColumn::Share,
        &format!("{id_prefix}_sort_col_share"),
    ) {
        clicked = Some(SortColumn::Share);
    }

    if header_cell(
        ui,
        theme,
        written_rect,
        &format!("EST. WRITTEN{}", sort_state.indicator(SortColumn::Written)),
        Align2::RIGHT_CENTER,
        sort_state.column == SortColumn::Written,
        &format!("{id_prefix}_sort_col_written"),
    ) {
        clicked = Some(SortColumn::Written);
    }

    clicked
}

fn header_cell(
    ui: &mut egui::Ui,
    theme: &Theme,
    rect: Rect,
    text: &str,
    align: Align2,
    active: bool,
    id_salt: &str,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), Sense::click());
    let color = if active || resp.hovered() {
        theme.text_primary
    } else {
        theme.text_muted
    };
    let pos = match align {
        Align2::LEFT_CENTER => Pos2::new(rect.left(), rect.center().y),
        _ => Pos2::new(rect.right(), rect.center().y),
    };
    ui.painter()
        .text(pos, align, text, theme::ui_medium(FONT_LABEL), color);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn render_process_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    row: &ProcessRow,
    total_bytes: u64,
    mono_name: bool,
) {
    let available_w = ui.available_width().max(240.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(available_w, ROW_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, theme.bg_elevated);
    }

    let layout = RowColumns::compute(rect);
    let mono_font = FontId::new(FONT_MONO, FontFamily::Monospace);
    let name_font = if mono_name {
        mono_font.clone()
    } else {
        FontId::new(FONT_BODY, FontFamily::Proportional)
    };

    // Executable name or folder path (clipped cleanly to its column)
    let name_clip = Rect::from_min_max(
        Pos2::new(layout.name_left, rect.top()),
        Pos2::new(
            (layout.name_left + layout.name_width).max(layout.name_left),
            rect.bottom(),
        ),
    );
    ui.painter().with_clip_rect(name_clip).text(
        Pos2::new(layout.name_left, rect.center().y),
        Align2::LEFT_CENTER,
        &row.name,
        name_font,
        theme.text_primary,
    );

    if mono_name && resp.hovered() {
        resp.on_hover_text(&row.name);
    }

    // Inline flat horizontal share bar
    if layout.bar_width > 24.0 {
        let bar_rect = Rect::from_min_size(
            Pos2::new(layout.bar_left, rect.center().y - 3.0),
            Vec2::new(layout.bar_width, 6.0),
        );
        ui.painter().rect_filled(
            bar_rect,
            CornerRadius::same(RADIUS_XS as u8),
            theme.bg_surface,
        );
        ui.painter().rect_stroke(
            bar_rect,
            CornerRadius::same(RADIUS_XS as u8),
            Stroke::new(1.0, theme.border_subtle),
            StrokeKind::Inside,
        );

        let frac = if total_bytes > 0 {
            (row.bytes as f32 / total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_w = (bar_rect.width() * frac).max(if row.bytes > 0 { 2.0 } else { 0.0 });
        if fill_w > 0.5 {
            let fill_color = if row.rank <= 3 {
                theme.accent
            } else {
                theme.text_muted.gamma_multiply(0.75)
            };
            let fill_rect =
                Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(RADIUS_XS as u8), fill_color);
        }
    }

    // Right-aligned Share %
    ui.painter().text(
        Pos2::new(layout.pct_right, rect.center().y),
        Align2::RIGHT_CENTER,
        format!("{:.1}%", row.share_pct),
        mono_font.clone(),
        theme.text_secondary,
    );

    // Right-aligned Estimated Written
    ui.painter().text(
        Pos2::new(layout.size_right, rect.center().y),
        Align2::RIGHT_CENTER,
        format_bytes(row.bytes),
        mono_font,
        theme.text_primary,
    );
}

struct RowColumns {
    name_left: f32,
    name_width: f32,
    bar_left: f32,
    bar_width: f32,
    pct_right: f32,
    size_right: f32,
}

impl RowColumns {
    fn compute(rect: Rect) -> Self {
        let pad = 4.0;
        let pct_w = 50.0;
        let size_w = 88.0;
        let bar_gap = 12.0;

        let name_left = rect.left() + pad;
        let size_right = rect.right() - pad;
        let pct_right = size_right - size_w - 12.0;

        let middle_right = pct_right - pct_w - 10.0;
        let middle_w = (middle_right - name_left).max(80.0);

        let min_name_w = 148.0;
        let (name_width, bar_left, bar_width) = if middle_w >= min_name_w + bar_gap + 36.0 {
            let bw = (middle_w - min_name_w - bar_gap).clamp(0.0, MAX_SHARE_BAR_WIDTH);
            let bl = middle_right - bw;
            let nw = (bl - bar_gap - name_left).max(min_name_w);
            (nw, bl, bw)
        } else {
            (middle_w, middle_right, 0.0)
        };

        Self {
            name_left,
            name_width,
            bar_left,
            bar_width,
            pct_right,
            size_right,
        }
    }
}

fn paint_row_divider(ui: &mut egui::Ui, theme: &Theme) {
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

fn render_empty_state(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: AppIcon,
    title: &str,
    subtitle: &str,
) {
    ui.vertical_centered(|ui| {
        ui.add_space(SPACE_LG);
        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        theme::paint_icon(ui.painter(), icon_rect, icon, theme.text_muted);
        ui.add_space(SPACE_SM);
        ui.label(
            egui::RichText::new(title)
                .size(FONT_BODY)
                .font(theme::ui_medium(FONT_BODY))
                .color(theme.text_primary),
        );
        ui.label(
            egui::RichText::new(subtitle)
                .size(FONT_LABEL)
                .color(theme.text_secondary),
        );
        ui.add_space(SPACE_LG);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_process_rows_preserves_rank_and_total_share() {
        let entries = vec![
            ("chrome.exe".to_string(), 750),
            ("Code.exe".to_string(), 250),
        ];

        let (all, total) = filter_process_rows(&entries, "");
        assert_eq!(total, 1000);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].rank, 1);
        assert!((all[0].share_pct - 75.0).abs() < 1e-6);
        assert_eq!(all[1].rank, 2);
        assert!((all[1].share_pct - 25.0).abs() < 1e-6);

        let (filtered, filtered_total) = filter_process_rows(&entries, "CODE");
        assert_eq!(filtered_total, 1000);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].rank, 2);
        assert_eq!(filtered[0].name, "Code.exe");
        assert!((filtered[0].share_pct - 25.0).abs() < 1e-6);
    }

    #[test]
    fn test_filter_process_rows_empty_and_zero_bytes() {
        let (empty_rows, empty_total) = filter_process_rows(&[], "abc");
        assert!(empty_rows.is_empty());
        assert_eq!(empty_total, 0);

        let zero_entries = vec![("idle.exe".to_string(), 0)];
        let (zero_rows, zero_total) = filter_process_rows(&zero_entries, "");
        assert_eq!(zero_total, 0);
        assert_eq!(zero_rows.len(), 1);
        assert!((zero_rows[0].share_pct - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_sort_process_rows_and_toggle() {
        let mut rows = vec![
            ProcessRow {
                rank: 1,
                name: "zeta.exe".to_string(),
                bytes: 500,
                share_pct: 50.0,
            },
            ProcessRow {
                rank: 2,
                name: "Alpha.exe".to_string(),
                bytes: 300,
                share_pct: 30.0,
            },
            ProcessRow {
                rank: 3,
                name: "mid.exe".to_string(),
                bytes: 200,
                share_pct: 20.0,
            },
        ];

        let mut state = SortState::default();
        assert_eq!(state.column, SortColumn::Written);
        assert!(!state.ascending);

        state.toggle(SortColumn::Name);
        assert_eq!(state.column, SortColumn::Name);
        assert!(state.ascending);
        sort_process_rows(&mut rows, state);
        assert_eq!(rows[0].name, "Alpha.exe");
        assert_eq!(rows[2].name, "zeta.exe");

        state.toggle(SortColumn::Name);
        assert!(!state.ascending);
        sort_process_rows(&mut rows, state);
        assert_eq!(rows[0].name, "zeta.exe");

        state.toggle(SortColumn::Share);
        assert_eq!(state.column, SortColumn::Share);
        assert!(!state.ascending);
        sort_process_rows(&mut rows, state);
        assert_eq!(rows[0].bytes, 500);
        assert_eq!(rows[2].bytes, 200);
    }

    #[test]
    fn test_row_columns_caps_share_bar_width() {
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, ROW_HEIGHT));
        let cols = RowColumns::compute(wide);
        assert!(cols.bar_width > 0.0);
        assert!(
            cols.bar_width <= MAX_SHARE_BAR_WIDTH,
            "expected bar_width <= {MAX_SHARE_BAR_WIDTH}, got {}",
            cols.bar_width
        );

        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, ROW_HEIGHT));
        let narrow_cols = RowColumns::compute(narrow);
        assert_eq!(narrow_cols.bar_width, 0.0);
    }
}
