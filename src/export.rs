use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Local};

use crate::analytics::BYTES_PER_GB;
use crate::db::{AlertRecord, DailyWrites};
use crate::smart::{DriveInfo, SmartSnapshot};

/// Escapes a field according to RFC 4180 CSV rules.
fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let mut escaped = String::with_capacity(field.len() + 2);
        escaped.push('"');
        for ch in field.chars() {
            if ch == '"' {
                escaped.push('"');
            }
            escaped.push(ch);
        }
        escaped.push('"');
        escaped
    } else {
        field.to_string()
    }
}

/// Formats a Unix timestamp (seconds) in local time as `YYYY-MM-DD HH:MM:SS`.
fn format_local_time(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// Formats a byte count into a compact human-readable decimal string (B / KB / MB / GB / TB).
fn format_bytes(bytes: u64) -> String {
    const TB: f64 = 1_000_000_000_000.0;
    const GB: f64 = BYTES_PER_GB;
    const MB: f64 = 1_000_000.0;
    const KB: f64 = 1_000.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Escapes a string for safe inclusion in HTML text and attribute contexts.
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Formats daily write totals as RFC 4180 CSV (`date,active_gb,gap_gb,total_gb`).
pub fn format_daily_writes_csv(rows: &[DailyWrites]) -> String {
    let mut out = String::from("date,active_gb,gap_gb,total_gb\n");
    for row in rows {
        let active_gb = row.active_bytes as f64 / BYTES_PER_GB;
        let gap_gb = row.gap_bytes as f64 / BYTES_PER_GB;
        let total_gb = row.total_bytes() as f64 / BYTES_PER_GB;
        let _ = writeln!(
            out,
            "{},{:.3},{:.3},{:.3}",
            row.date.format("%Y-%m-%d"),
            active_gb,
            gap_gb,
            total_gb
        );
    }
    out
}

/// Formats SMART snapshots as RFC 4180 CSV.
pub fn format_snapshots_csv(rows: &[(String, SmartSnapshot)]) -> String {
    let mut out = String::from(
        "drive_id,ts,local_time,data_units_written,host_gb_written,percent_used,available_spare,temperature_c,power_on_hours,power_cycles,media_errors,unsafe_shutdowns\n",
    );
    for (drive_id, snap) in rows {
        let local_time = format_local_time(snap.ts);
        let host_gb = snap.host_bytes_written() as f64 / BYTES_PER_GB;
        let temp = snap.temperature_c.map(|v| v.to_string()).unwrap_or_default();
        let media_err = snap.media_errors.map(|v| v.to_string()).unwrap_or_default();
        let unsafe_sd = snap
            .unsafe_shutdowns
            .map(|v| v.to_string())
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{},{},{},{},{:.3},{},{},{},{},{},{},{}",
            csv_escape(drive_id),
            snap.ts,
            csv_escape(&local_time),
            snap.data_units_written,
            host_gb,
            snap.percent_used,
            snap.available_spare,
            temp,
            snap.power_on_hours,
            snap.power_cycles,
            media_err,
            unsafe_sd,
        );
    }
    out
}

/// Formats persisted alert records as RFC 4180 CSV with proper escaping.
pub fn format_alerts_csv(rows: &[AlertRecord]) -> String {
    let mut out = String::from("id,ts,local_time,drive_id,kind,severity,acknowledged,message\n");
    for row in rows {
        let local_time = format_local_time(row.ts);
        let drive_id = row.drive_id.as_deref().unwrap_or("");
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{},{}",
            row.id,
            row.ts,
            csv_escape(&local_time),
            csv_escape(drive_id),
            csv_escape(&row.kind),
            csv_escape(&row.severity),
            row.acknowledged,
            csv_escape(&row.message),
        );
    }
    out
}

/// Writes UTF-8 text content to `path`, creating parent directories when needed.
pub fn write_text_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    Ok(())
}

/// Opens a local file (such as an exported HTML report) in the system's default browser
/// without flashing a console window on Windows.
pub fn open_in_default_browser(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let mut cmd = crate::process_util::create_no_window_command("cmd");
        cmd.args(["/C", "start", ""]).arg(path);
        cmd.spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Renders a 30-day host-writes bar chart as a self-contained inline `<svg>`.
/// Omits any external URL or namespace URI so the HTML document has zero external references.
fn render_daily_writes_svg(daily_writes: &[DailyWrites]) -> String {
    let slice_start = daily_writes.len().saturating_sub(30);
    let data = &daily_writes[slice_start..];

    let width = 760.0_f64;
    let height = 180.0_f64;
    let pad_left = 54.0_f64;
    let pad_right = 14.0_f64;
    let pad_top = 14.0_f64;
    let pad_bottom = 26.0_f64;
    let plot_w = width - pad_left - pad_right;
    let plot_h = height - pad_top - pad_bottom;

    if data.is_empty() {
        return format!(
            "<svg viewBox=\"0 0 {width} {height}\" width=\"100%\" height=\"{height}\" role=\"img\" aria-label=\"30-day host writes chart\">\
             <rect x=\"0\" y=\"0\" width=\"{width}\" height=\"{height}\" fill=\"#1E2023\" rx=\"2\"/>\
             <text x=\"{}\" y=\"{}\" text-anchor=\"middle\" fill=\"#8A8780\" font-family=\"ui-monospace, Consolas, monospace\" font-size=\"12\">No daily write history recorded</text>\
             </svg>",
            width / 2.0,
            height / 2.0 + 4.0
        );
    }

    let max_bytes = data
        .iter()
        .map(DailyWrites::total_bytes)
        .max()
        .unwrap_or(0)
        .max(1);
    let max_gb = (max_bytes as f64 / BYTES_PER_GB).max(0.1);

    let mut svg = String::new();
    let _ = write!(
        svg,
        "<svg viewBox=\"0 0 {width} {height}\" width=\"100%\" height=\"{height}\" role=\"img\" aria-label=\"30-day host writes chart\">"
    );

    // Subtle horizontal gridlines and Y-axis tick labels (0%, 50%, 100%)
    for step in 0..=2 {
        let frac = step as f64 / 2.0;
        let y = pad_top + plot_h * (1.0 - frac);
        let label_val = max_gb * frac;
        let label = if label_val >= 10.0 {
            format!("{label_val:.0} GB")
        } else {
            format!("{label_val:.1} GB")
        };
        let _ = write!(
            svg,
            "<line x1=\"{pad_left:.1}\" y1=\"{y:.1}\" x2=\"{:.1}\" y2=\"{y:.1}\" stroke=\"#2B2E33\" stroke-width=\"1\"/>",
            width - pad_right
        );
        let _ = write!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"#8A8780\" font-family=\"ui-monospace, Consolas, monospace\" font-size=\"10\">{}</text>",
            pad_left - 8.0,
            y + 3.5,
            html_escape(&label)
        );
    }

    // Bars (today/last bar highlighted in ember amber #C9822B, earlier days in muted grey #4B4E54)
    let count = data.len();
    let slot_w = plot_w / count.max(1) as f64;
    let gap = (slot_w * 0.25).clamp(1.5, 4.0);
    let bar_w = (slot_w - gap).max(2.0);
    let baseline_y = pad_top + plot_h;

    for (idx, row) in data.iter().enumerate() {
        let total = row.total_bytes();
        let ratio = (total as f64 / max_bytes as f64).clamp(0.0, 1.0);
        let bar_h = if total > 0 {
            (ratio * plot_h).max(2.0)
        } else {
            0.0
        };
        let x = pad_left + idx as f64 * slot_w + gap * 0.5;
        let y = baseline_y - bar_h;
        let fill = if idx + 1 == count {
            "#C9822B"
        } else {
            "#4B4E54"
        };
        let tooltip = format!(
            "{}: {:.2} GB (active {:.2} GB, offline {:.2} GB)",
            row.date.format("%Y-%m-%d"),
            total as f64 / BYTES_PER_GB,
            row.active_bytes as f64 / BYTES_PER_GB,
            row.gap_bytes as f64 / BYTES_PER_GB,
        );
        let _ = write!(
            svg,
            "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{bar_w:.1}\" height=\"{bar_h:.1}\" rx=\"1\" fill=\"{fill}\"><title>{}</title></rect>",
            html_escape(&tooltip)
        );
    }

    // Baseline rule
    let _ = write!(
        svg,
        "<line x1=\"{pad_left:.1}\" y1=\"{baseline_y:.1}\" x2=\"{:.1}\" y2=\"{baseline_y:.1}\" stroke=\"#3A3E45\" stroke-width=\"1\"/>",
        width - pad_right
    );

    // X-axis boundary labels
    if let (Some(first), Some(last)) = (data.first(), data.last()) {
        let label_y = height - 8.0;
        let _ = write!(
            svg,
            "<text x=\"{pad_left:.1}\" y=\"{label_y:.1}\" text-anchor=\"start\" fill=\"#8A8780\" font-family=\"ui-monospace, Consolas, monospace\" font-size=\"10\">{}</text>",
            first.date.format("%Y-%m-%d")
        );
        if data.len() > 1 {
            let _ = write!(
                svg,
                "<text x=\"{:.1}\" y=\"{label_y:.1}\" text-anchor=\"end\" fill=\"#8A8780\" font-family=\"ui-monospace, Consolas, monospace\" font-size=\"10\">{}</text>",
                width - pad_right,
                last.date.format("%Y-%m-%d")
            );
        }
    }

    svg.push_str("</svg>");
    svg
}

/// Generates a self-contained HTML5 Drive Report Card with inline CSS matching
/// Estus's charcoal + ember palette, inline SVG chart, zero external requests,
/// and zero `<script>` tags.
///
/// Privacy: `drive.serial` (and `drive.id`, which may embed the serial) are strictly
/// omitted unless `include_serial` is `true`.
pub fn generate_report_card_html(
    drive: &DriveInfo,
    snapshot: Option<&SmartSnapshot>,
    daily_writes: &[DailyWrites],
    top_processes: &[(String, u64)],
    include_serial: bool,
) -> String {
    let nickname = drive
        .nickname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title = nickname.unwrap_or(&drive.model);

    let mut subtitle_parts: Vec<String> = Vec::new();
    if nickname.is_some() {
        subtitle_parts.push(html_escape(&drive.model));
    }
    if !drive.protocol.trim().is_empty() {
        subtitle_parts.push(html_escape(drive.protocol.trim()));
    }
    if drive.capacity_bytes > 0 {
        subtitle_parts.push(format_bytes(drive.capacity_bytes));
    }
    if include_serial && !drive.serial.trim().is_empty() {
        subtitle_parts.push(format!("Serial: {}", html_escape(drive.serial.trim())));
    }
    let subtitle = subtitle_parts.join(" &middot; ");

    let (
        wear_pct,
        life_pct,
        total_written_str,
        total_read_str,
        poh_str,
        cycles_str,
        temp_str,
        spare_str,
        crit_warn_val,
        media_errors_val,
        unsafe_sd_str,
        err_log_str,
        warn_temp_str,
        crit_temp_str,
        snapshot_ts_str,
    ) = match snapshot {
        Some(s) => {
            let wear = s.percent_used.min(100);
            let life = 100u8.saturating_sub(wear);
            let temp = s
                .temperature_c
                .map(|t| format!("{t} C"))
                .unwrap_or_else(|| "N/A".to_string());
            let unsafe_sd = s
                .unsafe_shutdowns
                .map(|v| v.to_string())
                .unwrap_or_else(|| "N/A".to_string());
            let err_log = s
                .error_log_entries
                .map(|v| v.to_string())
                .unwrap_or_else(|| "N/A".to_string());
            let warn_temp = s
                .warning_temp_time
                .map(|v| format!("{v} min"))
                .unwrap_or_else(|| "N/A".to_string());
            let crit_temp = s
                .critical_temp_time
                .map(|v| format!("{v} min"))
                .unwrap_or_else(|| "N/A".to_string());
            (
                Some(wear),
                Some(life),
                format_bytes(s.host_bytes_written()),
                format_bytes(s.host_bytes_read()),
                format!("{} h", s.power_on_hours),
                s.power_cycles.to_string(),
                temp,
                format!("{}%", s.available_spare),
                s.critical_warning,
                s.media_errors,
                unsafe_sd,
                err_log,
                warn_temp,
                crit_temp,
                format_local_time(s.ts),
            )
        }
        None => (
            None,
            None,
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            None,
            None,
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            "N/A".to_string(),
            "No snapshot".to_string(),
        ),
    };

    let is_critical = crit_warn_val.unwrap_or(0) != 0
        || media_errors_val.unwrap_or(0) > 0
        || wear_pct.unwrap_or(0) >= 90;
    let is_caution = !is_critical && wear_pct.unwrap_or(0) >= 70;
    let (health_label, health_class) = if snapshot.is_none() {
        ("NO DATA", "badge-muted")
    } else if is_critical {
        ("CRITICAL", "badge-danger")
    } else if is_caution {
        ("CAUTION", "badge-amber")
    } else {
        ("HEALTHY", "badge-healthy")
    };

    let life_fill_color = if is_critical { "#B84A3E" } else { "#C9822B" };
    let life_fill_pct = life_pct.unwrap_or(0);
    let wear_readout = match (life_pct, wear_pct) {
        (Some(life), Some(wear)) => format!("{life}% life remaining &middot; {wear}% used"),
        _ => "Wear data unavailable".to_string(),
    };
    let wear_figure = wear_pct
        .map(|w| format!("{w}%"))
        .unwrap_or_else(|| "N/A".to_string());

    let svg_chart = render_daily_writes_svg(daily_writes);
    let generated_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    // Build top processes rows
    let proc_total: u64 = top_processes
        .iter()
        .map(|(_, b)| *b)
        .fold(0u64, u64::saturating_add);
    let mut process_rows = String::new();
    if top_processes.is_empty() {
        process_rows.push_str(
            "<tr><td colspan=\"3\" class=\"muted\">No process write data recorded.</td></tr>",
        );
    } else {
        for (name, bytes) in top_processes {
            let share = if proc_total > 0 {
                (*bytes as f64 / proc_total as f64) * 100.0
            } else {
                0.0
            };
            let _ = write!(
                process_rows,
                "<tr>\
                 <td class=\"mono\">{}</td>\
                 <td class=\"num mono\">{}</td>\
                 <td class=\"share-cell\"><div class=\"share-wrap\"><div class=\"share-track\"><div class=\"share-fill\" style=\"width:{share:.1}%\"></div></div><span class=\"mono share-pct\">{share:.1}%</span></div></td>\
                 </tr>",
                html_escape(name),
                format_bytes(*bytes),
            );
        }
    }

    let crit_warn_str = crit_warn_val
        .map(|v| format!("0x{v:02X}"))
        .unwrap_or_else(|| "N/A".to_string());
    let media_err_str = media_errors_val
        .map(|v| v.to_string())
        .unwrap_or_else(|| "N/A".to_string());
    let media_err_class = if media_errors_val.unwrap_or(0) > 0 {
        "mono danger-text"
    } else {
        "mono"
    };
    let crit_warn_class = if crit_warn_val.unwrap_or(0) != 0 {
        "mono danger-text"
    } else {
        "mono"
    };

    let ticks_html = (1..10)
        .map(|i| format!("<span class=\"life-tick\" style=\"left:{}%\"></span>", i * 10))
        .collect::<String>();

    format!(
        "<!DOCTYPE html>\n\
<html lang=\"en\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>Estus Drive Report &mdash; {escaped_title}</title>\n\
<style>\n\
*{{box-sizing:border-box;margin:0;padding:0}}\n\
body{{background:#16171A;color:#E6E1D6;font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",Inter,sans-serif;font-size:13px;line-height:1.45;padding:32px 20px}}\n\
.report{{max-width:860px;margin:0 auto;background:#16171A;border:1px solid #2B2E33;border-radius:4px;padding:28px}}\n\
.header{{display:flex;justify-content:space-between;align-items:flex-start;gap:16px;padding-bottom:20px;border-bottom:1px solid #2B2E33}}\n\
.brand{{font-size:11px;font-weight:600;letter-spacing:0.08em;text-transform:uppercase;color:#8A8780;margin-bottom:6px}}\n\
h1{{font-size:28px;font-weight:600;letter-spacing:-0.01em;color:#E6E1D6;line-height:1.15}}\n\
.subtitle{{margin-top:6px;font-size:12px;color:#9B9890;font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace}}\n\
.badge{{display:inline-block;padding:4px 10px;border-radius:2px;font-size:11px;font-weight:600;letter-spacing:0.06em;border:1px solid #2B2E33;white-space:nowrap}}\n\
.badge-healthy{{color:#7BA880;border-color:#5E8B63;background:#1E2023}}\n\
.badge-amber{{color:#C9822B;border-color:#C9822B;background:#2E2214}}\n\
.badge-danger{{color:#D46659;border-color:#B84A3E;background:#1E2023}}\n\
.badge-muted{{color:#8A8780;border-color:#3A3E45;background:#1E2023}}\n\
.section{{margin-top:24px}}\n\
.section-head{{display:flex;justify-content:space-between;align-items:baseline;margin-bottom:10px}}\n\
.section-title{{font-size:11px;font-weight:600;letter-spacing:0.06em;text-transform:uppercase;color:#8A8780}}\n\
.section-meta{{font-size:12px;color:#9B9890;font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace}}\n\
.life-bar{{position:relative;height:14px;background:#1E2023;border:1px solid #3A3E45;border-radius:2px;overflow:hidden}}\n\
.life-fill{{height:100%;background:{life_fill_color}}}\n\
.life-tick{{position:absolute;top:0;bottom:0;width:1px;background:#16171A}}\n\
.life-scale{{display:flex;justify-content:space-between;margin-top:4px;font-size:10px;color:#7E7B74;font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace}}\n\
.metrics{{display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));border-top:1px solid #2B2E33;border-bottom:1px solid #2B2E33;padding:16px 0;gap:16px}}\n\
.metric{{padding-right:12px;border-right:1px solid #2B2E33}}\n\
.metric:last-child{{border-right:none}}\n\
.metric-label{{font-size:11px;font-weight:600;letter-spacing:0.05em;text-transform:uppercase;color:#8A8780;margin-bottom:4px}}\n\
.metric-value{{font-size:24px;font-weight:500;color:#E6E1D6;font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace;font-variant-numeric:tabular-nums}}\n\
.chart-box{{background:#1E2023;border:1px solid #2B2E33;border-radius:2px;padding:12px}}\n\
table{{width:100%;border-collapse:collapse;font-size:13px}}\n\
th{{text-align:left;font-size:11px;font-weight:600;letter-spacing:0.05em;text-transform:uppercase;color:#8A8780;background:#1E2023;padding:8px 10px;border-top:1px solid #2B2E33;border-bottom:1px solid #2B2E33}}\n\
th.num,td.num{{text-align:right}}\n\
td{{padding:7px 10px;border-bottom:1px solid #2B2E33;color:#E6E1D6}}\n\
.mono{{font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace;font-variant-numeric:tabular-nums}}\n\
.muted{{color:#8A8780}}\n\
.danger-text{{color:#D46659}}\n\
.share-cell{{width:210px}}\n\
.share-wrap{{display:flex;align-items:center;gap:8px}}\n\
.share-track{{flex:1;height:6px;background:#1E2023;border:1px solid #2B2E33;border-radius:2px;overflow:hidden}}\n\
.share-fill{{height:100%;background:#C9822B}}\n\
.share-pct{{min-width:44px;text-align:right;font-size:12px;color:#9B9890}}\n\
.smart-grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:0;border:1px solid #2B2E33;border-radius:2px;background:#1E2023}}\n\
.smart-item{{display:flex;justify-content:space-between;align-items:center;padding:9px 12px;border-bottom:1px solid #2B2E33;border-right:1px solid #2B2E33}}\n\
.smart-key{{font-size:12px;color:#9B9890}}\n\
.footer{{margin-top:24px;padding-top:12px;border-top:1px solid #2B2E33;display:flex;justify-content:space-between;gap:12px;font-size:11px;color:#8A8780;font-family:ui-monospace,\"Cascadia Mono\",\"JetBrains Mono\",Consolas,monospace}}\n\
@media print{{body{{padding:0}}.report{{border:none}}}}\n\
</style>\n\
</head>\n\
<body>\n\
<main class=\"report\">\n\
  <header class=\"header\">\n\
    <div>\n\
      <div class=\"brand\">Estus &middot; Drive Report Card</div>\n\
      <h1>{escaped_title}</h1>\n\
      <div class=\"subtitle\">{subtitle}</div>\n\
    </div>\n\
    <span class=\"badge {health_class}\">{health_label}</span>\n\
  </header>\n\
  <section class=\"section\">\n\
    <div class=\"section-head\">\n\
      <span class=\"section-title\">Life Remaining</span>\n\
      <span class=\"section-meta\">{wear_readout}</span>\n\
    </div>\n\
    <div class=\"life-bar\"><div class=\"life-fill\" style=\"width:{life_fill_pct}%\"></div>{ticks_html}</div>\n\
    <div class=\"life-scale\"><span>0</span><span>10</span><span>20</span><span>30</span><span>40</span><span>50</span><span>60</span><span>70</span><span>80</span><span>90</span><span>100</span></div>\n\
  </section>\n\
  <section class=\"section metrics\">\n\
    <div class=\"metric\"><div class=\"metric-label\">Wear</div><div class=\"metric-value\">{wear_figure}</div></div>\n\
    <div class=\"metric\"><div class=\"metric-label\">Host Writes</div><div class=\"metric-value\">{total_written_str}</div></div>\n\
    <div class=\"metric\"><div class=\"metric-label\">Power-On</div><div class=\"metric-value\">{poh_str}</div></div>\n\
    <div class=\"metric\"><div class=\"metric-label\">Temperature</div><div class=\"metric-value\">{temp_str}</div></div>\n\
    <div class=\"metric\"><div class=\"metric-label\">Spare</div><div class=\"metric-value\">{spare_str}</div></div>\n\
  </section>\n\
  <section class=\"section\">\n\
    <div class=\"section-head\">\n\
      <span class=\"section-title\">30-Day Host Writes</span>\n\
      <span class=\"section-meta\">Last bar highlighted in amber</span>\n\
    </div>\n\
    <div class=\"chart-box\">{svg_chart}</div>\n\
  </section>\n\
  <section class=\"section\">\n\
    <div class=\"section-head\">\n\
      <span class=\"section-title\">Top Writing Processes</span>\n\
      <span class=\"section-meta\">{proc_count} listed</span>\n\
    </div>\n\
    <table>\n\
      <thead><tr><th>Process</th><th class=\"num\">Writes</th><th class=\"num\">Share</th></tr></thead>\n\
      <tbody>{process_rows}</tbody>\n\
    </table>\n\
  </section>\n\
  <section class=\"section\">\n\
    <div class=\"section-head\">\n\
      <span class=\"section-title\">SMART Health Summary</span>\n\
      <span class=\"section-meta\">Snapshot: {escaped_snap_ts}</span>\n\
    </div>\n\
    <div class=\"smart-grid\">\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Critical Warning</span><span class=\"{crit_warn_class}\">{crit_warn_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Media Errors</span><span class=\"{media_err_class}\">{media_err_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Unsafe Shutdowns</span><span class=\"mono\">{unsafe_sd_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Error Log Entries</span><span class=\"mono\">{err_log_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Power Cycles</span><span class=\"mono\">{cycles_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Host Data Read</span><span class=\"mono\">{total_read_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Warning Temp Time</span><span class=\"mono\">{warn_temp_str}</span></div>\n\
      <div class=\"smart-item\"><span class=\"smart-key\">Critical Temp Time</span><span class=\"mono\">{crit_temp_str}</span></div>\n\
    </div>\n\
  </section>\n\
  <footer class=\"footer\">\n\
    <span>Generated {escaped_gen_at}</span>\n\
    <span>Self-contained report &middot; {serial_note}</span>\n\
  </footer>\n\
</main>\n\
</body>\n\
</html>\n",
        escaped_title = html_escape(title),
        subtitle = subtitle,
        health_class = health_class,
        health_label = health_label,
        life_fill_color = life_fill_color,
        life_fill_pct = life_fill_pct,
        wear_readout = wear_readout,
        ticks_html = ticks_html,
        wear_figure = wear_figure,
        total_written_str = total_written_str,
        poh_str = poh_str,
        temp_str = temp_str,
        spare_str = spare_str,
        svg_chart = svg_chart,
        proc_count = top_processes.len(),
        process_rows = process_rows,
        escaped_snap_ts = html_escape(&snapshot_ts_str),
        crit_warn_class = crit_warn_class,
        crit_warn_str = crit_warn_str,
        media_err_class = media_err_class,
        media_err_str = media_err_str,
        unsafe_sd_str = unsafe_sd_str,
        err_log_str = err_log_str,
        cycles_str = cycles_str,
        total_read_str = total_read_str,
        warn_temp_str = warn_temp_str,
        crit_temp_str = crit_temp_str,
        escaped_gen_at = html_escape(&generated_at),
        serial_note = if include_serial {
            "serial included"
        } else {
            "serial omitted"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn sample_drive() -> DriveInfo {
        DriveInfo {
            id: "S64JNS0T123456_Samsung_SSD_980_PRO_1TB".to_string(),
            serial: "S64JNS0T123456".to_string(),
            model: "Samsung SSD 980 PRO 1TB".to_string(),
            capacity_bytes: 1_000_204_886_016,
            protocol: "NVMe".to_string(),
            device_path: r"\\.\PhysicalDrive0".to_string(),
            nickname: Some("OS Drive".to_string()),
            enabled: true,
        }
    }

    fn sample_snapshot() -> SmartSnapshot {
        SmartSnapshot {
            ts: 1_700_000_000,
            data_units_written: 36_000_000, // 18.432 TB
            data_units_read: 50_000_000,
            percent_used: 4,
            available_spare: 100,
            power_on_hours: 1234,
            power_cycles: 210,
            temperature_c: Some(38),
            warning_temp_time: Some(0),
            critical_temp_time: Some(0),
            media_errors: Some(0),
            unsafe_shutdowns: Some(12),
            critical_warning: Some(0),
            error_log_entries: Some(1),
        }
    }

    #[test]
    fn test_csv_escape_rules() {
        assert_eq!(csv_escape("simple"), "simple");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_escape("line1\nline2"), "\"line1\nline2\"");
        assert_eq!(csv_escape("win\r\nline"), "\"win\r\nline\"");
    }

    #[test]
    fn test_format_daily_writes_csv() {
        let rows = vec![DailyWrites {
            date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
            active_bytes: 2_500_000_000,
            gap_bytes: 500_000_000,
        }];
        let csv = format_daily_writes_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "date,active_gb,gap_gb,total_gb");
        assert_eq!(lines[1], "2026-12-25,2.500,0.500,3.000");
    }

    #[test]
    fn test_format_snapshots_csv() {
        let snap = sample_snapshot();
        let rows = vec![("drv,1".to_string(), snap)];
        let csv = format_snapshots_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines[0],
            "drive_id,ts,local_time,data_units_written,host_gb_written,percent_used,available_spare,temperature_c,power_on_hours,power_cycles,media_errors,unsafe_shutdowns"
        );
        assert!(lines[1].starts_with("\"drv,1\",1700000000,"));
        assert!(lines[1].contains(",36000000,18432.000,4,100,38,1234,210,0,12"));
    }

    #[test]
    fn test_format_snapshots_csv_none_optionals() {
        let snap = SmartSnapshot {
            ts: 1_700_000_000,
            ..SmartSnapshot::default()
        };
        let rows = vec![("d0".to_string(), snap)];
        let csv = format_snapshots_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[1].ends_with(",0,0.000,0,0,,0,0,,"));
    }

    #[test]
    fn test_format_alerts_csv_escaping() {
        let rows = vec![AlertRecord {
            id: 7,
            ts: 1_700_000_000,
            drive_id: Some("nvme0".to_string()),
            kind: "spike".to_string(),
            severity: "warning".to_string(),
            message: "High write: \"120 GB\", line1\nline2".to_string(),
            acknowledged: false,
        }];
        let csv = format_alerts_csv(&rows);
        assert!(csv.starts_with(
            "id,ts,local_time,drive_id,kind,severity,acknowledged,message\n"
        ));
        assert!(csv.contains("\"High write: \"\"120 GB\"\", line1\nline2\""));
    }

    #[test]
    fn test_report_card_excludes_serial_by_default() {
        let drive = sample_drive();
        let snap = sample_snapshot();
        let daily = vec![
            DailyWrites {
                date: NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(),
                active_bytes: 10_000_000_000,
                gap_bytes: 0,
            },
            DailyWrites {
                date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
                active_bytes: 25_000_000_000,
                gap_bytes: 5_000_000_000,
            },
        ];
        let procs = vec![("chrome.exe".to_string(), 12_000_000_000)];

        let html = generate_report_card_html(&drive, Some(&snap), &daily, &procs, false);
        assert!(!html.contains(&drive.serial));
        assert!(!html.contains(&drive.id));
        assert!(html.contains("OS Drive"));
        assert!(html.contains("Samsung SSD 980 PRO 1TB"));
        assert!(html.contains("chrome.exe"));
        assert!(html.contains("<svg"));
        assert!(!html.to_lowercase().contains("<script"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
    }

    #[test]
    fn test_report_card_includes_serial_when_opted_in() {
        let drive = sample_drive();
        let snap = sample_snapshot();
        let html = generate_report_card_html(&drive, Some(&snap), &[], &[], true);
        assert!(html.contains(&drive.serial));
        assert!(html.contains("serial included"));
        assert!(html.contains("<svg"));
        assert!(!html.to_lowercase().contains("<script"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
    }

    #[test]
    fn test_report_card_html_escapes_strings() {
        let mut drive = sample_drive();
        drive.nickname = Some("<script>alert(1)</script>".to_string());
        drive.model = "Model & \"Quotes\"".to_string();
        let procs = vec![("bad<img>.exe".to_string(), 1_000_000)];

        let html = generate_report_card_html(&drive, None, &[], &procs, false);
        assert!(!html.to_lowercase().contains("<script"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("Model &amp; &quot;Quotes&quot;"));
        assert!(html.contains("bad&lt;img&gt;.exe"));
        assert!(html.contains("NO DATA"));
    }
}
