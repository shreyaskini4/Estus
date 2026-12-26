//! Per-drive write attribution accuracy check.
//!
//! Writes a controlled burst of pseudo-random data to a chosen drive's mount point,
//! waits for ETW buffers to flush, removes the temporary file (guaranteed via RAII),
//! and compares Estus's ETW attribution (and optional SMART deltas) against the
//! exact number of bytes written.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::analytics::BYTES_PER_GB;
use crate::smart::DriveInfo;

/// Default test payload size in decimal GB.
pub const DEFAULT_TEST_SIZE_GB: f64 = 2.0;

/// Maximum permitted test payload size in decimal GB.
pub const MAX_TEST_SIZE_GB: f64 = 5.0;

/// Minimum permitted test payload size in decimal GB.
const MIN_TEST_SIZE_GB: f64 = 0.1;

/// Maximum allowable target-drive ETW error percentage (inclusive).
pub const ETW_PASS_TOLERANCE_PCT: f64 = 5.0;

/// Maximum allowable cross-drive ETW bleed percentage (exclusive).
pub const OTHER_DRIVE_MAX_PCT: f64 = 1.0;

/// Required free-space safety headroom beyond the test payload (512 MiB).
const FREE_SPACE_HEADROOM_BYTES: u64 = 512 * 1024 * 1024;

/// Streaming write buffer size (4 MiB).
const CHUNK_SIZE_BYTES: usize = 4 * 1024 * 1024;

/// Delay after closing the temp file so kernel ETW buffers finish flushing.
const ETW_FLUSH_WAIT: Duration = Duration::from_millis(1500);

/// Result of a single per-drive accuracy check.
#[derive(Debug, Clone, PartialEq)]
pub struct AccuracyCheckResult {
    pub drive_id: String,
    pub drive_label: String,
    pub target_mount: String,
    pub expected_bytes: u64,
    pub etw_target_bytes: u64,
    pub etw_other_bytes: u64,
    pub etw_error_pct: f64,
    pub other_drive_pct: f64,
    pub smart_target_delta_bytes: Option<u64>,
    pub smart_other_delta_bytes: Option<u64>,
    pub passed: bool,
    pub summary: String,
}

/// RAII guard that removes the temporary accuracy-test file on drop, even on error or panic.
struct TempFileCleanup {
    path: PathBuf,
}

impl TempFileCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if self.path.exists()
            && let Err(err) = std::fs::remove_file(&self.path)
        {
            crate::logger::log_warn(&format!(
                "Accuracy check failed to remove temp file '{}': {err}",
                self.path.display()
            ));
        }
    }
}

/// Evaluates ETW attribution accuracy against the expected byte count.
///
/// Pass rule: `etw_error_pct <= ETW_PASS_TOLERANCE_PCT` (5.0%) AND
/// `other_drive_pct < OTHER_DRIVE_MAX_PCT` (1.0%).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_accuracy(
    drive_id: &str,
    drive_label: &str,
    target_mount: &str,
    expected_bytes: u64,
    etw_target_bytes: u64,
    etw_other_bytes: u64,
    smart_target_delta_bytes: Option<u64>,
    smart_other_delta_bytes: Option<u64>,
) -> AccuracyCheckResult {
    if expected_bytes == 0 {
        return AccuracyCheckResult {
            drive_id: drive_id.to_string(),
            drive_label: drive_label.to_string(),
            target_mount: target_mount.to_string(),
            expected_bytes,
            etw_target_bytes,
            etw_other_bytes,
            etw_error_pct: 0.0,
            other_drive_pct: 0.0,
            smart_target_delta_bytes,
            smart_other_delta_bytes,
            passed: false,
            summary: "FAIL: expected test write size must be greater than 0 bytes.".to_string(),
        };
    }

    let expected = expected_bytes as f64;
    let etw_error_pct = ((etw_target_bytes as f64) - expected).abs() / expected * 100.0;
    let other_drive_pct = (etw_other_bytes as f64) / expected * 100.0;
    let target_ok = etw_error_pct <= ETW_PASS_TOLERANCE_PCT;
    let other_ok = other_drive_pct < OTHER_DRIVE_MAX_PCT;
    let passed = target_ok && other_ok;

    let smart_target_str = smart_target_delta_bytes
        .map(format_bytes)
        .unwrap_or_else(|| "N/A".to_string());
    let smart_other_str = smart_other_delta_bytes
        .map(format_bytes)
        .unwrap_or_else(|| "N/A".to_string());

    let verdict = if passed { "PASS" } else { "FAIL" };
    let target_cmp = if target_ok { "≤" } else { ">" };
    let other_cmp = if other_ok { "<" } else { "≥" };

    let summary = format!(
        "{verdict}: target error {etw_error_pct:.2}% ({target_cmp} {ETW_PASS_TOLERANCE_PCT:.1}%), \
         other-drive bleed {other_drive_pct:.2}% ({other_cmp} {OTHER_DRIVE_MAX_PCT:.1}%) on {target_mount} \
         [expected {}, ETW target {}, ETW other {}, SMART target delta {smart_target_str}, SMART other delta {smart_other_str}].",
        format_bytes(expected_bytes),
        format_bytes(etw_target_bytes),
        format_bytes(etw_other_bytes),
    );

    AccuracyCheckResult {
        drive_id: drive_id.to_string(),
        drive_label: drive_label.to_string(),
        target_mount: target_mount.to_string(),
        expected_bytes,
        etw_target_bytes,
        etw_other_bytes,
        etw_error_pct,
        other_drive_pct,
        smart_target_delta_bytes,
        smart_other_delta_bytes,
        passed,
        summary,
    }
}

/// Finds a mounted drive root (e.g. `D:\`) belonging to `drive_id`.
///
/// Uses `crate::etw::build_volume_to_drive_map` to map volumes to physical drives
/// and verifies presence/space via `sysinfo::Disks`, preferring the matching mount
/// with the most available space.
pub fn find_mount_for_drive(drive_id: &str, drives: &[DriveInfo]) -> Option<String> {
    if drive_id.is_empty() {
        return None;
    }

    let vol_to_drive = crate::etw::build_volume_to_drive_map(drives);
    let nt_to_dos = crate::etw::build_volume_map();

    let mut candidate_mounts: Vec<String> = Vec::new();
    for (vol_key, mapped_drive_id) in &vol_to_drive {
        if mapped_drive_id != drive_id {
            continue;
        }
        if let Some(mount) = resolve_volume_key_to_mount(vol_key, &nt_to_dos) {
            let normalized = normalize_mount_point(&mount);
            if !candidate_mounts
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&normalized))
            {
                candidate_mounts.push(normalized);
            }
        }
    }

    if candidate_mounts.is_empty() {
        return None;
    }

    candidate_mounts.sort();

    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    let mut best: Option<(u64, String)> = None;
    for disk in &disks {
        if disk.total_space() == 0 {
            continue;
        }
        let disk_mount = normalize_mount_point(&disk.mount_point().to_string_lossy());
        if candidate_mounts
            .iter()
            .any(|cand| cand.eq_ignore_ascii_case(&disk_mount))
        {
            let avail = disk.available_space();
            if best.as_ref().is_none_or(|(best_avail, _)| avail > *best_avail) {
                best = Some((avail, disk_mount));
            }
        }
    }

    best.map(|(_, mount)| mount)
}

/// Runs a live per-drive accuracy check against `target_mount`.
///
/// Always deletes the temporary file before returning (even if an error occurs).
pub fn run_accuracy_check(
    drive_id: &str,
    drive_label: &str,
    target_mount: &str,
    size_gb: f64,
    drives: &[DriveInfo],
    custom_smartctl: Option<&str>,
) -> Result<AccuracyCheckResult> {
    let trimmed_mount = target_mount.trim();
    if trimmed_mount.is_empty() {
        bail!("Target mount point must not be empty.");
    }
    let normalized_mount = normalize_mount_point(trimmed_mount);

    let clamped_gb = clamp_test_size_gb(size_gb);
    let expected_bytes = (clamped_gb * BYTES_PER_GB).round() as u64;
    let required_free = expected_bytes.saturating_add(FREE_SPACE_HEADROOM_BYTES);

    // 1. Verify target mount has sufficient free space (payload + 512 MiB headroom).
    let available_bytes = query_available_space(&normalized_mount)?;
    if available_bytes < required_free {
        bail!(
            "Insufficient free space on {normalized_mount}: {} available, {} required ({} test file + {} safety headroom).",
            format_bytes(available_bytes),
            format_bytes(required_free),
            format_bytes(expected_bytes),
            format_bytes(FREE_SPACE_HEADROOM_BYTES),
        );
    }

    // 2. Capture SMART before-snapshot for all enabled drives.
    let smart_before = snapshot_enabled_drives(drives, custom_smartctl, "before");

    // 3. Reset Estus's PID ETW counter so we isolate this check's writes.
    let pid = std::process::id();
    crate::app_core::etw_reset_pid_counter(pid);

    // 4. Write pseudo-random payload in 4 MiB chunks to defeat SSD compression/dedup.
    let temp_path = PathBuf::from(&normalized_mount).join(format!("estus_accuracy_test_{pid}.tmp"));
    let cleanup = TempFileCleanup::new(temp_path.clone());

    let mut prng_state = seed_prng(pid);
    let mut buf = vec![0u8; CHUNK_SIZE_BYTES];
    let mut remaining = expected_bytes;

    let mut file = File::create(&temp_path).with_context(|| {
        format!(
            "Failed to create temporary accuracy test file '{}'",
            temp_path.display()
        )
    })?;

    while remaining > 0 {
        let to_write = remaining.min(CHUNK_SIZE_BYTES as u64) as usize;
        fill_prng_buffer(&mut buf[..to_write], &mut prng_state);
        file.write_all(&buf[..to_write]).with_context(|| {
            format!(
                "Failed while writing temporary accuracy test file '{}'",
                temp_path.display()
            )
        })?;
        remaining -= to_write as u64;
    }

    file.sync_all().with_context(|| {
        format!(
            "Failed to flush temporary accuracy test file '{}'",
            temp_path.display()
        )
    })?;
    drop(file);

    // 5. Wait for kernel ETW buffers to flush, then delete the temporary file.
    std::thread::sleep(ETW_FLUSH_WAIT);
    drop(cleanup);

    // 6. Read ETW-measured writes attributed to this PID by drive.
    let by_drive = crate::app_core::etw_measured_for_pid_by_drive(pid);
    let mut etw_target_bytes = 0u64;
    let mut etw_other_bytes = 0u64;
    for (id, bytes) in by_drive {
        if id == drive_id {
            etw_target_bytes = etw_target_bytes.saturating_add(bytes);
        } else {
            etw_other_bytes = etw_other_bytes.saturating_add(bytes);
        }
    }

    // 7. Capture SMART after-snapshot and compute deltas.
    let smart_after = snapshot_enabled_drives(drives, custom_smartctl, "after");
    let (smart_target_delta_bytes, smart_other_delta_bytes) =
        compute_smart_deltas(drive_id, &smart_before, &smart_after);

    Ok(evaluate_accuracy(
        drive_id,
        drive_label,
        &normalized_mount,
        expected_bytes,
        etw_target_bytes,
        etw_other_bytes,
        smart_target_delta_bytes,
        smart_other_delta_bytes,
    ))
}

fn clamp_test_size_gb(size_gb: f64) -> f64 {
    if size_gb.is_nan() {
        DEFAULT_TEST_SIZE_GB
    } else {
        size_gb.clamp(MIN_TEST_SIZE_GB, MAX_TEST_SIZE_GB)
    }
}

fn normalize_mount_point(mount: &str) -> String {
    let trimmed = mount.trim().replace('/', "\\");
    if trimmed.is_empty() {
        return String::new();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{}:\\", (bytes[0] as char).to_ascii_uppercase())
    } else if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        let drive_letter = (bytes[0] as char).to_ascii_uppercase().to_string();
        let mut out = trimmed;
        out.replace_range(0..1, &drive_letter);
        if !out.ends_with('\\') {
            out.push('\\');
        }
        out
    } else if !trimmed.ends_with('\\') {
        format!("{trimmed}\\")
    } else {
        trimmed
    }
}

fn resolve_volume_key_to_mount(
    vol_key: &str,
    nt_to_dos: &HashMap<String, String>,
) -> Option<String> {
    let trimmed = vol_key.trim().trim_end_matches('\\');
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("\\Device\\") {
        for (nt_path, dos_root) in nt_to_dos {
            if nt_path.trim_end_matches('\\').eq_ignore_ascii_case(trimmed) {
                return Some(dos_root.clone());
            }
        }
        return None;
    }

    Some(normalize_mount_point(trimmed))
}

fn query_available_space(normalized_mount: &str) -> Result<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list()
        .map_err(|e| anyhow::anyhow!("Failed to query mounted disks: {e}"))?;

    for disk in &disks {
        let disk_mount = normalize_mount_point(&disk.mount_point().to_string_lossy());
        if disk_mount.eq_ignore_ascii_case(normalized_mount) {
            return Ok(disk.available_space());
        }
    }

    bail!("Mount point '{normalized_mount}' was not found among mounted volumes.")
}

fn is_drive_enabled(drive_id: &str, drives: &[DriveInfo]) -> bool {
    drives
        .iter()
        .find(|d| d.id == drive_id)
        .map(|d| d.enabled)
        .unwrap_or(true)
}

fn snapshot_enabled_drives(
    drives: &[DriveInfo],
    custom_smartctl: Option<&str>,
    phase: &str,
) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    match crate::smart::discover_and_query_all_drives(custom_smartctl) {
        Ok(results) => {
            for (info, snap) in results {
                if is_drive_enabled(&info.id, drives) {
                    map.insert(info.id, snap.host_bytes_written());
                }
            }
        }
        Err(err) => {
            crate::logger::log_warn(&format!(
                "Accuracy check SMART {phase}-snapshot unavailable: {err}"
            ));
        }
    }
    map
}

fn compute_smart_deltas(
    target_drive_id: &str,
    before: &HashMap<String, u64>,
    after: &HashMap<String, u64>,
) -> (Option<u64>, Option<u64>) {
    let target_delta = match (before.get(target_drive_id), after.get(target_drive_id)) {
        (Some(&b), Some(&a)) => Some(a.saturating_sub(b)),
        _ => None,
    };

    let mut other_sum = 0u64;
    let mut saw_other = false;
    for (id, &b) in before {
        if id == target_drive_id {
            continue;
        }
        if let Some(&a) = after.get(id) {
            saw_other = true;
            other_sum = other_sum.saturating_add(a.saturating_sub(b));
        }
    }

    (target_delta, saw_other.then_some(other_sum))
}

fn seed_prng(pid: u32) -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0xA5A5_5A5A_1234_5678);
    let seed = nanos ^ ((pid as u64).rotate_left(32)) ^ 0x9E37_79B9_7F4A_7C15;
    if seed == 0 { 0xD1B5_4A32_D192_ED03 } else { seed }
}

/// Fast xorshift64 PRNG fill so SSD controllers cannot compress or deduplicate test writes.
fn fill_prng_buffer(buf: &mut [u8], state: &mut u64) {
    let mut s = if *state == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        *state
    };
    let (chunks, rem) = buf.as_chunks_mut::<8>();
    for chunk in chunks {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *chunk = s.to_le_bytes();
    }
    if !rem.is_empty() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let bytes = s.to_le_bytes();
        rem.copy_from_slice(&bytes[..rem.len()]);
    }
    *state = s;
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_accuracy_passes_within_tolerances() {
        let expected = 2_000_000_000u64;
        let res = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            expected,
            2_040_000_000, // 2.0% error
            10_000_000,    // 0.5% other drive
            Some(2_000_000_000),
            Some(0),
        );

        assert!(res.passed);
        assert!((res.etw_error_pct - 2.0).abs() < 1e-6);
        assert!((res.other_drive_pct - 0.5).abs() < 1e-6);
        assert_eq!(res.smart_target_delta_bytes, Some(2_000_000_000));
        assert_eq!(res.smart_other_delta_bytes, Some(0));
        assert!(res.summary.starts_with("PASS:"));
    }

    #[test]
    fn evaluate_accuracy_passes_at_exact_target_tolerance_boundary() {
        let expected = 1_000_000_000u64;
        let res = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "C:\\",
            expected,
            950_000_000, // exact 5.0% error (allowed: <= 5.0%)
            9_900_000,   // 0.99% other drive (allowed: < 1.0%)
            None,
            None,
        );

        assert!(res.passed);
        assert!((res.etw_error_pct - 5.0).abs() < 1e-6);
        assert!(res.other_drive_pct < OTHER_DRIVE_MAX_PCT);
        assert!(res.summary.contains("N/A"));
    }

    #[test]
    fn evaluate_accuracy_fails_when_target_error_exceeds_five_percent() {
        let expected = 2_000_000_000u64;
        let under = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            expected,
            1_850_000_000, // 7.5% error
            0,
            Some(2_000_000_000),
            Some(0),
        );
        assert!(!under.passed);
        assert!((under.etw_error_pct - 7.5).abs() < 1e-6);
        assert!(under.summary.starts_with("FAIL:"));

        let over = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            expected,
            2_120_000_000, // 6.0% error
            0,
            None,
            None,
        );
        assert!(!over.passed);
        assert!((over.etw_error_pct - 6.0).abs() < 1e-6);
    }

    #[test]
    fn evaluate_accuracy_fails_on_cross_drive_bleed_at_or_above_one_percent() {
        let expected = 2_000_000_000u64;
        let at_limit = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            expected,
            2_000_000_000, // 0% target error
            20_000_000,    // exact 1.0% bleed (must be < 1.0%)
            None,
            None,
        );
        assert!(!at_limit.passed);
        assert!((at_limit.other_drive_pct - 1.0).abs() < 1e-6);
        assert!(at_limit.summary.starts_with("FAIL:"));

        let above = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            expected,
            2_000_000_000,
            50_000_000, // 2.5% bleed
            None,
            None,
        );
        assert!(!above.passed);
        assert!((above.other_drive_pct - 2.5).abs() < 1e-6);
    }

    #[test]
    fn evaluate_accuracy_guards_zero_expected_bytes() {
        let res = evaluate_accuracy(
            "drv_1",
            "NVMe 1",
            "D:\\",
            0,
            1_000,
            500,
            Some(0),
            Some(0),
        );

        assert!(!res.passed);
        assert!(res.etw_error_pct.is_finite());
        assert!(res.other_drive_pct.is_finite());
        assert_eq!(res.etw_error_pct, 0.0);
        assert_eq!(res.other_drive_pct, 0.0);
        assert!(res.summary.starts_with("FAIL:"));
    }

    #[test]
    fn clamp_test_size_gb_respects_bounds_and_nan() {
        assert!((clamp_test_size_gb(0.01) - 0.1).abs() < 1e-9);
        assert!((clamp_test_size_gb(99.0) - MAX_TEST_SIZE_GB).abs() < 1e-9);
        assert!((clamp_test_size_gb(2.5) - 2.5).abs() < 1e-9);
        assert!((clamp_test_size_gb(f64::NAN) - DEFAULT_TEST_SIZE_GB).abs() < 1e-9);
    }

    #[test]
    fn normalize_mount_point_formats_drive_roots() {
        assert_eq!(normalize_mount_point("d:"), "D:\\");
        assert_eq!(normalize_mount_point("c:/"), "C:\\");
        assert_eq!(normalize_mount_point("e:\\"), "E:\\");
        assert_eq!(normalize_mount_point("  d:\\test  "), "D:\\test\\");
    }

    #[test]
    fn resolve_volume_key_handles_nt_and_dos_keys() {
        let mut nt_map = HashMap::new();
        nt_map.insert("\\Device\\HarddiskVolume3".to_string(), "D:\\".to_string());

        assert_eq!(
            resolve_volume_key_to_mount("\\device\\harddiskvolume3", &nt_map),
            Some("D:\\".to_string())
        );
        assert_eq!(
            resolve_volume_key_to_mount("C:\\", &nt_map),
            Some("C:\\".to_string())
        );
        assert_eq!(
            resolve_volume_key_to_mount("\\Device\\HarddiskVolume99", &nt_map),
            None
        );
    }

    #[test]
    fn compute_smart_deltas_handles_missing_and_other_drives() {
        let mut before = HashMap::new();
        before.insert("a".to_string(), 1000);
        before.insert("b".to_string(), 5000);
        before.insert("c".to_string(), 2000);

        let mut after = HashMap::new();
        after.insert("a".to_string(), 3000);
        after.insert("b".to_string(), 5100);
        after.insert("c".to_string(), 1900); // saturating_sub -> 0

        let (t, o) = compute_smart_deltas("a", &before, &after);
        assert_eq!(t, Some(2000));
        assert_eq!(o, Some(100));

        let (t_missing, o_only) = compute_smart_deltas("missing", &before, &after);
        assert_eq!(t_missing, None);
        assert_eq!(o_only, Some(2100));
    }

    #[test]
    fn prng_buffer_produces_non_uniform_bytes_and_handles_odd_len() {
        let mut buf = [0u8; 37];
        let mut state = 12345u64;
        fill_prng_buffer(&mut buf, &mut state);
        assert!(buf.iter().any(|&b| b != 0));
        let mut buf2 = [0u8; 37];
        fill_prng_buffer(&mut buf2, &mut state);
        assert_ne!(buf, buf2);
    }

    #[test]
    fn temp_file_cleanup_deletes_file_on_drop() {
        let path = std::env::temp_dir().join(format!(
            "estus_accuracy_cleanup_test_{}.tmp",
            std::process::id()
        ));
        std::fs::write(&path, b"test").expect("write temp file");
        assert!(path.exists());
        {
            let _guard = TempFileCleanup::new(path.clone());
        }
        assert!(!path.exists());
    }
}
