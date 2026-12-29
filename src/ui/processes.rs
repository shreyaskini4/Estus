use egui::{
    Align2, CornerRadius, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};

use crate::etw::WriteSource;
use crate::smart::DriveInfo;
use crate::theme::{
    self, AppIcon, Theme, FONT_BODY, FONT_LABEL, FONT_MONO, RADIUS_MD, RADIUS_SM, RADIUS_XS,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
};
use crate::ui::{drive_display_name, format_bytes, SsdWatchApp, TimeFilter, UiSnapshot};

const ROW_HEIGHT: f32 = 26.0;
const HEADER_HEIGHT: f32 = 26.0;
const MAX_SHARE_BAR_WIDTH: f32 = 140.0;
const DRIVE_BADGE_COL_WIDTH: f32 = 96.0;
const DRIVE_BADGE_GAP: f32 = 10.0;
const SIDE_BY_SIDE_MIN_WIDTH: f32 = 820.0;
const SORT_STATE_ID: &str = "estus_process_sort_state";
const FOLDER_SORT_STATE_ID: &str = "estus_folder_sort_state";
const COVERAGE_TOOLTIP: &str = "Logical file writes (buffered through the OS page cache) can differ from physical SMART writes due to cache flushes, paging, filesystem metadata, and SSD write amplification.";
const PHYSICAL_ETW_TOOLTIP: &str = "Kernel ETW DiskIO physical write bytes recorded for this drive today (cross-check against SMART physical writes).";
const NO_PER_PROCESS_YET_LABEL: &str = "No per-process file writes attributed yet";
const SYSINFO_SCOPE_LABEL: &str = "includes network and pipe I/O; not disk writes";
const SYSINFO_CALLOUT_TITLE: &str = "Per-drive and per-folder views require ETW";
const SYSINFO_CALLOUT_BODY: &str = "Estus is running in sysinfo fallback mode, which only exposes system-wide process I/O counters. Restart Estus as Administrator to enable kernel ETW tracking for measured per-drive and per-folder file writes.";
const SYSINFO_FOLDER_MESSAGE: &str = "Per-drive and folder views require ETW (run as Administrator).";
const UNATTRIBUTED_LABEL: &str = "Unattributed (cache flush, paging, metadata)";
const UNATTRIBUTED_TODAY_TOOLTIP: &str = "Gap between SMART physical writes and measured ETW logical writes today (cache flushes, paging, filesystem metadata, and write amplification).";
const UNATTRIBUTED_PERIOD_TOOLTIP: &str = "Unattributed gap bytes are tracked for Today only.";

/// Active sort column for the process and folder tables.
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

/// A single filtered process or folder row with precomputed rank, share percentage,
/// and optional drive display label (used in `"All drives"` ETW mode).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRow {
    pub rank: usize,
    pub name: String,
    pub bytes: u64,
    pub share_pct: f64,
    pub drive_label: Option<String>,
}

/// Footer row showing the gap between SMART physical writes and ETW logical writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnattributedRow {
    Bytes(u64),
    TodayOnly,
}

/// Filters single-drive (or sysinfo) write entries by case-insensitive substring while
/// preserving original rank and computing share percentage against the unfiltered period total.
pub fn filter_process_rows(entries: &[(String, u64)], query: &str) -> (Vec<ProcessRow>, u64) {
    let total_bytes: u64 = entries.iter().map(|(_, b)| *b).sum();
    let needle = query.trim().to_ascii_lowercase();

    let rows = entries
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
        .map(|(idx, (name, bytes))| {
            let share_pct = compute_share_pct(*bytes, total_bytes);
            ProcessRow {
                rank: idx + 1,
                name: name.clone(),
                bytes: *bytes,
                share_pct,
                drive_label: None,
            }
        })
        .collect();

    (rows, total_bytes)
}

/// Filters `"All drives"` ETW entries `(drive_id, name, bytes)` by case-insensitive substring
/// against both name and resolved drive label, preserving original rank and total share.
pub fn filter_all_drives_rows(
    entries: &[(Option<String>, String, u64)],
    drives: &[DriveInfo],
    query: &str,
) -> (Vec<ProcessRow>, u64) {
    let total_bytes: u64 = entries.iter().map(|(_, _, b)| *b).sum();
    let needle = query.trim().to_ascii_lowercase();

    let rows = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, (drive_id, name, bytes))| {
            let label = drive_display_name(drives, drive_id.as_deref());
            let matches = needle.is_empty()
                || name.to_ascii_lowercase().contains(&needle)
                || label.to_ascii_lowercase().contains(&needle);
            if !matches {
                return None;
            }
            Some(ProcessRow {
                rank: idx + 1,
                name: name.clone(),
                bytes: *bytes,
                share_pct: compute_share_pct(*bytes, total_bytes),
                drive_label: Some(label),
            })
        })
        .collect();

    (rows, total_bytes)
}

/// Sorts process rows in place according to `state`, using name and drive label as tiebreakers.
pub fn sort_process_rows(rows: &mut [ProcessRow], state: SortState) {
    rows.sort_by(|a, b| {
        let tie_break = || {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.drive_label.cmp(&b.drive_label))
        };
        let ord = match state.column {
            SortColumn::Name => tie_break(),
            SortColumn::Share => a
                .share_pct
                .partial_cmp(&b.share_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(tie_break),
            SortColumn::Written => a.bytes.cmp(&b.bytes).then_with(tie_break),
        };
        if state.ascending {
            ord
        } else {
            ord.reverse()
        }
    });
}

/// Returns the honest header subtitle matching the active write source and selected drive.
pub fn process_header_subtitle(snap: &UiSnapshot) -> String {
    match snap.write_source {
        WriteSource::Sysinfo => "Relative I/O activity (sysinfo fallback)".to_string(),
        WriteSource::Etw => match snap.selected_drive_id.as_deref() {
            Some(drive_id) => {
                let name = drive_display_name(&snap.detected_drives, Some(drive_id));
                format!("Measured file writes to {name} (ETW)")
            }
            None => "Measured file writes across all drives (ETW)".to_string(),
        },
    }
}

/// Formats the ETW-to-SMART coverage ratio (`0.0..=2.0`) as a compact percentage readout.
pub fn format_coverage_label(ratio: Option<f64>) -> String {
    match ratio {
        Some(r) if r.is_finite() => format!("Coverage: {:.0}%", (r * 100.0).max(0.0)),
        _ => "Coverage: N/A".to_string(),
    }
}

/// Formats the per-drive ETW physical disk write readout when non-zero.
pub fn format_physical_etw_label(bytes: Option<u64>) -> Option<String> {
    bytes
        .filter(|&b| b > 0)
        .map(|b| format!("Physical writes (ETW): {}", format_bytes(b)))
}

/// Extracts measured `"Unknown drive"` rows (`drive_id.is_none()`) from `all_*` ETW entries,
/// filtering case-insensitively by process/folder name or `"unknown drive"`.
pub fn extract_unknown_drive_rows(
    entries: &[(Option<String>, String, u64)],
    query: &str,
) -> Vec<ProcessRow> {
    let unknown_entries: Vec<&(Option<String>, String, u64)> =
        entries.iter().filter(|(d, _, _)| d.is_none()).collect();
    let total_bytes: u64 = unknown_entries.iter().map(|(_, _, b)| *b).sum();
    let needle = query.trim().to_ascii_lowercase();
    let unknown_label = crate::db::UNKNOWN_DRIVE_LABEL;
    let unknown_label_lower = unknown_label.to_ascii_lowercase();

    unknown_entries
        .into_iter()
        .enumerate()
        .filter(|(_, (_, name, _))| {
            needle.is_empty()
                || name.to_ascii_lowercase().contains(&needle)
                || unknown_label_lower.contains(&needle)
        })
        .map(|(idx, (_, name, bytes))| ProcessRow {
            rank: idx + 1,
            name: name.clone(),
            bytes: *bytes,
            share_pct: compute_share_pct(*bytes, total_bytes),
            drive_label: Some(unknown_label.to_string()),
        })
        .collect()
}

/// Partitions ETW rows into `(mapped_rows, unknown_drive_rows)` and sorts each group
/// independently so mapped measured rows always appear above `"Unknown drive"` rows.
pub fn order_etw_rows(rows: &[ProcessRow], sort_state: SortState) -> (Vec<ProcessRow>, Vec<ProcessRow>) {
    let mut mapped = Vec::new();
    let mut unknown = Vec::new();
    for row in rows {
        if row.drive_label.as_deref() == Some(crate::db::UNKNOWN_DRIVE_LABEL) {
            unknown.push(row.clone());
        } else {
            mapped.push(row.clone());
        }
    }
    sort_process_rows(&mut mapped, sort_state);
    sort_process_rows(&mut unknown, sort_state);
    (mapped, unknown)
}

/// Returns a relative 0..=100 activity score normalized against the top process.
pub fn relative_activity_score(bytes: u64, max_bytes: u64) -> u32 {
    if max_bytes == 0 || bytes == 0 {
        return 0;
    }
    let scaled = (bytes as f64 / max_bytes as f64) * 100.0;
    scaled.round().clamp(0.0, 100.0) as u32
}

/// Formats a sysinfo fallback activity cell without any byte units.
pub fn format_relative_activity(bytes: u64, max_bytes: u64) -> String {
    format!("{} / 100", relative_activity_score(bytes, max_bytes))
}

/// Resolves the optional unattributed footer row for single-drive ETW views.
pub fn resolve_unattributed_row(snap: &UiSnapshot, filter: TimeFilter) -> Option<UnattributedRow> {
    if snap.write_source != WriteSource::Etw {
        return None;
    }
    let drive_id = snap.selected_drive_id.as_deref()?;
    match filter {
        TimeFilter::Today => snap
            .per_drive_unattributed_bytes
            .get(drive_id)
            .copied()
            .filter(|&b| b > 0)
            .map(UnattributedRow::Bytes),
        TimeFilter::SevenDays | TimeFilter::ThirtyDays => Some(UnattributedRow::TodayOnly),
    }
}

fn compute_share_pct(bytes: u64, total_bytes: u64) -> f64 {
    if total_bytes > 0 {
        (bytes as f64 / total_bytes as f64) * 100.0
    } else {
        0.0
    }
}

struct ResolvedTableData {
    rows: Vec<ProcessRow>,
    unknown_rows: Vec<ProcessRow>,
    source_empty: bool,
    unknown_source_empty: bool,
    total_bytes: u64,
    max_bytes: u64,
    show_drive_col: bool,
}

fn resolve_process_data(snap: &UiSnapshot, filter: TimeFilter, query: &str) -> ResolvedTableData {
    match snap.write_source {
        WriteSource::Sysinfo => {
            let entries = legacy_process_source(filter, snap);
            let max_bytes = entries.iter().map(|(_, b)| *b).max().unwrap_or(0);
            let (rows, total_bytes) = filter_process_rows(entries, query);
            ResolvedTableData {
                rows,
                unknown_rows: Vec::new(),
                source_empty: entries.is_empty(),
                unknown_source_empty: true,
                total_bytes,
                max_bytes,
                show_drive_col: false,
            }
        }
        WriteSource::Etw => match snap.selected_drive_id.as_deref() {
            Some(drive_id) => {
                let entries = per_drive_process_source(filter, snap, drive_id);
                let all_entries = all_drives_process_source(filter, snap);
                let unknown_source_empty = !all_entries.iter().any(|(d, _, _)| d.is_none());
                let unknown_rows = extract_unknown_drive_rows(all_entries, query);
                let max_bytes = entries.iter().map(|(_, b)| *b).max().unwrap_or(0);
                let (rows, total_bytes) = filter_process_rows(entries, query);
                ResolvedTableData {
                    rows,
                    unknown_rows,
                    source_empty: entries.is_empty(),
                    unknown_source_empty,
                    total_bytes,
                    max_bytes,
                    show_drive_col: false,
                }
            }
            None => {
                let entries = all_drives_process_source(filter, snap);
                let max_bytes = entries.iter().map(|(_, _, b)| *b).max().unwrap_or(0);
                let (rows, total_bytes) = filter_all_drives_rows(entries, &snap.detected_drives, query);
                ResolvedTableData {
                    rows,
                    unknown_rows: Vec::new(),
                    source_empty: entries.is_empty(),
                    unknown_source_empty: true,
                    total_bytes,
                    max_bytes,
                    show_drive_col: true,
                }
            }
        },
    }
}

fn resolve_folder_data(snap: &UiSnapshot, filter: TimeFilter, query: &str) -> ResolvedTableData {
    if snap.write_source == WriteSource::Sysinfo {
        return ResolvedTableData {
            rows: Vec::new(),
            unknown_rows: Vec::new(),
            source_empty: true,
            unknown_source_empty: true,
            total_bytes: 0,
            max_bytes: 0,
            show_drive_col: false,
        };
    }
    match snap.selected_drive_id.as_deref() {
        Some(drive_id) => {
            let entries = per_drive_folder_source(filter, snap, drive_id);
            let all_entries = all_drives_folder_source(filter, snap);
            let unknown_source_empty = !all_entries.iter().any(|(d, _, _)| d.is_none());
            let unknown_rows = extract_unknown_drive_rows(all_entries, query);
            let max_bytes = entries.iter().map(|(_, b)| *b).max().unwrap_or(0);
            let (rows, total_bytes) = filter_process_rows(entries, query);
            ResolvedTableData {
                rows,
                unknown_rows,
                source_empty: entries.is_empty(),
                unknown_source_empty,
                total_bytes,
                max_bytes,
                show_drive_col: false,
            }
        }
        None => {
            let entries = all_drives_folder_source(filter, snap);
            let max_bytes = entries.iter().map(|(_, _, b)| *b).max().unwrap_or(0);
            let (rows, total_bytes) = filter_all_drives_rows(entries, &snap.detected_drives, query);
            ResolvedTableData {
                rows,
                unknown_rows: Vec::new(),
                source_empty: entries.is_empty(),
                unknown_source_empty: true,
                total_bytes,
                max_bytes,
                show_drive_col: true,
            }
        }
    }
}

fn legacy_process_source(filter: TimeFilter, snap: &UiSnapshot) -> &[(String, u64)] {
    match filter {
        TimeFilter::Today => &snap.top_today,
        TimeFilter::SevenDays => &snap.top_7d,
        TimeFilter::ThirtyDays => &snap.top_30d,
    }
}

fn per_drive_process_source<'a>(
    filter: TimeFilter,
    snap: &'a UiSnapshot,
    drive_id: &str,
) -> &'a [(String, u64)] {
    let map = match filter {
        TimeFilter::Today => &snap.per_drive_processes_today,
        TimeFilter::SevenDays => &snap.per_drive_processes_7d,
        TimeFilter::ThirtyDays => &snap.per_drive_processes_30d,
    };
    map.get(drive_id).map(Vec::as_slice).unwrap_or(&[])
}

fn all_drives_process_source(
    filter: TimeFilter,
    snap: &UiSnapshot,
) -> &[(Option<String>, String, u64)] {
    match filter {
        TimeFilter::Today => &snap.all_processes_today,
        TimeFilter::SevenDays => &snap.all_processes_7d,
        TimeFilter::ThirtyDays => &snap.all_processes_30d,
    }
}

fn per_drive_folder_source<'a>(
    filter: TimeFilter,
    snap: &'a UiSnapshot,
    drive_id: &str,
) -> &'a [(String, u64)] {
    let map = match filter {
        TimeFilter::Today => &snap.per_drive_folders_today,
        TimeFilter::SevenDays => &snap.per_drive_folders_7d,
        TimeFilter::ThirtyDays => &snap.per_drive_folders_30d,
    };
    map.get(drive_id).map(Vec::as_slice).unwrap_or(&[])
}

fn all_drives_folder_source(
    filter: TimeFilter,
    snap: &UiSnapshot,
) -> &[(Option<String>, String, u64)] {
    match filter {
        TimeFilter::Today => &snap.all_folders_today,
        TimeFilter::SevenDays => &snap.all_folders_7d,
        TimeFilter::ThirtyDays => &snap.all_folders_30d,
    }
}

/// Renders the full searchable Processes & Top Folders view with time-range filter,
/// active source badge, honest write-source notice, coverage readout, and sortable dense tables.
pub fn render(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, snap: &UiSnapshot) {
    let is_sysinfo = snap.write_source == WriteSource::Sysinfo;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_MD;

        render_section_header(ui, theme, app, snap, "processes_time_filter");
        render_source_bar(ui, theme, snap);
        if is_sysinfo {
            render_sysinfo_callout(ui, theme);
        }
        if snap.etw_stalled {
            render_etw_stalled_callout(ui, theme);
        }
        render_search_bar(ui, theme, app, is_sysinfo);

        let mut proc_data = resolve_process_data(snap, app.time_filter, &app.process_filter);
        let proc_sort_state = load_sort_state(ui, SORT_STATE_ID);
        sort_process_rows(&mut proc_data.rows, proc_sort_state);
        let unattributed = resolve_unattributed_row(snap, app.time_filter);

        let mut folder_data = resolve_folder_data(snap, app.time_filter, &app.process_filter);
        let folder_sort_state = load_sort_state(ui, FOLDER_SORT_STATE_ID);
        sort_process_rows(&mut folder_data.rows, folder_sort_state);

        let proc_cfg = TableConfig {
            name_header: "PROCESS",
            sort_state_id: SORT_STATE_ID,
            id_prefix: "proc",
            empty_icon: AppIcon::Processes,
            empty_title: if is_sysinfo {
                "No process I/O activity recorded yet"
            } else {
                "No measured file writes recorded yet"
            },
            empty_subtitle: if is_sysinfo {
                "Relative process I/O rankings will appear after the next polling cycle."
            } else {
                "ETW file write deltas will appear here after the next flush cycle."
            },
            no_match_title: "No matching processes",
            mono_name: false,
            write_source: snap.write_source,
            unattributed,
        };

        let folder_cfg = TableConfig {
            name_header: "FOLDER",
            sort_state_id: FOLDER_SORT_STATE_ID,
            id_prefix: "folder",
            empty_icon: AppIcon::Folder,
            empty_title: "No folder write activity recorded yet",
            empty_subtitle: "Folder write deltas will appear here after the next ETW flush cycle.",
            no_match_title: "No matching folders",
            mono_name: true,
            write_source: snap.write_source,
            unattributed: None,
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
                                render_table_body(ui, theme, &proc_cfg, &proc_data, proc_sort_state);
                            },
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, ui.available_height()),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = SPACE_XS;
                                render_table_sub_header(ui, theme, "TOP FOLDERS");
                                if is_sysinfo {
                                    render_empty_state(
                                        ui,
                                        theme,
                                        AppIcon::Folder,
                                        "Folder attribution unavailable",
                                        SYSINFO_FOLDER_MESSAGE,
                                    );
                                } else {
                                    render_table_body(
                                        ui,
                                        theme,
                                        &folder_cfg,
                                        &folder_data,
                                        folder_sort_state,
                                    );
                                }
                            },
                        );
                    });
                } else {
                    ui.spacing_mut().item_spacing.y = SPACE_LG;
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = SPACE_XS;
                        render_table_sub_header(ui, theme, "PROCESSES");
                        render_table_body(ui, theme, &proc_cfg, &proc_data, proc_sort_state);
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = SPACE_XS;
                        render_table_sub_header(ui, theme, "TOP FOLDERS");
                        if is_sysinfo {
                            render_empty_state(
                                ui,
                                theme,
                                AppIcon::Folder,
                                "Folder attribution unavailable",
                                SYSINFO_FOLDER_MESSAGE,
                            );
                        } else {
                            render_table_body(
                                ui,
                                theme,
                                &folder_cfg,
                                &folder_data,
                                folder_sort_state,
                            );
                        }
                    });
                }
            });
    });
}

/// Renders a compact, non-scrolling process table section suitable for embedding inside Dashboard,
/// following the same per-drive filtering, coverage readout, unattributed row, and honest
/// ETW/sysinfo mode as the full Processes view.
pub fn render_embedded(
    ui: &mut egui::Ui,
    theme: &Theme,
    app: &mut SsdWatchApp,
    snap: &UiSnapshot,
    max_rows: Option<usize>,
) {
    let is_sysinfo = snap.write_source == WriteSource::Sysinfo;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = SPACE_MD;

        render_section_header(ui, theme, app, snap, "dashboard_processes_time_filter");
        render_source_bar(ui, theme, snap);
        if is_sysinfo {
            render_sysinfo_callout(ui, theme);
        }

        let mut data = resolve_process_data(snap, app.time_filter, "");
        let sort_state = load_sort_state(ui, SORT_STATE_ID);
        sort_process_rows(&mut data.rows, sort_state);
        sort_process_rows(&mut data.unknown_rows, sort_state);
        if let Some(limit) = max_rows {
            let (mut mapped, mut unknown) = if data.show_drive_col {
                order_etw_rows(&data.rows, sort_state)
            } else {
                (data.rows, data.unknown_rows)
            };
            mapped.truncate(limit);
            let unknown_limit = if mapped.is_empty() { limit } else { limit.min(3) };
            unknown.truncate(unknown_limit);
            if data.show_drive_col {
                mapped.extend(unknown);
                data.rows = mapped;
                data.unknown_rows = Vec::new();
            } else {
                data.rows = mapped;
                data.unknown_rows = unknown;
            }
        }
        let unattributed = resolve_unattributed_row(snap, app.time_filter);

        let cfg = TableConfig {
            name_header: "PROCESS",
            sort_state_id: SORT_STATE_ID,
            id_prefix: "emb_proc",
            empty_icon: AppIcon::Processes,
            empty_title: if is_sysinfo {
                "No process I/O activity recorded yet"
            } else {
                "No measured file writes recorded yet"
            },
            empty_subtitle: if is_sysinfo {
                "Relative process I/O rankings will appear after the next polling cycle."
            } else {
                "ETW file write deltas will appear here after the next flush cycle."
            },
            no_match_title: "No matching processes",
            mono_name: false,
            write_source: snap.write_source,
            unattributed,
        };

        render_table_body(ui, theme, &cfg, &data, sort_state);
    });
}

fn render_source_bar(ui: &mut egui::Ui, theme: &Theme, snap: &UiSnapshot) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_SM;
        ui.spacing_mut().item_spacing.y = SPACE_XS;

        match snap.write_source {
            WriteSource::Etw => theme::badge(ui, theme, "ETW", theme.health_green),
            WriteSource::Sysinfo => theme::badge(ui, theme, "SYSINFO FALLBACK", theme.health_amber),
        }

        ui.label(
            egui::RichText::new(snap.write_source.honest_label())
                .size(FONT_LABEL)
                .color(theme.text_muted),
        );

        if snap.write_source == WriteSource::Sysinfo {
            ui.label(
                egui::RichText::new(SYSINFO_SCOPE_LABEL)
                    .size(FONT_LABEL)
                    .font(theme::ui_medium(FONT_LABEL))
                    .color(theme.health_amber),
            );
        }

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

        if snap.write_source == WriteSource::Etw
            && let Some(drive_id) = snap.selected_drive_id.as_deref()
        {
            let label = format_coverage_label(snap.per_drive_coverage.get(drive_id).copied());
            render_info_chip(ui, theme, &label, COVERAGE_TOOLTIP);
            if let Some(phys_label) =
                format_physical_etw_label(snap.per_drive_physical_etw_bytes.get(drive_id).copied())
            {
                render_info_chip(ui, theme, &phys_label, PHYSICAL_ETW_TOOLTIP);
            }
        }
    });
}

fn render_info_chip(ui: &mut egui::Ui, theme: &Theme, text: &str, tooltip: &str) {
    let font_id = FontId::new(FONT_LABEL, FontFamily::Monospace);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font_id, theme.text_primary);
    let desired = Vec2::new(galley.size().x + SPACE_SM * 1.5, 20.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(RADIUS_XS as u8);
        ui.painter().rect_filled(rect, radius, theme.bg_surface);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme.border_subtle),
            StrokeKind::Inside,
        );
        let pos = rect.center() - galley.size() * 0.5;
        ui.painter().galley(pos, galley, theme.text_secondary);
    }
    resp.on_hover_text(tooltip);
}

fn render_sysinfo_callout(ui: &mut egui::Ui, theme: &Theme) {
    let outer = egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::symmetric(SPACE_MD as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_SM;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                theme::paint_icon(ui.painter(), icon_rect, AppIcon::Warning, theme.health_amber);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        egui::RichText::new(SYSINFO_CALLOUT_TITLE)
                            .size(FONT_BODY)
                            .font(theme::ui_medium(FONT_BODY))
                            .color(theme.text_primary),
                    );
                    ui.label(
                        egui::RichText::new(SYSINFO_CALLOUT_BODY)
                            .size(FONT_LABEL)
                            .color(theme.text_secondary),
                    );
                });
            });
        });

    if ui.is_rect_visible(outer.response.rect) {
        let r = outer.response.rect;
        let bar = Rect::from_min_max(r.min, Pos2::new(r.left() + 2.0, r.bottom()));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(RADIUS_XS as u8), theme.health_amber);
    }
}

fn render_etw_stalled_callout(ui: &mut egui::Ui, theme: &Theme) {
    let outer = egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::symmetric(SPACE_MD as i8, SPACE_SM as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_SM;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                theme::paint_icon(
                    ui.painter(),
                    icon_rect,
                    AppIcon::Warning,
                    theme.health_amber,
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(crate::etw_diag::STALL_CALLOUT_MESSAGE)
                            .size(FONT_BODY)
                            .color(theme.text_primary),
                    )
                    .wrap(),
                );
            });
        });

    if ui.is_rect_visible(outer.response.rect) {
        let r = outer.response.rect;
        let bar = Rect::from_min_max(r.min, Pos2::new(r.left() + 2.0, r.bottom()));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(RADIUS_XS as u8), theme.health_red_fill);
    }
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
    snap: &UiSnapshot,
    control_id: &str,
) {
    let title = match snap.write_source {
        WriteSource::Etw => "Top Writing Processes",
        WriteSource::Sysinfo => "Process I/O Activity",
    };
    let subtitle = process_header_subtitle(snap);

    ui.horizontal_wrapped(|ui| {
        theme::section_header(ui, theme, title, Some(&subtitle));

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
    write_source: WriteSource,
    unattributed: Option<UnattributedRow>,
}

fn render_table_body(
    ui: &mut egui::Ui,
    theme: &Theme,
    cfg: &TableConfig<'_>,
    data: &ResolvedTableData,
    mut sort_state: SortState,
) {
    let (mapped_rows, unknown_rows) = if cfg.write_source == WriteSource::Etw {
        if data.show_drive_col {
            order_etw_rows(&data.rows, sort_state)
        } else {
            let mut u = data.unknown_rows.clone();
            sort_process_rows(&mut u, sort_state);
            (data.rows.clone(), u)
        }
    } else {
        (data.rows.clone(), Vec::new())
    };

    let has_unknown_rows = !unknown_rows.is_empty();
    let has_unattributed_bytes = matches!(cfg.unattributed, Some(UnattributedRow::Bytes(_)));
    let all_sources_empty = data.source_empty && data.unknown_source_empty;

    if all_sources_empty && !has_unattributed_bytes {
        render_empty_state(
            ui,
            theme,
            cfg.empty_icon,
            cfg.empty_title,
            cfg.empty_subtitle,
        );
        return;
    }

    if !all_sources_empty
        && mapped_rows.is_empty()
        && !has_unknown_rows
        && !has_unattributed_bytes
    {
        render_empty_state(
            ui,
            theme,
            cfg.empty_icon,
            cfg.no_match_title,
            "Try clearing or adjusting your search filter.",
        );
        return;
    }

    let table_show_drive_col = data.show_drive_col || has_unknown_rows;
    let show_drive_header = data.show_drive_col;

    if let Some(clicked_col) = render_table_header(
        ui,
        theme,
        sort_state,
        cfg,
        table_show_drive_col,
        show_drive_header,
    ) {
        sort_state.toggle(clicked_col);
        store_sort_state(ui, cfg.sort_state_id, sort_state);
    }
    paint_row_divider(ui, theme, theme.border_subtle);

    let mapped_style = RowStyle {
        mono_name: cfg.mono_name,
        write_source: cfg.write_source,
        show_drive_col: table_show_drive_col,
        hide_share: false,
        muted_drive_badge: false,
    };
    for row in &mapped_rows {
        render_process_row(ui, theme, row, data, &mapped_style);
        paint_row_divider(ui, theme, theme.border_subtle);
    }

    if mapped_rows.is_empty() && !has_unknown_rows && has_unattributed_bytes {
        render_muted_notice_row(ui, theme, NO_PER_PROCESS_YET_LABEL);
        paint_row_divider(ui, theme, theme.border_subtle);
    }

    if has_unknown_rows {
        if !mapped_rows.is_empty() {
            paint_row_divider(ui, theme, theme.border_strong);
        }
        let unknown_style = RowStyle {
            mono_name: cfg.mono_name,
            write_source: cfg.write_source,
            show_drive_col: table_show_drive_col,
            hide_share: !data.show_drive_col,
            muted_drive_badge: true,
        };
        for row in &unknown_rows {
            render_process_row(ui, theme, row, data, &unknown_style);
            paint_row_divider(ui, theme, theme.border_subtle);
        }
    }

    if let Some(unattributed) = cfg.unattributed {
        if !mapped_rows.is_empty() || has_unknown_rows {
            paint_row_divider(ui, theme, theme.border_strong);
        }
        render_unattributed_row(ui, theme, unattributed, table_show_drive_col);
        paint_row_divider(ui, theme, theme.border_subtle);
    }
}

fn render_search_bar(ui: &mut egui::Ui, theme: &Theme, app: &mut SsdWatchApp, is_sysinfo: bool) {
    let hint = if is_sysinfo {
        "Filter processes..."
    } else {
        "Filter processes & folders..."
    };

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
                        .hint_text(hint)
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
    cfg: &TableConfig<'_>,
    show_drive_col: bool,
    show_drive_header: bool,
) -> Option<SortColumn> {
    let metric_header = match cfg.write_source {
        WriteSource::Etw => "MEASURED",
        WriteSource::Sysinfo => "I/O ACTIVITY",
    };
    let name_header = cfg.name_header;
    let id_prefix = cfg.id_prefix;

    let available_w = ui.available_width().max(240.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(available_w, HEADER_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }

    let layout = RowColumns::compute(rect, show_drive_col);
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
    let metric_rect = Rect::from_min_max(
        Pos2::new(layout.size_right - 100.0, rect.top()),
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

    if show_drive_header && layout.drive_width > 20.0 {
        ui.painter().text(
            Pos2::new(layout.drive_left, rect.center().y),
            Align2::LEFT_CENTER,
            "DRIVE",
            theme::ui_medium(FONT_LABEL),
            theme.text_muted,
        );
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
        metric_rect,
        &format!("{metric_header}{}", sort_state.indicator(SortColumn::Written)),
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

struct RowStyle {
    mono_name: bool,
    write_source: WriteSource,
    show_drive_col: bool,
    hide_share: bool,
    muted_drive_badge: bool,
}

fn render_process_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    row: &ProcessRow,
    data: &ResolvedTableData,
    style: &RowStyle,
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

    let layout = RowColumns::compute(rect, style.show_drive_col);
    let mono_font = FontId::new(FONT_MONO, FontFamily::Monospace);
    let name_font = if style.mono_name {
        mono_font.clone()
    } else {
        FontId::new(FONT_BODY, FontFamily::Proportional)
    };
    let name_color = if style.muted_drive_badge {
        theme.text_secondary
    } else {
        theme.text_primary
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
        name_color,
    );

    // Compact flat DRIVE badge column ("All drives" ETW mode and "Unknown drive" rows)
    if style.show_drive_col
        && layout.drive_width > 20.0
        && let Some(drive_label) = row.drive_label.as_deref()
    {
        paint_drive_badge(
            ui.painter(),
            theme,
            Rect::from_min_size(
                Pos2::new(layout.drive_left, rect.center().y - 9.0),
                Vec2::new(layout.drive_width, 18.0),
            ),
            drive_label,
            style.muted_drive_badge,
        );
    }

    if style.hide_share {
        // Unknown-drive rows in single-drive view are not part of the selected drive's share %.
        ui.painter().text(
            Pos2::new(layout.pct_right, rect.center().y),
            Align2::RIGHT_CENTER,
            "—",
            mono_font.clone(),
            theme.text_muted,
        );
    } else {
        // Inline flat horizontal share bar: proportional to total (ETW) or top process (sysinfo)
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

            let denom = match style.write_source {
                WriteSource::Etw => data.total_bytes,
                WriteSource::Sysinfo => data.max_bytes,
            };
            let frac = if denom > 0 {
                (row.bytes as f32 / denom as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let fill_w = (bar_rect.width() * frac).max(if row.bytes > 0 { 2.0 } else { 0.0 });
            if fill_w > 0.5 {
                let fill_color = if style.muted_drive_badge {
                    theme.text_muted.gamma_multiply(0.55)
                } else if row.rank <= 3 {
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
    }

    // Right-aligned Measured bytes (ETW) or relative I/O activity score (sysinfo fallback)
    let value_text = match style.write_source {
        WriteSource::Etw => format_bytes(row.bytes),
        WriteSource::Sysinfo => format_relative_activity(row.bytes, data.max_bytes),
    };
    ui.painter().text(
        Pos2::new(layout.size_right, rect.center().y),
        Align2::RIGHT_CENTER,
        value_text,
        mono_font,
        if style.muted_drive_badge {
            theme.text_secondary
        } else {
            theme.text_primary
        },
    );

    if let Some(tip) = build_row_tooltip(row, style.mono_name) {
        resp.on_hover_text(tip);
    }
}

fn render_muted_notice_row(ui: &mut egui::Ui, theme: &Theme, message: &str) {
    let available_w = ui.available_width().max(240.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(available_w, ROW_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().text(
        Pos2::new(rect.left() + 4.0, rect.center().y),
        Align2::LEFT_CENTER,
        message,
        FontId::new(FONT_LABEL, FontFamily::Proportional),
        theme.text_muted,
    );
}

fn render_unattributed_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    unattributed: UnattributedRow,
    show_drive_col: bool,
) {
    let available_w = ui.available_width().max(240.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(available_w, ROW_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    ui.painter().rect_filled(
        rect,
        CornerRadius::ZERO,
        if resp.hovered() {
            theme.bg_elevated
        } else {
            theme.bg_surface
        },
    );

    let layout = RowColumns::compute(rect, show_drive_col);
    let mono_font = FontId::new(FONT_MONO, FontFamily::Monospace);
    let label_clip = Rect::from_min_max(
        Pos2::new(layout.name_left, rect.top()),
        Pos2::new(layout.pct_right - 56.0, rect.bottom()),
    );
    ui.painter().with_clip_rect(label_clip).text(
        Pos2::new(layout.name_left, rect.center().y),
        Align2::LEFT_CENTER,
        UNATTRIBUTED_LABEL,
        FontId::new(FONT_BODY, FontFamily::Proportional),
        theme.text_secondary,
    );

    ui.painter().text(
        Pos2::new(layout.pct_right, rect.center().y),
        Align2::RIGHT_CENTER,
        "—",
        mono_font.clone(),
        theme.text_muted,
    );

    let (value_text, value_color, tooltip) = match unattributed {
        UnattributedRow::Bytes(bytes) => (
            format_bytes(bytes),
            theme.text_secondary,
            UNATTRIBUTED_TODAY_TOOLTIP,
        ),
        UnattributedRow::TodayOnly => (
            "Today only".to_string(),
            theme.text_muted,
            UNATTRIBUTED_PERIOD_TOOLTIP,
        ),
    };
    ui.painter().text(
        Pos2::new(layout.size_right, rect.center().y),
        Align2::RIGHT_CENTER,
        value_text,
        mono_font,
        value_color,
    );

    resp.on_hover_text(tooltip);
}

fn paint_drive_badge(
    painter: &egui::Painter,
    theme: &Theme,
    max_rect: Rect,
    label: &str,
    muted: bool,
) {
    let font_id = theme::ui_medium(FONT_LABEL);
    let pad_x = 6.0;
    let max_text_w = (max_rect.width() - pad_x * 2.0).max(8.0);
    let text_color = if muted {
        theme.text_muted
    } else {
        theme.text_secondary
    };
    let fill_color = if muted {
        theme.bg_base
    } else {
        theme.bg_surface
    };
    let display = truncate_to_width(painter, label, &font_id, max_text_w);
    let galley = painter.layout_no_wrap(display, font_id, text_color);
    let badge_w = (galley.size().x + pad_x * 2.0).min(max_rect.width());
    let badge_rect = Rect::from_min_size(max_rect.min, Vec2::new(badge_w, max_rect.height()));
    let radius = CornerRadius::same(RADIUS_XS as u8);
    painter.rect_filled(badge_rect, radius, fill_color);
    painter.rect_stroke(
        badge_rect,
        radius,
        Stroke::new(1.0, theme.border_subtle),
        StrokeKind::Inside,
    );
    let pos = Pos2::new(
        badge_rect.left() + pad_x,
        badge_rect.center().y - galley.size().y * 0.5,
    );
    painter
        .with_clip_rect(badge_rect.shrink2(Vec2::new(2.0, 0.0)))
        .galley(pos, galley, text_color);
}

fn truncate_to_width(painter: &egui::Painter, text: &str, font_id: &FontId, max_w: f32) -> String {
    let full = painter.layout_no_wrap(text.to_string(), font_id.clone(), egui::Color32::WHITE);
    if full.size().x <= max_w {
        return text.to_string();
    }
    let ellipsis = "...";
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + ellipsis;
        let g = painter.layout_no_wrap(candidate.clone(), font_id.clone(), egui::Color32::WHITE);
        if g.size().x <= max_w {
            return candidate;
        }
    }
    ellipsis.to_string()
}

fn build_row_tooltip(row: &ProcessRow, mono_name: bool) -> Option<String> {
    match (mono_name, row.drive_label.as_deref()) {
        (true, Some(drive)) => Some(format!("{}\nDrive: {drive}", row.name)),
        (true, None) => Some(row.name.clone()),
        (false, Some(drive)) => Some(format!("Drive: {drive}")),
        (false, None) => None,
    }
}

struct RowColumns {
    name_left: f32,
    name_width: f32,
    drive_left: f32,
    drive_width: f32,
    bar_left: f32,
    bar_width: f32,
    pct_right: f32,
    size_right: f32,
}

impl RowColumns {
    fn compute(rect: Rect, show_drive_col: bool) -> Self {
        let pad = 4.0;
        let pct_w = 50.0;
        let size_w = 96.0;
        let bar_gap = 12.0;

        let name_left = rect.left() + pad;
        let size_right = rect.right() - pad;
        let pct_right = size_right - size_w - 10.0;

        let middle_right = pct_right - pct_w - 10.0;
        let middle_w = (middle_right - name_left).max(80.0);

        let drive_w = if show_drive_col {
            DRIVE_BADGE_COL_WIDTH
        } else {
            0.0
        };
        let drive_reserve = if show_drive_col {
            drive_w + DRIVE_BADGE_GAP
        } else {
            0.0
        };

        let min_name_w = 148.0;
        let remaining_for_name_and_bar = (middle_w - drive_reserve).max(80.0);

        let (name_width, drive_left, bar_left, bar_width) =
            if remaining_for_name_and_bar >= min_name_w + bar_gap + 36.0 {
                let bw = (remaining_for_name_and_bar - min_name_w - bar_gap)
                    .clamp(0.0, MAX_SHARE_BAR_WIDTH);
                let bl = middle_right - bw;
                let dl = if show_drive_col {
                    bl - bar_gap - drive_w
                } else {
                    bl
                };
                let nw = (dl - (if show_drive_col { DRIVE_BADGE_GAP } else { bar_gap }) - name_left)
                    .max(min_name_w);
                (nw, dl, bl, bw)
            } else {
                let dl = if show_drive_col {
                    middle_right - drive_w
                } else {
                    middle_right
                };
                let nw = if show_drive_col {
                    (dl - DRIVE_BADGE_GAP - name_left).max(60.0)
                } else {
                    middle_w
                };
                (nw, dl, middle_right, 0.0)
            };

        Self {
            name_left,
            name_width,
            drive_left,
            drive_width: drive_w,
            bar_left,
            bar_width,
            pct_right,
            size_right,
        }
    }
}

fn paint_row_divider(ui: &mut egui::Ui, _theme: &Theme, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().line_segment(
            [
                Pos2::new(rect.left(), rect.center().y),
                Pos2::new(rect.right(), rect.center().y),
            ],
            Stroke::new(1.0, color),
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
    use crate::app_core::Settings;

    fn sample_drive(id: &str, model: &str, nickname: Option<&str>) -> DriveInfo {
        DriveInfo {
            id: id.to_string(),
            serial: format!("SER-{id}"),
            model: model.to_string(),
            capacity_bytes: 1_000_000_000_000,
            protocol: "NVMe".to_string(),
            device_path: format!("\\\\.\\PhysicalDrive{id}"),
            nickname: nickname.map(ToString::to_string),
            enabled: true,
        }
    }

    fn sample_snapshot(write_source: WriteSource, selected_drive_id: Option<String>) -> UiSnapshot {
        UiSnapshot {
            detected_drives: vec![sample_drive("d0", "Samsung 980 PRO", Some("OS Drive"))],
            selected_drive_id,
            selected_drive: None,
            selected_snapshot: None,
            selected_daily_writes: Vec::new(),
            selected_intervals_24h: Vec::new(),
            per_drive_snapshots: std::collections::HashMap::new(),
            per_drive_daily_writes: std::collections::HashMap::new(),
            per_drive_processes_today: std::collections::HashMap::new(),
            per_drive_processes_7d: std::collections::HashMap::new(),
            per_drive_processes_30d: std::collections::HashMap::new(),
            per_drive_folders_today: std::collections::HashMap::new(),
            per_drive_folders_7d: std::collections::HashMap::new(),
            per_drive_folders_30d: std::collections::HashMap::new(),
            all_processes_today: Vec::new(),
            all_processes_7d: Vec::new(),
            all_processes_30d: Vec::new(),
            all_folders_today: Vec::new(),
            all_folders_7d: Vec::new(),
            all_folders_30d: Vec::new(),
            per_drive_coverage: std::collections::HashMap::new(),
            per_drive_unattributed_bytes: std::collections::HashMap::new(),
            per_drive_physical_etw_bytes: std::collections::HashMap::new(),
            per_drive_hourly_writes: std::collections::HashMap::new(),
            per_drive_temperature_history: std::collections::HashMap::new(),
            smart_error: None,
            top_today: Vec::new(),
            top_7d: Vec::new(),
            top_30d: Vec::new(),
            top_folders_today: Vec::new(),
            top_folders_7d: Vec::new(),
            top_folders_30d: Vec::new(),
            hourly_writes: Vec::new(),
            temperature_history: Vec::new(),
            alerts: Vec::new(),
            unack_warnings: 0,
            unack_critical: 0,
            write_source,
            etw_fallback_reason: None,
            etw_stalled: false,
            available_update: None,
            settings: Settings::default(),
            autostart_status: crate::autostart::AutostartStatus::default(),
            resolved_smartctl_path: None,
            smartctl_version: None,
            active_device: None,
            last_raw_error: None,
            last_raw_output: None,
            initialization_error: None,
        }
    }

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
    fn test_filter_all_drives_rows_resolves_drive_and_filters() {
        let drives = vec![sample_drive("d0", "Samsung 980 PRO", Some("OS Drive"))];
        let entries = vec![
            (Some("d0".to_string()), "chrome.exe".to_string(), 800),
            (None, "legacy.exe".to_string(), 200),
        ];

        let (all, total) = filter_all_drives_rows(&entries, &drives, "");
        assert_eq!(total, 1000);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].drive_label.as_deref(), Some("OS Drive"));
        assert_eq!(
            all[1].drive_label.as_deref(),
            Some(crate::db::UNKNOWN_DRIVE_LABEL)
        );

        let (by_drive, _) = filter_all_drives_rows(&entries, &drives, "os drive");
        assert_eq!(by_drive.len(), 1);
        assert_eq!(by_drive[0].name, "chrome.exe");
        assert_eq!(by_drive[0].rank, 1);
    }

    #[test]
    fn test_sort_process_rows_and_toggle() {
        let mut rows = vec![
            ProcessRow {
                rank: 1,
                name: "zeta.exe".to_string(),
                bytes: 500,
                share_pct: 50.0,
                drive_label: None,
            },
            ProcessRow {
                rank: 2,
                name: "Alpha.exe".to_string(),
                bytes: 300,
                share_pct: 30.0,
                drive_label: None,
            },
            ProcessRow {
                rank: 3,
                name: "mid.exe".to_string(),
                bytes: 200,
                share_pct: 20.0,
                drive_label: None,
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
        let cols = RowColumns::compute(wide, false);
        assert!(cols.bar_width > 0.0);
        assert!(
            cols.bar_width <= MAX_SHARE_BAR_WIDTH,
            "expected bar_width <= {MAX_SHARE_BAR_WIDTH}, got {}",
            cols.bar_width
        );

        let wide_with_drive = RowColumns::compute(wide, true);
        assert_eq!(wide_with_drive.drive_width, DRIVE_BADGE_COL_WIDTH);
        assert!(wide_with_drive.drive_left > wide_with_drive.name_left + 100.0);
        assert!(wide_with_drive.bar_left > wide_with_drive.drive_left + DRIVE_BADGE_COL_WIDTH);

        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, ROW_HEIGHT));
        let narrow_cols = RowColumns::compute(narrow, false);
        assert_eq!(narrow_cols.bar_width, 0.0);
    }

    #[test]
    fn test_header_subtitle_and_coverage_formatting() {
        let etw_single = sample_snapshot(WriteSource::Etw, Some("d0".to_string()));
        assert_eq!(
            process_header_subtitle(&etw_single),
            "Measured file writes to OS Drive (ETW)"
        );

        let etw_all = sample_snapshot(WriteSource::Etw, None);
        assert_eq!(
            process_header_subtitle(&etw_all),
            "Measured file writes across all drives (ETW)"
        );

        let sys = sample_snapshot(WriteSource::Sysinfo, Some("d0".to_string()));
        assert_eq!(
            process_header_subtitle(&sys),
            "Relative I/O activity (sysinfo fallback)"
        );

        assert_eq!(format_coverage_label(None), "Coverage: N/A");
        assert_eq!(format_coverage_label(Some(0.84)), "Coverage: 84%");
        assert_eq!(format_coverage_label(Some(1.12)), "Coverage: 112%");
        assert_eq!(format_coverage_label(Some(f64::NAN)), "Coverage: N/A");
    }

    #[test]
    fn test_relative_activity_has_no_byte_units() {
        assert_eq!(relative_activity_score(0, 1000), 0);
        assert_eq!(relative_activity_score(1000, 0), 0);
        assert_eq!(relative_activity_score(1000, 1000), 100);
        assert_eq!(relative_activity_score(250, 1000), 25);

        let label = format_relative_activity(640, 1000);
        assert_eq!(label, "64 / 100");
        assert!(!label.contains("GB"));
        assert!(!label.contains("MB"));
        assert!(!label.contains("KB"));
        assert!(!label.contains('B'));
    }

    #[test]
    fn test_resolve_unattributed_row_respects_mode_and_period() {
        let mut snap = sample_snapshot(WriteSource::Etw, Some("d0".to_string()));
        snap.per_drive_unattributed_bytes
            .insert("d0".to_string(), 42_000_000);
        assert_eq!(
            resolve_unattributed_row(&snap, TimeFilter::Today),
            Some(UnattributedRow::Bytes(42_000_000))
        );
        assert_eq!(
            resolve_unattributed_row(&snap, TimeFilter::SevenDays),
            Some(UnattributedRow::TodayOnly)
        );
        assert_eq!(
            resolve_unattributed_row(&snap, TimeFilter::ThirtyDays),
            Some(UnattributedRow::TodayOnly)
        );

        snap.per_drive_unattributed_bytes
            .insert("d0".to_string(), 0);
        assert_eq!(resolve_unattributed_row(&snap, TimeFilter::Today), None);

        snap.selected_drive_id = None;
        assert_eq!(resolve_unattributed_row(&snap, TimeFilter::Today), None);

        snap.selected_drive_id = Some("d0".to_string());
        snap.write_source = WriteSource::Sysinfo;
        assert_eq!(resolve_unattributed_row(&snap, TimeFilter::Today), None);
    }

    #[test]
    fn test_resolve_process_data_never_mixes_drives_in_etw_mode() {
        let mut snap = sample_snapshot(WriteSource::Etw, Some("d0".to_string()));
        snap.per_drive_processes_today
            .insert("d0".to_string(), vec![("os_app.exe".to_string(), 500)]);
        snap.per_drive_processes_today
            .insert("d1".to_string(), vec![("game.exe".to_string(), 900)]);
        snap.top_today = vec![("mixed.exe".to_string(), 1400)];

        let single = resolve_process_data(&snap, TimeFilter::Today, "");
        assert!(!single.show_drive_col);
        assert_eq!(single.rows.len(), 1);
        assert_eq!(single.rows[0].name, "os_app.exe");

        snap.selected_drive_id = Some("missing".to_string());
        let missing = resolve_process_data(&snap, TimeFilter::Today, "");
        assert!(missing.source_empty);
        assert!(missing.rows.is_empty());

        snap.selected_drive_id = None;
        snap.all_processes_today = vec![
            (Some("d0".to_string()), "os_app.exe".to_string(), 500),
            (None, "legacy.exe".to_string(), 100),
        ];
        let all = resolve_process_data(&snap, TimeFilter::Today, "");
        assert!(all.show_drive_col);
        assert_eq!(all.rows.len(), 2);
        assert_eq!(all.rows[0].drive_label.as_deref(), Some("OS Drive"));
        assert_eq!(
            all.rows[1].drive_label.as_deref(),
            Some(crate::db::UNKNOWN_DRIVE_LABEL)
        );
    }

    #[test]
    fn test_format_physical_etw_label() {
        assert_eq!(format_physical_etw_label(None), None);
        assert_eq!(format_physical_etw_label(Some(0)), None);
        assert_eq!(
            format_physical_etw_label(Some(14_200_000_000)),
            Some("Physical writes (ETW): 14.2 GB".to_string())
        );
    }

    #[test]
    fn test_extract_unknown_drive_rows_filters_and_labels() {
        let entries = vec![
            (Some("d0".to_string()), "os_app.exe".to_string(), 900),
            (None, "mystery.exe".to_string(), 300),
            (None, "System".to_string(), 100),
        ];

        let all = extract_unknown_drive_rows(&entries, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "mystery.exe");
        assert_eq!(
            all[0].drive_label.as_deref(),
            Some(crate::db::UNKNOWN_DRIVE_LABEL)
        );
        assert!((all[0].share_pct - 75.0).abs() < 1e-6);
        assert_eq!(all[1].name, "System");
        assert!((all[1].share_pct - 25.0).abs() < 1e-6);

        let by_name = extract_unknown_drive_rows(&entries, "myst");
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].name, "mystery.exe");

        let by_badge = extract_unknown_drive_rows(&entries, "unknown drive");
        assert_eq!(by_badge.len(), 2);
    }

    #[test]
    fn test_order_etw_rows_keeps_mapped_above_unknown_regardless_of_sort() {
        let rows = vec![
            ProcessRow {
                rank: 1,
                name: "big_unknown.exe".to_string(),
                bytes: 5_000,
                share_pct: 50.0,
                drive_label: Some(crate::db::UNKNOWN_DRIVE_LABEL.to_string()),
            },
            ProcessRow {
                rank: 2,
                name: "small_mapped.exe".to_string(),
                bytes: 200,
                share_pct: 20.0,
                drive_label: Some("OS Drive".to_string()),
            },
            ProcessRow {
                rank: 3,
                name: "mid_mapped.exe".to_string(),
                bytes: 800,
                share_pct: 30.0,
                drive_label: Some("Games NVMe".to_string()),
            },
            ProcessRow {
                rank: 4,
                name: "alpha_unknown.exe".to_string(),
                bytes: 100,
                share_pct: 10.0,
                drive_label: Some(crate::db::UNKNOWN_DRIVE_LABEL.to_string()),
            },
        ];

        let (mapped_desc, unknown_desc) = order_etw_rows(
            &rows,
            SortState {
                column: SortColumn::Written,
                ascending: false,
            },
        );
        assert_eq!(mapped_desc.len(), 2);
        assert_eq!(mapped_desc[0].name, "mid_mapped.exe");
        assert_eq!(mapped_desc[1].name, "small_mapped.exe");
        assert_eq!(unknown_desc.len(), 2);
        assert_eq!(unknown_desc[0].name, "big_unknown.exe");
        assert_eq!(unknown_desc[1].name, "alpha_unknown.exe");

        let (mapped_asc, unknown_asc) = order_etw_rows(
            &rows,
            SortState {
                column: SortColumn::Name,
                ascending: true,
            },
        );
        assert_eq!(mapped_asc[0].name, "mid_mapped.exe");
        assert_eq!(mapped_asc[1].name, "small_mapped.exe");
        assert_eq!(unknown_asc[0].name, "alpha_unknown.exe");
        assert_eq!(unknown_asc[1].name, "big_unknown.exe");
    }

    #[test]
    fn test_resolve_process_data_keeps_unknown_rows_on_single_drive_when_measured_empty() {
        let mut snap = sample_snapshot(WriteSource::Etw, Some("d0".to_string()));
        snap.all_processes_today = vec![
            (None, "unmapped.exe".to_string(), 420),
            (Some("d1".to_string()), "other_drive.exe".to_string(), 880),
        ];
        snap.per_drive_unattributed_bytes
            .insert("d0".to_string(), 1000);

        let data = resolve_process_data(&snap, TimeFilter::Today, "");
        assert!(data.source_empty);
        assert!(data.rows.is_empty());
        assert!(!data.unknown_source_empty);
        assert_eq!(data.unknown_rows.len(), 1);
        assert_eq!(data.unknown_rows[0].name, "unmapped.exe");
        assert_eq!(
            data.unknown_rows[0].drive_label.as_deref(),
            Some(crate::db::UNKNOWN_DRIVE_LABEL)
        );
        assert_eq!(
            resolve_unattributed_row(&snap, TimeFilter::Today),
            Some(UnattributedRow::Bytes(1000))
        );
    }
}
