//! ETW provider manifest constants, session properties, elevation check,
//! session loss telemetry, `CAPTURE_STATE` rundown triggers, and logman verification.
//!
//! All provider GUIDs, keyword bitmasks, and event IDs are verified live against
//! Windows ETW manifests (`wevtutil gp <provider> /ge /gm`).

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use ferrisetw::trace::{LoggingMode, TraceProperties};

use crate::etw_diag;
use crate::logger;
use crate::process_util::create_no_window_command;

// ---------------------------------------------------------------------------
// Microsoft-Windows-Kernel-File manifest constants
// ---------------------------------------------------------------------------

/// `Microsoft-Windows-Kernel-File` provider GUID.
pub const KERNEL_FILE_PROVIDER_GUID: &str = "edd08927-9cc4-4e65-b970-c2560fb5c289";

pub const KERNEL_FILE_KEYWORD_FILENAME: u64 = 0x10;
pub const KERNEL_FILE_KEYWORD_FILEIO: u64 = 0x20;
pub const KERNEL_FILE_KEYWORD_OP_END: u64 = 0x40;
pub const KERNEL_FILE_KEYWORD_CREATE: u64 = 0x80;
pub const KERNEL_FILE_KEYWORD_READ: u64 = 0x100;
pub const KERNEL_FILE_KEYWORD_WRITE: u64 = 0x200;
pub const KERNEL_FILE_KEYWORD_DELETE_PATH: u64 = 0x400;
pub const KERNEL_FILE_KEYWORD_RENAME_SETLINK_PATH: u64 = 0x800;
pub const KERNEL_FILE_KEYWORD_CREATE_NEW_FILE: u64 = 0x1000;

/// Union of all 9 `Microsoft-Windows-Kernel-File` keywords (`0x1FF0`).
pub const KERNEL_FILE_KEYWORDS_FULL: u64 = KERNEL_FILE_KEYWORD_FILENAME
    | KERNEL_FILE_KEYWORD_FILEIO
    | KERNEL_FILE_KEYWORD_OP_END
    | KERNEL_FILE_KEYWORD_CREATE
    | KERNEL_FILE_KEYWORD_READ
    | KERNEL_FILE_KEYWORD_WRITE
    | KERNEL_FILE_KEYWORD_DELETE_PATH
    | KERNEL_FILE_KEYWORD_RENAME_SETLINK_PATH
    | KERNEL_FILE_KEYWORD_CREATE_NEW_FILE;

pub const EVENT_FILE_NAME_CREATE: u16 = 10;
pub const EVENT_FILE_NAME_DELETE: u16 = 11;
pub const EVENT_FILE_CREATE: u16 = 12;
pub const EVENT_FILE_CLEANUP: u16 = 13;
pub const EVENT_FILE_CLOSE: u16 = 14;
pub const EVENT_FILE_READ: u16 = 15;
pub const EVENT_FILE_WRITE: u16 = 16;
pub const EVENT_FILE_SET_INFORMATION: u16 = 17;
pub const EVENT_FILE_SET_DELETE: u16 = 18;
pub const EVENT_FILE_RENAME: u16 = 19;
pub const EVENT_FILE_FLUSH: u16 = 21;
pub const EVENT_FILE_OPERATION_END: u16 = 24;
pub const EVENT_FILE_DELETE_PATH: u16 = 26;
pub const EVENT_FILE_RENAME_PATH: u16 = 27;
pub const EVENT_FILE_CREATE_NEW_FILE: u16 = 30;
pub const EVENT_FILE_RUNDOWN: u16 = 36;

// ---------------------------------------------------------------------------
// Microsoft-Windows-Kernel-Disk manifest constants
// ---------------------------------------------------------------------------

/// `Microsoft-Windows-Kernel-Disk` provider GUID.
pub const KERNEL_DISK_PROVIDER_GUID: &str = "c7bde69a-e1e0-4177-b6ef-283ad1525271";

/// Event IDs 10/11/14 use only channel keyword `0x8000000000000000`, so
/// `match_any_keyword = 0` enables all disk events.
pub const KERNEL_DISK_KEYWORDS_ALL: u64 = 0;

pub const EVENT_DISK_READ: u16 = 10;
pub const EVENT_DISK_WRITE: u16 = 11;
pub const EVENT_DISK_FLUSH: u16 = 14;

// ---------------------------------------------------------------------------
// Microsoft-Windows-Kernel-Process manifest constants
// ---------------------------------------------------------------------------

/// `Microsoft-Windows-Kernel-Process` provider GUID.
pub const KERNEL_PROCESS_PROVIDER_GUID: &str = "22fb2cd6-0e7b-422b-a0c7-2fad1fd0e716";

pub const KERNEL_PROCESS_KEYWORD_PROCESS: u64 = 0x10;
pub const KERNEL_PROCESS_KEYWORD_THREAD: u64 = 0x20;
pub const KERNEL_PROCESS_KEYWORDS: u64 =
    KERNEL_PROCESS_KEYWORD_PROCESS | KERNEL_PROCESS_KEYWORD_THREAD;

pub const EVENT_PROCESS_START: u16 = 1;
pub const EVENT_PROCESS_STOP: u16 = 2;
pub const EVENT_THREAD_START: u16 = 3;
pub const EVENT_THREAD_STOP: u16 = 4;
pub const EVENT_PROCESS_RUNDOWN: u16 = 15;

// ---------------------------------------------------------------------------
// ETW trace levels & rundown cadence
// ---------------------------------------------------------------------------

/// ETW `TRACE_LEVEL_INFORMATION` (4).
pub const TRACE_LEVEL_INFORMATION: u8 = 4;
/// ETW `TRACE_LEVEL_VERBOSE` (5), matching `ferrisetw`'s default enable level.
pub const TRACE_LEVEL_VERBOSE: u8 = 5;

/// Default interval between periodic `CAPTURE_STATE` rundown triggers (10 minutes).
pub const RUNDOWN_INTERVAL: Duration = Duration::from_secs(600);

// ---------------------------------------------------------------------------
// GUID parsing
// ---------------------------------------------------------------------------

/// Binary layout matching Win32 `GUID` (`#[repr(C)]`, 16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RawGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// Parses a canonical UUID string (`8-4-4-4-12`, optionally wrapped in `{}`)
/// into a Win32 [`RawGuid`].
pub fn parse_guid(s: &str) -> Option<RawGuid> {
    let trimmed = s.trim();
    let inner = if trimmed.starts_with('{') || trimmed.ends_with('}') {
        trimmed.strip_prefix('{')?.strip_suffix('}')?
    } else {
        trimmed
    };

    let mut parts = inner.split('-');
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let p3 = parts.next()?;
    let p4 = parts.next()?;
    let p5 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    if p1.len() != 8 || p2.len() != 4 || p3.len() != 4 || p4.len() != 4 || p5.len() != 12 {
        return None;
    }
    if ![p1, p2, p3, p4, p5]
        .iter()
        .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }

    let data1 = u32::from_str_radix(p1, 16).ok()?;
    let data2 = u16::from_str_radix(p2, 16).ok()?;
    let data3 = u16::from_str_radix(p3, 16).ok()?;
    let mut data4 = [0u8; 8];
    data4[0] = u8::from_str_radix(&p4[0..2], 16).ok()?;
    data4[1] = u8::from_str_radix(&p4[2..4], 16).ok()?;
    for (i, slot) in data4[2..8].iter_mut().enumerate() {
        let start = i * 2;
        *slot = u8::from_str_radix(&p5[start..start + 2], 16).ok()?;
    }

    Some(RawGuid {
        data1,
        data2,
        data3,
        data4,
    })
}

// ---------------------------------------------------------------------------
// Session statistics & scheduler types
// ---------------------------------------------------------------------------

/// Runtime statistics queried from an active ETW session via `ControlTraceW`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionStats {
    pub logger_handle: u64,
    pub events_lost: u64,
    pub buffers_lost: u64,
}

/// Tracks when the next periodic ETW rundown (`CAPTURE_STATE`) should run.
#[derive(Debug, Clone)]
pub struct RundownScheduler {
    interval: Duration,
    last_run: Option<Instant>,
}

impl RundownScheduler {
    /// Creates a new scheduler that fires every `interval`.
    ///
    /// The first call to [`should_run`](Self::should_run) returns `true` immediately.
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_run: None,
        }
    }

    /// Returns `true` when no rundown has run yet or at least `interval` has elapsed since the last run.
    pub fn should_run(&self, now: Instant) -> bool {
        match self.last_run {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.interval,
        }
    }

    /// Records that a rundown completed at `now`.
    pub fn mark_ran(&mut self, now: Instant) {
        self.last_run = Some(now);
    }
}

/// Returns recommended `ferrisetw` trace properties for Estus's real-time kernel session:
/// 64 KB buffer size, 64 minimum buffers, 128 maximum buffers, and a 1-second flush timer.
pub fn recommended_trace_properties() -> TraceProperties {
    TraceProperties {
        buffer_size: 64,
        min_buffer: 64,
        max_buffer: 128,
        flush_timer: Duration::from_secs(1),
        log_file_mode: LoggingMode::EVENT_TRACE_REAL_TIME_MODE
            | LoggingMode::EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING,
    }
}

// ---------------------------------------------------------------------------
// Win32 bindings
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(dead_code, clippy::upper_case_acronyms)]
mod win32 {
    use std::ffi::c_void;

    use super::RawGuid;

    pub type HANDLE = *mut c_void;
    pub type BOOL = i32;

    pub const TOKEN_QUERY: u32 = 0x0008;
    pub const TOKEN_ELEVATION_CLASS: u32 = 20;

    pub const ERROR_SUCCESS: u32 = 0;
    pub const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
    pub const EVENT_TRACE_CONTROL_QUERY: u32 = 0;
    pub const EVENT_CONTROL_CODE_CAPTURE_STATE: u32 = 2;
    pub const WNODE_FLAG_TRACED_GUID: u32 = 0x0002_0000;

    pub const TRACE_NAME_BUF_LEN: usize = 1024;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct TokenElevation {
        pub token_is_elevated: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct WnodeHeader {
        pub buffer_size: u32,        // offset 0
        pub provider_id: u32,        // offset 4
        pub historical_context: u64, // offset 8 (TRACEHANDLE on output)
        pub time_stamp: i64,         // offset 16 (union with KernelHandle / CountLost)
        pub guid: RawGuid,           // offset 24 (16 bytes)
        pub client_context: u32,     // offset 40
        pub flags: u32,              // offset 44
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventTracePropertiesRaw {
        pub wnode: WnodeHeader,          // offset 0 (48 bytes)
        pub buffer_size: u32,            // offset 48
        pub minimum_buffers: u32,        // offset 52
        pub maximum_buffers: u32,        // offset 56
        pub maximum_file_size: u32,      // offset 60
        pub log_file_mode: u32,          // offset 64
        pub flush_timer: u32,            // offset 68
        pub enable_flags: u32,           // offset 72
        pub age_limit: i32,              // offset 76 (union with FlushThreshold)
        pub number_of_buffers: u32,      // offset 80
        pub free_buffers: u32,           // offset 84
        pub events_lost: u32,            // offset 88
        pub buffers_written: u32,        // offset 92
        pub log_buffers_lost: u32,       // offset 96
        pub real_time_buffers_lost: u32, // offset 100
        pub logger_thread_id: HANDLE,    // offset 104 (8 bytes on x64)
        pub log_file_name_offset: u32,   // offset 112
        pub logger_name_offset: u32,     // offset 116
    }

    impl Default for EventTracePropertiesRaw {
        fn default() -> Self {
            Self {
                wnode: WnodeHeader::default(),
                buffer_size: 0,
                minimum_buffers: 0,
                maximum_buffers: 0,
                maximum_file_size: 0,
                log_file_mode: 0,
                flush_timer: 0,
                enable_flags: 0,
                age_limit: 0,
                number_of_buffers: 0,
                free_buffers: 0,
                events_lost: 0,
                buffers_written: 0,
                log_buffers_lost: 0,
                real_time_buffers_lost: 0,
                logger_thread_id: std::ptr::null_mut(),
                log_file_name_offset: 0,
                logger_name_offset: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventTracePropertiesBuf {
        pub props: EventTracePropertiesRaw,
        pub logger_name: [u16; TRACE_NAME_BUF_LEN],
        pub log_file_name: [u16; TRACE_NAME_BUF_LEN],
    }

    impl EventTracePropertiesBuf {
        pub fn new() -> Self {
            let mut buf = Self {
                props: EventTracePropertiesRaw::default(),
                logger_name: [0u16; TRACE_NAME_BUF_LEN],
                log_file_name: [0u16; TRACE_NAME_BUF_LEN],
            };
            buf.props.wnode.buffer_size = std::mem::size_of::<Self>() as u32;
            buf.props.wnode.flags = WNODE_FLAG_TRACED_GUID;
            buf.props.logger_name_offset = std::mem::offset_of!(Self, logger_name) as u32;
            buf.props.log_file_name_offset = std::mem::offset_of!(Self, log_file_name) as u32;
            buf
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentProcess() -> HANDLE;
        pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        pub fn OpenProcessToken(
            ProcessHandle: HANDLE,
            DesiredAccess: u32,
            TokenHandle: *mut HANDLE,
        ) -> BOOL;

        pub fn GetTokenInformation(
            TokenHandle: HANDLE,
            TokenInformationClass: u32,
            TokenInformation: *mut c_void,
            TokenInformationLength: u32,
            ReturnLength: *mut u32,
        ) -> BOOL;

        pub fn ControlTraceW(
            TraceHandle: u64,
            InstanceName: *const u16,
            Properties: *mut EventTracePropertiesRaw,
            ControlCode: u32,
        ) -> u32;

        pub fn EnableTraceEx2(
            TraceHandle: u64,
            ProviderId: *const RawGuid,
            ControlCode: u32,
            Level: u8,
            MatchAnyKeyword: u64,
            MatchAllKeyword: u64,
            Timeout: u32,
            EnableParameters: *const c_void,
        ) -> u32;
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Process elevation
// ---------------------------------------------------------------------------

/// Checks whether the current process token is elevated (Administrator),
/// logs the result, and updates [`etw_diag::set_elevated`].
#[cfg(windows)]
pub fn is_process_elevated() -> bool {
    let mut token: win32::HANDLE = std::ptr::null_mut();
    let opened = unsafe {
        win32::OpenProcessToken(
            win32::GetCurrentProcess(),
            win32::TOKEN_QUERY,
            &mut token,
        )
    };
    if opened == 0 || token.is_null() {
        logger::log_warn("ETW elevation check: OpenProcessToken failed");
        etw_diag::set_elevated(false);
        return false;
    }

    let mut elevation = win32::TokenElevation::default();
    let mut ret_len: u32 = 0;
    let ok = unsafe {
        win32::GetTokenInformation(
            token,
            win32::TOKEN_ELEVATION_CLASS,
            (&mut elevation as *mut win32::TokenElevation).cast(),
            std::mem::size_of::<win32::TokenElevation>() as u32,
            &mut ret_len,
        )
    };
    unsafe {
        win32::CloseHandle(token);
    }

    let elevated = ok != 0 && elevation.token_is_elevated != 0;
    if ok == 0 {
        logger::log_warn("ETW elevation check: GetTokenInformation(TokenElevation) failed");
    } else if elevated {
        logger::log_info("ETW elevation check: process is elevated (Administrator)");
    } else {
        logger::log_warn("ETW elevation check: process is NOT elevated");
    }
    etw_diag::set_elevated(elevated);
    elevated
}

#[cfg(not(windows))]
pub fn is_process_elevated() -> bool {
    etw_diag::set_elevated(false);
    false
}

// ---------------------------------------------------------------------------
// Session query & capture state (rundowns)
// ---------------------------------------------------------------------------

/// Queries an active ETW session via `ControlTraceW(EVENT_TRACE_CONTROL_QUERY)`.
///
/// Updates [`etw_diag::set_session_losses`] and logs a warning whenever
/// `events_lost > 0` or `buffers_lost > 0`.
#[cfg(windows)]
pub fn query_session_stats(session_name: &str) -> Option<SessionStats> {
    if session_name.trim().is_empty() {
        return None;
    }

    let wide_name = to_wide_null(session_name);
    let mut buf = win32::EventTracePropertiesBuf::new();
    let rc = unsafe {
        win32::ControlTraceW(
            0,
            wide_name.as_ptr(),
            &mut buf.props,
            win32::EVENT_TRACE_CONTROL_QUERY,
        )
    };

    if rc != win32::ERROR_SUCCESS {
        if rc == win32::ERROR_WMI_INSTANCE_NOT_FOUND {
            logger::log_debug(&format!(
                "ETW session '{session_name}' not active (ControlTraceW query returned 4201)"
            ));
        } else {
            logger::log_warn(&format!(
                "ControlTraceW(QUERY) failed for '{session_name}': Win32 error {rc}"
            ));
        }
        return None;
    }

    let logger_handle = buf.props.wnode.historical_context;
    let events_lost = u64::from(buf.props.events_lost);
    let buffers_lost =
        u64::from(buf.props.log_buffers_lost).saturating_add(u64::from(buf.props.real_time_buffers_lost));

    etw_diag::set_session_losses(events_lost, buffers_lost);
    if events_lost > 0 || buffers_lost > 0 {
        logger::log_warn(&format!(
            "ETW session '{session_name}' reported losses: events_lost={events_lost}, buffers_lost={buffers_lost}"
        ));
    }

    Some(SessionStats {
        logger_handle,
        events_lost,
        buffers_lost,
    })
}

#[cfg(not(windows))]
pub fn query_session_stats(_session_name: &str) -> Option<SessionStats> {
    None
}

/// Triggers `EVENT_CONTROL_CODE_CAPTURE_STATE` for `provider_guid` on the active
/// ETW session `session_name`.
#[cfg(windows)]
pub fn trigger_capture_state(
    session_name: &str,
    provider_guid: &str,
    keywords: u64,
    level: u8,
) -> Result<()> {
    let Some(guid) = parse_guid(provider_guid) else {
        bail!("invalid provider GUID '{provider_guid}'");
    };
    let Some(stats) = query_session_stats(session_name) else {
        bail!("ETW session '{session_name}' is not running or could not be queried");
    };

    let rc = unsafe {
        win32::EnableTraceEx2(
            stats.logger_handle,
            &guid,
            win32::EVENT_CONTROL_CODE_CAPTURE_STATE,
            level,
            keywords,
            0,
            0,
            std::ptr::null(),
        )
    };
    if rc != win32::ERROR_SUCCESS {
        return Err(anyhow!(
            "EnableTraceEx2(CAPTURE_STATE) failed for {provider_guid} on session '{session_name}': Win32 error {rc}"
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn trigger_capture_state(
    _session_name: &str,
    _provider_guid: &str,
    _keywords: u64,
    _level: u8,
) -> Result<()> {
    Err(anyhow!("ETW capture state is only supported on Windows"))
}

/// Triggers `CAPTURE_STATE` rundowns for both `Microsoft-Windows-Kernel-File`
/// and `Microsoft-Windows-Kernel-Process` on `session_name`.
///
/// Logs each outcome and updates [`etw_diag::set_last_rundown_ts`] when the
/// `Kernel-File` rundown succeeds.
pub fn trigger_all_rundowns(session_name: &str) {
    let file_res = trigger_capture_state(
        session_name,
        KERNEL_FILE_PROVIDER_GUID,
        KERNEL_FILE_KEYWORDS_FULL,
        TRACE_LEVEL_VERBOSE,
    );
    match &file_res {
        Ok(()) => {
            etw_diag::set_last_rundown_ts(Utc::now().timestamp());
            logger::log_info(&format!(
                "ETW rundown triggered for Kernel-File on '{session_name}'"
            ));
        }
        Err(err) => {
            let msg = format!("ETW rundown failed for Kernel-File on '{session_name}': {err}");
            logger::log_warn(&msg);
            etw_diag::set_last_error(Some(msg));
        }
    }

    let proc_res = trigger_capture_state(
        session_name,
        KERNEL_PROCESS_PROVIDER_GUID,
        KERNEL_PROCESS_KEYWORDS,
        TRACE_LEVEL_VERBOSE,
    );
    match &proc_res {
        Ok(()) => {
            logger::log_info(&format!(
                "ETW rundown triggered for Kernel-Process on '{session_name}'"
            ));
        }
        Err(err) => {
            let msg = format!("ETW rundown failed for Kernel-Process on '{session_name}': {err}");
            logger::log_warn(&msg);
            if file_res.is_ok() {
                etw_diag::set_last_error(Some(msg));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// logman verification
// ---------------------------------------------------------------------------

fn stdout_contains_session(stdout: &str, session_name: &str) -> bool {
    let target = session_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    stdout.lines().any(|line| {
        let lower = line.trim_start().to_ascii_lowercase();
        lower
            .strip_prefix(&target)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// Checks whether `session_name` appears in `logman query -ets` output,
/// and updates [`etw_diag::set_logman_active`].
pub fn verify_session_in_logman(session_name: &str) -> bool {
    if session_name.trim().is_empty() {
        etw_diag::set_logman_active(false);
        return false;
    }

    let out = match create_no_window_command("logman")
        .args(["query", "-ets"])
        .output()
    {
        Ok(o) => o,
        Err(err) => {
            logger::log_warn(&format!(
                "Failed to execute 'logman query -ets' for '{session_name}': {err}"
            ));
            etw_diag::set_logman_active(false);
            return false;
        }
    };

    if !out.status.success() {
        logger::log_warn(&format!(
            "'logman query -ets' exited with status {} while checking '{session_name}'",
            out.status
        ));
        etw_diag::set_logman_active(false);
        return false;
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let active = stdout_contains_session(&stdout, session_name);
    etw_diag::set_logman_active(active);
    if !active {
        logger::log_debug(&format!(
            "ETW session '{session_name}' not found in 'logman query -ets'"
        ));
    }
    active
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_constants_match_verified_values() {
        assert_eq!(
            KERNEL_FILE_PROVIDER_GUID,
            "edd08927-9cc4-4e65-b970-c2560fb5c289"
        );
        assert_eq!(KERNEL_FILE_KEYWORD_FILENAME, 0x10);
        assert_eq!(KERNEL_FILE_KEYWORD_FILEIO, 0x20);
        assert_eq!(KERNEL_FILE_KEYWORD_OP_END, 0x40);
        assert_eq!(KERNEL_FILE_KEYWORD_CREATE, 0x80);
        assert_eq!(KERNEL_FILE_KEYWORD_READ, 0x100);
        assert_eq!(KERNEL_FILE_KEYWORD_WRITE, 0x200);
        assert_eq!(KERNEL_FILE_KEYWORD_DELETE_PATH, 0x400);
        assert_eq!(KERNEL_FILE_KEYWORD_RENAME_SETLINK_PATH, 0x800);
        assert_eq!(KERNEL_FILE_KEYWORD_CREATE_NEW_FILE, 0x1000);
        assert_eq!(KERNEL_FILE_KEYWORDS_FULL, 0x1FF0);

        assert_eq!(EVENT_FILE_NAME_CREATE, 10);
        assert_eq!(EVENT_FILE_NAME_DELETE, 11);
        assert_eq!(EVENT_FILE_CREATE, 12);
        assert_eq!(EVENT_FILE_CLEANUP, 13);
        assert_eq!(EVENT_FILE_CLOSE, 14);
        assert_eq!(EVENT_FILE_READ, 15);
        assert_eq!(EVENT_FILE_WRITE, 16);
        assert_eq!(EVENT_FILE_SET_INFORMATION, 17);
        assert_eq!(EVENT_FILE_SET_DELETE, 18);
        assert_eq!(EVENT_FILE_RENAME, 19);
        assert_eq!(EVENT_FILE_FLUSH, 21);
        assert_eq!(EVENT_FILE_OPERATION_END, 24);
        assert_eq!(EVENT_FILE_DELETE_PATH, 26);
        assert_eq!(EVENT_FILE_RENAME_PATH, 27);
        assert_eq!(EVENT_FILE_CREATE_NEW_FILE, 30);
        assert_eq!(EVENT_FILE_RUNDOWN, 36);

        assert_eq!(
            KERNEL_DISK_PROVIDER_GUID,
            "c7bde69a-e1e0-4177-b6ef-283ad1525271"
        );
        assert_eq!(KERNEL_DISK_KEYWORDS_ALL, 0);
        assert_eq!(EVENT_DISK_READ, 10);
        assert_eq!(EVENT_DISK_WRITE, 11);
        assert_eq!(EVENT_DISK_FLUSH, 14);

        assert_eq!(
            KERNEL_PROCESS_PROVIDER_GUID,
            "22fb2cd6-0e7b-422b-a0c7-2fad1fd0e716"
        );
        assert_eq!(KERNEL_PROCESS_KEYWORD_PROCESS, 0x10);
        assert_eq!(KERNEL_PROCESS_KEYWORD_THREAD, 0x20);
        assert_eq!(KERNEL_PROCESS_KEYWORDS, 0x30);
        assert_eq!(EVENT_PROCESS_START, 1);
        assert_eq!(EVENT_PROCESS_STOP, 2);
        assert_eq!(EVENT_THREAD_START, 3);
        assert_eq!(EVENT_THREAD_STOP, 4);
        assert_eq!(EVENT_PROCESS_RUNDOWN, 15);

        assert_eq!(RUNDOWN_INTERVAL, Duration::from_secs(600));

        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            assert_eq!(std::mem::size_of::<RawGuid>(), 16);
            assert_eq!(std::mem::size_of::<win32::WnodeHeader>(), 48);
            assert_eq!(std::mem::offset_of!(win32::WnodeHeader, historical_context), 8);
            assert_eq!(std::mem::size_of::<win32::EventTracePropertiesRaw>(), 120);
            assert_eq!(
                std::mem::offset_of!(win32::EventTracePropertiesRaw, events_lost),
                88
            );
            assert_eq!(
                std::mem::offset_of!(win32::EventTracePropertiesRaw, real_time_buffers_lost),
                100
            );
            assert_eq!(
                std::mem::offset_of!(win32::EventTracePropertiesBuf, logger_name),
                120
            );
        }
    }

    #[test]
    fn parse_guid_valid_and_invalid() {
        let g = parse_guid(KERNEL_FILE_PROVIDER_GUID).expect("valid guid");
        assert_eq!(g.data1, 0xedd0_8927);
        assert_eq!(g.data2, 0x9cc4);
        assert_eq!(g.data3, 0x4e65);
        assert_eq!(g.data4, [0xb9, 0x70, 0xc2, 0x56, 0x0f, 0xb5, 0xc2, 0x89]);

        let braced = parse_guid("  {EDD08927-9CC4-4E65-B970-C2560FB5C289}  ").expect("braced guid");
        assert_eq!(braced, g);

        assert!(parse_guid("").is_none());
        assert!(parse_guid("edd08927-9cc4-4e65-b970-c2560fb5c28").is_none());
        assert!(parse_guid("edd08927-9cc4-4e65-b970-c2560fb5c289-extra").is_none());
        assert!(parse_guid("edd08927-9cc4-4e65-b970-c2560fb5c28g").is_none());
        assert!(parse_guid("{edd08927-9cc4-4e65-b970-c2560fb5c289").is_none());
        assert!(parse_guid("+dd08927-9cc4-4e65-b970-c2560fb5c289").is_none());
    }

    #[test]
    fn rundown_scheduler_fires_every_interval() {
        let interval = Duration::from_secs(600);
        let mut sched = RundownScheduler::new(interval);
        let t0 = Instant::now();

        assert!(sched.should_run(t0));
        sched.mark_ran(t0);

        assert!(!sched.should_run(t0));
        assert!(!sched.should_run(t0 + Duration::from_secs(599)));
        assert!(sched.should_run(t0 + Duration::from_secs(600)));

        let t1 = t0 + Duration::from_secs(605);
        sched.mark_ran(t1);
        assert!(!sched.should_run(t1 + Duration::from_secs(599)));
        assert!(sched.should_run(t1 + Duration::from_secs(600)));
    }

    #[test]
    fn recommended_trace_properties_meets_requirements() {
        let props = recommended_trace_properties();
        assert_eq!(props.buffer_size, 64);
        assert_eq!(props.min_buffer, 64);
        assert_eq!(props.max_buffer, 128);
        assert_eq!(props.flush_timer, Duration::from_secs(1));
        assert!(props
            .log_file_mode
            .contains(LoggingMode::EVENT_TRACE_REAL_TIME_MODE));
        assert!(props
            .log_file_mode
            .contains(LoggingMode::EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING));
    }
}
