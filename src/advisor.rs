use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::smart::{DriveInfo, SmartSnapshot};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpactLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvisorFinding {
    pub id: String,
    pub title: String,
    pub found: String,
    pub why_it_matters: String,
    pub manual_steps: String,
    pub command: Option<String>, // for "Copy command" button, NEVER auto-run
    pub estimated_impact: ImpactLevel,
}

/// Formats a byte count into a human-readable string (e.g., `12.4 GB`).
fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Runs a strictly read-only audit of common Windows write-amplification and
/// SSD longevity settings. Never modifies the registry, services, or system state.
pub fn run_audit(
    top_folders: &[(String, u64)],
    drives: &[DriveInfo],
    snapshots: &HashMap<String, SmartSnapshot>,
) -> Vec<AdvisorFinding> {
    let mut findings = Vec::new();

    if let Some(f) = audit_pagefile() {
        findings.push(f);
    }

    if let Some(f) = audit_hibernation() {
        findings.push(f);
    }

    if let Some(f) = audit_wsearch() {
        findings.push(f);
    }

    let (disk_space_info, disk_free_list) = query_disk_space();
    findings.extend(evaluate_free_space(&disk_space_info));

    if let Some(f) = evaluate_heavy_folder_move(top_folders, drives, snapshots, &disk_free_list) {
        findings.push(f);
    }

    findings
}

type DiskSpaceSummary = (Vec<(String, u64, u64)>, Vec<(String, u64)>);

/// Queries logical drive free/total space via `sysinfo::Disks`.
/// Returns `(mount_point, available_bytes, total_bytes)` and `(mount_point, available_bytes)`.
fn query_disk_space() -> DiskSpaceSummary {
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else {
        return (Vec::new(), Vec::new());
    };

    let mut all = Vec::new();
    let mut free_list = Vec::new();
    for disk in &disks {
        let total = disk.total_space();
        if total == 0 {
            continue;
        }
        let avail = disk.available_space();
        let mount = disk.mount_point().to_string_lossy().to_string();
        free_list.push((mount.clone(), avail));
        all.push((mount, avail, total));
    }

    (all, free_list)
}

#[cfg(windows)]
fn read_reg_multi_string(subkey: &str, name: &str) -> Vec<String> {
    use windows_registry::LOCAL_MACHINE;
    LOCAL_MACHINE
        .open(subkey)
        .and_then(|key| key.get_multi_string(name))
        .unwrap_or_default()
}

#[cfg(windows)]
fn read_reg_u32(subkey: &str, name: &str) -> Option<u32> {
    use windows_registry::LOCAL_MACHINE;
    LOCAL_MACHINE
        .open(subkey)
        .and_then(|key| key.get_u32(name))
        .ok()
}

#[cfg(windows)]
fn audit_pagefile() -> Option<AdvisorFinding> {
    let subkey = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
    let paging_files = read_reg_multi_string(subkey, "PagingFiles");
    let existing_page_files = read_reg_multi_string(subkey, "ExistingPageFiles");
    evaluate_pagefile(&paging_files, &existing_page_files)
}

#[cfg(not(windows))]
fn audit_pagefile() -> Option<AdvisorFinding> {
    None
}

#[cfg(windows)]
fn audit_hibernation() -> Option<AdvisorFinding> {
    let hibernate_enabled = read_reg_u32(r"SYSTEM\CurrentControlSet\Control\Power", "HibernateEnabled");
    let hiberboot_enabled = read_reg_u32(
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Power",
        "HiberbootEnabled",
    );
    evaluate_hibernation_flags(hibernate_enabled, hiberboot_enabled)
}

#[cfg(not(windows))]
fn audit_hibernation() -> Option<AdvisorFinding> {
    None
}

#[cfg(windows)]
fn audit_wsearch() -> Option<AdvisorFinding> {
    let mut cmd = crate::process_util::create_no_window_command("sc");
    cmd.args(["query", "WSearch"]);
    let Ok(output) = cmd.output() else {
        return None;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    evaluate_wsearch_status(&stdout)
}

#[cfg(not(windows))]
fn audit_wsearch() -> Option<AdvisorFinding> {
    None
}

/// Evaluates pagefile configuration strings from the Windows registry.
pub fn evaluate_pagefile(
    paging_files: &[String],
    existing_page_files: &[String],
) -> Option<AdvisorFinding> {
    let entries: Vec<&str> = if !existing_page_files.is_empty() {
        existing_page_files
            .iter()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect()
    } else {
        paging_files
            .iter()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect()
    };

    if entries.is_empty() {
        return None;
    }

    let joined = entries.join(", ");
    let mut size_notes = Vec::new();
    for raw in paging_files {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if let Some(path) = parts.first() {
            if parts.len() >= 3 {
                let min_mb = parts[1];
                let max_mb = parts[2];
                if min_mb == "0" && max_mb == "0" {
                    size_notes.push(format!("{path} (system-managed)"));
                } else {
                    size_notes.push(format!("{path} ({min_mb}-{max_mb} MB)"));
                }
            } else {
                size_notes.push((*path).to_string());
            }
        }
    }

    let found = if !size_notes.is_empty() {
        format!("Configured pagefile(s): {}", size_notes.join(", "))
    } else {
        format!("Active pagefile(s): {joined}")
    };

    let on_system_drive = entries.iter().any(|e| {
        let upper = e.trim().to_ascii_uppercase();
        upper.starts_with(r"C:\") || upper.starts_with(r"\??\C:\")
    });

    Some(AdvisorFinding {
        id: "pagefile_location".to_string(),
        title: if on_system_drive {
            "Pagefile is located on system drive (C:)".to_string()
        } else {
            "Pagefile configuration detected".to_string()
        },
        found,
        why_it_matters: "Under heavy memory pressure Windows writes pages to the pagefile, adding wear to whichever drive hosts it.".to_string(),
        manual_steps: "Open System Properties -> Advanced -> Performance Settings -> Advanced -> Virtual Memory to review size or move the pagefile to a secondary drive with more endurance headroom. Do not disable the pagefile unless you have ample RAM and accept crash-dump loss.".to_string(),
        command: None,
        estimated_impact: ImpactLevel::Low,
    })
}

/// Evaluates `HibernateEnabled` and `HiberbootEnabled` registry DWORD values.
pub fn evaluate_hibernation_flags(
    hibernate_enabled: Option<u32>,
    hiberboot_enabled: Option<u32>,
) -> Option<AdvisorFinding> {
    let hib_on = hibernate_enabled.is_some_and(|v| v != 0);
    let fast_startup_on = hiberboot_enabled.is_some_and(|v| v != 0);

    if !hib_on && !fast_startup_on {
        return None;
    }

    let found = match (hib_on, fast_startup_on) {
        (true, true) => "Hibernation and Fast Startup are both enabled.".to_string(),
        (true, false) => "Hibernation is enabled (Fast Startup is disabled).".to_string(),
        (false, true) => "Fast Startup is enabled (hibernation flag is off).".to_string(),
        (false, false) => return None,
    };

    let estimated_impact = if hib_on {
        ImpactLevel::Medium
    } else {
        ImpactLevel::Low
    };

    Some(AdvisorFinding {
        id: "hibernation_fast_startup".to_string(),
        title: "Hibernation / Fast Startup writes hiberfil.sys".to_string(),
        found,
        why_it_matters: "Every hibernate or Fast Startup shutdown writes gigabytes of memory contents to hiberfil.sys on the OS SSD, consuming both free space and TBW.".to_string(),
        manual_steps: "If you do not use Hibernate, run the command below in an elevated terminal to disable hibernation and remove hiberfil.sys. Note: this also disables Fast Startup.".to_string(),
        command: Some("powercfg /h off".to_string()),
        estimated_impact,
    })
}

/// Parses `sc query WSearch` output and returns a finding if the Windows Search service is running.
pub fn evaluate_wsearch_status(sc_output: &str) -> Option<AdvisorFinding> {
    let is_running = sc_output.lines().any(|line| {
        let upper = line.to_ascii_uppercase();
        upper.contains("STATE") && upper.contains("RUNNING")
    });

    if !is_running {
        return None;
    }

    Some(AdvisorFinding {
        id: "windows_search_indexing".to_string(),
        title: "Windows Search indexing (WSearch) is running".to_string(),
        found: "Service WSearch state is RUNNING.".to_string(),
        why_it_matters: "Continuous background indexing generates frequent small writes to the search database, especially inside active code, build, or download directories.".to_string(),
        manual_steps: "Exclude build/cache folders via Settings -> Privacy & security -> Searching Windows, or stop and disable WSearch if you do not rely on Windows Search.".to_string(),
        command: Some(
            "Stop-Service WSearch; Set-Service WSearch -StartupType Disabled".to_string(),
        ),
        estimated_impact: ImpactLevel::Medium,
    })
}

/// Checks logical drives for low free space (< 15% free).
/// Each item in `drives_space` is `(mount_point, available_bytes, total_bytes)`.
pub fn evaluate_free_space(drives_space: &[(String, u64, u64)]) -> Vec<AdvisorFinding> {
    let mut findings = Vec::new();

    for (mount, avail, total) in drives_space {
        if *total == 0 {
            continue;
        }
        let pct_free = (*avail as f64 / *total as f64) * 100.0;
        if pct_free >= 15.0 {
            continue;
        }

        let impact = if pct_free < 5.0 {
            ImpactLevel::High
        } else {
            ImpactLevel::Medium
        };

        let slug: String = mount
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let id = if slug.is_empty() {
            "low_free_space".to_string()
        } else {
            format!("low_free_space_{slug}")
        };

        findings.push(AdvisorFinding {
            id,
            title: format!("Low free space on {mount} ({pct_free:.1}% free)"),
            found: format!(
                "{} free of {} total ({pct_free:.1}% free).",
                format_bytes(*avail),
                format_bytes(*total)
            ),
            why_it_matters: "SSDs suffer higher write amplification and slower garbage collection when nearly full. Keeping at least 15% free helps wear-leveling stay efficient.".to_string(),
            manual_steps: format!(
                "Run Disk Cleanup or Storage Sense, uninstall unused apps, or move large static files and build caches off {mount}."
            ),
            command: None,
            estimated_impact: impact,
        });
    }

    findings
}

/// Analyzes the heaviest written folders and checks if a healthier or freer drive
/// is available to host heavy build/cache directories manually.
pub fn evaluate_heavy_folder_move(
    top_folders: &[(String, u64)],
    drives: &[DriveInfo],
    snapshots: &HashMap<String, SmartSnapshot>,
    disks_free: &[(String, u64)],
) -> Option<AdvisorFinding> {
    let (heaviest_path, heaviest_bytes) = top_folders
        .iter()
        .filter(|(p, b)| !p.trim().is_empty() && *b > 0)
        .max_by_key(|(_, b)| *b)?;

    let source_prefix = extract_drive_prefix(heaviest_path);

    // Find healthiest enabled drive by lowest percent_used
    let mut best_health: Option<(&DriveInfo, u8)> = None;
    let mut worst_health: Option<(&DriveInfo, u8)> = None;
    for drive in drives.iter().filter(|d| d.enabled) {
        if let Some(snap) = snapshots.get(&drive.id) {
            if best_health.is_none_or(|(_, p)| snap.percent_used < p) {
                best_health = Some((drive, snap.percent_used));
            }
            if worst_health.is_none_or(|(_, p)| snap.percent_used > p) {
                worst_health = Some((drive, snap.percent_used));
            }
        }
    }

    let health_gap = match (best_health, worst_health) {
        (Some((best_d, best_p)), Some((worst_d, worst_p)))
            if best_d.id != worst_d.id && worst_p > best_p =>
        {
            Some((best_d, best_p, worst_p))
        }
        _ => None,
    };

    // Find another logical volume with more free space
    let freer_volume = disks_free
        .iter()
        .filter(|(m, _)| {
            let mp = extract_drive_prefix(m);
            source_prefix
                .as_deref()
                .is_none_or(|sp| !mp.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(sp)))
        })
        .max_by_key(|(_, free)| *free)
        .filter(|(_, free)| *free > 0);

    if health_gap.is_none() && freer_volume.is_none() {
        return None;
    }

    let suggestion = match (health_gap, freer_volume) {
        (Some((best_d, best_p, worst_p)), Some((vol, free))) => {
            let label = best_d.nickname.as_deref().unwrap_or(&best_d.model);
            format!(
                "Consider moving heavy build/cache folders to {label} ({best_p}% used vs {worst_p}% used on the most worn drive) or volume {vol} ({} free).",
                format_bytes(*free)
            )
        }
        (Some((best_d, best_p, worst_p)), None) => {
            let label = best_d.nickname.as_deref().unwrap_or(&best_d.model);
            format!(
                "Consider moving heavy build/cache folders to {label} ({best_p}% used vs {worst_p}% used on the most worn drive)."
            )
        }
        (None, Some((vol, free))) => {
            format!(
                "Consider moving heavy build/cache folders to volume {vol} ({} free).",
                format_bytes(*free)
            )
        }
        (None, None) => return None,
    };

    let estimated_impact = if health_gap.is_some_and(|(_, b, w)| w.saturating_sub(b) >= 15) {
        ImpactLevel::High
    } else if health_gap.is_some() {
        ImpactLevel::Medium
    } else {
        ImpactLevel::Low
    };

    Some(AdvisorFinding {
        id: "heavy_folder_move".to_string(),
        title: "Heavy write folder can be relocated to another drive".to_string(),
        found: format!(
            "Top write folder: {} ({} written).",
            heaviest_path,
            format_bytes(*heaviest_bytes)
        ),
        why_it_matters: "Spreading sustained cache, temp, or build writes across a healthier or less-full drive balances wear and extends the primary SSD's lifespan.".to_string(),
        manual_steps: format!(
            "{suggestion} Update your tool's cache/output environment variables (e.g. CARGO_TARGET_DIR, TEMP, npm cache) or move the folder manually and create a directory junction."
        ),
        command: None,
        estimated_impact,
    })
}

fn extract_drive_prefix(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(format!("{}:", (bytes[0] as char).to_ascii_uppercase()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_drive(id: &str, model: &str) -> DriveInfo {
        DriveInfo {
            id: id.to_string(),
            serial: id.to_string(),
            model: model.to_string(),
            capacity_bytes: 1_000_000_000_000,
            protocol: "NVMe".to_string(),
            device_path: format!("/dev/{id}"),
            nickname: None,
            enabled: true,
        }
    }

    #[test]
    fn test_evaluate_free_space_thresholds() {
        let gib = 1024u64 * 1024 * 1024;
        let drives = vec![
            (r"C:\".to_string(), 4 * gib, 100 * gib),   // 4% -> High
            (r"D:\".to_string(), 10 * gib, 100 * gib),  // 10% -> Medium
            (r"E:\".to_string(), 25 * gib, 100 * gib),  // 25% -> OK
            (r"F:\".to_string(), 0, 0),                 // zero total -> ignored
        ];

        let findings = evaluate_free_space(&drives);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].id, "low_free_space_c");
        assert_eq!(findings[0].estimated_impact, ImpactLevel::High);
        assert_eq!(findings[1].id, "low_free_space_d");
        assert_eq!(findings[1].estimated_impact, ImpactLevel::Medium);
    }

    #[test]
    fn test_evaluate_hibernation_flags() {
        assert!(evaluate_hibernation_flags(None, None).is_none());
        assert!(evaluate_hibernation_flags(Some(0), Some(0)).is_none());

        let both = evaluate_hibernation_flags(Some(1), Some(1)).unwrap();
        assert_eq!(both.id, "hibernation_fast_startup");
        assert_eq!(both.command.as_deref(), Some("powercfg /h off"));
        assert_eq!(both.estimated_impact, ImpactLevel::Medium);

        let fast_only = evaluate_hibernation_flags(Some(0), Some(1)).unwrap();
        assert_eq!(fast_only.estimated_impact, ImpactLevel::Low);
        assert_eq!(fast_only.command.as_deref(), Some("powercfg /h off"));
    }

    #[test]
    fn test_evaluate_wsearch_status() {
        let running = r#"
SERVICE_NAME: WSearch
        TYPE               : 10  WIN32_OWN_PROCESS
        STATE              : 4  RUNNING
"#;
        let f = evaluate_wsearch_status(running).unwrap();
        assert_eq!(f.id, "windows_search_indexing");
        assert_eq!(f.estimated_impact, ImpactLevel::Medium);
        assert_eq!(
            f.command.as_deref(),
            Some("Stop-Service WSearch; Set-Service WSearch -StartupType Disabled")
        );

        let stopped = r#"
SERVICE_NAME: WSearch
        STATE              : 1  STOPPED
"#;
        assert!(evaluate_wsearch_status(stopped).is_none());
    }

    #[test]
    fn test_evaluate_pagefile() {
        assert!(evaluate_pagefile(&[], &[]).is_none());

        let paging = vec![r"c:\pagefile.sys 0 0".to_string()];
        let f = evaluate_pagefile(&paging, &[]).unwrap();
        assert_eq!(f.id, "pagefile_location");
        assert!(f.found.contains("system-managed"));
        assert!(f.title.contains("C:"));
        assert!(f.command.is_none());
    }

    #[test]
    fn test_evaluate_heavy_folder_move_with_health_gap() {
        let top_folders = vec![
            (r"C:\projects\target".to_string(), 50 * 1024 * 1024 * 1024),
            (r"C:\Users\me\AppData".to_string(), 10 * 1024 * 1024 * 1024),
        ];
        let drives = vec![make_drive("d1", "OS NVMe"), make_drive("d2", "Data NVMe")];
        let mut snapshots = HashMap::new();
        snapshots.insert(
            "d1".to_string(),
            SmartSnapshot {
                percent_used: 40,
                ..Default::default()
            },
        );
        snapshots.insert(
            "d2".to_string(),
            SmartSnapshot {
                percent_used: 10,
                ..Default::default()
            },
        );
        let disks_free = vec![
            (r"C:\".to_string(), 20 * 1024 * 1024 * 1024),
            (r"D:\".to_string(), 400 * 1024 * 1024 * 1024),
        ];

        let f = evaluate_heavy_folder_move(&top_folders, &drives, &snapshots, &disks_free).unwrap();
        assert_eq!(f.id, "heavy_folder_move");
        assert_eq!(f.estimated_impact, ImpactLevel::High);
        assert!(f.found.contains(r"C:\projects\target"));
        assert!(f.manual_steps.contains("Data NVMe"));
        assert!(f.manual_steps.contains(r"D:\"));
    }

    #[test]
    fn test_evaluate_heavy_folder_move_no_alternatives() {
        let top_folders = vec![(r"C:\temp".to_string(), 1024)];
        let drives = vec![make_drive("d1", "Only NVMe")];
        let snapshots = HashMap::new();
        let disks_free = vec![(r"C:\".to_string(), 100 * 1024 * 1024 * 1024)];

        assert!(evaluate_heavy_folder_move(&top_folders, &drives, &snapshots, &disks_free).is_none());
    }
}
