//! Thread-safe atomic counters and stall detection for the ETW write-attribution pipeline.
//!
//! Hot-path counters use `Ordering::Relaxed` atomics so ETW callbacks incur minimal overhead,
//! with a bounded `(provider, event_id)` breakdown map capped at [`MAX_PROVIDER_EVENT_KEYS`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use chrono::Utc;

/// Maximum number of distinct `(provider, event_id)` keys retained in memory.
pub const MAX_PROVIDER_EVENT_KEYS: usize = 128;

/// Minimum 5-minute SMART write delta (1 GB) required before flagging ETW as stalled.
pub const STALL_MIN_SMART_DELTA_BYTES: u64 = 1_000_000_000;

/// Duration (5 minutes) with zero attributed writes before ETW can be flagged as stalled.
pub const STALL_WINDOW_SECS: i64 = 300;

/// Exact callout text shown above the process table when ETW appears stalled.
pub const STALL_CALLOUT_MESSAGE: &str =
    "ETW is running but no write events are being attributed. See Diagnostics.";

/// Immutable point-in-time snapshot of all ETW pipeline counters and health flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EtwDiagSnapshot {
    pub kernel_file_events: u64,
    pub kernel_disk_events: u64,
    pub kernel_process_events: u64,
    pub provider_event_counts: Vec<(String, u16, u64)>,
    pub write_events_seen: u64,
    pub write_events_resolved_name: u64,
    pub dropped_unresolved_name: u64,
    pub dropped_non_local_path: u64,
    pub dropped_unmapped_volume: u64,
    pub dropped_unknown_process: u64,
    pub dropped_zero_bytes: u64,
    pub buffers_lost: u64,
    pub events_lost: u64,
    pub rows_flushed: u64,
    pub rows_flushed_null_drive: u64,
    pub file_cache_size: u64,
    pub pending_unresolved_writes: u64,
    pub disk_write_events_seen: u64,
    pub disk_write_bytes: u64,
    pub is_elevated: bool,
    pub session_active_in_logman: bool,
    pub last_rundown_ts: i64,
    pub last_error: Option<String>,
}

static KERNEL_FILE_EVENTS: AtomicU64 = AtomicU64::new(0);
static KERNEL_DISK_EVENTS: AtomicU64 = AtomicU64::new(0);
static KERNEL_PROCESS_EVENTS: AtomicU64 = AtomicU64::new(0);
static WRITE_EVENTS_SEEN: AtomicU64 = AtomicU64::new(0);
static WRITE_EVENTS_RESOLVED_NAME: AtomicU64 = AtomicU64::new(0);
static DROPPED_UNRESOLVED_NAME: AtomicU64 = AtomicU64::new(0);
static DROPPED_NON_LOCAL_PATH: AtomicU64 = AtomicU64::new(0);
static DROPPED_UNMAPPED_VOLUME: AtomicU64 = AtomicU64::new(0);
static DROPPED_UNKNOWN_PROCESS: AtomicU64 = AtomicU64::new(0);
static DROPPED_ZERO_BYTES: AtomicU64 = AtomicU64::new(0);
static BUFFERS_LOST: AtomicU64 = AtomicU64::new(0);
static EVENTS_LOST: AtomicU64 = AtomicU64::new(0);
static ROWS_FLUSHED: AtomicU64 = AtomicU64::new(0);
static ROWS_FLUSHED_NULL_DRIVE: AtomicU64 = AtomicU64::new(0);
static FILE_CACHE_SIZE: AtomicU64 = AtomicU64::new(0);
static PENDING_UNRESOLVED_WRITES: AtomicU64 = AtomicU64::new(0);
static DISK_WRITE_EVENTS_SEEN: AtomicU64 = AtomicU64::new(0);
static DISK_WRITE_BYTES: AtomicU64 = AtomicU64::new(0);
static IS_ELEVATED: AtomicBool = AtomicBool::new(false);
static SESSION_ACTIVE_IN_LOGMAN: AtomicBool = AtomicBool::new(false);
static LAST_RUNDOWN_TS: AtomicI64 = AtomicI64::new(0);
static LAST_MEASURED_WRITE_TS: AtomicI64 = AtomicI64::new(0);

static PROVIDER_EVENT_COUNTS: LazyLock<Mutex<HashMap<(String, u16), u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST_ERROR: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// Records one incoming ETW event for `provider` and `event_id`.
///
/// Updates the matching provider total and the bounded per-`(provider, event_id)` map
/// (capped at [`MAX_PROVIDER_EVENT_KEYS`] distinct keys).
pub fn record_event(provider: &str, event_id: u16) {
    if provider.eq_ignore_ascii_case("Kernel-File")
        || provider.eq_ignore_ascii_case("Microsoft-Windows-Kernel-File")
    {
        KERNEL_FILE_EVENTS.fetch_add(1, Ordering::Relaxed);
    } else if provider.eq_ignore_ascii_case("Kernel-Disk")
        || provider.eq_ignore_ascii_case("Microsoft-Windows-Kernel-Disk")
    {
        KERNEL_DISK_EVENTS.fetch_add(1, Ordering::Relaxed);
    } else if provider.eq_ignore_ascii_case("Kernel-Process")
        || provider.eq_ignore_ascii_case("Microsoft-Windows-Kernel-Process")
    {
        KERNEL_PROCESS_EVENTS.fetch_add(1, Ordering::Relaxed);
    }

    let mut map = PROVIDER_EVENT_COUNTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some((_, count)) = map
        .iter_mut()
        .find(|((p, id), _)| *id == event_id && p.as_str() == provider)
    {
        *count = count.saturating_add(1);
    } else if map.len() < MAX_PROVIDER_EVENT_KEYS {
        map.insert((provider.to_string(), event_id), 1);
    }
}

/// Increments the count of file write events received from ETW.
pub fn record_write_seen() {
    WRITE_EVENTS_SEEN.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of write events whose handle resolved to a cached path.
pub fn record_write_resolved() {
    WRITE_EVENTS_RESOLVED_NAME.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of writes dropped because no file path was resolved.
pub fn record_drop_unresolved_name() {
    DROPPED_UNRESOLVED_NAME.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of path mappings/writes dropped as non-local or excluded devices.
pub fn record_drop_non_local_path() {
    DROPPED_NON_LOCAL_PATH.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of writes dropped because their volume did not map to a drive ID.
pub fn record_drop_unmapped_volume() {
    DROPPED_UNMAPPED_VOLUME.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of writes dropped because the owning process could not be identified.
pub fn record_drop_unknown_process() {
    DROPPED_UNKNOWN_PROCESS.fetch_add(1, Ordering::Relaxed);
}

/// Increments the count of write events dropped due to a zero-byte transfer size.
pub fn record_drop_zero_bytes() {
    DROPPED_ZERO_BYTES.fetch_add(1, Ordering::Relaxed);
}

/// Records a kernel disk write event and adds `bytes` to the cumulative disk write byte counter.
pub fn record_disk_write(bytes: u64) {
    DISK_WRITE_EVENTS_SEEN.fetch_add(1, Ordering::Relaxed);
    DISK_WRITE_BYTES.fetch_add(bytes, Ordering::Relaxed);
}

/// Adds flushed DB row counts (`total` and rows with a null `drive_id`).
pub fn record_rows_flushed(total: u64, null_drive: u64) {
    ROWS_FLUSHED.fetch_add(total, Ordering::Relaxed);
    ROWS_FLUSHED_NULL_DRIVE.fetch_add(null_drive, Ordering::Relaxed);
}

/// Updates the session loss counters reported by ETW trace properties.
pub fn set_session_losses(events_lost: u64, buffers_lost: u64) {
    EVENTS_LOST.store(events_lost, Ordering::Relaxed);
    BUFFERS_LOST.store(buffers_lost, Ordering::Relaxed);
}

/// Updates the current handle cache size and pending unresolved write queue length.
pub fn set_cache_stats(file_cache_size: u64, pending_unresolved: u64) {
    FILE_CACHE_SIZE.store(file_cache_size, Ordering::Relaxed);
    PENDING_UNRESOLVED_WRITES.store(pending_unresolved, Ordering::Relaxed);
}

/// Records whether the current process is running elevated (Administrator).
pub fn set_elevated(elevated: bool) {
    IS_ELEVATED.store(elevated, Ordering::Relaxed);
}

/// Records whether the ETW session was observed active in `logman query -ets`.
pub fn set_logman_active(active: bool) {
    SESSION_ACTIVE_IN_LOGMAN.store(active, Ordering::Relaxed);
}

/// Records the Unix timestamp (seconds) of the most recent file rundown event.
pub fn set_last_rundown_ts(ts: i64) {
    LAST_RUNDOWN_TS.store(ts, Ordering::Relaxed);
}

/// Stores or clears the most recent ETW pipeline error message.
pub fn set_last_error(err: Option<String>) {
    let mut guard = LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner());
    *guard = err;
}

/// Updates the timestamp of the last attributed write whenever `bytes > 0`.
pub fn record_attributed_bytes(bytes: u64) {
    if bytes > 0 {
        LAST_MEASURED_WRITE_TS.store(Utc::now().timestamp(), Ordering::Relaxed);
    }
}

/// Returns seconds elapsed since the last attributed write, falling back to `start_ts`
/// if no write has been attributed yet in the current session.
pub fn seconds_since_last_attributed_write(now_ts: i64, start_ts: i64) -> i64 {
    let last_ts = LAST_MEASURED_WRITE_TS.load(Ordering::Relaxed);
    let baseline = if last_ts > 0 { last_ts } else { start_ts };
    now_ts.saturating_sub(baseline).max(0)
}

/// Returns `true` when ETW is running, zero bytes were attributed over the stall window,
/// and SMART physical writes exceeded [`STALL_MIN_SMART_DELTA_BYTES`].
pub fn is_etw_stalled(
    etw_running: bool,
    measured_bytes_5m: u64,
    smart_delta_bytes_5m: u64,
) -> bool {
    etw_running && measured_bytes_5m == 0 && smart_delta_bytes_5m > STALL_MIN_SMART_DELTA_BYTES
}

/// Captures a point-in-time snapshot of all ETW pipeline diagnostics.
pub fn snapshot() -> EtwDiagSnapshot {
    let mut provider_event_counts: Vec<(String, u16, u64)> = PROVIDER_EVENT_COUNTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|((provider, event_id), count)| (provider.clone(), *event_id, *count))
        .collect();
    provider_event_counts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let last_error = LAST_ERROR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    EtwDiagSnapshot {
        kernel_file_events: KERNEL_FILE_EVENTS.load(Ordering::Relaxed),
        kernel_disk_events: KERNEL_DISK_EVENTS.load(Ordering::Relaxed),
        kernel_process_events: KERNEL_PROCESS_EVENTS.load(Ordering::Relaxed),
        provider_event_counts,
        write_events_seen: WRITE_EVENTS_SEEN.load(Ordering::Relaxed),
        write_events_resolved_name: WRITE_EVENTS_RESOLVED_NAME.load(Ordering::Relaxed),
        dropped_unresolved_name: DROPPED_UNRESOLVED_NAME.load(Ordering::Relaxed),
        dropped_non_local_path: DROPPED_NON_LOCAL_PATH.load(Ordering::Relaxed),
        dropped_unmapped_volume: DROPPED_UNMAPPED_VOLUME.load(Ordering::Relaxed),
        dropped_unknown_process: DROPPED_UNKNOWN_PROCESS.load(Ordering::Relaxed),
        dropped_zero_bytes: DROPPED_ZERO_BYTES.load(Ordering::Relaxed),
        buffers_lost: BUFFERS_LOST.load(Ordering::Relaxed),
        events_lost: EVENTS_LOST.load(Ordering::Relaxed),
        rows_flushed: ROWS_FLUSHED.load(Ordering::Relaxed),
        rows_flushed_null_drive: ROWS_FLUSHED_NULL_DRIVE.load(Ordering::Relaxed),
        file_cache_size: FILE_CACHE_SIZE.load(Ordering::Relaxed),
        pending_unresolved_writes: PENDING_UNRESOLVED_WRITES.load(Ordering::Relaxed),
        disk_write_events_seen: DISK_WRITE_EVENTS_SEEN.load(Ordering::Relaxed),
        disk_write_bytes: DISK_WRITE_BYTES.load(Ordering::Relaxed),
        is_elevated: IS_ELEVATED.load(Ordering::Relaxed),
        session_active_in_logman: SESSION_ACTIVE_IN_LOGMAN.load(Ordering::Relaxed),
        last_rundown_ts: LAST_RUNDOWN_TS.load(Ordering::Relaxed),
        last_error,
    }
}

/// Formats a single-line diagnostic summary suitable for periodic logging.
pub fn format_summary_line(snap: &EtwDiagSnapshot) -> String {
    let err_clean = snap
        .last_error
        .as_deref()
        .map(|s| s.replace(['\r', '\n'], " "))
        .unwrap_or_else(|| String::from("none"));

    format!(
        "ETW diag: file_ev={} disk_ev={} proc_ev={} writes_seen={} writes_resolved={} \
         drop_unres={} drop_nonlocal={} drop_unmapped={} drop_proc={} drop_zero={} \
         disk_writes={} disk_bytes={} flushed={} flushed_null={} cache={} pending_unres={} \
         ev_lost={} buf_lost={} elevated={} logman={} last_rundown_ts={} err={}",
        snap.kernel_file_events,
        snap.kernel_disk_events,
        snap.kernel_process_events,
        snap.write_events_seen,
        snap.write_events_resolved_name,
        snap.dropped_unresolved_name,
        snap.dropped_non_local_path,
        snap.dropped_unmapped_volume,
        snap.dropped_unknown_process,
        snap.dropped_zero_bytes,
        snap.disk_write_events_seen,
        snap.disk_write_bytes,
        snap.rows_flushed,
        snap.rows_flushed_null_drive,
        snap.file_cache_size,
        snap.pending_unresolved_writes,
        snap.events_lost,
        snap.buffers_lost,
        snap.is_elevated,
        snap.session_active_in_logman,
        snap.last_rundown_ts,
        err_clean,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn reset_all_for_test() {
        KERNEL_FILE_EVENTS.store(0, Ordering::Relaxed);
        KERNEL_DISK_EVENTS.store(0, Ordering::Relaxed);
        KERNEL_PROCESS_EVENTS.store(0, Ordering::Relaxed);
        WRITE_EVENTS_SEEN.store(0, Ordering::Relaxed);
        WRITE_EVENTS_RESOLVED_NAME.store(0, Ordering::Relaxed);
        DROPPED_UNRESOLVED_NAME.store(0, Ordering::Relaxed);
        DROPPED_NON_LOCAL_PATH.store(0, Ordering::Relaxed);
        DROPPED_UNMAPPED_VOLUME.store(0, Ordering::Relaxed);
        DROPPED_UNKNOWN_PROCESS.store(0, Ordering::Relaxed);
        DROPPED_ZERO_BYTES.store(0, Ordering::Relaxed);
        BUFFERS_LOST.store(0, Ordering::Relaxed);
        EVENTS_LOST.store(0, Ordering::Relaxed);
        ROWS_FLUSHED.store(0, Ordering::Relaxed);
        ROWS_FLUSHED_NULL_DRIVE.store(0, Ordering::Relaxed);
        FILE_CACHE_SIZE.store(0, Ordering::Relaxed);
        PENDING_UNRESOLVED_WRITES.store(0, Ordering::Relaxed);
        DISK_WRITE_EVENTS_SEEN.store(0, Ordering::Relaxed);
        DISK_WRITE_BYTES.store(0, Ordering::Relaxed);
        IS_ELEVATED.store(false, Ordering::Relaxed);
        SESSION_ACTIVE_IN_LOGMAN.store(false, Ordering::Relaxed);
        LAST_RUNDOWN_TS.store(0, Ordering::Relaxed);
        LAST_MEASURED_WRITE_TS.store(0, Ordering::Relaxed);
        PROVIDER_EVENT_COUNTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[test]
    fn counters_and_provider_map_record_and_sort_accurately() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_all_for_test();

        record_event("Kernel-Process", 1);
        record_event("Kernel-File", 16);
        record_event("Kernel-File", 12);
        record_event("Kernel-File", 16);
        record_event("Kernel-Disk", 11);

        record_write_seen();
        record_write_seen();
        record_write_resolved();
        record_drop_unresolved_name();
        record_drop_non_local_path();
        record_drop_unmapped_volume();
        record_drop_unknown_process();
        record_drop_zero_bytes();
        record_disk_write(4096);
        record_disk_write(8192);
        record_rows_flushed(10, 2);
        set_session_losses(3, 1);
        set_cache_stats(42, 5);
        set_elevated(true);
        set_logman_active(true);
        set_last_rundown_ts(1_700_000_000);
        set_last_error(Some("sample err".to_string()));

        let snap = snapshot();
        assert_eq!(snap.kernel_file_events, 3);
        assert_eq!(snap.kernel_disk_events, 1);
        assert_eq!(snap.kernel_process_events, 1);
        assert_eq!(
            snap.provider_event_counts,
            vec![
                ("Kernel-Disk".to_string(), 11, 1),
                ("Kernel-File".to_string(), 12, 1),
                ("Kernel-File".to_string(), 16, 2),
                ("Kernel-Process".to_string(), 1, 1),
            ]
        );
        assert_eq!(snap.write_events_seen, 2);
        assert_eq!(snap.write_events_resolved_name, 1);
        assert_eq!(snap.dropped_unresolved_name, 1);
        assert_eq!(snap.dropped_non_local_path, 1);
        assert_eq!(snap.dropped_unmapped_volume, 1);
        assert_eq!(snap.dropped_unknown_process, 1);
        assert_eq!(snap.dropped_zero_bytes, 1);
        assert_eq!(snap.disk_write_events_seen, 2);
        assert_eq!(snap.disk_write_bytes, 12_288);
        assert_eq!(snap.rows_flushed, 10);
        assert_eq!(snap.rows_flushed_null_drive, 2);
        assert_eq!(snap.file_cache_size, 42);
        assert_eq!(snap.pending_unresolved_writes, 5);
        assert_eq!(snap.events_lost, 3);
        assert_eq!(snap.buffers_lost, 1);
        assert!(snap.is_elevated);
        assert!(snap.session_active_in_logman);
        assert_eq!(snap.last_rundown_ts, 1_700_000_000);
        assert_eq!(snap.last_error.as_deref(), Some("sample err"));
    }

    #[test]
    fn provider_event_map_is_bounded_at_128_keys() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_all_for_test();

        for id in 0..200u16 {
            record_event("Kernel-File", id);
        }
        // Incrementing an existing key still works after reaching cap.
        record_event("Kernel-File", 0);

        let snap = snapshot();
        assert_eq!(snap.kernel_file_events, 201);
        assert_eq!(snap.provider_event_counts.len(), MAX_PROVIDER_EVENT_KEYS);
        let first = snap
            .provider_event_counts
            .iter()
            .find(|(p, id, _)| p == "Kernel-File" && *id == 0)
            .unwrap();
        assert_eq!(first.2, 2);
    }

    #[test]
    fn format_summary_line_is_single_line_with_key_counts() {
        let snap = EtwDiagSnapshot {
            kernel_file_events: 100,
            kernel_disk_events: 20,
            kernel_process_events: 5,
            write_events_seen: 40,
            write_events_resolved_name: 35,
            dropped_unresolved_name: 3,
            dropped_non_local_path: 4,
            dropped_unmapped_volume: 1,
            dropped_unknown_process: 2,
            dropped_zero_bytes: 6,
            buffers_lost: 7,
            events_lost: 8,
            rows_flushed: 12,
            rows_flushed_null_drive: 1,
            file_cache_size: 256,
            pending_unresolved_writes: 9,
            disk_write_events_seen: 11,
            disk_write_bytes: 65_536,
            is_elevated: true,
            session_active_in_logman: true,
            last_rundown_ts: 12345,
            last_error: Some("line1\nline2".to_string()),
            provider_event_counts: Vec::new(),
        };

        let line = format_summary_line(&snap);
        assert!(!line.contains('\n'));
        assert!(!line.contains('\r'));
        for expected in [
            "file_ev=100",
            "disk_ev=20",
            "proc_ev=5",
            "writes_seen=40",
            "writes_resolved=35",
            "drop_unres=3",
            "drop_nonlocal=4",
            "drop_unmapped=1",
            "drop_proc=2",
            "drop_zero=6",
            "disk_writes=11",
            "disk_bytes=65536",
            "flushed=12",
            "flushed_null=1",
            "cache=256",
            "pending_unres=9",
            "ev_lost=8",
            "buf_lost=7",
            "elevated=true",
            "logman=true",
            "last_rundown_ts=12345",
            "err=line1 line2",
        ] {
            assert!(line.contains(expected), "missing '{expected}' in '{line}'");
        }
    }

    #[test]
    fn stall_detection_and_last_write_timer() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_all_for_test();

        assert!(!is_etw_stalled(false, 0, STALL_MIN_SMART_DELTA_BYTES + 1));
        assert!(!is_etw_stalled(true, 1, STALL_MIN_SMART_DELTA_BYTES + 1));
        assert!(!is_etw_stalled(true, 0, STALL_MIN_SMART_DELTA_BYTES));
        assert!(is_etw_stalled(true, 0, STALL_MIN_SMART_DELTA_BYTES + 1));

        // Before any write is attributed, falls back to start_ts.
        assert_eq!(seconds_since_last_attributed_write(1_000, 650), 350);
        assert_eq!(seconds_since_last_attributed_write(500, 650), 0);

        // Zero bytes does not update last_measured_write_ts.
        record_attributed_bytes(0);
        assert_eq!(LAST_MEASURED_WRITE_TS.load(Ordering::Relaxed), 0);

        // Positive bytes updates timestamp to roughly now.
        record_attributed_bytes(4096);
        let now = Utc::now().timestamp();
        assert!(seconds_since_last_attributed_write(now, 0) <= 5);
    }
}
