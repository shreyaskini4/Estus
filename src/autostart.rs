use anyhow::Result;
use std::path::{Path, PathBuf};

pub const TASK_NAME: &str = "Estus";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutostartStatus {
    pub exists: bool,
    pub enabled: bool,
    pub stored_exe_path: Option<String>,
    pub stored_arguments: Option<String>,
    pub working_directory: Option<String>,
    pub has_battery_restrictions: bool,
    pub last_run_time: Option<String>,
    pub last_result: Option<String>,
    pub matches_current_exe: bool,
    pub matches_arguments: bool,
    pub self_heal_error: Option<String>,
}

/// RAII guard to guarantee temporary XML file cleanup even on early return or error.
struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Escapes XML special characters for safe inclusion in Task Scheduler XML.
pub fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescapes XML special characters.
pub fn unescape_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Normalizes an extracted executable path by trimming whitespace, surrounding quotes, and CLI flags.
pub fn clean_exe_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"')
        && let Some(end) = trimmed[1..].find('"')
    {
        return trimmed[1..1 + end].trim().to_string();
    }
    if let Some(idx) = trimmed.find(" --minimized") {
        return trimmed[..idx].trim_matches('"').trim().to_string();
    }
    trimmed.trim_matches('"').trim().to_string()
}

/// Extracts the inner text of the first occurrence of `<tag>...</tag>` from XML, unescaping entities.
fn extract_tag_from_xml(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let after = &xml[start + open.len()..];
    let end = after.find(&close)?;
    let inner = after[..end].trim();
    if inner.is_empty() {
        None
    } else {
        Some(unescape_xml(inner))
    }
}

/// Extracts the target executable command path from Task Scheduler XML output.
pub fn extract_command_from_xml(xml: &str) -> Option<String> {
    let unescaped = extract_tag_from_xml(xml, "Command")?;
    let cleaned = clean_exe_path(&unescaped);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Extracts and XML-unescapes the `<Arguments>` value from Task Scheduler XML output.
pub fn extract_arguments_from_xml(xml: &str) -> Option<String> {
    extract_tag_from_xml(xml, "Arguments")
}

/// Returns `true` iff the trimmed arguments contain `--minimized` as a whitespace-separated token (case-insensitive).
fn arguments_match_minimized(args: Option<&str>) -> bool {
    args.is_some_and(|a| {
        a.split_whitespace()
            .any(|tok| tok.eq_ignore_ascii_case("--minimized"))
    })
}

/// Extracts a field value by prefix from `schtasks /Query /FO LIST /V` output.
fn extract_field_from_list_output(output: &str, prefix: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix(prefix) {
            let v = val.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Extracts the target executable command from `schtasks /Query /FO LIST /V` output.
pub fn extract_command_from_list_output(output: &str) -> Option<String> {
    let raw = extract_field_from_list_output(output, "Task To Run:")?;
    let cleaned = clean_exe_path(&raw);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Extracts CLI arguments after the executable path from `schtasks /Query /FO LIST /V` output.
pub fn extract_arguments_from_list_output(output: &str) -> Option<String> {
    let raw = extract_field_from_list_output(output, "Task To Run:")?;
    let trimmed = raw.trim();
    let args = if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        rest[end + 1..].trim()
    } else {
        let idx = trimmed.to_ascii_lowercase().find(".exe")?;
        trimmed[idx + 4..].trim()
    };
    if args.is_empty() {
        None
    } else {
        Some(args.to_string())
    }
}

/// Encodes a UTF-8 string into UTF-16LE bytes with a Byte Order Mark (BOM: 0xFF, 0xFE).
/// Windows `schtasks /XML` specifically requires this encoding.
pub fn encode_utf16_le_bom(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + s.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for c in s.encode_utf16() {
        bytes.extend_from_slice(&c.to_le_bytes());
    }
    bytes
}

/// Determines the current Windows user ID via `USERDOMAIN` and `USERNAME` env vars.
/// Falls back to `USERNAME` only if `USERDOMAIN` is empty or missing.
fn current_user_id() -> Option<String> {
    let username = std::env::var("USERNAME").ok().map(|s| s.trim().to_string())?;
    if username.is_empty() {
        return None;
    }
    let domain = std::env::var("USERDOMAIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match domain {
        Some(d) => Some(format!(r"{d}\{username}")),
        None => Some(username),
    }
}

/// Compares two filesystem paths using canonicalization when available,
/// falling back to case-insensitive comparison.
fn paths_match(p1: &str, p2: &str) -> bool {
    let c1 = std::fs::canonicalize(p1).ok();
    let c2 = std::fs::canonicalize(p2).ok();
    match (c1, c2) {
        (Some(a), Some(b)) => a == b,
        _ => p1
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(p2.trim_end_matches(['\\', '/'])),
    }
}

/// Generates the Task Scheduler XML definition for Estus autostart with highest available privileges.
pub fn generate_task_xml(exe_path: &str, working_dir: &str, user_id: Option<&str>) -> String {
    let escaped_exe = escape_xml(exe_path);
    let escaped_dir = escape_xml(working_dir);
    let user_id_block = match user_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(uid) => format!("\n      <UserId>{}</UserId>", escape_xml(uid)),
        None => String::new(),
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Estus SSD Monitor Autostart</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT30S</Delay>{user_id_block}
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">{user_id_block}
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{escaped_exe}</Command>
      <Arguments>--minimized</Arguments>
      <WorkingDirectory>{escaped_dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#
    )
}

/// Helper to execute `schtasks` using `create_no_window_command` and log the command and result.
fn run_schtasks_logged(args: &[&str], log_at_info: bool) -> std::io::Result<std::process::Output> {
    let mut cmd = crate::process_util::create_no_window_command("schtasks");
    cmd.args(args);
    let full_cmd_str = format!("schtasks {}", args.join(" "));
    if log_at_info {
        crate::logger::log_info(&format!("Executing: {full_cmd_str}"));
    } else {
        crate::logger::log_debug(&format!("Executing: {full_cmd_str}"));
    }

    match cmd.output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let code_str = output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "none".to_string());
            let msg = format!(
                "Result for [{full_cmd_str}]: exit_code={code_str}, stdout={}, stderr={}",
                stdout.trim(),
                stderr.trim()
            );
            if log_at_info {
                if output.status.success() {
                    crate::logger::log_info(&msg);
                } else {
                    crate::logger::log_error(&msg);
                }
            } else {
                crate::logger::log_debug(&msg);
            }
            Ok(output)
        }
        Err(e) => {
            crate::logger::log_error(&format!("Failed to execute [{full_cmd_str}]: {e}"));
            Err(e)
        }
    }
}

/// Helper to execute `schtasks` with debug-level logging for routine queries.
fn run_schtasks(args: &[&str]) -> std::io::Result<std::process::Output> {
    run_schtasks_logged(args, false)
}

/// Parses the output of `schtasks /Query` to determine if the task exists and is enabled.
pub fn parse_is_enabled_from_query_output(exit_success: bool, stdout: &str) -> bool {
    if !exit_success {
        return false;
    }
    let lower = stdout.to_ascii_lowercase();
    !lower.contains("disabled")
}

/// Determines whether a task defined by Task Scheduler XML is enabled.
/// Checks both `<Settings><Enabled>` and `<LogonTrigger><Enabled>` (defaulting to enabled if omitted).
fn parse_enabled_from_xml(xml: &str) -> bool {
    if let Some(settings_start) = xml.find("<Settings>")
        && let Some(settings_rel_end) = xml[settings_start..].find("</Settings>")
    {
        let settings = &xml[settings_start..settings_start + settings_rel_end];
        if let Some(val) = extract_tag_from_xml(settings, "Enabled")
            && val.eq_ignore_ascii_case("false")
        {
            return false;
        }
    }
    if let Some(trigger_start) = xml.find("<LogonTrigger>")
        && let Some(trigger_rel_end) = xml[trigger_start..].find("</LogonTrigger>")
    {
        let trigger = &xml[trigger_start..trigger_start + trigger_rel_end];
        if let Some(val) = extract_tag_from_xml(trigger, "Enabled")
            && val.eq_ignore_ascii_case("false")
        {
            return false;
        }
    }
    true
}

/// Checks if the XML specifies battery restrictions that prevent running or stop the task on battery.
fn has_battery_restrictions_in_xml(xml: &str) -> bool {
    let disallow = extract_tag_from_xml(xml, "DisallowStartIfOnBatteries")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let stop_on = extract_tag_from_xml(xml, "StopIfGoingOnBatteries")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    disallow || stop_on
}

/// Verifies from `schtasks /Query /TN Estus /XML` output that the task exists, is enabled,
/// points to `current_exe`, and includes the `--minimized` argument.
pub fn is_task_enabled_and_matching(exit_success: bool, xml: &str, current_exe: &str) -> bool {
    if !exit_success {
        return false;
    }
    if !parse_enabled_from_xml(xml) {
        return false;
    }
    let cmd_matches =
        extract_command_from_xml(xml).is_some_and(|cmd| paths_match(&cmd, current_exe));
    let args_match = arguments_match_minimized(extract_arguments_from_xml(xml).as_deref());
    cmd_matches && args_match
}

/// Parses `AutostartStatus` from the outputs of `schtasks /Query /TN Estus /XML` and
/// `schtasks /Query /TN Estus /FO LIST /V`.
pub fn parse_status_from_outputs(
    xml_ok: bool,
    xml_stdout: &str,
    list_ok: bool,
    list_stdout: &str,
    current_exe: &str,
) -> AutostartStatus {
    let exists = xml_ok || list_ok;
    if !exists {
        return AutostartStatus::default();
    }

    let stored_exe_path = if xml_ok {
        extract_command_from_xml(xml_stdout)
    } else {
        None
    }
    .or_else(|| {
        if list_ok {
            extract_command_from_list_output(list_stdout)
        } else {
            None
        }
    });

    let stored_arguments = if xml_ok {
        extract_arguments_from_xml(xml_stdout)
    } else {
        None
    }
    .or_else(|| {
        if list_ok {
            extract_arguments_from_list_output(list_stdout)
        } else {
            None
        }
    });

    let working_directory = if xml_ok {
        extract_tag_from_xml(xml_stdout, "WorkingDirectory")
    } else {
        None
    };

    let has_battery_restrictions = xml_ok && has_battery_restrictions_in_xml(xml_stdout);

    let enabled = if xml_ok {
        parse_enabled_from_xml(xml_stdout)
    } else {
        parse_is_enabled_from_query_output(list_ok, list_stdout)
    };

    let last_run_time = if list_ok {
        extract_field_from_list_output(list_stdout, "Last Run Time:")
    } else {
        None
    };

    let last_result = if list_ok {
        extract_field_from_list_output(list_stdout, "Last Result:")
    } else {
        None
    };

    let matches_current_exe = stored_exe_path
        .as_deref()
        .is_some_and(|cmd| paths_match(cmd, current_exe));
    let matches_arguments = arguments_match_minimized(stored_arguments.as_deref());

    AutostartStatus {
        exists,
        enabled,
        stored_exe_path,
        stored_arguments,
        working_directory,
        has_battery_restrictions,
        last_run_time,
        last_result,
        matches_current_exe,
        matches_arguments,
        self_heal_error: None,
    }
}

/// Checks whether the Estus autostart scheduled task is currently registered, enabled,
/// points to the current executable, and passes `--minimized`.
pub fn is_enabled() -> bool {
    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };
    let Some(current_exe_str) = current_exe.to_str() else {
        return false;
    };

    match run_schtasks(&["/Query", "/TN", TASK_NAME, "/XML"]) {
        Ok(output) => is_task_enabled_and_matching(
            output.status.success(),
            &String::from_utf8_lossy(&output.stdout),
            current_exe_str,
        ),
        Err(_) => false,
    }
}

/// Queries `schtasks` for both XML definition and verbose list details to build `AutostartStatus`.
pub fn status() -> AutostartStatus {
    let current_exe_str = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(String::from))
        .unwrap_or_default();

    let (xml_ok, xml_stdout) = match run_schtasks(&["/Query", "/TN", TASK_NAME, "/XML"]) {
        Ok(output) => (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        ),
        Err(_) => (false, String::new()),
    };

    let (list_ok, list_stdout) =
        match run_schtasks(&["/Query", "/TN", TASK_NAME, "/FO", "LIST", "/V"]) {
            Ok(output) => (
                output.status.success(),
                String::from_utf8_lossy(&output.stdout).into_owned(),
            ),
            Err(_) => (false, String::new()),
        };

    parse_status_from_outputs(xml_ok, &xml_stdout, list_ok, &list_stdout, &current_exe_str)
}

/// Creates or updates the Estus scheduled task by generating an XML definition and importing it via `schtasks /XML`.
pub fn create_task_from_xml(exe_path: &str, working_dir: &str, user_id: Option<&str>) -> Result<()> {
    let xml = generate_task_xml(exe_path, working_dir, user_id);
    crate::logger::log_info(&format!("Generated autostart task XML:\n{xml}"));

    let temp_dir = std::env::temp_dir();
    let random_suffix: u128 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp_xml_path = temp_dir.join(format!(
        "estus_autostart_{}_{}.xml",
        std::process::id(),
        random_suffix
    ));
    let _guard = TempFileGuard(temp_xml_path.clone());

    let utf16_bytes = encode_utf16_le_bom(&xml);
    std::fs::write(&temp_xml_path, utf16_bytes)?;

    let temp_path_str = temp_xml_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid temp XML path"))?;

    let output = run_schtasks_logged(
        &["/Create", "/TN", TASK_NAME, "/XML", temp_path_str, "/F"],
        true,
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = format!("schtasks /Create /XML failed: {}", stderr.trim());
        crate::logger::log_error(&msg);
        anyhow::bail!("{msg}");
    }

    Ok(())
}

/// Returns `true` if a Run registry value name or command string belongs to a legacy Estus entry.
pub fn is_legacy_run_value(name: &str, value_data: Option<&str>) -> bool {
    if name.trim().eq_ignore_ascii_case("estus") {
        return true;
    }
    value_data.is_some_and(|v| v.to_ascii_lowercase().contains("estus.exe"))
}

/// Returns `true` if a Startup folder filename matches a legacy Estus shortcut (`Estus*.lnk`, case-insensitive).
pub fn is_legacy_startup_shortcut(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    lower.starts_with("estus") && lower.ends_with(".lnk")
}

#[cfg(windows)]
fn cleanup_legacy_run_key(hive: &windows_registry::Key, hive_label: &str) -> Vec<String> {
    let mut removed = Vec::new();
    let subkey = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let key = match hive.options().read().write().open(subkey) {
        Ok(k) => k,
        Err(e) => {
            crate::logger::log_debug(&format!(
                "Skipping legacy Run key cleanup for {hive_label}\\{subkey}: {e}"
            ));
            return removed;
        }
    };

    let Ok(values) = key.values() else {
        return removed;
    };

    let to_remove: Vec<String> = values
        .filter_map(|(name, value)| {
            let data = String::try_from(value).ok();
            if is_legacy_run_value(&name, data.as_deref()) {
                Some(name)
            } else {
                None
            }
        })
        .collect();

    for name in to_remove {
        let desc = format!("{hive_label}\\{subkey}\\{name}");
        match key.remove_value(&name) {
            Ok(()) => {
                crate::logger::log_info(&format!("Removed legacy autostart entry: {desc}"));
                removed.push(desc);
            }
            Err(e) => {
                crate::logger::log_warn(&format!(
                    "Failed to remove legacy autostart entry {desc}: {e}"
                ));
            }
        }
    }

    removed
}

fn cleanup_legacy_startup_dir(dir: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return removed;
    };

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name_str = file_name.to_string_lossy();
        if !is_legacy_startup_shortcut(&file_name_str) {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let desc = path.display().to_string();
        match std::fs::remove_file(&path) {
            Ok(()) => {
                crate::logger::log_info(&format!("Removed legacy startup shortcut: {desc}"));
                removed.push(desc);
            }
            Err(e) => {
                crate::logger::log_warn(&format!(
                    "Failed to remove legacy startup shortcut {desc}: {e}"
                ));
            }
        }
    }

    removed
}

/// Scans legacy Windows autostart locations (HKCU/HKLM `Run` registry keys and per-user/all-users
/// `Startup` folders) and deletes any obsolete Estus entries found.
/// Returns the list of removed item descriptions.
pub fn cleanup_legacy_autostart() -> Vec<String> {
    let mut removed = Vec::new();

    #[cfg(windows)]
    {
        removed.extend(cleanup_legacy_run_key(
            windows_registry::CURRENT_USER,
            "HKCU",
        ));
        removed.extend(cleanup_legacy_run_key(
            windows_registry::LOCAL_MACHINE,
            "HKLM",
        ));
    }

    for env_var in ["APPDATA", "ProgramData"] {
        if let Some(base) = std::env::var_os(env_var)
            && !base.is_empty()
        {
            let startup_dir = PathBuf::from(base)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("Startup");
            removed.extend(cleanup_legacy_startup_dir(&startup_dir));
        }
    }

    if removed.is_empty() {
        crate::logger::log_debug("Legacy autostart cleanup: no legacy entries found.");
    }

    removed
}

/// Enables autostart by registering a scheduled task from XML pointing to the current executable with `--minimized`.
pub fn enable() -> Result<()> {
    let current_exe = std::env::current_exe()?;
    let exe_path = current_exe
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Current executable path is not valid UTF-8"))?;
    let working_dir = current_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Executable parent directory is not valid UTF-8"))?;
    let user_id = current_user_id();

    create_task_from_xml(exe_path, working_dir, user_id.as_deref())?;
    let _ = cleanup_legacy_autostart();
    crate::logger::log_info("Successfully configured autostart task via XML");
    Ok(())
}

/// Unconditionally recreates the Estus autostart scheduled task from XML.
pub fn repair() -> Result<()> {
    crate::logger::log_info("Repairing autostart scheduled task...");
    // enable() also invokes cleanup_legacy_autostart() once the scheduled task is created.
    match enable() {
        Ok(()) => {
            crate::logger::log_info("Autostart scheduled task repaired successfully");
            Ok(())
        }
        Err(e) => {
            crate::logger::log_error(&format!("Failed to repair autostart scheduled task: {e}"));
            Err(e)
        }
    }
}

/// Disables autostart by removing the Estus scheduled task via `schtasks /Delete`.
pub fn disable() -> Result<()> {
    let output = run_schtasks_logged(&["/Delete", "/TN", TASK_NAME, "/F"], true)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // If the task does not exist, consider it already disabled without error
        if stderr.contains("cannot find") || stderr.contains("not find") {
            return Ok(());
        }
        anyhow::bail!("Failed to disable autostart task: {}", stderr.trim());
    }
    Ok(())
}

/// Retrieves the configured executable path from the scheduled task, if any.
pub fn get_task_command() -> Option<String> {
    if let Ok(output) = run_schtasks(&["/Query", "/TN", TASK_NAME, "/XML"])
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(cmd) = extract_command_from_xml(&stdout) {
            return Some(cmd);
        }
    }

    if let Ok(output) = run_schtasks(&["/Query", "/TN", TASK_NAME, "/FO", "LIST", "/V"])
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(cmd) = extract_command_from_list_output(&stdout) {
            return Some(cmd);
        }
    }

    None
}

/// If "Start with Windows" is enabled in settings and the scheduled task is missing, points to a different
/// exe path, is missing/wrong `--minimized` arguments, has battery restrictions, or lacks a matching
/// working directory, recreates the task from XML.
/// Returns `Ok(true)` if the task was updated/created, `Ok(false)` if no change was needed or feature is disabled.
pub fn sync_task_with_settings(start_with_windows: bool) -> Result<bool> {
    if !start_with_windows {
        return Ok(false);
    }

    let s = status();
    let expected_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().and_then(|d| d.to_str().map(String::from)));
    let working_dir_mismatch = match (&s.working_directory, &expected_dir) {
        (Some(actual), Some(expected)) => !paths_match(actual, expected),
        (None, _) => true,
        (Some(_), None) => false,
    };

    if !s.exists
        || !s.matches_current_exe
        || !s.matches_arguments
        || s.has_battery_restrictions
        || working_dir_mismatch
    {
        crate::logger::log_info(&format!(
            "Autostart task requires sync (exists={}, matches_current_exe={}, matches_arguments={}, stored_arguments={:?}, has_battery_restrictions={}, working_dir={:?}, expected_dir={:?}); recreating task",
            s.exists,
            s.matches_current_exe,
            s.matches_arguments,
            s.stored_arguments,
            s.has_battery_restrictions,
            s.working_directory,
            expected_dir
        ));
        enable()?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Inspects application settings to determine if startup task needs syncing.
pub fn sync_task_if_path_changed() -> Result<bool> {
    let settings = crate::app_core::Settings::load();
    sync_task_with_settings(settings.start_with_windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_escape_and_unescape_xml() {
        let input = r#"C:\Program Files & Tools\Estus <App> "2.0" 'Beta' & More\estus.exe"#;
        let escaped = escape_xml(input);
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert!(!escaped.contains('&') || escaped.contains("&amp;"));
        assert!(escaped.contains("&amp;"));
        assert!(escaped.contains("&lt;"));
        assert!(escaped.contains("&gt;"));
        assert!(escaped.contains("&quot;"));
        assert!(escaped.contains("&apos;"));

        let unescaped = unescape_xml(&escaped);
        assert_eq!(input, unescaped);
    }

    #[test]
    fn test_generate_task_xml_structure() {
        let exe = r#"C:\Program Files\Estus\estus.exe"#;
        let dir = r#"C:\Program Files\Estus"#;
        let user = r#"MYPC\shrey"#;
        let xml = generate_task_xml(exe, dir, Some(user));

        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Enabled>true</Enabled>"));
        assert!(xml.contains("<Delay>PT30S</Delay>"));
        assert!(xml.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains(r"<UserId>MYPC\shrey</UserId>"));
        // UserId should appear in both LogonTrigger and Principal
        assert_eq!(xml.matches(r"<UserId>MYPC\shrey</UserId>").count(), 2);
        assert!(xml.contains(r"<Command>C:\Program Files\Estus\estus.exe</Command>"));
        assert!(xml.contains("<Arguments>--minimized</Arguments>"));
        assert!(xml.contains(r"<WorkingDirectory>C:\Program Files\Estus</WorkingDirectory>"));
    }

    #[test]
    fn test_generate_task_xml_without_user_id() {
        let xml = generate_task_xml(r"C:\Estus\estus.exe", r"C:\Estus", None);
        assert!(!xml.contains("<UserId>"));
        assert!(xml.contains("<Delay>PT30S</Delay>"));
        assert!(xml.contains("<WorkingDirectory>C:\\Estus</WorkingDirectory>"));
    }

    #[test]
    fn test_generate_task_xml_with_escaped_characters() {
        let exe = r#"C:\Apps & Tools <X>\estus.exe"#;
        let dir = r#"C:\Apps & Tools <X>"#;
        let user = r#"DOM&1\user<test>"#;
        let xml = generate_task_xml(exe, dir, Some(user));
        assert!(xml.contains("<Command>C:\\Apps &amp; Tools &lt;X&gt;\\estus.exe</Command>"));
        assert!(xml.contains("<WorkingDirectory>C:\\Apps &amp; Tools &lt;X&gt;</WorkingDirectory>"));
        assert!(xml.contains("<UserId>DOM&amp;1\\user&lt;test&gt;</UserId>"));
    }

    #[test]
    fn test_encode_utf16_le_bom() {
        let text = "Hello Estus!";
        let bytes = encode_utf16_le_bom(text);
        assert_eq!(bytes[0], 0xFF);
        assert_eq!(bytes[1], 0xFE);

        let (chunks, _) = bytes[2..].as_chunks::<2>();
        let u16_slice: Vec<u16> = chunks
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        let decoded = String::from_utf16(&u16_slice).unwrap();
        assert_eq!(decoded, text);
    }

    #[test]
    fn test_clean_exe_path() {
        assert_eq!(
            clean_exe_path(r#""C:\Program Files\Estus\estus.exe""#),
            r#"C:\Program Files\Estus\estus.exe"#
        );
        assert_eq!(
            clean_exe_path(r#"C:\Estus\estus.exe --minimized"#),
            r#"C:\Estus\estus.exe"#
        );
        assert_eq!(
            clean_exe_path(r#""C:\Program Files\Estus\estus.exe" --minimized"#),
            r#"C:\Program Files\Estus\estus.exe"#
        );
        assert_eq!(
            clean_exe_path(r#"C:\Estus\estus.exe"#),
            r#"C:\Estus\estus.exe"#
        );
    }

    #[test]
    fn test_extract_command_from_xml() {
        let sample_xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Actions Context="Author">
    <Exec>
      <Command>C:\Program Files &amp; Tools\Estus\estus.exe</Command>
      <Arguments>--minimized</Arguments>
    </Exec>
  </Actions>
</Task>"#;
        let cmd = extract_command_from_xml(sample_xml);
        assert_eq!(
            cmd,
            Some(r#"C:\Program Files & Tools\Estus\estus.exe"#.to_string())
        );
    }

    #[test]
    fn test_extract_command_from_list_output() {
        let list_output = r#"
Folder: \
HostName:                             PC
TaskName:                             \Estus
Task To Run:                          "C:\Program Files\Estus\estus.exe" --minimized
Scheduled Task State:                 Enabled
"#;
        let cmd = extract_command_from_list_output(list_output);
        assert_eq!(
            cmd,
            Some(r#"C:\Program Files\Estus\estus.exe"#.to_string())
        );
    }

    #[test]
    fn test_parse_is_enabled() {
        assert!(!parse_is_enabled_from_query_output(false, "any error"));
        assert!(!parse_is_enabled_from_query_output(
            true,
            "Folder: \\\nStatus: Disabled"
        ));
        assert!(parse_is_enabled_from_query_output(
            true,
            "Folder: \\\nStatus: Ready"
        ));
        assert!(parse_is_enabled_from_query_output(
            true,
            "Folder: \\\nStatus: Running"
        ));
    }

    #[test]
    fn test_is_task_enabled_and_matching() {
        let xml = generate_task_xml(
            r"C:\Program Files\Estus\estus.exe",
            r"C:\Program Files\Estus",
            Some(r"PC\user"),
        );

        assert!(is_task_enabled_and_matching(
            true,
            &xml,
            r"C:\Program Files\Estus\estus.exe"
        ));
        // Case-insensitive match
        assert!(is_task_enabled_and_matching(
            true,
            &xml,
            r"c:\program files\estus\ESTUS.EXE"
        ));
        // Exe mismatch
        assert!(!is_task_enabled_and_matching(
            true,
            &xml,
            r"C:\Other\estus.exe"
        ));
        // Query failed
        assert!(!is_task_enabled_and_matching(
            false,
            &xml,
            r"C:\Program Files\Estus\estus.exe"
        ));
        // Disabled in Settings
        let disabled_settings = xml.replace(
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n    <Enabled>true</Enabled>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n    <Enabled>false</Enabled>",
        );
        assert!(!is_task_enabled_and_matching(
            true,
            &disabled_settings,
            r"C:\Program Files\Estus\estus.exe"
        ));
        // Disabled in LogonTrigger
        let disabled_trigger = xml.replace(
            "<LogonTrigger>\n      <Enabled>true</Enabled>",
            "<LogonTrigger>\n      <Enabled>false</Enabled>",
        );
        assert!(!is_task_enabled_and_matching(
            true,
            &disabled_trigger,
            r"C:\Program Files\Estus\estus.exe"
        ));
        // Missing <Arguments>
        let missing_args = xml.replace("      <Arguments>--minimized</Arguments>\n", "");
        assert!(!is_task_enabled_and_matching(
            true,
            &missing_args,
            r"C:\Program Files\Estus\estus.exe"
        ));
        // Wrong <Arguments>
        let wrong_args = xml.replace(
            "<Arguments>--minimized</Arguments>",
            "<Arguments>--background</Arguments>",
        );
        assert!(!is_task_enabled_and_matching(
            true,
            &wrong_args,
            r"C:\Program Files\Estus\estus.exe"
        ));
    }

    #[test]
    fn test_extract_arguments_from_xml_and_list() {
        let xml_ok = r#"<Exec><Command>C:\Estus\estus.exe</Command><Arguments>--minimized</Arguments></Exec>"#;
        assert_eq!(
            extract_arguments_from_xml(xml_ok),
            Some("--minimized".to_string())
        );
        let xml_escaped = r#"<Exec><Arguments>--flag=&quot;a&amp;b&quot; --minimized</Arguments></Exec>"#;
        assert_eq!(
            extract_arguments_from_xml(xml_escaped),
            Some(r#"--flag="a&b" --minimized"#.to_string())
        );
        let xml_missing = r#"<Exec><Command>C:\Estus\estus.exe</Command></Exec>"#;
        assert_eq!(extract_arguments_from_xml(xml_missing), None);

        let list_quoted = "Task To Run: \"C:\\Program Files\\Estus\\estus.exe\" --minimized\n";
        assert_eq!(
            extract_arguments_from_list_output(list_quoted),
            Some("--minimized".to_string())
        );
        let list_unquoted = "Task To Run: C:\\Estus\\estus.exe --minimized\n";
        assert_eq!(
            extract_arguments_from_list_output(list_unquoted),
            Some("--minimized".to_string())
        );
        let list_no_args = "Task To Run: \"C:\\Program Files\\Estus\\estus.exe\"\n";
        assert_eq!(extract_arguments_from_list_output(list_no_args), None);
    }

    #[test]
    fn test_parse_status_from_outputs_arguments_variants() {
        let base_xml = generate_task_xml(
            r"C:\Estus\estus.exe",
            r"C:\Estus",
            Some(r"PC\user"),
        );

        // Missing <Arguments>
        let xml_missing = base_xml.replace("      <Arguments>--minimized</Arguments>\n", "");
        let list_no_args = "Task To Run: C:\\Estus\\estus.exe\nScheduled Task State: Enabled\n";
        let s_missing =
            parse_status_from_outputs(true, &xml_missing, true, list_no_args, r"C:\Estus\estus.exe");
        assert!(s_missing.exists);
        assert!(s_missing.matches_current_exe);
        assert_eq!(s_missing.stored_arguments, None);
        assert!(!s_missing.matches_arguments);

        // Wrong <Arguments>
        let xml_wrong = base_xml.replace(
            "<Arguments>--minimized</Arguments>",
            "<Arguments>--tray</Arguments>",
        );
        let s_wrong =
            parse_status_from_outputs(true, &xml_wrong, false, "", r"C:\Estus\estus.exe");
        assert!(s_wrong.exists);
        assert!(s_wrong.matches_current_exe);
        assert_eq!(s_wrong.stored_arguments.as_deref(), Some("--tray"));
        assert!(!s_wrong.matches_arguments);

        // Valid <Arguments>--minimized</Arguments>
        let s_valid =
            parse_status_from_outputs(true, &base_xml, false, "", r"C:\Estus\estus.exe");
        assert!(s_valid.exists);
        assert!(s_valid.matches_current_exe);
        assert_eq!(s_valid.stored_arguments.as_deref(), Some("--minimized"));
        assert!(s_valid.matches_arguments);
    }

    #[test]
    fn test_parse_status_from_outputs_healthy() {
        let xml = generate_task_xml(
            r"C:\Estus\estus.exe",
            r"C:\Estus",
            Some(r"PC\user"),
        );
        let list = r#"
Folder: \
TaskName:                             \Estus
Last Run Time:                        12/25/2026 9:00:00 AM
Last Result:                          0
Task To Run:                          C:\Estus\estus.exe --minimized
Scheduled Task State:                 Enabled
"#;
        let s = parse_status_from_outputs(true, &xml, true, list, r"C:\Estus\estus.exe");
        assert!(s.exists);
        assert!(s.enabled);
        assert_eq!(s.stored_exe_path.as_deref(), Some(r"C:\Estus\estus.exe"));
        assert_eq!(s.stored_arguments.as_deref(), Some("--minimized"));
        assert_eq!(s.working_directory.as_deref(), Some(r"C:\Estus"));
        assert!(!s.has_battery_restrictions);
        assert_eq!(s.last_run_time.as_deref(), Some("12/25/2026 9:00:00 AM"));
        assert_eq!(s.last_result.as_deref(), Some("0"));
        assert!(s.matches_current_exe);
        assert!(s.matches_arguments);
        assert!(s.self_heal_error.is_none());
    }

    #[test]
    fn test_parse_status_from_outputs_battery_and_mismatch() {
        let xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Settings>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>D:\Old\estus.exe</Command>
      <Arguments>--minimized</Arguments>
    </Exec>
  </Actions>
</Task>"#;
        let list = r#"
Folder: \
TaskName:                             \Estus
Last Run Time:                        12/24/2026 8:30:15 PM
Last Result:                          267009
Task To Run:                          D:\Old\estus.exe --minimized
"#;
        let s = parse_status_from_outputs(true, xml, true, list, r"C:\New\estus.exe");
        assert!(s.exists);
        assert!(s.enabled);
        assert_eq!(s.stored_exe_path.as_deref(), Some(r"D:\Old\estus.exe"));
        assert!(s.working_directory.is_none());
        assert!(s.has_battery_restrictions);
        assert_eq!(s.last_run_time.as_deref(), Some("12/24/2026 8:30:15 PM"));
        assert_eq!(s.last_result.as_deref(), Some("267009"));
        assert!(!s.matches_current_exe);
        assert_eq!(s.stored_arguments.as_deref(), Some("--minimized"));
        assert!(s.matches_arguments);
    }

    #[test]
    fn test_parse_status_from_outputs_missing() {
        let s = parse_status_from_outputs(false, "", false, "", r"C:\Estus\estus.exe");
        assert!(!s.exists);
        assert!(!s.enabled);
        assert!(!s.matches_current_exe);
        assert!(!s.matches_arguments);
        assert!(s.stored_exe_path.is_none());
        assert!(s.stored_arguments.is_none());
        assert!(s.last_run_time.is_none());
        assert!(s.last_result.is_none());
    }

    #[test]
    fn test_sync_task_with_settings_when_disabled() {
        let res = sync_task_with_settings(false);
        assert!(!res.unwrap());
    }

    #[test]
    fn test_is_legacy_startup_entry() {
        // Run key values
        assert!(is_legacy_run_value("Estus", None));
        assert!(is_legacy_run_value("estus", Some(r"C:\Apps\something.exe")));
        assert!(is_legacy_run_value("  ESTUS  ", None));
        assert!(is_legacy_run_value(
            "EstusMonitor",
            Some(r#""C:\Program Files\Estus\estus.exe" --minimized"#)
        ));
        assert!(is_legacy_run_value("OldApp", Some(r"D:\Tools\ESTUS.EXE")));
        assert!(!is_legacy_run_value(
            "Steam",
            Some(r#""C:\Program Files (x86)\Steam\steam.exe" -silent"#)
        ));
        assert!(!is_legacy_run_value("OtherApp", None));

        // Startup folder shortcuts
        assert!(is_legacy_startup_shortcut("estus.lnk"));
        assert!(is_legacy_startup_shortcut("Estus.LNK"));
        assert!(is_legacy_startup_shortcut("Estus - Shortcut.lnk"));
        assert!(!is_legacy_startup_shortcut("Steam.lnk"));
        assert!(!is_legacy_startup_shortcut("estus.txt"));
        assert!(!is_legacy_startup_shortcut("not-estus.lnk"));
    }
}
