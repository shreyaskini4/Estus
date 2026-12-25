//! Accurate per-process and per-folder logical write attribution via ETW.
//!
//! Uses the `Microsoft-Windows-Kernel-File` provider (`{EDD08927-9CC4-4E65-B970-C2560FB5C289}`)
//! to capture file Write events (Event ID 16; note that Event ID 15 is Read) and correlates
//! kernel `FileObject` / `FileKey` handles with normalized folder paths from NameCreate/Create/
//! CreateNewFile/FileRundown events.
//!
//! All aggregation happens strictly in memory and is flushed periodically (every 30–60 seconds)
//! to SQLite via [`EtwTracker::flush_to_db`]. Never writes per-event to disk.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{Local, NaiveDate, Utc};
use rusqlite::Connection;

use crate::logger;
use crate::process_util::create_no_window_command;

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

/// Builds a map from NT device paths (e.g. `\Device\HarddiskVolume3`) to DOS drive roots (`C:\`)
/// using Win32 `QueryDosDeviceW`.
#[cfg(windows)]
pub fn build_volume_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut buf = vec![0u16; 1024];

    for letter in b'A'..=b'Z' {
        let drive_label = format!("{}:", letter as char);
        let wide_name: Vec<u16> = drive_label.encode_utf16().chain(std::iter::once(0)).collect();

        // SAFETY: `wide_name` is null-terminated UTF-16 and `buf` has valid writable length `buf.len()`.
        let len = unsafe {
            QueryDosDeviceW(
                wide_name.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if len == 0 {
            continue;
        }

        // `QueryDosDeviceW` returns a multi-string; the first null-terminated entry is the primary target.
        let slice = &buf[..(len as usize).min(buf.len())];
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let target = String::from_utf16_lossy(&slice[..end]);
        if !target.is_empty() {
            map.insert(target, format!("{}\\", drive_label));
        }
    }

    map
}

#[cfg(not(windows))]
pub fn build_volume_map() -> HashMap<String, String> {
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
    HashMap<i64, Vec<(String, u64)>>,
    HashMap<NaiveDate, Vec<(String, u64)>>,
);

struct EtwAggregator {
    volume_map: HashMap<String, String>,
    /// `FileObject` pointer -> normalized folder path.
    file_objects: HashMap<u64, String>,
    /// `FileKey` pointer -> normalized folder path.
    file_keys: HashMap<u64, String>,
    /// Pending hourly process writes: `(hour_ts_utc, process_name) -> bytes`.
    pending_process_writes: HashMap<(i64, String), u64>,
    /// Pending daily folder writes: `(local_day, folder_path) -> bytes`.
    pending_folder_writes: HashMap<(NaiveDate, String), u64>,
    /// Recent window counters for spike alert culprit attribution.
    window_process_writes: HashMap<String, u64>,
    window_folder_writes: HashMap<String, u64>,
    /// Last flushed window snapshot so alert checks right after a flush still see culprits.
    last_window_culprits: WindowCulprits,
    process_cache: ProcessNameCache,
}

impl EtwAggregator {
    fn new(volume_map: HashMap<String, String>) -> Self {
        Self {
            volume_map,
            file_objects: HashMap::new(),
            file_keys: HashMap::new(),
            pending_process_writes: HashMap::new(),
            pending_folder_writes: HashMap::new(),
            window_process_writes: HashMap::new(),
            window_folder_writes: HashMap::new(),
            last_window_culprits: (None, None),
            process_cache: ProcessNameCache::new(),
        }
    }

    fn record_path_mapping(&mut self, file_object: u64, file_key: u64, raw_path: &str) {
        if raw_path.is_empty() {
            return;
        }
        let normalized = normalize_device_path(raw_path, &self.volume_map);

        if file_object != 0 {
            if self.file_objects.len() >= MAX_FILE_HANDLE_CACHE {
                self.file_objects.clear();
            }
            self.file_objects.insert(file_object, normalized.clone());
        }
        if file_key != 0 {
            if self.file_keys.len() >= MAX_FILE_HANDLE_CACHE {
                self.file_keys.clear();
            }
            self.file_keys.insert(file_key, normalized);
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

        let proc_name = self.process_cache.resolve(pid);
        let now_utc = Utc::now();
        let hour_ts = now_utc.timestamp().div_euclid(3600) * 3600;
        let local_day = now_utc.with_timezone(&Local).date_naive();

        *self
            .pending_process_writes
            .entry((hour_ts, proc_name.clone()))
            .or_insert(0) = self
            .pending_process_writes
            .get(&(hour_ts, proc_name.clone()))
            .copied()
            .unwrap_or(0)
            .saturating_add(bytes);

        *self.window_process_writes.entry(proc_name).or_insert(0) += bytes;

        let folder = self
            .file_objects
            .get(&file_object)
            .or_else(|| self.file_keys.get(&file_key))
            .cloned();

        if let Some(folder_path) = folder {
            *self
                .pending_folder_writes
                .entry((local_day, folder_path.clone()))
                .or_insert(0) = self
                .pending_folder_writes
                .get(&(local_day, folder_path.clone()))
                .copied()
                .unwrap_or(0)
                .saturating_add(bytes);

            *self.window_folder_writes.entry(folder_path).or_insert(0) += bytes;
        }
    }

    fn drain_for_flush(&mut self) -> FlushedBatch {
        let mut by_hour: HashMap<i64, Vec<(String, u64)>> = HashMap::new();
        for ((hour_ts, proc_name), bytes) in self.pending_process_writes.drain() {
            if bytes > 0 {
                by_hour.entry(hour_ts).or_default().push((proc_name, bytes));
            }
        }

        let mut by_day: HashMap<NaiveDate, Vec<(String, u64)>> = HashMap::new();
        for ((day, folder), bytes) in self.pending_folder_writes.drain() {
            if bytes > 0 {
                by_day.entry(day).or_default().push((folder, bytes));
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

        (by_hour, by_day)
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
    /// Stops any stale session and starts a new real-time ETW trace on a background thread.
    #[cfg(windows)]
    pub fn start() -> Result<Self> {
        use ferrisetw::parser::Parser;
        use ferrisetw::provider::Provider;
        use ferrisetw::schema_locator::SchemaLocator;
        use ferrisetw::trace::UserTrace;
        use ferrisetw::EventRecord;

        stop_stale_session();

        let volume_map = build_volume_map();
        let aggregator = Arc::new(Mutex::new(EtwAggregator::new(volume_map)));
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
                        let io_size: u32 = parser.try_parse("IoSize").unwrap_or(0);
                        if io_size == 0 {
                            return;
                        }
                        let file_object: u64 = parser.try_parse("FileObject").unwrap_or(0);
                        let file_key: u64 = parser.try_parse("FileKey").unwrap_or(0);
                        let pid = record.process_id();
                        if let Ok(mut guard) = agg_cb.lock() {
                            guard.record_write(pid, file_object, file_key, io_size as u64);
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
            .map_err(|e| anyhow::anyhow!("Failed to start ETW session '{ETW_SESSION_NAME}': {e:?}"))?;

        active.store(true, Ordering::SeqCst);
        logger::log_info(&format!(
            "Started ETW session '{ETW_SESSION_NAME}' for Microsoft-Windows-Kernel-File"
        ));

        Ok(Self {
            aggregator,
            active,
            trace: Some(trace),
            _worker: None,
        })
    }

    #[cfg(not(windows))]
    pub fn start() -> Result<Self> {
        anyhow::bail!("ETW tracking is only supported on Windows")
    }

    /// Returns `true` if the ETW trace session is currently active.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Flushes all aggregated hourly process writes and daily folder writes to SQLite.
    ///
    /// Releases the aggregator mutex before performing any database writes.
    pub fn flush_to_db(&self, conn: &Connection) -> Result<()> {
        let (by_hour, by_day) = {
            let mut guard = self
                .aggregator
                .lock()
                .map_err(|_| anyhow::anyhow!("ETW aggregator mutex poisoned"))?;
            guard.drain_for_flush()
        };

        for (hour_ts, entries) in by_hour {
            if !entries.is_empty() {
                crate::db::upsert_process_writes_hourly(conn, None, hour_ts, "etw", &entries)?;
            }
        }

        for (day, entries) in by_day {
            let top = top_n_folders(&entries, MAX_FOLDERS_PER_DAY);
            if !top.is_empty() {
                crate::db::upsert_folder_writes_daily(conn, day, &top, MAX_FOLDERS_PER_DAY)?;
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
}
