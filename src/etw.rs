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

/// Keyword bitmasks for `Microsoft-Windows-Kernel-File`.
pub const KERNEL_FILE_KEYWORD_FILENAME: u64 = 0x10;
pub const KERNEL_FILE_KEYWORD_FILEIO: u64 = 0x20;
pub const KERNEL_FILE_KEYWORD_CREATE: u64 = 0x80;
pub const KERNEL_FILE_KEYWORD_WRITE: u64 = 0x200;

/// Combined keywords enabled on the provider (FileName | FileIO | Create | Write).
pub const KERNEL_FILE_KEYWORDS: u64 = KERNEL_FILE_KEYWORD_FILENAME
    | KERNEL_FILE_KEYWORD_FILEIO
    | KERNEL_FILE_KEYWORD_CREATE
    | KERNEL_FILE_KEYWORD_WRITE;

/// Event IDs for `Microsoft-Windows-Kernel-File`.
pub const EVENT_NAME_CREATE: u16 = 10;
pub const EVENT_NAME_DELETE: u16 = 11;
pub const EVENT_CREATE: u16 = 12;
pub const EVENT_CLOSE: u16 = 14;
/// Note: Event ID 15 is `Read`, Event ID 16 is `Write`.
pub const EVENT_WRITE: u16 = 16;
pub const EVENT_CREATE_NEW_FILE: u16 = 30;
pub const EVENT_FILE_RUNDOWN: u16 = 36;

/// Maximum folder depth retained after the drive root (e.g. `C:\a\b\c`).
pub const MAX_FOLDER_DEPTH: usize = 3;

/// Maximum number of folders persisted per day.
pub const MAX_FOLDERS_PER_DAY: usize = 200;

/// Win32 `GetDriveTypeW` return value for local fixed disks.
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;

/// Hard upper bounds on in-memory caches so memory stays small and predictable.
const MAX_FILE_HANDLE_CACHE: usize = 16_384;
const MAX_PROCESS_CACHE: usize = 4_096;
const PROCESS_CACHE_TTL: Duration = Duration::from_secs(300);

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
fn normalize_serial(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Matches a disk serial number from `IOCTL_STORAGE_QUERY_PROPERTY` to a `DriveInfo.id`.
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

#[cfg(windows)]
fn open_device_metadata_handle(path: &str) -> Option<*mut std::ffi::c_void> {
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    let invalid = -1isize as *mut std::ffi::c_void;

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is null-terminated UTF-16. `dw_desired_access = 0` performs metadata-only queries.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == invalid {
        None
    } else {
        Some(handle)
    }
}

/// Queries the physical disk number(s) backing a fixed drive letter (e.g. `\\.\C:`)
/// via `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (`0x0056_0000`).
#[cfg(windows)]
fn query_volume_disk_numbers(letter: u8) -> Option<Vec<u32>> {
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const ERROR_MORE_DATA: u32 = 234;
    const HEADER_SIZE: usize = 8; // DWORD NumberOfDiskExtents + 4 bytes padding for LARGE_INTEGER alignment
    const EXTENT_SIZE: usize = 24; // DWORD DiskNumber + 4 pad + i64 StartingOffset + i64 ExtentLength

    let device_path = format!("\\\\.\\{}:", letter as char);
    let handle = open_device_metadata_handle(&device_path)?;

    let mut buf = vec![0u64; 128]; // 1024 bytes, 8-byte aligned
    let mut bytes_returned: u32 = 0;

    // SAFETY: `handle` is valid, `buf` is 8-byte aligned and writable for `buf.len() * 8` bytes.
    let mut ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            (buf.len() * 8) as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };

    if ok == 0 && unsafe { GetLastError() } == ERROR_MORE_DATA {
        let first_word = (buf[0] & 0xFFFF_FFFF) as usize;
        let needed_bytes = HEADER_SIZE.saturating_add(first_word.saturating_mul(EXTENT_SIZE)).min(65_536);
        let needed_u64s = needed_bytes.div_ceil(8).max(128);
        buf.resize(needed_u64s, 0);
        bytes_returned = 0;
        // SAFETY: `buf` is resized and 8-byte aligned.
        ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                std::ptr::null(),
                0,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                (buf.len() * 8) as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };
    }

    // SAFETY: Always close the handle returned by `CreateFileW`.
    unsafe {
        CloseHandle(handle);
    }

    if ok == 0 {
        return None;
    }

    let returned = bytes_returned as usize;
    if returned < HEADER_SIZE {
        return None;
    }

    // SAFETY: `buf` is alive for `returned` bytes within `buf.len() * 8`.
    let bytes = unsafe {
        std::slice::from_raw_parts(buf.as_ptr() as *const u8, returned.min(buf.len() * 8))
    };
    let num_extents = u32::from_ne_bytes(bytes[0..4].try_into().ok()?) as usize;
    let mut disks = Vec::new();
    for i in 0..num_extents {
        let offset = HEADER_SIZE + i * EXTENT_SIZE;
        if offset + 4 > bytes.len() {
            break;
        }
        let disk_num = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().ok()?);
        disks.push(disk_num);
    }
    Some(disks)
}

/// Queries a physical drive's serial number (`\\.\PhysicalDrive{N}`)
/// via `IOCTL_STORAGE_QUERY_PROPERTY` (`0x002D_1400`, `StorageDeviceProperty`).
#[cfg(windows)]
fn query_physical_drive_serial(disk_number: u32) -> Option<String> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_PROPERTY: u32 = 0;
    const PROPERTY_STANDARD_QUERY: u32 = 0;
    const SERIAL_OFFSET_POS: usize = 24;

    #[repr(C)]
    struct StoragePropertyQuery {
        property_id: u32,
        query_type: u32,
        additional_parameters: [u8; 4],
    }

    let path = format!("\\\\.\\PhysicalDrive{disk_number}");
    let handle = open_device_metadata_handle(&path)?;

    let query = StoragePropertyQuery {
        property_id: STORAGE_DEVICE_PROPERTY,
        query_type: PROPERTY_STANDARD_QUERY,
        additional_parameters: [0; 4],
    };
    let mut out_buf = vec![0u8; 4096];
    let mut bytes_returned: u32 = 0;

    // SAFETY: `handle` is valid, `query` is initialized `#[repr(C)]`, `out_buf` is writable.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&query as *const StoragePropertyQuery) as *const std::ffi::c_void,
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            out_buf.as_mut_ptr() as *mut std::ffi::c_void,
            out_buf.len() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };

    // SAFETY: Always close the handle returned by `CreateFileW`.
    unsafe {
        CloseHandle(handle);
    }

    if ok == 0 {
        return None;
    }

    let len = (bytes_returned as usize).min(out_buf.len());
    if len < SERIAL_OFFSET_POS + 4 {
        return None;
    }

    let serial_offset = u32::from_ne_bytes(
        out_buf[SERIAL_OFFSET_POS..SERIAL_OFFSET_POS + 4]
            .try_into()
            .ok()?,
    ) as usize;
    if serial_offset == 0 || serial_offset >= len {
        return None;
    }

    let slice = &out_buf[serial_offset..len];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let serial = String::from_utf8_lossy(&slice[..end]).trim().to_string();
    if serial.is_empty() {
        None
    } else {
        Some(serial)
    }
}

/// Builds a map from normalized fixed-volume NT prefixes (e.g. `\Device\HarddiskVolume3`)
/// to `smartctl` `DriveInfo.id` (or `"multiple"` if the volume spans multiple physical disks).
///
/// Volumes whose physical disk does not match any entry in `drives` are left unmapped.
#[cfg(windows)]
pub fn build_volume_to_drive_map(drives: &[DriveInfo]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if drives.is_empty() {
        return map;
    }

    let mut dos_buf = vec![0u16; 1024];
    let mut serial_cache: HashMap<u32, Option<String>> = HashMap::new();

    for letter in b'A'..=b'Z' {
        if !is_fixed_drive_letter(letter) {
            continue;
        }
        let drive_label = format!("{}:", letter as char);
        let Some(nt_volume) = query_dos_device_path(&drive_label, &mut dos_buf) else {
            continue;
        };
        let Some(disks) = query_volume_disk_numbers(letter) else {
            logger::log_warn(&format!(
                "Could not query disk extents for fixed volume {drive_label} ({nt_volume})"
            ));
            continue;
        };

        let unique_disks: HashSet<u32> = disks.into_iter().collect();
        if unique_disks.is_empty() {
            continue;
        }

        if unique_disks.len() > 1 {
            logger::log_info(&format!(
                "Mapped multi-disk volume {drive_label} ({nt_volume}) -> 'multiple' (disks: {unique_disks:?})"
            ));
            map.insert(nt_volume, String::from("multiple"));
            continue;
        }

        let Some(&disk_num) = unique_disks.iter().next() else {
            continue;
        };
        let serial_opt = serial_cache
            .entry(disk_num)
            .or_insert_with(|| query_physical_drive_serial(disk_num));

        if let Some(serial) = serial_opt.as_deref()
            && let Some(drive_id) = match_serial_to_drive_id(serial, drives)
        {
            logger::log_info(&format!(
                "Mapped fixed volume {drive_label} ({nt_volume}) -> PhysicalDrive{disk_num} -> drive '{drive_id}'"
            ));
            map.insert(nt_volume, drive_id);
        } else {
            logger::log_warn(&format!(
                "Unmapped fixed volume {drive_label} ({nt_volume}) on PhysicalDrive{disk_num} (serial: {:?})",
                serial_opt
            ));
        }
    }

    map
}

#[cfg(not(windows))]
pub fn build_volume_to_drive_map(_drives: &[DriveInfo]) -> HashMap<String, String> {
    HashMap::new()
}

/// Lazily caches `PID -> executable_name` mappings using Win32 `QueryFullProcessImageNameW`.
struct ProcessNameCache {
    entries: HashMap<u32, (String, Instant)>,
}

impl ProcessNameCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn resolve(&mut self, pid: u32) -> String {
        if pid == 0 {
            return String::from("Idle");
        }
        if pid == 4 {
            return String::from("System");
        }

        let now = Instant::now();
        if let Some((name, seen_at)) = self.entries.get(&pid)
            && now.duration_since(*seen_at) < PROCESS_CACHE_TTL
        {
            return name.clone();
        }

        let name = query_process_image_name(pid).unwrap_or_else(|| format!("pid:{pid}"));

        if self.entries.len() >= MAX_PROCESS_CACHE {
            self.entries.clear();
        }
        self.entries.insert(pid, (name.clone(), now));
        name
    }
}

#[cfg(windows)]
fn query_process_image_name(pid: u32) -> Option<String> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    // SAFETY: Standard Win32 query handle opened with minimal read-only permission.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut buf = vec![0u16; 512];
    let mut size = buf.len() as u32;
    // SAFETY: `handle` is valid and non-null, `buf` is writable for `size` UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) };
    // SAFETY: Always close the handle returned by `OpenProcess`.
    unsafe {
        CloseHandle(handle);
    }

    if ok == 0 || size == 0 {
        return None;
    }

    let full = String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())]);
    let exe = full.rsplit('\\').next().unwrap_or(&full);
    if exe.is_empty() {
        None
    } else {
        Some(exe.to_string())
    }
}

#[cfg(not(windows))]
fn query_process_image_name(_pid: u32) -> Option<String> {
    None
}

/// Shared in-memory aggregator updated by the ETW callback thread and drained by `flush_to_db`.
pub type WindowCulprits = (Option<(String, u64)>, Option<(String, u64)>);
type FlushedBatch = (
    HashMap<(String, i64), Vec<(String, u64)>>,
    HashMap<(String, NaiveDate), Vec<(String, u64)>>,
);

#[derive(Debug, Clone)]
struct HandleEntry {
    volume_prefix: String,
    folder_path: String,
    drive_id: Option<String>,
    is_system_file: bool,
}

struct EtwAggregator {
    volume_map: HashMap<String, String>,
    fixed_volumes: HashSet<String>,
    vol_to_drive: HashMap<String, String>,
    /// `FileObject` pointer -> filtered local fixed-volume handle entry.
    file_objects: HashMap<u64, HandleEntry>,
    /// `FileKey` pointer -> filtered local fixed-volume handle entry.
    file_keys: HashMap<u64, HandleEntry>,
    /// Pending hourly process writes: `(drive_id, hour_ts_utc, process_name) -> bytes`.
    pending_process_writes: HashMap<(String, i64, String), u64>,
    /// Pending daily folder writes: `(drive_id, local_day, folder_path) -> bytes`.
    pending_folder_writes: HashMap<(String, NaiveDate, String), u64>,
    /// Cumulative bytes written per `(pid, drive_id)` for live accuracy verification.
    pid_drive_bytes: HashMap<(u32, String), u64>,
    /// Recent window counters for spike alert culprit attribution.
    window_process_writes: HashMap<String, u64>,
    window_folder_writes: HashMap<String, u64>,
    /// Last flushed window snapshot so alert checks right after a flush still see culprits.
    last_window_culprits: WindowCulprits,
    process_cache: ProcessNameCache,
}

impl EtwAggregator {
    fn new(
        volume_map: HashMap<String, String>,
        fixed_volumes: HashSet<String>,
        vol_to_drive: HashMap<String, String>,
    ) -> Self {
        Self {
            volume_map,
            fixed_volumes,
            vol_to_drive,
            file_objects: HashMap::new(),
            file_keys: HashMap::new(),
            pending_process_writes: HashMap::new(),
            pending_folder_writes: HashMap::new(),
            pid_drive_bytes: HashMap::new(),
            window_process_writes: HashMap::new(),
            window_folder_writes: HashMap::new(),
            last_window_culprits: (None, None),
            process_cache: ProcessNameCache::new(),
        }
    }

    fn update_mapping(
        &mut self,
        volume_map: HashMap<String, String>,
        fixed_volumes: HashSet<String>,
        vol_to_drive: HashMap<String, String>,
    ) {
        self.volume_map = volume_map;
        self.fixed_volumes = fixed_volumes;
        self.vol_to_drive = vol_to_drive;

        let fixed = &self.fixed_volumes;
        let v2d = &self.vol_to_drive;
        self.file_objects.retain(|_, entry| {
            if !is_local_fixed_volume_path(&entry.volume_prefix, fixed) {
                return false;
            }
            entry.drive_id = map_device_path_to_drive(&entry.volume_prefix, v2d);
            true
        });
        self.file_keys.retain(|_, entry| {
            if !is_local_fixed_volume_path(&entry.volume_prefix, fixed) {
                return false;
            }
            entry.drive_id = map_device_path_to_drive(&entry.volume_prefix, v2d);
            true
        });
    }

    fn record_path_mapping(&mut self, file_object: u64, file_key: u64, raw_path: &str) {
        if raw_path.is_empty() {
            return;
        }
        if !is_local_fixed_volume_path(raw_path, &self.fixed_volumes) {
            self.remove_file_object(file_object);
            self.remove_file_key(file_key);
            return;
        }

        let trimmed = raw_path.trim().replace('/', "\\");
        let Some(volume_prefix) = extract_harddisk_volume_prefix(&trimmed).map(str::to_string)
        else {
            return;
        };
        let entry = HandleEntry {
            drive_id: map_device_path_to_drive(&volume_prefix, &self.vol_to_drive),
            folder_path: normalize_device_path(raw_path, &self.volume_map),
            is_system_file: is_system_backing_file(raw_path),
            volume_prefix,
        };

        if file_object != 0 {
            if self.file_objects.len() >= MAX_FILE_HANDLE_CACHE {
                self.file_objects.clear();
            }
            self.file_objects.insert(file_object, entry.clone());
        }
        if file_key != 0 {
            if self.file_keys.len() >= MAX_FILE_HANDLE_CACHE {
                self.file_keys.clear();
            }
            self.file_keys.insert(file_key, entry);
        }
    }

    fn remove_file_object(&mut self, file_object: u64) {
        if file_object != 0 {
            self.file_objects.remove(&file_object);
        }
    }

    fn remove_file_key(&mut self, file_key: u64) {
        if file_key != 0 {
            self.file_keys.remove(&file_key);
        }
    }

    fn record_write(&mut self, pid: u32, file_object: u64, file_key: u64, bytes: u64) {
        if bytes == 0 {
            return;
        }

        // Strict disk-only filtering: require a handle mapped to a local fixed volume.
        let Some(entry) = self
            .file_objects
            .get(&file_object)
            .or_else(|| self.file_keys.get(&file_key))
            .cloned()
        else {
            return;
        };

        let Some(drive_id) = entry.drive_id else {
            return;
        };

        let resolved_proc = self.process_cache.resolve(pid);
        let proc_name = if entry.is_system_file {
            classify_process_name("pagefile.sys", resolved_proc)
        } else {
            resolved_proc
        };

        let now_utc = Utc::now();
        let hour_ts = now_utc.timestamp().div_euclid(3600) * 3600;
        let local_day = now_utc.with_timezone(&Local).date_naive();

        let pid_counter = self
            .pid_drive_bytes
            .entry((pid, drive_id.clone()))
            .or_insert(0);
        *pid_counter = pid_counter.saturating_add(bytes);

        let proc_counter = self
            .pending_process_writes
            .entry((drive_id.clone(), hour_ts, proc_name.clone()))
            .or_insert(0);
        *proc_counter = proc_counter.saturating_add(bytes);

        let win_proc = self.window_process_writes.entry(proc_name).or_insert(0);
        *win_proc = win_proc.saturating_add(bytes);

        let folder_counter = self
            .pending_folder_writes
            .entry((drive_id, local_day, entry.folder_path.clone()))
            .or_insert(0);
        *folder_counter = folder_counter.saturating_add(bytes);

        let win_folder = self
            .window_folder_writes
            .entry(entry.folder_path)
            .or_insert(0);
        *win_folder = win_folder.saturating_add(bytes);
    }

    fn drain_for_flush(&mut self) -> FlushedBatch {
        let mut by_drive_hour: HashMap<(String, i64), Vec<(String, u64)>> = HashMap::new();
        for ((drive_id, hour_ts, proc_name), bytes) in self.pending_process_writes.drain() {
            if bytes > 0 {
                by_drive_hour
                    .entry((drive_id, hour_ts))
                    .or_default()
                    .push((proc_name, bytes));
            }
        }

        let mut by_drive_day: HashMap<(String, NaiveDate), Vec<(String, u64)>> = HashMap::new();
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

        stop_stale_session();

        let volume_map = build_volume_map();
        let fixed_volumes = build_fixed_volume_set();
        let vol_to_drive = build_volume_to_drive_map(drives);
        let aggregator = Arc::new(Mutex::new(EtwAggregator::new(
            volume_map,
            fixed_volumes,
            vol_to_drive,
        )));
        let active = Arc::new(AtomicBool::new(false));

        let agg_cb = Arc::clone(&aggregator);
        let provider = Provider::by_guid(KERNEL_FILE_PROVIDER_GUID)
            .any(KERNEL_FILE_KEYWORDS)
            .add_callback(move |record: &EventRecord, schema_locator: &SchemaLocator| {
                let event_id = record.event_id();
                match event_id {
                    EVENT_WRITE
                    | EVENT_CREATE
                    | EVENT_CREATE_NEW_FILE
                    | EVENT_NAME_CREATE
                    | EVENT_NAME_DELETE
                    | EVENT_CLOSE
                    | EVENT_FILE_RUNDOWN => {}
                    _ => return,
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
                        if io_size == 0 {
                            return;
                        }
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let pid = record.process_id();
                        if let Ok(mut guard) = agg_cb.lock() {
                            guard.record_write(pid, file_object, file_key, io_size);
                        }
                    }
                    EVENT_CREATE | EVENT_CREATE_NEW_FILE => {
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let path: String = parser
                            .try_parse("OpenPath")
                            .or_else(|_| parser.try_parse("FileName"))
                            .unwrap_or_default();
                        if !path.is_empty()
                            && let Ok(mut guard) = agg_cb.lock()
                        {
                            guard.record_path_mapping(file_object, file_key, &path);
                        }
                    }
                    EVENT_NAME_CREATE | EVENT_FILE_RUNDOWN => {
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let path: String = parser.try_parse("FileName").unwrap_or_default();
                        if !path.is_empty()
                            && let Ok(mut guard) = agg_cb.lock()
                        {
                            guard.record_path_mapping(0, file_key, &path);
                        }
                    }
                    EVENT_NAME_DELETE => {
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        if let Ok(mut guard) = agg_cb.lock() {
                            guard.remove_file_key(file_key);
                        }
                    }
                    EVENT_CLOSE => {
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        if let Ok(mut guard) = agg_cb.lock() {
                            guard.remove_file_object(file_object);
                        }
                    }
                    _ => {}
                }
            })
            .build();

        let trace = UserTrace::new()
            .named(String::from(ETW_SESSION_NAME))
            .enable(provider)
            .start_and_process()
            .map_err(|e| {
                let msg = format_etw_start_error(&e);
                logger::log_error(&msg);
                anyhow::anyhow!("{msg}")
            })?;

        active.store(true, Ordering::SeqCst);
        logger::log_info(&format!(
            "Started ETW session '{ETW_SESSION_NAME}' for Microsoft-Windows-Kernel-File ({KERNEL_FILE_PROVIDER_GUID})"
        ));

        Ok(Self {
            aggregator,
            active,
            trace: Some(trace),
            _worker: None,
        })
    }

    #[cfg(not(windows))]
    pub fn start_with_drives(_drives: &[DriveInfo]) -> Result<Self> {
        anyhow::bail!("ETW tracking is only supported on Windows")
    }

    /// Rebuilds the local fixed-volume and physical-disk serial mapping when drives change.
    pub fn update_drive_mapping(&self, drives: &[DriveInfo]) {
        let volume_map = build_volume_map();
        let fixed_volumes = build_fixed_volume_set();
        let vol_to_drive = build_volume_to_drive_map(drives);
        if let Ok(mut guard) = self.aggregator.lock() {
            guard.update_mapping(volume_map, fixed_volumes, vol_to_drive);
        }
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
        let (by_drive_hour, by_drive_day) = {
            let mut guard = self
                .aggregator
                .lock()
                .map_err(|_| anyhow::anyhow!("ETW aggregator mutex poisoned"))?;
            guard.drain_for_flush()
        };

        for ((drive_id, hour_ts), entries) in by_drive_hour {
            if !entries.is_empty() {
                crate::db::upsert_process_writes_hourly(
                    conn,
                    Some(&drive_id),
                    hour_ts,
                    "etw",
                    &entries,
                )?;
            }
        }

        for ((drive_id, day), entries) in by_drive_day {
            let top = top_n_folders(&entries, MAX_FOLDERS_PER_DAY);
            if !top.is_empty() {
                crate::db::upsert_folder_writes_daily_for_drive(
                    conn,
                    Some(&drive_id),
                    day,
                    &top,
                    MAX_FOLDERS_PER_DAY,
                )?;
            }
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
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const std::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn DeviceIoControl(
        h_device: *mut std::ffi::c_void,
        dw_io_control_code: u32,
        lp_in_buffer: *const std::ffi::c_void,
        n_in_buffer_size: u32,
        lp_out_buffer: *mut std::ffi::c_void,
        n_out_buffer_size: u32,
        lp_bytes_returned: *mut u32,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn GetLastError() -> u32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32)
        -> *mut std::ffi::c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut std::ffi::c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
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
