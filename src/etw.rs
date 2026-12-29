//! Accurate per-process and per-folder logical write attribution via ETW.
//!
//! Uses the `Microsoft-Windows-Kernel-File` provider (`{EDD08927-9CC4-4E65-B970-C2560FB5C289}`)
//! to capture file Write events (Event ID 16; note that Event ID 15 is Read) and correlates
//! kernel `FileObject` / `FileKey` handles with normalized folder paths from NameCreate/Create/
//! CreateNewFile/FileRundown events.
//!
//! All aggregation happens strictly in memory and is flushed periodically (every 30–60 seconds)
//! to SQLite via [`EtwTracker::flush_to_db`]. Never writes per-event to disk.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{Local, NaiveDate, Utc};
use rusqlite::Connection;

use crate::logger;
use crate::process_util::create_no_window_command;
use crate::smart::DriveInfo;

/// Named ETW session used by Estus.
pub const ETW_SESSION_NAME: &str = "EstusTrace";

/// `Microsoft-Windows-Kernel-File` provider GUID (verified against Windows kernel manifest).
pub const KERNEL_FILE_PROVIDER_GUID: &str = "edd08927-9cc4-4e65-b970-c2560fb5c289";

/// Keyword bitmasks for `Microsoft-Windows-Kernel-File` (re-exported from verified manifest constants).
pub const KERNEL_FILE_KEYWORD_FILENAME: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_FILENAME;
pub const KERNEL_FILE_KEYWORD_FILEIO: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_FILEIO;
pub const KERNEL_FILE_KEYWORD_OP_END: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_OP_END;
pub const KERNEL_FILE_KEYWORD_CREATE: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_CREATE;
pub const KERNEL_FILE_KEYWORD_READ: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_READ;
pub const KERNEL_FILE_KEYWORD_WRITE: u64 = crate::etw_session::KERNEL_FILE_KEYWORD_WRITE;

/// Full verified keyword mask enabling FileName, FileIO, OpEnd, Create, Read, Write,
/// DeletePath, Rename/SetLinkPath, and CreateNewFile events.
pub const KERNEL_FILE_KEYWORDS: u64 = crate::etw_session::KERNEL_FILE_KEYWORDS_FULL;

/// Event IDs for `Microsoft-Windows-Kernel-File`.
pub const EVENT_NAME_CREATE: u16 = crate::etw_session::EVENT_FILE_NAME_CREATE;
pub const EVENT_NAME_DELETE: u16 = crate::etw_session::EVENT_FILE_NAME_DELETE;
pub const EVENT_CREATE: u16 = crate::etw_session::EVENT_FILE_CREATE;
pub const EVENT_CLEANUP: u16 = crate::etw_session::EVENT_FILE_CLEANUP;
pub const EVENT_CLOSE: u16 = crate::etw_session::EVENT_FILE_CLOSE;
/// Note: Event ID 15 is `Read`, Event ID 16 is `Write`.
pub const EVENT_WRITE: u16 = crate::etw_session::EVENT_FILE_WRITE;
pub const EVENT_DELETE_PATH: u16 = crate::etw_session::EVENT_FILE_DELETE_PATH;
pub const EVENT_RENAME_PATH: u16 = crate::etw_session::EVENT_FILE_RENAME_PATH;
pub const EVENT_CREATE_NEW_FILE: u16 = crate::etw_session::EVENT_FILE_CREATE_NEW_FILE;
pub const EVENT_FILE_RUNDOWN: u16 = crate::etw_session::EVENT_FILE_RUNDOWN;

/// Maximum folder depth retained after the drive root (e.g. `C:\a\b\c`).
pub const MAX_FOLDER_DEPTH: usize = 3;

/// Maximum number of folders persisted per day.
pub const MAX_FOLDERS_PER_DAY: usize = 200;

/// Win32 `GetDriveTypeW` return value for local fixed disks.
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;

/// Describes the origin of per-process write attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteSource {
    /// Kernel ETW `Microsoft-Windows-Kernel-File` write events (logical bytes through cache).
    Etw,
    /// Fallback `sysinfo` per-process I/O counters (coarse, non-elevated fallback).
    Sysinfo,
}

impl std::fmt::Display for WriteSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteSource::Etw => write!(f, "etw"),
            WriteSource::Sysinfo => write!(f, "sysinfo"),
        }
    }
}

impl WriteSource {
    /// Human-readable label honestly explaining what the source measures.
    pub fn honest_label(&self) -> &'static str {
        match self {
            WriteSource::Etw => {
                "ETW logical writes (through page cache, reconciled as share of SMART physical writes)"
            }
            WriteSource::Sysinfo => {
                "sysinfo process I/O (fallback estimate; run as Administrator for ETW attribution)"
            }
        }
    }
}

/// Converts a raw kernel device path (e.g. `\Device\HarddiskVolume3\projects\foo\bar\file.rs`)
/// into a normalized folder path with drive letter replacement, filename stripped, and depth
/// capped at [`MAX_FOLDER_DEPTH`] (3) folders after the root.
///
/// Full file names are never returned.
pub fn normalize_device_path(raw: &str, volume_map: &HashMap<String, String>) -> String {
    let trimmed = raw.trim().replace('/', "\\");
    if trimmed.is_empty() {
        return String::from("(unknown)");
    }

    // 1. Replace matching `\Device\HarddiskVolumeN` prefix (case-insensitive, boundary-safe).
    let (root, rest) = if let Some((dev_prefix, drive_root)) = find_volume_match(&trimmed, volume_map)
    {
        let drive = ensure_trailing_backslash(drive_root);
        let after = &trimmed[dev_prefix.len()..];
        (drive, after.trim_start_matches('\\'))
    } else if trimmed.len() >= 3
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && trimmed.as_bytes()[2] == b'\\'
    {
        // Already a drive-letter path like `C:\Users\me\file.txt`.
        let drive = format!("{}:\\", trimmed.as_bytes()[0].to_ascii_uppercase() as char);
        (drive, trimmed[3..].trim_start_matches('\\'))
    } else if let Some(after_mup) = strip_prefix_ascii_ci(&trimmed, "\\Device\\Mup\\") {
        // Kernel UNC path `\Device\Mup\server\share\dir\file.ext` -> `\\server\share\dir`.
        let mut parts = after_mup.split('\\').filter(|s| !s.is_empty());
        let server = parts.next();
        let share = parts.next();
        match (server, share) {
            (Some(s), Some(sh)) => {
                let mut root = format!("\\\\{}\\{}\\", s, sh);
                let remaining: Vec<&str> = parts.collect();
                if remaining.len() <= 1 {
                    root.pop(); // `\\server\share`
                    return root;
                }
                let dir_segments = &remaining[..remaining.len() - 1];
                let capped = &dir_segments[..dir_segments.len().min(MAX_FOLDER_DEPTH)];
                return format!("{}{}", root, capped.join("\\"));
            }
            _ => return String::from("\\\\network"),
        }
    } else if let Some(after_unc) = trimmed.strip_prefix("\\\\") {
        // Standard UNC path `\\server\share\dir\file.ext` -> `\\server\share\dir`.
        let mut parts = after_unc.split('\\').filter(|s| !s.is_empty());
        let server = parts.next();
        let share = parts.next();
        match (server, share) {
            (Some(s), Some(sh)) => {
                let root = format!("\\\\{}\\{}", s, sh);
                let remaining: Vec<&str> = parts.collect();
                if remaining.len() <= 1 {
                    return root;
                }
                let dir_segments = &remaining[..remaining.len() - 1];
                let capped = &dir_segments[..dir_segments.len().min(MAX_FOLDER_DEPTH)];
                return format!("{}\\{}", root, capped.join("\\"));
            }
            _ => return String::from("\\\\network"),
        }
    } else if trimmed.starts_with("\\Device\\") || trimmed.starts_with("\\device\\") {
        // Unknown device object (e.g. `\Device\NamedPipe\foo` or unmapped volume):
        // strip filename and keep up to 2 device segments + MAX_FOLDER_DEPTH folders.
        let parts: Vec<&str> = trimmed.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() <= 1 {
            return format!("\\{}", parts.join("\\"));
        }
        let dir_segments = &parts[..parts.len() - 1];
        let keep = (2 + MAX_FOLDER_DEPTH).min(dir_segments.len());
        return format!("\\{}", dir_segments[..keep].join("\\"));
    } else {
        // Generic relative/unrecognized path: drop final filename component.
        let parts: Vec<&str> = trimmed.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() <= 1 {
            return String::from("(other)");
        }
        let dir_segments = &parts[..parts.len() - 1];
        let keep = MAX_FOLDER_DEPTH.min(dir_segments.len());
        return dir_segments[..keep].join("\\");
    };

    // 2. Strip trailing filename segment and cap folder depth to MAX_FOLDER_DEPTH.
    let segments: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
    if segments.len() <= 1 {
        // File directly at root (e.g. `C:\pagefile.sys`) or bare root (`C:\`).
        return root;
    }

    let dir_segments = &segments[..segments.len() - 1];
    let capped = &dir_segments[..dir_segments.len().min(MAX_FOLDER_DEPTH)];
    format!("{}{}", root, capped.join("\\"))
}

fn find_volume_match<'a>(
    path: &str,
    volume_map: &'a HashMap<String, String>,
) -> Option<(&'a str, &'a str)> {
    let mut best: Option<(&str, &str)> = None;
    for (dev_prefix, drive_root) in volume_map {
        let dev_trimmed = dev_prefix.trim_end_matches('\\');
        if dev_trimmed.is_empty() {
            continue;
        }
        if let Some(after) = strip_prefix_ascii_ci(path, dev_trimmed) {
            // Ensure boundary match so `\Device\HarddiskVolume1` does not match `Volume10`.
            if (after.is_empty() || after.starts_with('\\'))
                && best.is_none_or(|(b, _)| dev_trimmed.len() > b.len())
            {
                best = Some((dev_prefix.as_str(), drive_root.as_str()));
            }
        }
    }
    best
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn ensure_trailing_backslash(s: &str) -> String {
    if s.ends_with('\\') {
        s.to_string()
    } else {
        format!("{}\\", s)
    }
}

fn extract_harddisk_volume_prefix(path: &str) -> Option<&str> {
    const PREFIX: &str = "\\Device\\HarddiskVolume";
    let rest = strip_prefix_ascii_ci(path, PREFIX)?;
    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len == 0 {
        return None;
    }
    let after_digits = &rest[digit_len..];
    if !after_digits.is_empty() && !after_digits.starts_with('\\') {
        return None;
    }
    Some(&path[..PREFIX.len() + digit_len])
}

/// Returns `true` iff `raw` refers to a file or directory on a local fixed volume
/// (`\Device\HarddiskVolumeN` listed in `fixed_volumes`).
///
/// Strictly excludes `\Device\NamedPipe`, `\Device\Mailslot`, `\Device\Mup`,
/// `\Device\LanmanRedirector`, other non-disk devices, and removable volumes.
pub fn is_local_fixed_volume_path(raw: &str, fixed_volumes: &HashSet<String>) -> bool {
    let trimmed = raw.trim().replace('/', "\\");
    if trimmed.is_empty() || fixed_volumes.is_empty() {
        return false;
    }

    for excluded in [
        "\\Device\\NamedPipe",
        "\\Device\\Mailslot",
        "\\Device\\Mup",
        "\\Device\\LanmanRedirector",
    ] {
        if let Some(after) = strip_prefix_ascii_ci(&trimmed, excluded)
            && (after.is_empty() || after.starts_with('\\'))
        {
            return false;
        }
    }

    let Some(prefix) = extract_harddisk_volume_prefix(&trimmed) else {
        return false;
    };

    fixed_volumes
        .iter()
        .any(|v| v.trim_end_matches('\\').eq_ignore_ascii_case(prefix))
}

/// Maps a raw kernel device path (e.g. `\Device\HarddiskVolume3\dir\file.bin`)
/// to its physical `drive_id` (or `"multiple"` for spanned volumes) using a
/// case-insensitive, boundary-safe match against `vol_to_drive`.
pub fn map_device_path_to_drive(
    raw: &str,
    vol_to_drive: &HashMap<String, String>,
) -> Option<String> {
    let trimmed = raw.trim().replace('/', "\\");
    if trimmed.is_empty() || vol_to_drive.is_empty() {
        return None;
    }
    find_volume_match(&trimmed, vol_to_drive).map(|(_, drive_id)| drive_id.to_string())
}

/// Returns `true` for Windows system backing files whose writes should be attributed to `"System"`.
fn is_system_backing_file(raw_path: &str) -> bool {
    let filename = raw_path
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    filename.eq_ignore_ascii_case("pagefile.sys")
        || filename.eq_ignore_ascii_case("hiberfil.sys")
        || filename.eq_ignore_ascii_case("swapfile.sys")
}

/// Attributes writes to system backing files (`pagefile.sys`, `hiberfil.sys`, `swapfile.sys`)
/// to process name `"System"`; otherwise returns `proc_name` unchanged.
pub fn classify_process_name(raw_path: &str, proc_name: String) -> String {
    if is_system_backing_file(raw_path) {
        String::from("System")
    } else {
        proc_name
    }
}

/// Normalizes a disk serial number for robust matching against `smartctl` metadata:
/// trims whitespace, removes spaces and hyphens, and lowercases.
#[cfg(test)]
fn normalize_serial(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Matches a disk serial number from `IOCTL_STORAGE_QUERY_PROPERTY` to a `DriveInfo.id`.
#[cfg(test)]
fn match_serial_to_drive_id(disk_serial: &str, drives: &[DriveInfo]) -> Option<String> {
    let norm_disk = normalize_serial(disk_serial);
    if norm_disk.is_empty() {
        return None;
    }

    for drive in drives {
        let norm_serial = normalize_serial(&drive.serial);
        if !norm_serial.is_empty() && norm_serial == norm_disk {
            return Some(drive.id.clone());
        }
    }

    // Fallback: match against DriveInfo.id prefix if serial field was empty or formatted differently.
    if norm_disk.len() >= 4 {
        for drive in drives {
            let norm_id = normalize_serial(&drive.id);
            if norm_id.starts_with(&norm_disk) {
                return Some(drive.id.clone());
            }
        }
    }

    None
}

/// Returns the top `n` folders sorted descending by bytes written (tie-broken ascending by path).
pub fn top_n_folders(entries: &[(String, u64)], n: usize) -> Vec<(String, u64)> {
    if n == 0 || entries.is_empty() {
        return Vec::new();
    }
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sorted.truncate(n);
    sorted
}

#[cfg(windows)]
fn query_dos_device_path(drive_label: &str, buf: &mut [u16]) -> Option<String> {
    let wide_name: Vec<u16> = drive_label.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide_name` is null-terminated UTF-16 and `buf` has valid writable length `buf.len()`.
    let len = unsafe { QueryDosDeviceW(wide_name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    // `QueryDosDeviceW` returns a multi-string; the first null-terminated entry is the primary target.
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let target = String::from_utf16_lossy(&slice[..end]);
    if target.is_empty() {
        None
    } else {
        Some(target)
    }
}

#[cfg(windows)]
fn is_fixed_drive_letter(letter: u8) -> bool {
    let root = format!("{}:\\", letter as char);
    let wide_root: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide_root` is null-terminated UTF-16.
    unsafe { GetDriveTypeW(wide_root.as_ptr()) == DRIVE_FIXED }
}

/// Builds a map from NT device paths (e.g. `\Device\HarddiskVolume3`) to DOS drive roots (`C:\`)
/// using Win32 `QueryDosDeviceW`.
#[cfg(windows)]
pub fn build_volume_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut buf = vec![0u16; 1024];

    for letter in b'A'..=b'Z' {
        let drive_label = format!("{}:", letter as char);
        if let Some(target) = query_dos_device_path(&drive_label, &mut buf) {
            map.insert(target, format!("{}\\", drive_label));
        }
    }

    map
}

#[cfg(not(windows))]
pub fn build_volume_map() -> HashMap<String, String> {
    HashMap::new()
}

/// Returns the set of NT volume device prefixes (e.g. `\Device\HarddiskVolume3`) corresponding
/// to local fixed disks (`GetDriveTypeW == DRIVE_FIXED`).
#[cfg(windows)]
pub fn build_fixed_volume_set() -> HashSet<String> {
    let mut set = HashSet::new();
    let mut buf = vec![0u16; 1024];

    for letter in b'A'..=b'Z' {
        if !is_fixed_drive_letter(letter) {
            continue;
        }
        let drive_label = format!("{}:", letter as char);
        if let Some(target) = query_dos_device_path(&drive_label, &mut buf) {
            set.insert(target);
        }
    }

    set
}

#[cfg(not(windows))]
pub fn build_fixed_volume_set() -> HashSet<String> {
    HashSet::new()
}

/// Builds a map from normalized fixed-volume NT prefixes (e.g. `\Device\HarddiskVolume3`)
/// to `smartctl` `DriveInfo.id` (or `"multiple"` if the volume spans multiple physical disks).
///
/// Uses robust NVMe Identify Controller ASCII serial + `StorageDeviceProperty` serial +
/// unique model matching so NVMe drives reporting EUI-64/NGUID strings map reliably.
#[cfg(windows)]
pub fn build_volume_to_drive_map(drives: &[DriveInfo]) -> HashMap<String, String> {
    crate::etw_correlate::build_volume_to_drive_map_robust(drives)
}

#[cfg(not(windows))]
pub fn build_volume_to_drive_map(_drives: &[DriveInfo]) -> HashMap<String, String> {
    HashMap::new()
}

/// Shared in-memory aggregator updated by the ETW callback thread and drained by `flush_to_db`.
pub type WindowCulprits = (Option<(String, u64)>, Option<(String, u64)>);
type ProcFlushMap = HashMap<(Option<String>, i64), Vec<(String, u64)>>;
type FolderFlushMap = HashMap<(Option<String>, NaiveDate), Vec<(String, u64)>>;
type FlushedBatch = (ProcFlushMap, FolderFlushMap);

struct EtwAggregator {
    volume_map: HashMap<String, String>,
    removable_volumes: HashSet<String>,
    vol_to_drive: HashMap<String, String>,
    /// Bounded LRU `FileObject` / `FileKey` -> normalized handle entry map (200k cap).
    handles: crate::etw_correlate::FileHandleMap,
    /// Writes seen before a handle path arrived (30s re-attribution TTL).
    pending_unresolved: crate::etw_correlate::PendingUnresolvedBuffer,
    /// Physical disk write aggregator + thread-to-PID map (`Kernel-Disk` + `Kernel-Process`).
    disk_agg: crate::etw_disk::DiskWriteAggregator,
    /// Pending hourly process writes: `(Option<drive_id>, hour_ts_utc, process_name) -> bytes`.
    pending_process_writes: HashMap<(Option<String>, i64, String), u64>,
    /// Pending daily folder writes: `(Option<drive_id>, local_day, folder_path) -> bytes`.
    pending_folder_writes: HashMap<(Option<String>, NaiveDate, String), u64>,
    /// Cumulative bytes written per `(pid, drive_id)` for live accuracy verification.
    pid_drive_bytes: HashMap<(u32, String), u64>,
    /// Recent window counters for spike alert culprit attribution.
    window_process_writes: HashMap<String, u64>,
    window_folder_writes: HashMap<String, u64>,
    /// Last flushed window snapshot so alert checks right after a flush still see culprits.
    last_window_culprits: WindowCulprits,
    /// Identity cache keyed by `(pid, start_time)`, retaining exited processes.
    process_cache: crate::etw_procs::ProcessIdentityCache,
}

impl EtwAggregator {
    fn new(
        volume_map: HashMap<String, String>,
        removable_volumes: HashSet<String>,
        vol_to_drive: HashMap<String, String>,
        disk_to_drive: HashMap<u32, String>,
    ) -> Self {
        Self {
            volume_map,
            removable_volumes,
            vol_to_drive,
            handles: crate::etw_correlate::FileHandleMap::with_capacity(
                crate::etw_correlate::MAX_HANDLE_CACHE_ENTRIES,
            ),
            pending_unresolved: crate::etw_correlate::PendingUnresolvedBuffer::new(),
            disk_agg: crate::etw_disk::DiskWriteAggregator::new(disk_to_drive),
            pending_process_writes: HashMap::new(),
            pending_folder_writes: HashMap::new(),
            pid_drive_bytes: HashMap::new(),
            window_process_writes: HashMap::new(),
            window_folder_writes: HashMap::new(),
            last_window_culprits: (None, None),
            process_cache: crate::etw_procs::ProcessIdentityCache::new(),
        }
    }

    fn update_mapping(
        &mut self,
        volume_map: HashMap<String, String>,
        removable_volumes: HashSet<String>,
        vol_to_drive: HashMap<String, String>,
        disk_to_drive: HashMap<u32, String>,
    ) {
        self.volume_map = volume_map;
        self.removable_volumes = removable_volumes;
        self.vol_to_drive = vol_to_drive;
        self.disk_agg.update_disk_map(disk_to_drive);

        let v2d = &self.vol_to_drive;
        self.handles
            .remap_drives(|vol_prefix| map_device_path_to_drive(vol_prefix, v2d));
    }

    fn record_path_mapping(&mut self, file_object: u64, file_key: u64, raw_path: &str) {
        if raw_path.is_empty() {
            return;
        }
        // Exclude ONLY paths positively known to be non-disk.
        if crate::etw_correlate::is_definitely_non_disk_path(raw_path, &self.removable_volumes) {
            crate::etw_diag::record_drop_non_local_path();
            self.handles.remove(file_object, file_key);
            return;
        }

        let trimmed = raw_path.trim().replace('/', "\\");
        let volume_prefix = extract_harddisk_volume_prefix(&trimmed)
            .map(str::to_string)
            .unwrap_or_default();
        let drive_id = if volume_prefix.is_empty() {
            None
        } else {
            map_device_path_to_drive(&volume_prefix, &self.vol_to_drive)
        };
        let entry = crate::etw_correlate::HandleEntry {
            drive_id,
            folder_path: crate::etw_correlate::normalize_folder_path(raw_path, &self.volume_map),
            is_system_file: is_system_backing_file(raw_path),
            volume_prefix,
        };

        self.handles.insert(file_object, file_key, entry.clone());

        // Re-attribute any pending unresolved writes that arrived within the last 30 seconds.
        let now_secs = Utc::now().timestamp();
        let reattributed = self
            .pending_unresolved
            .resolve_for_handle(file_object, file_key, &entry, now_secs);
        for pw in reattributed {
            let proc_name = if entry.is_system_file {
                String::from("System")
            } else {
                pw.process_name
            };
            if entry.drive_id.is_some() {
                crate::etw_diag::record_write_resolved();
            } else {
                crate::etw_diag::record_drop_unmapped_volume();
            }
            self.attribute_write_bytes(
                pw.pid,
                entry.drive_id.clone(),
                pw.hour_ts,
                pw.local_day,
                proc_name,
                Some(&entry.folder_path),
                pw.bytes,
            );
        }
        crate::etw_diag::set_cache_stats(
            self.handles.len() as u64,
            self.pending_unresolved.len() as u64,
        );
    }

    fn remove_handle(&mut self, file_object: u64, file_key: u64) {
        self.handles.remove(file_object, file_key);
    }

    #[allow(clippy::too_many_arguments)]
    fn attribute_write_bytes(
        &mut self,
        pid: u32,
        drive_id: Option<String>,
        hour_ts: i64,
        local_day: NaiveDate,
        proc_name: String,
        folder_path: Option<&str>,
        bytes: u64,
    ) {
        if bytes == 0 {
            return;
        }
        crate::etw_diag::record_attributed_bytes(bytes);

        if let Some(ref did) = drive_id {
            let pid_counter = self
                .pid_drive_bytes
                .entry((pid, did.clone()))
                .or_insert(0);
            *pid_counter = pid_counter.saturating_add(bytes);
        }

        let proc_counter = self
            .pending_process_writes
            .entry((drive_id.clone(), hour_ts, proc_name.clone()))
            .or_insert(0);
        *proc_counter = proc_counter.saturating_add(bytes);

        let win_proc = self.window_process_writes.entry(proc_name).or_insert(0);
        *win_proc = win_proc.saturating_add(bytes);

        if let Some(folder) = folder_path
            && !folder.is_empty()
        {
            let folder_counter = self
                .pending_folder_writes
                .entry((drive_id, local_day, folder.to_string()))
                .or_insert(0);
            *folder_counter = folder_counter.saturating_add(bytes);

            let win_folder = self
                .window_folder_writes
                .entry(folder.to_string())
                .or_insert(0);
            *win_folder = win_folder.saturating_add(bytes);
        }
    }

    fn record_write(&mut self, pid: u32, file_object: u64, file_key: u64, bytes: u64) {
        if bytes == 0 {
            crate::etw_diag::record_drop_zero_bytes();
            return;
        }

        let now_utc = Utc::now();
        let now_secs = now_utc.timestamp();
        let hour_ts = now_secs.div_euclid(3600) * 3600;
        let local_day = now_utc.with_timezone(&Local).date_naive();
        let resolved_proc = self.process_cache.resolve(pid, None);

        if let Some(entry) = self.handles.lookup(file_object, file_key) {
            crate::etw_diag::record_write_resolved();
            if entry.drive_id.is_none() {
                // Count as unmapped for Diagnostics, but NEVER drop — record under Unknown drive.
                crate::etw_diag::record_drop_unmapped_volume();
            }
            let proc_name = if entry.is_system_file {
                String::from("System")
            } else {
                resolved_proc
            };
            self.attribute_write_bytes(
                pid,
                entry.drive_id,
                hour_ts,
                local_day,
                proc_name,
                Some(&entry.folder_path),
                bytes,
            );
            return;
        }

        // Unresolved handle name: count it AND buffer for 30s re-attribution so it is never dropped.
        crate::etw_diag::record_drop_unresolved_name();
        self.pending_unresolved
            .push(crate::etw_correlate::PendingWrite {
                pid,
                start_time: 0,
                process_name: resolved_proc,
                file_object,
                file_key,
                bytes,
                ts_secs: now_secs,
                hour_ts,
                local_day,
            });
    }

    fn drain_for_flush(&mut self) -> FlushedBatch {
        // Expire pending unresolved writes older than 30s into Unknown drive (`drive_id = None`)
        // so zero write bytes are ever lost.
        let now_secs = Utc::now().timestamp();
        let expired = self.pending_unresolved.expire_older_than(now_secs);
        for pw in expired {
            self.attribute_write_bytes(
                pw.pid,
                None,
                pw.hour_ts,
                pw.local_day,
                pw.process_name,
                None,
                pw.bytes,
            );
        }

        let mut by_drive_hour: ProcFlushMap = HashMap::new();
        for ((drive_id, hour_ts, proc_name), bytes) in self.pending_process_writes.drain() {
            if bytes > 0 {
                by_drive_hour
                    .entry((drive_id, hour_ts))
                    .or_default()
                    .push((proc_name, bytes));
            }
        }

        let mut by_drive_day: FolderFlushMap = HashMap::new();
        for ((drive_id, day, folder), bytes) in self.pending_folder_writes.drain() {
            if bytes > 0 {
                by_drive_day
                    .entry((drive_id, day))
                    .or_default()
                    .push((folder, bytes));
            }
        }

        let top_proc = self
            .window_process_writes
            .iter()
            .max_by_key(|(_, b)| **b)
            .map(|(k, b)| (k.clone(), *b));
        let top_folder = self
            .window_folder_writes
            .iter()
            .max_by_key(|(_, b)| **b)
            .map(|(k, b)| (k.clone(), *b));
        if top_proc.is_some() || top_folder.is_some() {
            self.last_window_culprits = (top_proc, top_folder);
        }
        self.window_process_writes.clear();
        self.window_folder_writes.clear();

        (by_drive_hour, by_drive_day)
    }

    fn snapshot_window_culprits(&self) -> WindowCulprits {
        let top_proc = self
            .window_process_writes
            .iter()
            .max_by_key(|(_, b)| **b)
            .map(|(k, b)| (k.clone(), *b))
            .or_else(|| self.last_window_culprits.0.clone());
        let top_folder = self
            .window_folder_writes
            .iter()
            .max_by_key(|(_, b)| **b)
            .map(|(k, b)| (k.clone(), *b))
            .or_else(|| self.last_window_culprits.1.clone());
        (top_proc, top_folder)
    }
}

/// Stops any pre-existing `"EstusTrace"` ETW session left behind after a crash or unclean exit.
#[cfg(windows)]
pub fn stop_stale_session() {
    if ferrisetw::trace::stop_trace_by_name(ETW_SESSION_NAME).is_ok() {
        logger::log_info(&format!(
            "Stopped stale ETW session '{ETW_SESSION_NAME}' via ferrisetw"
        ));
        return;
    }

    // Fallback via logman in case a session handle needs external teardown.
    let status = create_no_window_command("logman")
        .args(["stop", ETW_SESSION_NAME, "-ets"])
        .output();
    if let Ok(out) = status
        && out.status.success()
    {
        logger::log_info(&format!(
            "Stopped stale ETW session '{ETW_SESSION_NAME}' via logman"
        ));
    }
}

#[cfg(not(windows))]
pub fn stop_stale_session() {}

/// Returns `true` if `logman query -ets` currently lists the `"EstusTrace"` ETW session.
#[cfg(windows)]
pub fn is_session_listed_in_logman() -> bool {
    let Ok(out) = create_no_window_command("logman")
        .args(["query", "-ets"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .any(|line| line.to_ascii_lowercase().contains(&ETW_SESSION_NAME.to_ascii_lowercase()))
}

#[cfg(not(windows))]
pub fn is_session_listed_in_logman() -> bool {
    false
}

#[cfg(windows)]
fn format_etw_start_error(err: &ferrisetw::trace::TraceError) -> String {
    use ferrisetw::native::EvntraceNativeError;
    use ferrisetw::trace::TraceError;

    let (win32_code, detail) = match err {
        TraceError::InvalidTraceName => (
            None,
            format!("invalid session name '{ETW_SESSION_NAME}'"),
        ),
        TraceError::EtwNativeError(EvntraceNativeError::InvalidHandle) => {
            (None, String::from("invalid trace handle"))
        }
        TraceError::EtwNativeError(EvntraceNativeError::AlreadyExist) => (
            Some(183),
            format!(
                "session '{ETW_SESSION_NAME}' already exists (Win32 error 183 / ERROR_ALREADY_EXISTS)"
            ),
        ),
        TraceError::EtwNativeError(EvntraceNativeError::IoError(io_err)) => {
            let code = io_err.raw_os_error();
            let detail = match code {
                Some(5) => format!(
                    "access denied (Win32 error 5 / ERROR_ACCESS_DENIED: {io_err})"
                ),
                Some(c) => format!("Win32 error {c}: {io_err}"),
                None => format!("{io_err}"),
            };
            (code, detail)
        }
    };

    format!(
        "Failed to start ETW session '{ETW_SESSION_NAME}' for provider GUID {KERNEL_FILE_PROVIDER_GUID}: {detail} (code={win32_code:?}, raw={err:?}). Check for a conflicting '{ETW_SESSION_NAME}' session (`logman query -ets` / `logman stop {ETW_SESSION_NAME} -ets`) and verify Estus is running with Administrator rights."
    )
}

/// Manages a live `Microsoft-Windows-Kernel-File` ETW trace session and its in-memory aggregator.
pub struct EtwTracker {
    aggregator: Arc<Mutex<EtwAggregator>>,
    active: Arc<AtomicBool>,
    #[cfg(windows)]
    trace: Option<ferrisetw::trace::UserTrace>,
    #[cfg(windows)]
    _worker: Option<JoinHandle<()>>,
}

impl EtwTracker {
    /// Stops any stale session and starts a new real-time ETW trace without initial drive mappings.
    pub fn start() -> Result<Self> {
        Self::start_with_drives(&[])
    }

    /// Stops any stale session and starts a new real-time ETW trace configured with `drives`.
    #[cfg(windows)]
    pub fn start_with_drives(drives: &[DriveInfo]) -> Result<Self> {
        use ferrisetw::parser::Parser;
        use ferrisetw::provider::Provider;
        use ferrisetw::schema_locator::SchemaLocator;
        use ferrisetw::trace::UserTrace;
        use ferrisetw::EventRecord;

        let elevated = crate::etw_session::is_process_elevated();
        if !elevated {
            let msg = String::from(
                "ETW unavailable: process is not elevated (run Estus as Administrator to enable ETW write attribution).",
            );
            crate::etw_diag::set_last_error(Some(msg.clone()));
            logger::log_warn(&msg);
            anyhow::bail!("{msg}");
        }

        stop_stale_session();

        let volume_map = build_volume_map();
        let removable_volumes = crate::etw_correlate::build_removable_volume_set();
        let vol_to_drive = crate::etw_correlate::build_volume_to_drive_map_robust(drives);
        let disk_to_drive = crate::etw_correlate::build_disk_number_to_drive_map(drives);
        let aggregator = Arc::new(Mutex::new(EtwAggregator::new(
            volume_map,
            removable_volumes,
            vol_to_drive,
            disk_to_drive,
        )));
        let active = Arc::new(AtomicBool::new(false));

        // 1. Microsoft-Windows-Kernel-File (logical file writes + handle correlation + rundown)
        let agg_file = Arc::clone(&aggregator);
        let file_provider = Provider::by_guid(crate::etw_session::KERNEL_FILE_PROVIDER_GUID)
            .any(crate::etw_session::KERNEL_FILE_KEYWORDS_FULL)
            .level(crate::etw_session::TRACE_LEVEL_INFORMATION)
            .add_callback(move |record: &EventRecord, schema_locator: &SchemaLocator| {
                let event_id = record.event_id();
                crate::etw_diag::record_event("Kernel-File", event_id);
                match event_id {
                    EVENT_WRITE
                    | EVENT_CREATE
                    | EVENT_CREATE_NEW_FILE
                    | EVENT_NAME_CREATE
                    | EVENT_NAME_DELETE
                    | EVENT_CLEANUP
                    | EVENT_CLOSE
                    | EVENT_DELETE_PATH
                    | EVENT_RENAME_PATH
                    | EVENT_FILE_RUNDOWN => {}
                    _ => return,
                }

                if event_id == EVENT_WRITE {
                    crate::etw_diag::record_write_seen();
                } else if event_id == EVENT_FILE_RUNDOWN {
                    crate::etw_diag::set_last_rundown_ts(Utc::now().timestamp());
                }

                let Ok(schema) = schema_locator.event_schema(record) else {
                    return;
                };
                let parser = Parser::create(record, &schema);

                match event_id {
                    EVENT_WRITE => {
                        let io_size: u64 = parser
                            .try_parse::<u32>("IoSize")
                            .map(u64::from)
                            .or_else(|_| parser.try_parse::<u64>("IoSize"))
                            .or_else(|_| parser.try_parse::<u32>("TransferSize").map(u64::from))
                            .or_else(|_| parser.try_parse::<u64>("TransferSize"))
                            .unwrap_or(0);
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let pid = record.process_id();
                        if let Ok(mut guard) = agg_file.lock() {
                            guard.record_write(pid, file_object, file_key, io_size);
                        }
                    }
                    EVENT_CREATE | EVENT_CREATE_NEW_FILE | EVENT_RENAME_PATH => {
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let path: String = parser
                            .try_parse("OpenPath")
                            .or_else(|_| parser.try_parse("FileName"))
                            .or_else(|_| parser.try_parse("NewName"))
                            .unwrap_or_default();
                        if !path.is_empty()
                            && let Ok(mut guard) = agg_file.lock()
                        {
                            guard.record_path_mapping(file_object, file_key, &path);
                        }
                    }
                    EVENT_NAME_CREATE | EVENT_FILE_RUNDOWN => {
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let path: String = parser.try_parse("FileName").unwrap_or_default();
                        if !path.is_empty()
                            && let Ok(mut guard) = agg_file.lock()
                        {
                            guard.record_path_mapping(file_object, file_key, &path);
                        }
                    }
                    EVENT_NAME_DELETE | EVENT_DELETE_PATH => {
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        if let Ok(mut guard) = agg_file.lock() {
                            guard.remove_handle(file_object, file_key);
                        }
                    }
                    EVENT_CLOSE | EVENT_CLEANUP => {
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        if let Ok(mut guard) = agg_file.lock() {
                            guard.remove_handle(file_object, 0);
                        }
                    }
                    _ => {}
                }
            })
            .build();

        // 2. Microsoft-Windows-Kernel-Disk (physical writes per DiskNumber, path-independent)
        let agg_disk = Arc::clone(&aggregator);
        let disk_provider = Provider::by_guid(crate::etw_session::KERNEL_DISK_PROVIDER_GUID)
            .any(crate::etw_session::KERNEL_DISK_KEYWORDS_ALL)
            .level(crate::etw_session::TRACE_LEVEL_INFORMATION)
            .add_callback(move |record: &EventRecord, schema_locator: &SchemaLocator| {
                let event_id = record.event_id();
                crate::etw_diag::record_event("Kernel-Disk", event_id);
                if event_id != crate::etw_session::EVENT_DISK_WRITE {
                    return;
                }
                let Ok(schema) = schema_locator.event_schema(record) else {
                    return;
                };
                let parser = Parser::create(record, &schema);
                let disk_num: u32 = parser
                    .try_parse::<u32>("DiskNumber")
                    .or_else(|_| parser.try_parse::<u64>("DiskNumber").map(|v| v as u32))
                    .unwrap_or(u32::MAX);
                if disk_num == u32::MAX {
                    return;
                }
                let transfer_size: u64 = parser
                    .try_parse::<u32>("TransferSize")
                    .map(u64::from)
                    .or_else(|_| parser.try_parse::<u64>("TransferSize"))
                    .unwrap_or(0);
                if transfer_size == 0 {
                    return;
                }
                let issuing_tid: Option<u32> = parser
                    .try_parse::<u32>("IssuingThreadId")
                    .ok()
                    .or_else(|| {
                        parser
                            .try_parse::<u64>("IssuingThreadId")
                            .ok()
                            .map(|v| v as u32)
                    });
                let header_pid = record.process_id();
                let today = Local::now().date_naive();
                crate::etw_diag::record_disk_write(transfer_size);
                if let Ok(mut guard) = agg_disk.lock() {
                    guard.disk_agg.record_disk_write(
                        disk_num,
                        transfer_size,
                        issuing_tid,
                        header_pid,
                        today,
                    );
                }
            })
            .build();

        // 3. Microsoft-Windows-Kernel-Process (process/thread lifecycle for identity & IssuingThreadId)
        let agg_proc = Arc::clone(&aggregator);
        let proc_provider = Provider::by_guid(crate::etw_session::KERNEL_PROCESS_PROVIDER_GUID)
            .any(crate::etw_session::KERNEL_PROCESS_KEYWORDS)
            .level(crate::etw_session::TRACE_LEVEL_INFORMATION)
            .add_callback(move |record: &EventRecord, schema_locator: &SchemaLocator| {
                let event_id = record.event_id();
                crate::etw_diag::record_event("Kernel-Process", event_id);
                let Ok(schema) = schema_locator.event_schema(record) else {
                    return;
                };
                let parser = Parser::create(record, &schema);
                match event_id {
                    crate::etw_session::EVENT_PROCESS_START
                    | crate::etw_session::EVENT_PROCESS_RUNDOWN => {
                        let pid: u32 = parser
                            .try_parse::<u32>("ProcessID")
                            .or_else(|_| parser.try_parse::<u32>("ProcessId"))
                            .unwrap_or_else(|_| record.process_id());
                        let start_time: u64 = parser.try_parse::<u64>("CreateTime").unwrap_or(0);
                        let image_name: String = parser
                            .try_parse("ImageName")
                            .or_else(|_| parser.try_parse("ImageFileName"))
                            .unwrap_or_default();
                        if !image_name.is_empty()
                            && let Ok(mut guard) = agg_proc.lock()
                        {
                            guard
                                .process_cache
                                .record_process_start(pid, start_time, &image_name);
                        }
                    }
                    crate::etw_session::EVENT_PROCESS_STOP => {
                        let pid: u32 = parser
                            .try_parse::<u32>("ProcessID")
                            .or_else(|_| parser.try_parse::<u32>("ProcessId"))
                            .unwrap_or_else(|_| record.process_id());
                        let start_time: u64 = parser.try_parse::<u64>("CreateTime").unwrap_or(0);
                        if let Ok(mut guard) = agg_proc.lock() {
                            guard.process_cache.mark_process_exited(pid, start_time);
                            guard.disk_agg.record_process_stop(pid);
                        }
                    }
                    crate::etw_session::EVENT_THREAD_START => {
                        let pid: u32 = parser
                            .try_parse::<u32>("ProcessID")
                            .or_else(|_| parser.try_parse::<u32>("ProcessId"))
                            .unwrap_or_else(|_| record.process_id());
                        let tid: u32 = parser
                            .try_parse::<u32>("ThreadID")
                            .or_else(|_| parser.try_parse::<u32>("ThreadId"))
                            .unwrap_or_else(|_| record.thread_id());
                        if tid != 0
                            && let Ok(mut guard) = agg_proc.lock()
                        {
                            guard.disk_agg.record_thread_start(tid, pid);
                        }
                    }
                    crate::etw_session::EVENT_THREAD_STOP => {
                        let tid: u32 = parser
                            .try_parse::<u32>("ThreadID")
                            .or_else(|_| parser.try_parse::<u32>("ThreadId"))
                            .unwrap_or_else(|_| record.thread_id());
                        if tid != 0
                            && let Ok(mut guard) = agg_proc.lock()
                        {
                            guard.disk_agg.record_thread_stop(tid);
                        }
                    }
                    _ => {}
                }
            })
            .build();

        let props = crate::etw_session::recommended_trace_properties();
        let trace = UserTrace::new()
            .named(String::from(ETW_SESSION_NAME))
            .set_trace_properties(props)
            .enable(file_provider)
            .enable(disk_provider)
            .enable(proc_provider)
            .start_and_process()
            .map_err(|e| {
                let msg = format_etw_start_error(&e);
                crate::etw_diag::set_last_error(Some(msg.clone()));
                logger::log_error(&msg);
                anyhow::anyhow!("{msg}")
            })?;

        crate::etw_diag::set_last_error(None);
        active.store(true, Ordering::SeqCst);

        // Verify session is genuinely registered in `logman query -ets` and trigger initial rundown.
        let in_logman = crate::etw_session::verify_session_in_logman(ETW_SESSION_NAME);
        if !in_logman {
            let msg = format!(
                "ETW session '{ETW_SESSION_NAME}' started but was not listed in `logman query -ets`"
            );
            crate::etw_diag::set_last_error(Some(msg.clone()));
            logger::log_warn(&msg);
        }
        crate::etw_session::trigger_all_rundowns(ETW_SESSION_NAME);

        // Background maintenance thread: polls lost buffers/events every 15s and triggers
        // Kernel-File + Kernel-Process rundowns every 10 minutes.
        let active_worker = Arc::clone(&active);
        let agg_worker = Arc::clone(&aggregator);
        let worker = std::thread::Builder::new()
            .name("estus-etw-maintenance".to_string())
            .spawn(move || {
                let mut rundown_sched =
                    crate::etw_session::RundownScheduler::new(crate::etw_session::RUNDOWN_INTERVAL);
                rundown_sched.mark_ran(Instant::now());
                while active_worker.load(Ordering::SeqCst) {
                    for _ in 0..15 {
                        if !active_worker.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    if !active_worker.load(Ordering::SeqCst) {
                        return;
                    }
                    let _ = crate::etw_session::query_session_stats(ETW_SESSION_NAME);
                    if let Ok(guard) = agg_worker.lock() {
                        crate::etw_diag::set_cache_stats(
                            guard.handles.len() as u64,
                            guard.pending_unresolved.len() as u64,
                        );
                    }
                    let now = Instant::now();
                    if rundown_sched.should_run(now) {
                        crate::etw_session::trigger_all_rundowns(ETW_SESSION_NAME);
                        rundown_sched.mark_ran(now);
                    }
                }
            })
            .ok();

        logger::log_info(&format!(
            "Started ETW session '{ETW_SESSION_NAME}' (Kernel-File + Kernel-Disk + Kernel-Process; keywords={KERNEL_FILE_KEYWORDS:#x}, 64KBx64-128 buffers, 1s flush, logman_ok={in_logman})"
        ));

        Ok(Self {
            aggregator,
            active,
            trace: Some(trace),
            _worker: worker,
        })
    }

    #[cfg(not(windows))]
    pub fn start_with_drives(_drives: &[DriveInfo]) -> Result<Self> {
        anyhow::bail!("ETW tracking is only supported on Windows")
    }

    /// Rebuilds the local volume and physical-disk serial mapping when drives change.
    pub fn update_drive_mapping(&self, drives: &[DriveInfo]) {
        let volume_map = build_volume_map();
        let removable_volumes = crate::etw_correlate::build_removable_volume_set();
        let vol_to_drive = crate::etw_correlate::build_volume_to_drive_map_robust(drives);
        let disk_to_drive = crate::etw_correlate::build_disk_number_to_drive_map(drives);
        if let Ok(mut guard) = self.aggregator.lock() {
            guard.update_mapping(volume_map, removable_volumes, vol_to_drive, disk_to_drive);
        }
    }

    /// Returns today's physical ETW bytes written per drive (from `Microsoft-Windows-Kernel-Disk`).
    pub fn physical_bytes_today(&self) -> HashMap<String, u64> {
        let today = Local::now().date_naive();
        self.aggregator
            .lock()
            .map(|g| g.disk_agg.physical_bytes_today(today))
            .unwrap_or_default()
    }

    /// Returns cumulative ETW bytes written by `pid`, keyed by `drive_id`.
    pub fn measured_bytes_for_pid_by_drive(&self, pid: u32) -> HashMap<String, u64> {
        let Ok(guard) = self.aggregator.lock() else {
            return HashMap::new();
        };
        guard
            .pid_drive_bytes
            .iter()
            .filter(|((p, _), _)| *p == pid)
            .map(|((_, drive_id), bytes)| (drive_id.clone(), *bytes))
            .collect()
    }

    /// Clears cumulative per-drive ETW byte counters tracked for `pid`.
    pub fn reset_pid_counter(&self, pid: u32) {
        if let Ok(mut guard) = self.aggregator.lock() {
            guard.pid_drive_bytes.retain(|(p, _), _| *p != pid);
        }
    }

    /// Returns `true` if the ETW trace session is currently active.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Flushes all aggregated per-drive hourly process writes and daily folder writes to SQLite.
    ///
    /// Releases the aggregator mutex before performing any database writes.
    pub fn flush_to_db(&self, conn: &Connection) -> Result<()> {
        let (by_drive_hour, by_drive_day, cache_size, pending_size) = {
            let mut guard = self
                .aggregator
                .lock()
                .map_err(|_| anyhow::anyhow!("ETW aggregator mutex poisoned"))?;
            let (h, d) = guard.drain_for_flush();
            (
                h,
                d,
                guard.handles.len() as u64,
                guard.pending_unresolved.len() as u64,
            )
        };
        crate::etw_diag::set_cache_stats(cache_size, pending_size);

        let mut total_proc_rows: u64 = 0;
        let mut null_proc_rows: u64 = 0;
        let mut total_folder_rows: u64 = 0;

        for ((drive_id, hour_ts), entries) in by_drive_hour {
            if !entries.is_empty() {
                let is_null = drive_id.is_none();
                let inserted = crate::db::upsert_process_writes_hourly_counted(
                    conn,
                    drive_id.as_deref(),
                    hour_ts,
                    "etw",
                    &entries,
                )? as u64;
                total_proc_rows = total_proc_rows.saturating_add(inserted);
                if is_null {
                    null_proc_rows = null_proc_rows.saturating_add(inserted);
                }
            }
        }

        for ((drive_id, day), entries) in by_drive_day {
            let top = top_n_folders(&entries, MAX_FOLDERS_PER_DAY);
            if !top.is_empty() {
                total_folder_rows = total_folder_rows.saturating_add(top.len() as u64);
                crate::db::upsert_folder_writes_daily_for_drive(
                    conn,
                    drive_id.as_deref(),
                    day,
                    &top,
                    MAX_FOLDERS_PER_DAY,
                )?;
            }
        }

        let total_rows = total_proc_rows.saturating_add(total_folder_rows);
        if total_rows > 0 {
            crate::etw_diag::record_rows_flushed(total_rows, null_proc_rows);
            logger::log_info(&format!(
                "ETW flush: {total_proc_rows} process_writes_hourly rows ({null_proc_rows} with drive_id=NULL), {total_folder_rows} folder rows, handle_cache={cache_size}, pending_unresolved={pending_size}"
            ));
        }

        Ok(())
    }

    /// Returns the top `(process_name, bytes)` and `(folder_path, bytes)` from the recent window
    /// for spike alert attribution.
    pub fn snapshot_window_culprits(&self) -> WindowCulprits {
        self.aggregator
            .lock()
            .map(|g| g.snapshot_window_culprits())
            .unwrap_or((None, None))
    }

    /// Stops the active ETW trace session cleanly. Safe to call multiple times.
    pub fn stop(&mut self) {
        if !self.active.swap(false, Ordering::SeqCst) {
            return;
        }
        #[cfg(windows)]
        {
            if let Some(trace) = self.trace.take() {
                let _ = trace.stop();
            }
            let _ = ferrisetw::trace::stop_trace_by_name(ETW_SESSION_NAME);
            logger::log_info(&format!("Stopped ETW session '{ETW_SESSION_NAME}'"));
        }
    }
}

impl Drop for EtwTracker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
unsafe extern "system" {
    fn QueryDosDeviceW(lp_device_name: *const u16, lp_target_path: *mut u16, ucch_max: u32) -> u32;
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_volume_map() -> HashMap<String, String> {
        let mut map = HashMap::new();
        map.insert("\\Device\\HarddiskVolume1".to_string(), "C:\\".to_string());
        map.insert("\\Device\\HarddiskVolume3".to_string(), "D:\\".to_string());
        map.insert("\\Device\\HarddiskVolume10".to_string(), "E:\\".to_string());
        map
    }

    #[test]
    fn normalize_replaces_drive_and_caps_depth_to_three() {
        let map = sample_volume_map();
        assert_eq!(
            normalize_device_path(
                "\\Device\\HarddiskVolume3\\projects\\foo\\bar\\baz\\deep\\file.rs",
                &map
            ),
            "D:\\projects\\foo\\bar"
        );
        assert_eq!(
            normalize_device_path(
                "\\Device\\HarddiskVolume3\\projects\\foo\\bar\\file.rs",
                &map
            ),
            "D:\\projects\\foo\\bar"
        );
        assert_eq!(
            normalize_device_path("\\Device\\HarddiskVolume1\\Users\\alex\\notes.txt", &map),
            "C:\\Users\\alex"
        );
    }

    #[test]
    fn normalize_strips_filename_for_root_level_files() {
        let map = sample_volume_map();
        assert_eq!(
            normalize_device_path("\\Device\\HarddiskVolume1\\pagefile.sys", &map),
            "C:\\"
        );
        assert_eq!(
            normalize_device_path("C:\\hiberfil.sys", &map),
            "C:\\"
        );
    }

    #[test]
    fn normalize_respects_volume_prefix_boundary() {
        let map = sample_volume_map();
        assert_eq!(
            normalize_device_path("\\Device\\HarddiskVolume10\\games\\rpg\\save.dat", &map),
            "E:\\games\\rpg"
        );
    }

    #[test]
    fn normalize_handles_unc_and_unknown_device_fallback() {
        let map = sample_volume_map();
        assert_eq!(
            normalize_device_path("\\\\server\\share\\a\\b\\c\\d\\doc.pdf", &map),
            "\\\\server\\share\\a\\b\\c"
        );
        assert_eq!(
            normalize_device_path("\\Device\\Mup\\nas\\media\\movies\\2026\\clip.mp4", &map),
            "\\\\nas\\media\\movies\\2026"
        );
        assert_eq!(
            normalize_device_path("\\Device\\UnknownVol9\\dir1\\dir2\\dir3\\dir4\\file.bin", &map),
            "\\Device\\UnknownVol9\\dir1\\dir2\\dir3"
        );
    }

    #[test]
    fn normalize_is_case_insensitive_and_never_returns_filename() {
        let map = sample_volume_map();
        let out = normalize_device_path(
            "\\device\\harddiskvolume1\\Windows\\System32\\config\\secret_file.dat",
            &map,
        );
        assert_eq!(out, "C:\\Windows\\System32\\config");
        assert!(!out.contains("secret_file.dat"));
    }

    #[test]
    fn top_n_folders_sorts_desc_tie_breaks_and_truncates() {
        let entries = vec![
            ("C:\\low".to_string(), 100),
            ("C:\\mid_b".to_string(), 500),
            ("C:\\mid_a".to_string(), 500),
            ("C:\\top".to_string(), 1_000),
        ];

        assert_eq!(
            top_n_folders(&entries, 3),
            vec![
                ("C:\\top".to_string(), 1_000),
                ("C:\\mid_a".to_string(), 500),
                ("C:\\mid_b".to_string(), 500),
            ]
        );
        assert!(top_n_folders(&entries, 0).is_empty());
        assert_eq!(top_n_folders(&entries, 10).len(), 4);
    }

    #[test]
    fn write_source_display_and_honest_label() {
        assert_eq!(WriteSource::Etw.to_string(), "etw");
        assert_eq!(WriteSource::Sysinfo.to_string(), "sysinfo");
        assert!(WriteSource::Etw.honest_label().to_lowercase().contains("logical"));
        assert!(WriteSource::Etw.honest_label().contains("SMART"));
    }

    #[test]
    fn is_local_fixed_volume_path_filters_strictly() {
        let mut fixed = HashSet::new();
        fixed.insert("\\Device\\HarddiskVolume1".to_string());
        fixed.insert("\\Device\\HarddiskVolume3".to_string());

        assert!(is_local_fixed_volume_path(
            "\\Device\\HarddiskVolume1\\Users\\alex\\doc.txt",
            &fixed
        ));
        assert!(is_local_fixed_volume_path(
            "\\device\\harddiskvolume3\\projects\\file.rs",
            &fixed
        ));
        assert!(is_local_fixed_volume_path(
            "\\Device\\HarddiskVolume3",
            &fixed
        ));

        // Non-disk devices and network redirectors must always be excluded.
        assert!(!is_local_fixed_volume_path(
            "\\Device\\NamedPipe\\mojo.1234",
            &fixed
        ));
        assert!(!is_local_fixed_volume_path(
            "\\Device\\Mailslot\\browse",
            &fixed
        ));
        assert!(!is_local_fixed_volume_path(
            "\\Device\\Mup\\server\\share\\file.bin",
            &fixed
        ));
        assert!(!is_local_fixed_volume_path(
            "\\Device\\LanmanRedirector\\server\\share\\file.bin",
            &fixed
        ));
        assert!(!is_local_fixed_volume_path(
            "\\Device\\CdRom0\\setup.exe",
            &fixed
        ));

        // Removable or unmapped volume, and boundary safety (Volume1 vs Volume10).
        assert!(!is_local_fixed_volume_path(
            "\\Device\\HarddiskVolume4\\usb.dat",
            &fixed
        ));
        assert!(!is_local_fixed_volume_path(
            "\\Device\\HarddiskVolume10\\file.dat",
            &fixed
        ));

        // Even if an excluded device name were passed in fixed_volumes, it stays rejected.
        let mut poisoned = fixed.clone();
        poisoned.insert("\\Device\\NamedPipe".to_string());
        assert!(!is_local_fixed_volume_path(
            "\\Device\\NamedPipe\\secret",
            &poisoned
        ));
    }

    #[test]
    fn map_device_path_to_drive_handles_multiple_and_boundaries() {
        let mut vol_to_drive = HashMap::new();
        vol_to_drive.insert("\\Device\\HarddiskVolume1".to_string(), "drive_x".to_string());
        vol_to_drive.insert("\\Device\\HarddiskVolume3".to_string(), "drive_y".to_string());
        vol_to_drive.insert(
            "\\Device\\HarddiskVolume10".to_string(),
            "multiple".to_string(),
        );

        assert_eq!(
            map_device_path_to_drive("\\Device\\HarddiskVolume1\\foo\\bar.bin", &vol_to_drive),
            Some("drive_x".to_string())
        );
        assert_eq!(
            map_device_path_to_drive("\\device\\harddiskvolume3\\baz.dat", &vol_to_drive),
            Some("drive_y".to_string())
        );
        assert_eq!(
            map_device_path_to_drive("\\Device\\HarddiskVolume10\\spanned.iso", &vol_to_drive),
            Some("multiple".to_string())
        );
        assert_eq!(
            map_device_path_to_drive("\\Device\\HarddiskVolume100\\other.dat", &vol_to_drive),
            None
        );
        assert_eq!(
            map_device_path_to_drive("\\Device\\HarddiskVolume9\\unmapped.dat", &vol_to_drive),
            None
        );
    }

    #[test]
    fn classify_process_name_attributes_system_files() {
        assert_eq!(
            classify_process_name("\\Device\\HarddiskVolume1\\pagefile.sys", "svchost.exe".to_string()),
            "System"
        );
        assert_eq!(
            classify_process_name("C:\\HIBERFIL.SYS", "dwm.exe".to_string()),
            "System"
        );
        assert_eq!(
            classify_process_name("C:/swapfile.sys", "pid:999".to_string()),
            "System"
        );
        assert_eq!(
            classify_process_name("C:\\Users\\alex\\notes.txt", "notepad.exe".to_string()),
            "notepad.exe"
        );
    }

    #[test]
    fn match_serial_to_drive_id_is_robust() {
        let drives = vec![
            DriveInfo {
                id: "S64J-NF0R_Samsung_980".to_string(),
                serial: "S64J-NF0R 1234".to_string(),
                model: "Samsung 980".to_string(),
                capacity_bytes: 1_000_000_000_000,
                protocol: "NVMe".to_string(),
                device_path: "/dev/nvme0".to_string(),
                nickname: None,
                enabled: true,
            },
            DriveInfo {
                id: "WD99_WD_Black".to_string(),
                serial: "WD-998877".to_string(),
                model: "WD Black".to_string(),
                capacity_bytes: 2_000_000_000_000,
                protocol: "NVMe".to_string(),
                device_path: "/dev/nvme1".to_string(),
                nickname: None,
                enabled: true,
            },
        ];

        assert_eq!(
            match_serial_to_drive_id(" s64jnf0r1234 ", &drives),
            Some("S64J-NF0R_Samsung_980".to_string())
        );
        assert_eq!(
            match_serial_to_drive_id("wd 9988-77", &drives),
            Some("WD99_WD_Black".to_string())
        );
        assert_eq!(match_serial_to_drive_id("UNKNOWN-999", &drives), None);
    }
}
