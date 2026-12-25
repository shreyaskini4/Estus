use crate::smart::{
    create_no_window_command, is_device_not_found_str, is_permission_denied_str, resolve_smartctl,
    SmartError,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartAttributeRow {
    pub name: String,
    pub raw_value: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelfTestState {
    NotSupported,
    Idle,
    InProgress { percent_remaining: u8 },
    CompletedPassed(String),
    CompletedFailed(String),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvmeErrorEntry {
    pub error_count: u64,
    pub sq_id: Option<u64>,
    pub cmd_id: Option<u64>,
    pub status_field: String,
    pub param_error_loc: Option<String>,
    pub lba: Option<u64>,
    pub nsid: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceHealthDetails {
    pub attributes: Vec<SmartAttributeRow>,
    pub selftest_state: Option<SelfTestState>,
    pub error_log: Vec<NvmeErrorEntry>,
    pub raw_error: Option<String>,
}

/// Preferred display order for NVMe SMART/Health information log fields.
const NVME_PREFERRED_KEYS: &[&str] = &[
    "critical_warning",
    "temperature",
    "available_spare",
    "available_spare_threshold",
    "percentage_used",
    "percent_used",
    "data_units_read",
    "data_units_written",
    "host_reads",
    "host_writes",
    "controller_busy_time",
    "power_cycles",
    "power_on_hours",
    "unsafe_shutdowns",
    "media_errors",
    "num_err_log_entries",
    "warning_temp_time",
    "critical_temp_time",
    "temperature_sensors",
    "thermal_mgmt_t1_trans_count",
    "thermal_mgmt_t2_trans_count",
    "thermal_mgmt_t1_total_time",
    "thermal_mgmt_t2_total_time",
];

fn nvme_field_description(key: &str) -> String {
    match key {
        "critical_warning" => {
            "Bitmask of critical health warnings (0 means no active warnings).".to_string()
        }
        "temperature" => "Composite controller/drive temperature in degrees Celsius.".to_string(),
        "available_spare" => {
            "Normalized percentage of remaining spare capacity available.".to_string()
        }
        "available_spare_threshold" => {
            "Minimum spare capacity percentage before a reliability warning triggers.".to_string()
        }
        "percentage_used" | "percent_used" => {
            "Vendor estimate of drive endurance consumed (100% = rated life reached).".to_string()
        }
        "data_units_read" => {
            "Total data read from the drive in 512,000-byte units (1,000 × 512 B).".to_string()
        }
        "data_units_written" => {
            "Total data written to the drive in 512,000-byte units (1,000 × 512 B).".to_string()
        }
        "host_reads" => "Total number of read commands completed by the controller.".to_string(),
        "host_writes" => "Total number of write commands completed by the controller.".to_string(),
        "controller_busy_time" => {
            "Total time (in minutes) the controller was busy processing I/O commands.".to_string()
        }
        "power_cycles" => "Number of times the drive has been powered on.".to_string(),
        "power_on_hours" => "Total hours the drive has been powered on.".to_string(),
        "unsafe_shutdowns" => {
            "Number of power losses without a normal shutdown notification.".to_string()
        }
        "media_errors" => {
            "Number of unrecovered data integrity or media errors detected.".to_string()
        }
        "num_err_log_entries" => {
            "Total number of error information log entries recorded over drive lifetime.".to_string()
        }
        "warning_temp_time" => {
            "Total time (in minutes) spent at or above the warning temperature threshold."
                .to_string()
        }
        "critical_temp_time" => {
            "Total time (in minutes) spent at or above the critical temperature threshold."
                .to_string()
        }
        "temperature_sensors" => {
            "Readings from individual thermal sensors in degrees Celsius.".to_string()
        }
        "thermal_mgmt_t1_trans_count" => {
            "Transitions into thermal management state 1 (light throttling).".to_string()
        }
        "thermal_mgmt_t2_trans_count" => {
            "Transitions into thermal management state 2 (heavy throttling).".to_string()
        }
        "thermal_mgmt_t1_total_time" => {
            "Total time (in seconds) spent in thermal management state 1.".to_string()
        }
        "thermal_mgmt_t2_total_time" => {
            "Total time (in seconds) spent in thermal management state 2.".to_string()
        }
        other => format!("NVMe SMART field: {}", other.replace('_', " ")),
    }
}

fn ata_attribute_description(id: u64, name: &str, value: Option<u64>, worst: Option<u64>) -> String {
    let base = match id {
        1 => "Frequency of unrecoverable errors while reading raw data from the drive.",
        5 => "Count of bad blocks/sectors remapped to spare reserve space.",
        9 => "Total hours the drive has been powered on.",
        12 => "Total number of full power-on / power-off cycles.",
        169 => "Remaining SSD flash life estimate.",
        177 => "Average erase count indicating SSD wear leveling progress.",
        187 => "Errors that could not be recovered using hardware ECC.",
        188 => "Count of aborted operations due to command timeout.",
        190 | 194 => "Drive operating temperature in degrees Celsius.",
        196 => "Count of remap operations attempted for damaged sectors.",
        197 => "Number of unstable sectors waiting to be remapped.",
        198 => "Uncorrectable errors found during offline scanning.",
        199 => "Data transfer errors between host interface and drive.",
        202 => "Percentage of rated SSD endurance consumed.",
        231 => "Estimated percentage of SSD life remaining.",
        232 => "Percentage of reserved spare blocks still available.",
        233 => "Total data written directly to NAND flash media.",
        241 => "Total data written by the host system (in LBAs or vendor units).",
        242 => "Total data read by the host system (in LBAs or vendor units).",
        _ => {
            let lower = name.to_lowercase();
            if lower.contains("temp") {
                "Drive temperature reading."
            } else if lower.contains("power_on") {
                "Total hours the drive has been powered on."
            } else if lower.contains("power_cycle") {
                "Total number of power-on cycles."
            } else if lower.contains("wear") || lower.contains("life") {
                "SSD wear or remaining endurance indicator."
            } else if lower.contains("lba") && lower.contains("written") {
                "Total data written to the drive."
            } else if lower.contains("lba") && lower.contains("read") {
                "Total data read from the drive."
            } else {
                "ATA SMART attribute reported by drive firmware."
            }
        }
    };

    match (value, worst) {
        (Some(v), Some(w)) => format!("{base} (ID {id}, Normalized: {v}, Worst: {w})"),
        (Some(v), None) => format!("{base} (ID {id}, Normalized: {v})"),
        _ => format!("{base} (ID {id})"),
    }
}

fn format_json_value(v: &Value) -> String {
    match v {
        Value::Null => "-".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(format_json_value)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => v.to_string(),
    }
}

/// Extracts SMART attribute rows from `smartctl -j -a` JSON output.
/// Supports both NVMe (`nvme_smart_health_information_log`) and SATA (`ata_smart_attributes.table`).
pub fn parse_attributes_from_json(json_str: &str) -> Vec<SmartAttributeRow> {
    let Ok(root) = serde_json::from_str::<Value>(json_str.trim()) else {
        return Vec::new();
    };

    let mut rows = Vec::new();

    if let Some(nvme_obj) = root
        .get("nvme_smart_health_information_log")
        .and_then(|v| v.as_object())
    {
        for key in NVME_PREFERRED_KEYS {
            if let Some(val) = nvme_obj.get(*key) {
                rows.push(SmartAttributeRow {
                    name: (*key).to_string(),
                    raw_value: format_json_value(val),
                    description: nvme_field_description(key),
                });
            }
        }
        for (key, val) in nvme_obj {
            if !NVME_PREFERRED_KEYS.contains(&key.as_str()) {
                rows.push(SmartAttributeRow {
                    name: key.clone(),
                    raw_value: format_json_value(val),
                    description: nvme_field_description(key),
                });
            }
        }
        return rows;
    }

    if let Some(table) = root
        .get("ata_smart_attributes")
        .and_then(|a| a.get("table"))
        .and_then(|t| t.as_array())
    {
        for entry in table {
            let id = entry.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
            let name = entry
                .get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("Attribute_{id}"));
            let norm_val = entry.get("value").and_then(|v| v.as_u64());
            let worst = entry.get("worst").and_then(|v| v.as_u64());
            let raw_value = entry
                .get("raw")
                .and_then(|r| {
                    r.get("string")
                        .and_then(|s| s.as_str().map(|s| s.trim().to_string()))
                        .or_else(|| r.get("value").map(format_json_value))
                })
                .unwrap_or_else(|| "-".to_string());

            rows.push(SmartAttributeRow {
                description: ata_attribute_description(id, &name, norm_val, worst),
                name,
                raw_value,
            });
        }
    }

    rows
}

fn is_not_supported_text(lower: &str) -> bool {
    lower.contains("not supported")
        || lower.contains("invalid field")
        || lower.contains("does not support")
        || lower.contains("not implemented")
        || lower.contains("unsupported")
}

fn extract_percent_remaining(text: &str) -> Option<u8> {
    let lower = text.to_lowercase();
    // Look for "<N>%" patterns, prioritizing lines mentioning "remain" or "progress".
    for line in lower.lines() {
        if (line.contains("remain") || line.contains("progress"))
            && let Some(pct) = find_percentage_in_line(line)
        {
            return Some(pct);
        }
    }
    find_percentage_in_line(&lower)
}

fn find_percentage_in_line(line: &str) -> Option<u8> {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'%' && i > 0 {
            let mut start = i;
            while start > 0 && bytes[start - 1].is_ascii_digit() {
                start -= 1;
            }
            if start < i
                && let Ok(num) = line[start..i].parse::<u64>()
            {
                return Some(num.min(100) as u8);
            }
        }
    }
    None
}

fn first_meaningful_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("smartctl ") && !l.starts_with("Copyright "))
        .unwrap_or_else(|| text.trim())
        .to_string()
}

/// Parses self-test status from either `smartctl -l selftest` plain text or `smartctl -j -a` JSON.
pub fn parse_selftest_status(text_or_json: &str) -> SelfTestState {
    let trimmed = text_or_json.trim();
    if trimmed.is_empty() {
        return SelfTestState::Unknown("No self-test output returned.".to_string());
    }

    let lower = trimmed.to_lowercase();
    if is_not_supported_text(&lower) {
        return SelfTestState::NotSupported;
    }

    if let Ok(root) = serde_json::from_str::<Value>(trimmed) {
        // Check smartctl diagnostic messages for unsupported status.
        if let Some(messages) = root
            .get("smartctl")
            .and_then(|s| s.get("messages"))
            .and_then(|m| m.as_array())
        {
            for msg in messages {
                if let Some(s) = msg.get("string").and_then(|s| s.as_str())
                    && is_not_supported_text(&s.to_lowercase())
                {
                    return SelfTestState::NotSupported;
                }
            }
        }

        // NVMe self-test log JSON.
        if let Some(nvme_st) = root.get("nvme_self_test_log") {
            let op_val = nvme_st
                .get("current_self_test_operation")
                .and_then(|o| o.get("value"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if op_val != 0 {
                let completed = nvme_st
                    .get("current_self_test_completion")
                    .and_then(|c| c.get("value"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .min(100) as u8;
                let remaining = 100u8.saturating_sub(completed);
                return SelfTestState::InProgress {
                    percent_remaining: remaining,
                };
            }
            if let Some(first) = nvme_st
                .get("table")
                .and_then(|t| t.as_array())
                .and_then(|a| a.first())
            {
                let res_str = first
                    .get("self_test_result")
                    .and_then(|r| r.get("string"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let res_lower = res_str.to_lowercase();
                if res_lower.contains("without error") || res_lower.contains("passed") {
                    return SelfTestState::CompletedPassed(res_str.to_string());
                }
                if res_lower.contains("fail")
                    || res_lower.contains("abort")
                    || res_lower.contains("error")
                {
                    return SelfTestState::CompletedFailed(res_str.to_string());
                }
            }
            return SelfTestState::Idle;
        }

        // ATA self-test status JSON.
        if let Some(status) = root
            .get("ata_smart_data")
            .and_then(|a| a.get("self_test"))
            .and_then(|s| s.get("status"))
        {
            if let Some(rem) = status.get("remaining_percent").and_then(|v| v.as_u64()) {
                return SelfTestState::InProgress {
                    percent_remaining: rem.min(100) as u8,
                };
            }
            if let Some(status_str) = status.get("string").and_then(|s| s.as_str()) {
                let s_lower = status_str.to_lowercase();
                if s_lower.contains("in progress") {
                    let pct = extract_percent_remaining(status_str).unwrap_or(100);
                    return SelfTestState::InProgress {
                        percent_remaining: pct,
                    };
                }
                if s_lower.contains("without error") {
                    return SelfTestState::CompletedPassed(status_str.to_string());
                }
                if status.get("passed").and_then(|b| b.as_bool()) == Some(false)
                    || s_lower.contains("fail")
                    || s_lower.contains("abort")
                {
                    return SelfTestState::CompletedFailed(status_str.to_string());
                }
                if status.get("passed").and_then(|b| b.as_bool()) == Some(true) {
                    return SelfTestState::CompletedPassed(status_str.to_string());
                }
            }
        }

        if let Some(first) = root
            .get("ata_smart_self_test_log")
            .and_then(|l| l.get("standard"))
            .and_then(|s| s.get("table"))
            .and_then(|t| t.as_array())
            .and_then(|a| a.first())
            && let Some(status) = first.get("status")
        {
            let status_str = status
                .get("string")
                .and_then(|s| s.as_str())
                .unwrap_or("Completed");
            let s_lower = status_str.to_lowercase();
            if s_lower.contains("in progress") {
                let rem = status
                    .get("remaining_percent")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.min(100) as u8)
                    .or_else(|| extract_percent_remaining(status_str))
                    .unwrap_or(100);
                return SelfTestState::InProgress {
                    percent_remaining: rem,
                };
            }
            if status.get("passed").and_then(|b| b.as_bool()) == Some(true)
                || s_lower.contains("without error")
            {
                return SelfTestState::CompletedPassed(status_str.to_string());
            }
            if status.get("passed").and_then(|b| b.as_bool()) == Some(false)
                || s_lower.contains("fail")
                || s_lower.contains("abort")
            {
                return SelfTestState::CompletedFailed(status_str.to_string());
            }
        }

        return SelfTestState::Unknown("No self-test status found in JSON output.".to_string());
    }

    // Plain-text parsing.
    if (lower.contains("in progress")
        || lower.contains("of test remaining")
        || lower.contains("% remaining")
        || lower.contains("remaining:"))
        && !lower.contains("no self-test in progress")
    {
        let pct = extract_percent_remaining(trimmed).unwrap_or(100);
        return SelfTestState::InProgress {
            percent_remaining: pct,
        };
    }

    for line in trimmed.lines() {
        let l = line.trim();
        let l_lower = l.to_lowercase();
        if l.is_empty()
            || l_lower.starts_with("smartctl ")
            || l_lower.starts_with("copyright ")
            || l_lower.starts_with("===")
            || l_lower.starts_with("num ")
        {
            continue;
        }
        if l_lower.contains("completed without error") || l_lower.contains("passed") {
            return SelfTestState::CompletedPassed(l.to_string());
        }
        if l_lower.contains("failed")
            || l_lower.contains("failure")
            || l_lower.contains("aborted")
            || l_lower.contains("fatal")
            || l_lower.contains("unknown error")
            || l_lower.contains("did not complete")
        {
            return SelfTestState::CompletedFailed(l.to_string());
        }
    }

    if lower.contains("no self-tests have been logged")
        || lower.contains("no self-test")
        || lower.contains("no device self-test")
        || lower.contains("idle")
    {
        return SelfTestState::Idle;
    }

    SelfTestState::Unknown(first_meaningful_line(trimmed))
}

fn parse_maybe_hex_u64(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "-" || trimmed.eq_ignore_ascii_case("n/a") {
        return None;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn parse_opt_json_u64(v: Option<&Value>) -> Option<u64> {
    v.and_then(|val| {
        val.as_u64()
            .or_else(|| val.as_str().and_then(parse_maybe_hex_u64))
    })
}

/// Parses NVMe error information log from either plain text (`smartctl -l error`)
/// or JSON (`nvme_error_information_log`).
pub fn parse_nvme_error_log(text: &str) -> Vec<NvmeErrorEntry> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if let Ok(root) = serde_json::from_str::<Value>(trimmed) {
        let mut entries = Vec::new();
        if let Some(table) = root
            .get("nvme_error_information_log")
            .and_then(|l| l.get("table"))
            .and_then(|t| t.as_array())
        {
            for item in table {
                let error_count = parse_opt_json_u64(item.get("error_count")).unwrap_or(0);
                let sq_id = parse_opt_json_u64(item.get("sqid").or_else(|| item.get("sq_id")));
                let cmd_id = parse_opt_json_u64(item.get("cmdid").or_else(|| item.get("cmd_id")));
                let status_field = item
                    .get("status_field")
                    .map(|v| {
                        if let Some(s) = v.get("string").and_then(|s| s.as_str()) {
                            s.to_string()
                        } else if let Some(s) = v.as_str() {
                            s.to_string()
                        } else {
                            format_json_value(v)
                        }
                    })
                    .unwrap_or_else(|| "-".to_string());
                let param_error_loc = item
                    .get("parameter_error_location")
                    .or_else(|| item.get("param_error_loc"))
                    .and_then(|v| {
                        let s = if let Some(st) = v.get("string").and_then(|st| st.as_str()) {
                            st.to_string()
                        } else {
                            format_json_value(v)
                        };
                        if s.is_empty() || s == "-" {
                            None
                        } else {
                            Some(s)
                        }
                    });
                let lba = parse_opt_json_u64(item.get("lba"));
                let nsid = parse_opt_json_u64(item.get("nsid"));

                entries.push(NvmeErrorEntry {
                    error_count,
                    sq_id,
                    cmd_id,
                    status_field,
                    param_error_loc,
                    lba,
                    nsid,
                });
            }
        }
        return entries;
    }

    let lower = trimmed.to_lowercase();
    if lower.contains("no errors logged")
        || (!lower.contains("errcount") && is_not_supported_text(&lower))
    {
        return Vec::new();
    }

    // Plain-text tabular format from `smartctl -l error`:
    // Num   ErrCount  SQId   CmdId  Status  PELoc          LBA  NSID    VS  Message
    //   0          5     0  0x001a  0x4004      -            0     1     -  Invalid Field in Command
    let mut entries = Vec::new();
    let mut in_table = false;
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let l_lower = l.to_lowercase();
        if l_lower.starts_with("num ") && l_lower.contains("errcount") {
            in_table = true;
            continue;
        }
        if l.starts_with("...") {
            continue;
        }

        let parts: Vec<&str> = l.split_whitespace().collect();
        if in_table && parts.len() >= 5 {
            // Skip rows where the first column isn't an entry index number.
            if parts[0].parse::<u64>().is_err() {
                continue;
            }
            let Some(error_count) = parse_maybe_hex_u64(parts[1]) else {
                continue;
            };
            let sq_id = parse_maybe_hex_u64(parts[2]);
            let cmd_id = parse_maybe_hex_u64(parts[3]);
            let status_code = parts[4];
            let param_error_loc = parts
                .get(5)
                .filter(|s| !s.is_empty() && **s != "-")
                .map(|s| (*s).to_string());
            let lba = parts.get(6).and_then(|s| parse_maybe_hex_u64(s));
            let nsid = parts.get(7).and_then(|s| parse_maybe_hex_u64(s));

            // Append optional trailing message (after the VS column at index 8) if present.
            let status_field = if parts.len() > 9 {
                let msg = parts[9..].join(" ");
                format!("{status_code} ({msg})")
            } else {
                status_code.to_string()
            };

            entries.push(NvmeErrorEntry {
                error_count,
                sq_id,
                cmd_id,
                status_field,
                param_error_loc,
                lba,
                nsid,
            });
        }
    }

    entries
}

fn run_smartctl_args(smartctl_exe: &std::path::Path, args: &[&str]) -> Result<(String, String), SmartError> {
    let mut cmd = create_no_window_command(smartctl_exe);
    cmd.args(args);

    let output = match cmd.output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(SmartError::SmartctlNotFound(format!(
                "Executable not found at {}",
                smartctl_exe.display()
            )));
        }
        Err(err) => {
            return Err(SmartError::SpawnError(format!(
                "Failed to spawn {}: {}",
                smartctl_exe.display(),
                err
            )));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((stdout, stderr))
}

fn classify_text_error(combined: &str) -> Option<SmartError> {
    if is_permission_denied_str(combined) {
        Some(SmartError::PermissionDenied(combined.trim().to_string()))
    } else if is_device_not_found_str(combined) {
        Some(SmartError::DeviceNotFound(combined.trim().to_string()))
    } else {
        None
    }
}

/// Fetches full health details (SMART attributes, self-test state, NVMe error log).
/// Intended to be called from a background thread so UI rendering is never blocked.
pub fn fetch_health_details(
    device_path: &str,
    custom_smartctl: Option<&str>,
) -> Result<DeviceHealthDetails, SmartError> {
    let smartctl_exe = resolve_smartctl(custom_smartctl).ok_or_else(|| {
        SmartError::SmartctlNotFound(
            "smartctl was not found in settings, PATH, Program Files, or Windows Registry"
                .to_string(),
        )
    })?;

    let mut details = DeviceHealthDetails::default();
    let mut notes = Vec::new();

    // 1. Query full JSON output (-j -a).
    let (json_stdout, json_stderr) = run_smartctl_args(&smartctl_exe, &["-j", "-a", device_path])?;
    if !json_stdout.trim().is_empty() {
        details.attributes = parse_attributes_from_json(&json_stdout);
        let json_selftest = parse_selftest_status(&json_stdout);
        if !matches!(json_selftest, SelfTestState::Unknown(_)) {
            details.selftest_state = Some(json_selftest);
        }
        details.error_log = parse_nvme_error_log(&json_stdout);
    } else if let Some(err) = classify_text_error(&json_stderr) {
        return Err(err);
    } else if !json_stderr.trim().is_empty() {
        notes.push(json_stderr.trim().to_string());
    }

    // 2. Query self-test log (-l selftest).
    match run_smartctl_args(&smartctl_exe, &["-l", "selftest", device_path]) {
        Ok((st_out, st_err)) => {
            let combined = if st_out.trim().is_empty() {
                st_err
            } else {
                st_out
            };
            let parsed = parse_selftest_status(&combined);
            if details.selftest_state.is_none() || !matches!(parsed, SelfTestState::Unknown(_)) {
                details.selftest_state = Some(parsed);
            }
        }
        Err(e) => notes.push(format!("selftest query failed: {e}")),
    }

    // 3. Query NVMe error log (-l error).
    match run_smartctl_args(&smartctl_exe, &["-l", "error", device_path]) {
        Ok((err_out, err_err)) => {
            let combined = if err_out.trim().is_empty() {
                err_err
            } else {
                err_out
            };
            let parsed = parse_nvme_error_log(&combined);
            if !parsed.is_empty() {
                details.error_log = parsed;
            }
        }
        Err(e) => notes.push(format!("error log query failed: {e}")),
    }

    if !notes.is_empty() {
        details.raw_error = Some(notes.join("\n"));
    }

    Ok(details)
}

/// Triggers a short self-test (`smartctl -t short <device>`).
/// Unsupported drives return `Ok(SelfTestState::NotSupported)`.
/// Intended to be called from a background thread so UI rendering is never blocked.
pub fn run_short_selftest(
    device_path: &str,
    custom_smartctl: Option<&str>,
) -> Result<SelfTestState, SmartError> {
    let smartctl_exe = resolve_smartctl(custom_smartctl).ok_or_else(|| {
        SmartError::SmartctlNotFound(
            "smartctl was not found in settings, PATH, Program Files, or Windows Registry"
                .to_string(),
        )
    })?;

    let (stdout, stderr) = run_smartctl_args(&smartctl_exe, &["-t", "short", device_path])?;
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
        (true, true) => String::new(),
    };

    let lower = combined.to_lowercase();
    if is_not_supported_text(&lower) {
        return Ok(SelfTestState::NotSupported);
    }
    if let Some(err) = classify_text_error(&combined) {
        return Err(err);
    }
    if lower.contains("testing has begun")
        || lower.contains("please wait")
        || lower.contains("self-test started")
        || lower.contains("short self-test") && lower.contains("started")
    {
        let pct = extract_percent_remaining(&combined).unwrap_or(100);
        return Ok(SelfTestState::InProgress {
            percent_remaining: pct,
        });
    }

    Ok(parse_selftest_status(&combined))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_attributes_from_nvme_json() {
        let json = r#"{
            "nvme_smart_health_information_log": {
                "critical_warning": 0,
                "temperature": 38,
                "available_spare": 100,
                "available_spare_threshold": 10,
                "percentage_used": 4,
                "data_units_read": 12000,
                "data_units_written": 25000,
                "host_reads": 500000,
                "host_writes": 800000,
                "controller_busy_time": 120,
                "power_cycles": 45,
                "power_on_hours": 320,
                "unsafe_shutdowns": 2,
                "media_errors": 0,
                "num_err_log_entries": 1,
                "warning_temp_time": 0,
                "critical_temp_time": 0,
                "custom_vendor_field": 42
            }
        }"#;

        let rows = parse_attributes_from_json(json);
        assert_eq!(rows.len(), 18);

        let temp = rows.iter().find(|r| r.name == "temperature").unwrap();
        assert_eq!(temp.raw_value, "38");
        assert!(temp.description.to_lowercase().contains("celsius"));

        let wear = rows.iter().find(|r| r.name == "percentage_used").unwrap();
        assert_eq!(wear.raw_value, "4");
        assert!(wear.description.to_lowercase().contains("endurance"));

        let custom = rows
            .iter()
            .find(|r| r.name == "custom_vendor_field")
            .unwrap();
        assert_eq!(custom.raw_value, "42");
    }

    #[test]
    fn test_parse_attributes_from_sata_json() {
        let json = r#"{
            "ata_smart_attributes": {
                "table": [
                    {
                        "id": 9,
                        "name": "Power_On_Hours",
                        "value": 99,
                        "worst": 99,
                        "raw": { "value": 1500, "string": "1500" }
                    },
                    {
                        "id": 194,
                        "name": "Temperature_Celsius",
                        "value": 64,
                        "worst": 55,
                        "raw": { "value": 36, "string": "36 (Min/Max 18/45)" }
                    },
                    {
                        "id": 241,
                        "name": "Total_LBAs_Written",
                        "value": 100,
                        "worst": 100,
                        "raw": { "value": 987654321 }
                    }
                ]
            }
        }"#;

        let rows = parse_attributes_from_json(json);
        assert_eq!(rows.len(), 3);

        assert_eq!(rows[0].name, "Power_On_Hours");
        assert_eq!(rows[0].raw_value, "1500");
        assert!(rows[0].description.contains("ID 9"));

        assert_eq!(rows[1].name, "Temperature_Celsius");
        assert_eq!(rows[1].raw_value, "36 (Min/Max 18/45)");
        assert!(rows[1].description.contains("Celsius"));

        assert_eq!(rows[2].name, "Total_LBAs_Written");
        assert_eq!(rows[2].raw_value, "987654321");
    }

    #[test]
    fn test_parse_selftest_status_in_progress() {
        let text = "Self-test execution status: Self-test routine in progress...\n40% of test remaining.";
        assert_eq!(
            parse_selftest_status(text),
            SelfTestState::InProgress {
                percent_remaining: 40
            }
        );

        let json = r#"{
            "nvme_self_test_log": {
                "current_self_test_operation": { "value": 1, "string": "Short device self-test in progress" },
                "current_self_test_completion": { "value": 35 }
            }
        }"#;
        assert_eq!(
            parse_selftest_status(json),
            SelfTestState::InProgress {
                percent_remaining: 65
            }
        );
    }

    #[test]
    fn test_parse_selftest_status_passed_and_failed() {
        let passed = "Num  Test_Description    Status                  Remaining  LifeTime(hours)\n\
                      # 1  Short offline       Completed without error       00%       500";
        assert!(matches!(
            parse_selftest_status(passed),
            SelfTestState::CompletedPassed(_)
        ));

        let failed = "Num  Test_Description    Status                  Remaining  LifeTime(hours)\n\
                      # 1  Short offline       Completed: read failure       90%       500";
        assert!(matches!(
            parse_selftest_status(failed),
            SelfTestState::CompletedFailed(_)
        ));
    }

    #[test]
    fn test_parse_selftest_status_unsupported_and_idle() {
        assert_eq!(
            parse_selftest_status("NVMe Self-test not supported on this device"),
            SelfTestState::NotSupported
        );
        assert_eq!(
            parse_selftest_status("Read NVMe Self-test Log failed: Invalid Field in Command"),
            SelfTestState::NotSupported
        );
        assert_eq!(
            parse_selftest_status("No self-tests have been logged."),
            SelfTestState::Idle
        );
    }

    #[test]
    fn test_parse_nvme_error_log_text() {
        let text = "\
smartctl 7.4 2023-08-01 r5530
=== START OF SMART DATA SECTION ===
Error Information (NVMe Log 0x01, 16 of 64 entries)
Num   ErrCount  SQId   CmdId  Status  PELoc          LBA  NSID    VS  Message
  0          5     0  0x001a  0x4004      -            0     1     -  Invalid Field in Command
  1          4     2  0x00ff  0x4210  0x028      1048576     1     -  Unrecovered Read Error
";

        let entries = parse_nvme_error_log(text);
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].error_count, 5);
        assert_eq!(entries[0].sq_id, Some(0));
        assert_eq!(entries[0].cmd_id, Some(0x001a));
        assert_eq!(entries[0].status_field, "0x4004 (Invalid Field in Command)");
        assert_eq!(entries[0].param_error_loc, None);
        assert_eq!(entries[0].lba, Some(0));
        assert_eq!(entries[0].nsid, Some(1));

        assert_eq!(entries[1].error_count, 4);
        assert_eq!(entries[1].sq_id, Some(2));
        assert_eq!(entries[1].cmd_id, Some(0x00ff));
        assert_eq!(entries[1].param_error_loc.as_deref(), Some("0x028"));
        assert_eq!(entries[1].lba, Some(1048576));
        assert_eq!(entries[1].nsid, Some(1));
    }

    #[test]
    fn test_parse_nvme_error_log_json_and_empty() {
        let json = r#"{
            "nvme_error_information_log": {
                "table": [
                    {
                        "error_count": 3,
                        "sqid": 1,
                        "cmdid": 12,
                        "status_field": { "value": 16388, "string": "Invalid Field in Command" },
                        "parameter_error_location": { "value": 0, "string": "-" },
                        "lba": 2048,
                        "nsid": 1
                    }
                ]
            }
        }"#;

        let entries = parse_nvme_error_log(json);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].error_count, 3);
        assert_eq!(entries[0].sq_id, Some(1));
        assert_eq!(entries[0].cmd_id, Some(12));
        assert_eq!(entries[0].status_field, "Invalid Field in Command");
        assert_eq!(entries[0].param_error_loc, None);
        assert_eq!(entries[0].lba, Some(2048));
        assert_eq!(entries[0].nsid, Some(1));

        assert!(parse_nvme_error_log("No Errors Logged").is_empty());
        assert!(parse_nvme_error_log("").is_empty());
    }
}
