//! Process identity cache keyed by `(pid, start_time)` for ETW attribution.
//!
//! Tracks executable basenames across process lifetimes and retains exited entries
//! (up to [`MAX_ENTRIES`]) so delayed kernel ETW events still resolve accurately and
//! PID reuse with a different start time never cross-contaminates process names.

use std::collections::HashMap;

/// Maximum number of `(pid, start_time)` entries retained in memory.
pub const MAX_ENTRIES: usize = 8_192;

#[derive(Debug, Clone)]
struct ProcessEntry {
    name: String,
    exited: bool,
    seq: u64,
}

/// Bounded cache mapping `(pid, start_time)` (Windows `FILETIME` as `u64`, `0` when unknown)
/// to normalized executable basenames.
#[derive(Debug, Default)]
pub struct ProcessIdentityCache {
    entries: HashMap<(u32, u64), ProcessEntry>,
    latest_start_by_pid: HashMap<u32, u64>,
    next_seq: u64,
}

impl ProcessIdentityCache {
    /// Creates an empty [`ProcessIdentityCache`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached `(pid, start_time)` identities (including retained exited ones).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the cache contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Extracts the executable basename from a raw NT device path, DOS path, or bare image name.
    ///
    /// Examples:
    /// - `\Device\HarddiskVolume3\Program Files\App\app.exe` -> `app.exe`
    /// - `C:\Windows\System32\svchost.exe` -> `svchost.exe`
    /// - `chrome.exe` -> `chrome.exe`
    pub fn extract_exe_basename(raw: &str) -> String {
        let cleaned = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace() || c == '"');
        if cleaned.is_empty() {
            return String::new();
        }
        let base = cleaned
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(cleaned)
            .trim_matches(|c: char| c == '\0' || c.is_whitespace() || c == '"');
        base.to_string()
    }

    /// Records a process start (or rundown) event, normalizing `image_name` to its basename.
    pub fn record_process_start(&mut self, pid: u32, start_time: u64, image_name: &str) {
        if pid == 0 || pid == 4 {
            return;
        }
        let basename = Self::extract_exe_basename(image_name);
        if basename.is_empty() {
            return;
        }

        self.insert_entry(pid, start_time, basename);
    }

    /// Marks `(pid, start_time)` as exited while retaining its cached name so late ETW events
    /// referencing the exited process continue to resolve.
    pub fn mark_process_exited(&mut self, pid: u32, start_time: u64) {
        let target_start = if self.entries.contains_key(&(pid, start_time)) {
            Some(start_time)
        } else if start_time == 0 {
            self.latest_start_by_pid.get(&pid).copied()
        } else {
            None
        };

        if let Some(st) = target_start
            && let Some(entry) = self.entries.get_mut(&(pid, st))
        {
            entry.exited = true;
            self.next_seq = self.next_seq.wrapping_add(1);
            entry.seq = self.next_seq;
        }
    }

    /// Resolves a process name for `pid` and optional `start_time` (Windows `FILETIME`).
    ///
    /// - `pid == 0` always maps to `"Idle"`.
    /// - `pid == 4` always maps to `"System"`.
    /// - Retained exited processes continue to resolve from cache.
    /// - On Windows, falls back to `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
    ///   `QueryFullProcessImageNameW` + `GetProcessTimes`.
    /// - If unresolvable, returns `"(unknown pid {pid})"` and never drops the caller's event.
    pub fn resolve(&mut self, pid: u32, start_time: Option<u64>) -> String {
        if pid == 0 {
            return String::from("Idle");
        }
        if pid == 4 {
            return String::from("System");
        }

        // 1. Check cache first (including retained exited processes).
        match start_time {
            Some(st) if st != 0 => {
                if let Some(entry) = self.entries.get(&(pid, st)) {
                    return entry.name.clone();
                }
            }
            Some(_) | None => {
                if let Some(&latest_st) = self.latest_start_by_pid.get(&pid)
                    && let Some(entry) = self.entries.get(&(pid, latest_st))
                {
                    return entry.name.clone();
                }
                if let Some(entry) = self.entries.get(&(pid, 0)) {
                    return entry.name.clone();
                }
            }
        }

        // 2. OS fallback for live processes not yet seen via ProcessStart/Rundown.
        if let Some((os_start_time, os_name)) = query_process_identity(pid) {
            let basename = Self::extract_exe_basename(&os_name);
            if !basename.is_empty() {
                self.insert_entry(pid, os_start_time, basename.clone());
                // If caller requested a specific non-zero start time and the live OS process
                // has a different start time, PID was reused — do not misattribute the old event.
                if let Some(requested_st) = start_time
                    && requested_st != 0
                    && os_start_time != 0
                    && os_start_time != requested_st
                {
                    return format!("(unknown pid {pid})");
                }
                return basename;
            }
        }

        format!("(unknown pid {pid})")
    }

    fn insert_entry(&mut self, pid: u32, start_time: u64, basename: String) {
        let key = (pid, start_time);
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_ENTRIES {
            self.evict_one();
        }

        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.entries.insert(
            key,
            ProcessEntry {
                name: basename,
                exited: false,
                seq,
            },
        );

        let update_latest = match self.latest_start_by_pid.get(&pid).copied() {
            None | Some(0) => true,
            Some(prev) => start_time != 0 && start_time >= prev,
        };
        if update_latest {
            self.latest_start_by_pid.insert(pid, start_time);
        }
    }

    fn evict_one(&mut self) {
        // Prefer evicting the oldest exited entry so live process identities stay warm.
        let victim = self
            .entries
            .iter()
            .filter(|(_, e)| e.exited)
            .min_by_key(|(_, e)| e.seq)
            .or_else(|| self.entries.iter().min_by_key(|(_, e)| e.seq))
            .map(|(&k, _)| k);

        if let Some(key @ (pid, start_time)) = victim {
            self.entries.remove(&key);
            if self.latest_start_by_pid.get(&pid).copied() == Some(start_time) {
                // Re-point latest_start_by_pid to another retained entry for this PID if one exists.
                let replacement = self
                    .entries
                    .keys()
                    .filter(|(p, _)| *p == pid)
                    .map(|(_, st)| *st)
                    .max();
                match replacement {
                    Some(st) => {
                        self.latest_start_by_pid.insert(pid, st);
                    }
                    None => {
                        self.latest_start_by_pid.remove(&pid);
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
fn query_process_identity(pid: u32) -> Option<(u64, String)> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    struct FileTime {
        low_date_time: u32,
        high_date_time: u32,
    }

    impl FileTime {
        fn to_u64(self) -> u64 {
            ((self.high_date_time as u64) << 32) | (self.low_date_time as u64)
        }
    }

    unsafe extern "system" {
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn QueryFullProcessImageNameW(
            h_process: *mut std::ffi::c_void,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn GetProcessTimes(
            h_process: *mut std::ffi::c_void,
            lp_creation_time: *mut FileTime,
            lp_exit_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
        fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
    }

    // SAFETY: Minimal read-only query handle; always closed before returning.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    // SAFETY: Valid process handle and properly aligned writable FILETIME out-params.
    let times_ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    let start_time = if times_ok != 0 { creation.to_u64() } else { 0 };

    let mut buf = vec![0u16; 512];
    let mut size = buf.len() as u32;
    // SAFETY: Valid process handle; `buf` is writable for `size` UTF-16 code units.
    let name_ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) };
    // SAFETY: Always close the handle returned by `OpenProcess`.
    unsafe {
        CloseHandle(handle);
    }

    if name_ok == 0 || size == 0 {
        return None;
    }

    let full = String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())]);
    Some((start_time, full))
}

#[cfg(not(windows))]
fn query_process_identity(_pid: u32) -> Option<(u64, String)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_reuse_with_different_start_time_is_isolated() {
        let mut cache = ProcessIdentityCache::new();
        assert!(cache.is_empty());

        cache.record_process_start(4242, 1000, r"C:\Apps\first.exe");
        cache.mark_process_exited(4242, 1000);
        cache.record_process_start(4242, 2000, r"C:\Apps\second.exe");

        assert_eq!(cache.len(), 2);
        assert_eq!(cache.resolve(4242, Some(1000)), "first.exe");
        assert_eq!(cache.resolve(4242, Some(2000)), "second.exe");
        // PID-only lookup resolves to the most recent start time.
        assert_eq!(cache.resolve(4242, None), "second.exe");
        // A different unknown start time must NOT return either cached entry.
        assert_eq!(cache.resolve(4242, Some(3000)), "(unknown pid 4242)");
    }

    #[test]
    fn exited_process_name_is_retained_for_late_events() {
        let mut cache = ProcessIdentityCache::new();
        cache.record_process_start(
            9001,
            555_555,
            r"\Device\HarddiskVolume3\Windows\System32\compattelrunner.exe",
        );
        cache.mark_process_exited(9001, 555_555);

        assert_eq!(cache.len(), 1);
        assert_eq!(cache.resolve(9001, Some(555_555)), "compattelrunner.exe");
        assert_eq!(cache.resolve(9001, None), "compattelrunner.exe");
    }

    #[test]
    fn unresolvable_pid_returns_unknown_pid_label() {
        let mut cache = ProcessIdentityCache::new();
        let nonexistent_pid = u32::MAX - 1;
        assert_eq!(
            cache.resolve(nonexistent_pid, None),
            format!("(unknown pid {nonexistent_pid})")
        );
        assert_eq!(
            cache.resolve(nonexistent_pid, Some(12345)),
            format!("(unknown pid {nonexistent_pid})")
        );
        assert!(cache.is_empty());
    }

    #[test]
    fn pid_0_and_4_map_to_idle_and_system() {
        let mut cache = ProcessIdentityCache::new();
        assert_eq!(cache.resolve(0, None), "Idle");
        assert_eq!(cache.resolve(0, Some(999)), "Idle");
        assert_eq!(cache.resolve(4, None), "System");
        assert_eq!(cache.resolve(4, Some(999)), "System");

        cache.record_process_start(0, 1, "evil.exe");
        cache.record_process_start(4, 1, "evil.exe");
        assert!(cache.is_empty());
    }

    #[test]
    fn extract_exe_basename_strips_nt_and_dos_paths() {
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename(
                r"\Device\HarddiskVolume3\Program Files\Google\Chrome\Application\chrome.exe"
            ),
            "chrome.exe"
        );
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename(r"C:\Windows\System32\svchost.exe"),
            "svchost.exe"
        );
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename(r"C:/Tools/cargo.exe"),
            "cargo.exe"
        );
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename(r#""C:\My App\worker.exe""#),
            "worker.exe"
        );
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename("bare.exe\0"),
            "bare.exe"
        );
        assert_eq!(
            ProcessIdentityCache::extract_exe_basename(r"\Device\HarddiskVolume3\"),
            ""
        );
        assert_eq!(ProcessIdentityCache::extract_exe_basename("   "), "");
    }
}
