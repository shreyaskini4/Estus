# Changelog

All notable changes to **Estus** will be documented in this file.

## [0.3.0] - 2026-12-26

### Added
- **XML Autostart & Self-Healing**: Task Scheduler registration via UTF-16LE BOM XML (`PT30S` delay, `HighestAvailable`, `InteractiveToken`, battery/timeout/instance fixes, `WorkingDirectory` set to exe folder), startup self-healing, status diagnostics, and one-click `Repair autostart` button.
- **Flat Charcoal & Ember UI Redesign**: Replaced stock dashboard style with a flat charcoal (`#16171A` / `#1E2023`), bone-white (`#E6E1D6`), and single desaturated ember accent (`#C9822B`) design using embedded OFL fonts (`IBM Plex Sans` + `JetBrains Mono`, 935 KB), Dark Souls-style segmented life remaining bar, open key-figures strip, flat `egui_plot` 30-day bar chart, and zero gradients/glow/emojis.
- **ETW Per-Process & Top-Folder Tracking (`src/etw.rs`)**: Real-time `EstusTrace` session on `Microsoft-Windows-Kernel-File` (Event 16 Write), `\Device\HarddiskVolumeN` normalization to depth 3, batched DB flushes, stale session cleanup on startup/exit/panic, `sysinfo` fallback, and side-by-side **Top Folders** table.
- **Day Drill-Down & "When" Heatmap**: Clickable chart bars open a Day Detail panel (total written, 24-hour bar strip, top processes & folders) alongside a flat stepped-amber hourly heatmap.
- **Spike & Health Alerts (`src/spike_alerts.rs`, `src/health_alerts.rs`, `src/ui/alerts.rs`)**: Rolling 10-minute spike alerts naming the culprit process/folder, health alerts (5% wear steps, spare, media errors, decoded NVMe Critical Warning bits, unsafe shutdowns, temperature), persisted `alert_state`, and dedicated Alerts view with acknowledge & CSV export.
- **Health View, Temperature History & Self-Tests (`src/smart_health.rs`, `src/ui/health.rs`)**: Temperature line chart (`24h | 7d | 30d`), composite temperature time counters, full raw SMART attribute table, non-blocking short self-test (`smartctl -t short` / `-l selftest`), and NVMe error log (`-l error`).
- **Projection & What-If Calculator (`src/projection.rs`)**: 14-day rate projected depletion date and live `0–90%` write-reduction slider.
- **Read-Only Reduce-Writes Advisor (`src/advisor.rs`, `src/ui/advisor.rs`)**: Audits pagefile, hibernation/Fast Startup, Windows Search (`WSearch`), drive free space (`<15%`), and heavy folder placement with copyable manual commands.
- **CSV Exports & HTML Drive Report Card (`src/export.rs`)**: Self-contained HTML5 report card with inline CSS and inline `<svg>` chart (serial excluded by default) plus CSV exports for daily writes, snapshots, and alerts.
- **Webhooks, Daily Update Check & Backup/Restore (`src/webhooks.rs`, `src/update_check.rs`, `src/db.rs`)**: Secret-masked Discord/Telegram notifications via `ureq` + `rustls`, once-per-day GitHub release check, retention pruning, `VACUUM INTO` backups, and validated database restore.
- **Dynamic Tray & Screenshot CLI (`src/screenshot.rs`)**: Tray tooltip with wear % and writes today, alert-colored tray icon, and hidden `--screenshot <path.png> [--tab <view>]` mode.

### Fixed
- **Startup Diagnostics & CWD Independence**: Immediate top-of-`main()` logging (`args`, `cwd`, `exe`) and replaced `.` log directory fallback with `temp_dir().join("Estus")`.
- **Database Schema v3**: Added NVMe health/temperature columns to `ssd_snapshots` plus `process_writes_hourly`, `folder_writes_daily`, `alerts`, and `alert_state` tables with full migration from v2.

## [0.2.0] - 2026-11-26

### Added
- **Theme & Design System (`src/theme.rs`)**: Dark-first Fluent/Linear-inspired palette (`#0F1115` base) with Light and OS-following System theme modes, custom geometric `AppIcon` vector icons (zero emojis), and WCAG AA semantic health colors.
- **Redesigned Dashboard (`src/ui/dashboard.rs`)**: Animated 270-degree wear arc gauge, human-readable Projected Lifespan, aligned responsive stat-tile grid (`Total Host Writes`, `Writes Today` with alert progress bar, `Avg GB / Day`, `Available Spare`, `Power-On Hours`, `Writes / Hour`), and restyled 30-day write trend chart with rounded bars, threshold line, today highlight, and hover tooltip cards.
- **Collapsible Sidebar & Drive Cards (`src/ui/sidebar.rs`)**: 240px/56px left navigation rail with "All Drives" summary, individual drive cards (mini wear bar, health status dot, inline nickname editor), and `smartctl` status indicator.
- **Process Breakdown (`src/ui/processes.rs`)**: Searchable top writing processes list with horizontal proportional bars, tabular right-aligned percentages and sizes, and `Today` / `7 Days` / `30 Days` segmented filter.
- **Settings, Diagnostics & Onboarding (`src/ui/settings.rs`, `src/ui/diagnostics.rs`, `src/ui/onboarding.rs`)**: Grouped settings cards (Appearance, Daily Write Alerts, Startup & Logging, Connected Drives, Reset History), Diagnostics status card with copyable raw `smartctl` output and 24-hour intervals CSV export, onboarding/empty states, and loading skeleton shimmer.
- **32x32 Dynamic Tray Icon (`src/app_core.rs`)**: Anti-aliased tray icon with dynamic drive health status indicator.

### Fixed
- **Idle-CPU Repaint Contract**: Removed the unconditional 1-second repaint loop; UI now repaints only on background data changes, user interaction, or active animations.
- **README Documentation**: Updated SMART polling interval note to 5 minutes, updated modular architecture tree, and standardized project naming to Estus.
