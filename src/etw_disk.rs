//! Physical disk write tracking via `Microsoft-Windows-Kernel-Disk` ETW events.
//!
//! Uses verified Windows kernel manifest constants:
//! - Provider: `Microsoft-Windows-Kernel-Disk` (`{C7BDE69A-E1E0-4177-B6EF-283AD1525271}`)
//!   - Event ID `11` (Write): `%3 bytes written to disk %1 at %5.` carrying `DiskNumber`,
//!     `TransferSize`, and optional `IssuingThreadId` (may be absent on some OS builds; falls back
//!     to the event header PID).
//! - Provider: `Microsoft-Windows-Kernel-Process` (`{22FB2CD6-0E7B-422B-A0C7-2FAD1FD0E716}`)
//!   - `ProcessStart = 1`, `ProcessStop = 2`, `ThreadStart = 3`, `ThreadStop = 4`,
//!     `ProcessRundown = 15`.
//!
//! Aggregation is strictly in memory with bounded thread tracking and local-day rollover.

use std::collections::HashMap;

use chrono::NaiveDate;

/// `Microsoft-Windows-Kernel-Disk` provider GUID (verified via `wevtutil gp`).
pub const KERNEL_DISK_PROVIDER_GUID: &str = "c7bde69a-e1e0-4177-b6ef-283ad1525271";

/// Event ID for disk write completion (`%3 bytes written to disk %1 at %5.`).
pub const EVENT_DISK_WRITE: u16 = 11;

/// `Microsoft-Windows-Kernel-Process` provider GUID (verified via `wevtutil gp`).
pub const KERNEL_PROCESS_PROVIDER_GUID: &str = "22fb2cd6-0e7b-422b-a0c7-2fad1fd0e716";

/// Event IDs for `Microsoft-Windows-Kernel-Process`.
pub const EVENT_PROCESS_START: u16 = 1;
pub const EVENT_PROCESS_STOP: u16 = 2;
pub const EVENT_THREAD_START: u16 = 3;
pub const EVENT_THREAD_STOP: u16 = 4;
pub const EVENT_PROCESS_RUNDOWN: u16 = 15;

/// Windows `System` process ID (lazy writer / memory manager writeback).
pub const SYSTEM_LAZY_WRITER_PID: u32 = 4;

/// Hard upper bound on the in-memory `ThreadId -> ProcessId` map.
pub const MAX_THREAD_MAP_ENTRIES: usize = 100_000;

/// Fraction of entries evicted when `thread_to_pid` reaches [`MAX_THREAD_MAP_ENTRIES`].
const THREAD_MAP_EVICT_BATCH: usize = MAX_THREAD_MAP_ENTRIES / 10;

/// Result of recording a single `Microsoft-Windows-Kernel-Disk` Write event (ID 11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskWriteRecord {
    /// Mapped `smartctl` `drive_id`, or `None` if `DiskNumber` is not yet in `disk_to_drive`.
    pub drive_id: Option<String>,
    /// Resolved issuing process ID (`thread_to_pid[issuing_tid]` when mapped, else `header_pid`).
    pub issuing_pid: u32,
    /// Physical bytes written (`TransferSize`).
    pub bytes: u64,
}

/// In-memory aggregator for physical disk write events without requiring file paths.
#[derive(Debug, Clone)]
pub struct DiskWriteAggregator {
    disk_to_drive: HashMap<u32, String>,
    thread_to_pid: HashMap<u32, u32>,
    physical_bytes_by_drive: HashMap<String, u64>,
    physical_bytes_today_by_drive: HashMap<String, u64>,
    current_local_day: Option<NaiveDate>,
    pending_process_physical: HashMap<(String, i64, String), u64>,
    total_disk_write_events: u64,
    total_disk_write_bytes: u64,
}

impl DiskWriteAggregator {
    /// Creates a new aggregator with the given `DiskNumber -> smartctl drive_id` mapping.
    pub fn new(disk_to_drive: HashMap<u32, String>) -> Self {
        Self {
            disk_to_drive,
            thread_to_pid: HashMap::new(),
            physical_bytes_by_drive: HashMap::new(),
            physical_bytes_today_by_drive: HashMap::new(),
            current_local_day: None,
            pending_process_physical: HashMap::new(),
            total_disk_write_events: 0,
            total_disk_write_bytes: 0,
        }
    }

    /// Replaces the `DiskNumber -> smartctl drive_id` mapping.
    pub fn update_disk_map(&mut self, disk_to_drive: HashMap<u32, String>) {
        self.disk_to_drive = disk_to_drive;
    }

    /// Records a `ThreadStart` mapping from `tid` to owning `pid`, bounding map size.
    pub fn record_thread_start(&mut self, tid: u32, pid: u32) {
        if !self.thread_to_pid.contains_key(&tid)
            && self.thread_to_pid.len() >= MAX_THREAD_MAP_ENTRIES
        {
            self.evict_thread_entries();
        }
        self.thread_to_pid.insert(tid, pid);
    }

    /// Removes a stopped thread from the `ThreadId -> ProcessId` map.
    pub fn record_thread_stop(&mut self, tid: u32) {
        self.thread_to_pid.remove(&tid);
    }

    /// Handles a `ProcessStop` event.
    ///
    /// Intentionally retains thread mappings so late/buffered disk write I/O dispatched after
    /// process exit still resolves to its originating PID. Map memory remains strictly bounded by
    /// [`MAX_THREAD_MAP_ENTRIES`] in [`Self::record_thread_start`]; callers wanting eager cleanup
    /// can call [`Self::remove_threads_for_pid`].
    pub fn record_process_stop(&mut self, _pid: u32) {}

    /// Explicitly removes all thread mappings belonging to `pid` and returns how many were removed.
    pub fn remove_threads_for_pid(&mut self, pid: u32) -> usize {
        let before = self.thread_to_pid.len();
        self.thread_to_pid.retain(|_, owner| *owner != pid);
        before - self.thread_to_pid.len()
    }

    /// Resolves the issuing PID using `thread_to_pid[tid]` when mapped, falling back to `header_pid`.
    pub fn resolve_issuing_pid(&self, issuing_tid: Option<u32>, header_pid: u32) -> u32 {
        issuing_tid
            .and_then(|tid| self.thread_to_pid.get(&tid).copied())
            .unwrap_or(header_pid)
    }

    /// Returns `true` when `pid` is the Windows `System` process (`PID 4`, lazy writer).
    pub fn is_system_lazy_writer_pid(pid: u32) -> bool {
        pid == SYSTEM_LAZY_WRITER_PID
    }

    /// Records a single physical disk write event (Event ID 11).
    ///
    /// Mapped disks are tracked under their `smartctl` `drive_id`; unmapped disks are tracked
    /// under `"disk:{disk_number}"` so no physical write bytes are dropped.
    pub fn record_disk_write(
        &mut self,
        disk_number: u32,
        transfer_size: u64,
        issuing_tid: Option<u32>,
        header_pid: u32,
        local_day: NaiveDate,
    ) -> DiskWriteRecord {
        self.reset_today_if_new_day(local_day);

        let issuing_pid = self.resolve_issuing_pid(issuing_tid, header_pid);
        let drive_id = self.disk_to_drive.get(&disk_number).cloned();
        let bucket_key = drive_id
            .clone()
            .unwrap_or_else(|| format!("disk:{disk_number}"));

        let total_entry = self
            .physical_bytes_by_drive
            .entry(bucket_key.clone())
            .or_insert(0);
        *total_entry = total_entry.saturating_add(transfer_size);

        let today_entry = self
            .physical_bytes_today_by_drive
            .entry(bucket_key)
            .or_insert(0);
        *today_entry = today_entry.saturating_add(transfer_size);

        self.total_disk_write_events = self.total_disk_write_events.saturating_add(1);
        self.total_disk_write_bytes = self.total_disk_write_bytes.saturating_add(transfer_size);

        DiskWriteRecord {
            drive_id,
            issuing_pid,
            bytes: transfer_size,
        }
    }

    /// Adds optional per-`(drive_id, hour_ts, proc_name)` physical attribution bytes for
    /// diagnostics or reconciliation.
    pub fn record_process_physical(
        &mut self,
        drive_id: String,
        hour_ts: i64,
        proc_name: String,
        bytes: u64,
    ) {
        let entry = self
            .pending_process_physical
            .entry((drive_id, hour_ts, proc_name))
            .or_insert(0);
        *entry = entry.saturating_add(bytes);
    }

    /// Drains pending per-`(drive_id, hour_ts, proc_name)` physical attribution counters.
    pub fn drain_pending_process_physical(&mut self) -> HashMap<(String, i64, String), u64> {
        std::mem::take(&mut self.pending_process_physical)
    }

    /// Returns physical bytes written per drive for `today`.
    ///
    /// Returns an empty map if `today` does not match the tracked local day (e.g. immediately
    /// after midnight rollover before the first write of the new day).
    pub fn physical_bytes_today(&self, today: NaiveDate) -> HashMap<String, u64> {
        match self.current_local_day {
            Some(tracked) if tracked == today => self.physical_bytes_today_by_drive.clone(),
            _ => HashMap::new(),
        }
    }

    /// Returns cumulative physical bytes written per drive since aggregator creation.
    pub fn physical_bytes_total(&self) -> HashMap<String, u64> {
        self.physical_bytes_by_drive.clone()
    }

    /// Resets per-day physical counters when `today` advances past the tracked local day.
    ///
    /// Cumulative totals are never reset. Out-of-order events from an earlier day do not wipe the
    /// newer day's counters.
    pub fn reset_today_if_new_day(&mut self, today: NaiveDate) {
        match self.current_local_day {
            None => {
                self.current_local_day = Some(today);
            }
            Some(prev) if today > prev => {
                self.physical_bytes_today_by_drive.clear();
                self.current_local_day = Some(today);
            }
            Some(_) => {}
        }
    }

    /// Returns the number of cached `ThreadId -> ProcessId` entries.
    pub fn thread_map_len(&self) -> usize {
        self.thread_to_pid.len()
    }

    /// Returns total disk write events recorded since creation.
    pub fn total_disk_write_events(&self) -> u64 {
        self.total_disk_write_events
    }

    /// Returns total disk write bytes recorded since creation.
    pub fn total_disk_write_bytes(&self) -> u64 {
        self.total_disk_write_bytes
    }

    fn evict_thread_entries(&mut self) {
        let to_remove: Vec<u32> = self
            .thread_to_pid
            .keys()
            .take(THREAD_MAP_EVICT_BATCH.max(1))
            .copied()
            .collect();
        for tid in to_remove {
            self.thread_to_pid.remove(&tid);
        }
    }
}

/// Computes unattributed physical bytes as `physical_etw_bytes.saturating_sub(measured_process_bytes)`.
pub fn compute_unattributed_bytes(physical_etw_bytes: u64, measured_process_bytes: u64) -> u64 {
    physical_etw_bytes.saturating_sub(measured_process_bytes)
}

/// Computes unattributed bytes, preferring `physical_etw_bytes` when `Some(p)` and `p > 0`,
/// otherwise falling back to `smart_delta_bytes`.
pub fn compute_physical_or_smart_unattributed(
    physical_etw_bytes: Option<u64>,
    smart_delta_bytes: u64,
    measured_process_bytes: u64,
) -> u64 {
    let physical = match physical_etw_bytes {
        Some(p) if p > 0 => p,
        _ => smart_delta_bytes,
    };
    compute_unattributed_bytes(physical, measured_process_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("valid test date")
    }

    #[test]
    fn disk_write_maps_disk_number_and_tracks_unmapped() {
        let mut disk_map = HashMap::new();
        disk_map.insert(0, "nvme0-samsung".to_string());
        let mut agg = DiskWriteAggregator::new(disk_map);
        let d = day(2026, 12, 29);

        let mapped = agg.record_disk_write(0, 4096, None, 1234, d);
        assert_eq!(
            mapped,
            DiskWriteRecord {
                drive_id: Some("nvme0-samsung".to_string()),
                issuing_pid: 1234,
                bytes: 4096,
            }
        );

        let unmapped = agg.record_disk_write(3, 8192, None, 5678, d);
        assert_eq!(
            unmapped,
            DiskWriteRecord {
                drive_id: None,
                issuing_pid: 5678,
                bytes: 8192,
            }
        );

        let totals = agg.physical_bytes_total();
        assert_eq!(totals.get("nvme0-samsung"), Some(&4096));
        assert_eq!(totals.get("disk:3"), Some(&8192));

        let today = agg.physical_bytes_today(d);
        assert_eq!(today.get("nvme0-samsung"), Some(&4096));
        assert_eq!(today.get("disk:3"), Some(&8192));

        assert_eq!(agg.total_disk_write_events(), 2);
        assert_eq!(agg.total_disk_write_bytes(), 12_288);

        // Updating the disk map affects subsequent writes only.
        let mut updated_map = HashMap::new();
        updated_map.insert(0, "nvme0-samsung".to_string());
        updated_map.insert(3, "sata1-wd".to_string());
        agg.update_disk_map(updated_map);

        let now_mapped = agg.record_disk_write(3, 1024, None, 99, d);
        assert_eq!(now_mapped.drive_id, Some("sata1-wd".to_string()));
        assert_eq!(agg.physical_bytes_total().get("sata1-wd"), Some(&1024));
        assert_eq!(agg.physical_bytes_total().get("disk:3"), Some(&8192));
    }

    #[test]
    fn thread_to_pid_resolves_issuing_thread_and_falls_back_to_header_pid() {
        let mut agg = DiskWriteAggregator::new(HashMap::new());
        let d = day(2026, 12, 29);

        agg.record_thread_start(420, 1001);
        agg.record_thread_start(421, 1001);
        agg.record_thread_start(900, 2002);

        assert_eq!(agg.resolve_issuing_pid(Some(420), 4), 1001);
        assert_eq!(agg.resolve_issuing_pid(Some(9999), 4), 4);
        assert_eq!(agg.resolve_issuing_pid(None, 777), 777);

        let rec = agg.record_disk_write(0, 512, Some(420), 4, d);
        assert_eq!(rec.issuing_pid, 1001);

        // ProcessStop keeps mappings for late I/O.
        agg.record_process_stop(1001);
        assert_eq!(agg.resolve_issuing_pid(Some(420), 4), 1001);

        // Explicit ThreadStop removes a single thread.
        agg.record_thread_stop(420);
        assert_eq!(agg.resolve_issuing_pid(Some(420), 4), 4);
        assert_eq!(agg.resolve_issuing_pid(Some(421), 4), 1001);

        // Explicit helper removes remaining threads for a PID.
        assert_eq!(agg.remove_threads_for_pid(1001), 1);
        assert_eq!(agg.resolve_issuing_pid(Some(421), 4), 4);
        assert_eq!(agg.resolve_issuing_pid(Some(900), 4), 2002);
    }

    #[test]
    fn system_lazy_writer_pid_detected() {
        assert!(DiskWriteAggregator::is_system_lazy_writer_pid(4));
        assert!(!DiskWriteAggregator::is_system_lazy_writer_pid(0));
        assert!(!DiskWriteAggregator::is_system_lazy_writer_pid(1234));
    }

    #[test]
    fn compute_unattributed_prefers_physical_etw() {
        assert_eq!(compute_unattributed_bytes(10_000, 4_000), 6_000);
        assert_eq!(compute_unattributed_bytes(3_000, 4_000), 0);

        // Prefers physical ETW when Some(p) and p > 0.
        assert_eq!(
            compute_physical_or_smart_unattributed(Some(10_000), 25_000, 4_000),
            6_000
        );
        // Falls back to SMART delta when physical ETW is None or Some(0).
        assert_eq!(
            compute_physical_or_smart_unattributed(None, 25_000, 4_000),
            21_000
        );
        assert_eq!(
            compute_physical_or_smart_unattributed(Some(0), 25_000, 4_000),
            21_000
        );
        // Saturates at zero when measured exceeds chosen physical total.
        assert_eq!(
            compute_physical_or_smart_unattributed(Some(1_000), 25_000, 4_000),
            0
        );
    }

    #[test]
    fn midnight_rollover_resets_today_counters_only() {
        let mut disk_map = HashMap::new();
        disk_map.insert(0, "nvme0".to_string());
        let mut agg = DiskWriteAggregator::new(disk_map);

        let day1 = day(2026, 12, 29);
        let day2 = day(2026, 12, 30);

        agg.record_disk_write(0, 10_000, None, 100, day1);
        assert_eq!(agg.physical_bytes_today(day1).get("nvme0"), Some(&10_000));
        assert_eq!(agg.physical_bytes_total().get("nvme0"), Some(&10_000));

        // Asking for day2 before any write yields empty without mutating totals.
        assert!(agg.physical_bytes_today(day2).is_empty());

        // Rolling over clears today's counters only.
        agg.reset_today_if_new_day(day2);
        assert!(agg.physical_bytes_today(day2).is_empty());
        assert_eq!(agg.physical_bytes_total().get("nvme0"), Some(&10_000));

        // Writing on day2 accumulates into today and adds to cumulative totals.
        agg.record_disk_write(0, 2_500, None, 100, day2);
        assert_eq!(agg.physical_bytes_today(day2).get("nvme0"), Some(&2_500));
        assert_eq!(agg.physical_bytes_total().get("nvme0"), Some(&12_500));

        // Out-of-order day1 reset does not wipe day2 counters.
        agg.reset_today_if_new_day(day1);
        assert_eq!(agg.physical_bytes_today(day2).get("nvme0"), Some(&2_500));
    }

    #[test]
    fn thread_map_respects_capacity_bound() {
        let mut agg = DiskWriteAggregator::new(HashMap::new());
        let total_inserts = MAX_THREAD_MAP_ENTRIES + 5_000;

        for tid in 0..total_inserts as u32 {
            agg.record_thread_start(tid, tid.saturating_add(10));
        }

        assert!(agg.thread_map_len() <= MAX_THREAD_MAP_ENTRIES);
        assert!(agg.thread_map_len() > 0);

        let last_tid = (total_inserts - 1) as u32;
        assert_eq!(
            agg.resolve_issuing_pid(Some(last_tid), 0),
            last_tid.saturating_add(10)
        );
    }
}
