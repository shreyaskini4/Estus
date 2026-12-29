#![windows_subsystem = "windows"]

pub mod accuracy_check;
pub mod advisor;
pub mod analytics;
pub mod app_core;
pub mod autostart;
pub mod db;
pub mod etw;
pub mod etw_correlate;
pub mod etw_diag;
pub mod etw_disk;
pub mod etw_procs;
pub mod etw_session;
pub mod export;
pub mod health_alerts;
pub mod logger;
mod process_util;
pub mod procs;
pub mod projection;
mod screenshot;
pub mod single_instance;
pub mod smart;
pub mod smart_health;
pub mod spike_alerts;
pub mod theme;
pub mod ui;
pub mod update_check;
pub mod webhooks;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

static LAUNCHED_MINIMIZED: AtomicBool = AtomicBool::new(false);

/// Returns `true` if this process was launched with `--minimized` or `--tray`.
pub fn launched_minimized() -> bool {
    LAUNCHED_MINIMIZED.load(Ordering::Relaxed)
}

/// Checks CLI arguments for `--minimized` or `--tray` (trimmed, ASCII case-insensitive).
fn parse_start_minimized(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| {
        let trimmed = arg.trim();
        trimmed.eq_ignore_ascii_case("--minimized") || trimmed.eq_ignore_ascii_case("--tray")
    })
}

fn main() -> eframe::Result<()> {
    // Install panic hook so uncaught panics are captured into estus.log and ETW session is stopped
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        crate::app_core::stop_active_etw();
        crate::etw::stop_stale_session();
        let panic_msg = crate::logger::format_panic_info(panic_info);
        crate::logger::log_error(&panic_msg);
        default_hook(panic_info);
    }));

    // Parse startup flags and log startup context immediately (before single-instance check exits)
    // so we can tell whether Task Scheduler launched the process at all and with what args/CWD/exe path.
    let cli_args: Vec<String> = std::env::args().collect();
    let start_minimized = parse_start_minimized(&cli_args);
    LAUNCHED_MINIMIZED.store(start_minimized, Ordering::Relaxed);
    let cwd = std::env::current_dir();
    let exe = std::env::current_exe();
    crate::logger::log_info(&format!(
        "Process start: args={cli_args:?}, start_minimized={start_minimized}, cwd={cwd:?}, exe={exe:?}"
    ));

    // Hidden screenshot capture mode (renders sample data at 1000x680, saves PNG, exits)
    if let Some((out_path, tab)) = crate::screenshot::parse_screenshot_args(&cli_args) {
        return crate::screenshot::run_screenshot(out_path, tab);
    }

    // Single-instance guard: if another instance is running, bring it forward (unless --minimized) and exit cleanly
    let single_instance = Arc::new(crate::single_instance::acquire_or_activate_with_mode(
        start_minimized,
    ));

    crate::logger::log_info(&format!(
        "Estus starting up (minimized: {})",
        start_minimized
    ));

    // 1. Load settings and create shared application state
    let settings = app_core::Settings::load();
    let state = app_core::new_app_state(settings.clone());

    if start_minimized
        && let Ok(mut s) = state.lock()
    {
        s.show_window = false;
        s.is_logon_startup = true;
    }

    // 2. Ensure application data and log directories exist on startup
    app_core::init_app_environment(&state);

    // 2b. Remove any legacy Run-key or Startup-folder autostart entries
    crate::autostart::cleanup_legacy_autostart();

    // 3. Self-heal autostart task on startup if enabled and missing/stale/restricted
    app_core::self_heal_autostart(&state);

    // 4. Clean up any stale ETW session from a previous crash and start background workers
    crate::etw::stop_stale_session();
    let _threads = app_core::start_background_threads(Arc::clone(&state), start_minimized);

    // 4b. Check GitHub Releases once per day in the background (if enabled)
    let update_state = Arc::clone(&state);
    crate::update_check::spawn_daily_check(Arc::clone(&state), move |info| {
        if let Some(u) = info
            && let Ok(mut s) = update_state.lock()
        {
            s.available_update = Some(u);
            s.mark_data_changed();
        }
    });

    // 5. Initialize system tray
    let tray_bundle = app_core::init_tray().ok();

    // 6. Configure native window options
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Estus")
            .with_visible(!start_minimized)
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    let single_instance_main = Arc::clone(&single_instance);
    let state_for_ui = Arc::clone(&state);
    let res = eframe::run_native(
        "Estus",
        native_options,
        Box::new(move |cc| {
            theme::configure_fonts(&cc.egui_ctx);
            if let Ok(mut s) = state_for_ui.lock() {
                s.set_egui_ctx(cc.egui_ctx.clone());
            }
            let mut app = ui::EstusApp::new(Arc::clone(&state_for_ui));

            // Spawn activation event listener thread so external launches restore/focus this instance
            let act_state = Arc::clone(&state_for_ui);
            let act_ctx = cc.egui_ctx.clone();
            let act_guard = Arc::clone(&single_instance);
            std::thread::Builder::new()
                .name("estus-activation-listener".to_string())
                .spawn(move || loop {
                    if let Ok(s) = act_state.lock()
                        && s.should_quit {
                            break;
                        }
                    if act_guard.wait_for_activation(200) {
                        crate::logger::log_info("Activation signal received; unhiding and focusing window");
                        if let Ok(mut s) = act_state.lock() {
                            s.show_window = true;
                        }
                        act_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        act_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        act_ctx.request_repaint();
                    }
                })
                .expect("Failed to spawn activation listener thread");

            if let Some((tray, show_id, quit_id)) = tray_bundle {
                // Spawn tray event handler thread with egui Context so tray clicks instantly wake and show UI
                let state_clone = Arc::clone(&state_for_ui);
                let ctx_clone = cc.egui_ctx.clone();
                let show_id_clone = show_id.clone();
                let quit_id_clone = quit_id.clone();

                std::thread::Builder::new()
                    .name("estus-tray-listener".to_string())
                    .spawn(move || loop {
                        let show = app_core::handle_tray_events(&state_clone, &show_id_clone, &quit_id_clone);
                        if show {
                            ctx_clone.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                            ctx_clone.send_viewport_cmd(egui::ViewportCommand::Focus);
                            ctx_clone.request_repaint();
                        }
                        if let Ok(s) = state_clone.lock()
                            && s.should_quit {
                                crate::app_core::stop_active_etw();
                                crate::etw::stop_stale_session();
                                app_core::take_exit_snapshot(&state_clone);
                                ctx_clone.send_viewport_cmd(egui::ViewportCommand::Close);
                                std::process::exit(0);
                            }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    })
                    .expect("Failed to spawn tray event listener thread");

                // Keep tray icon alive in the app instance
                app.set_tray(tray, show_id, quit_id);
            }

            Ok(Box::new(app))
        }),
    );

    // Take a final snapshot and stop any ETW trace session on graceful app exit
    crate::app_core::stop_active_etw();
    crate::etw::stop_stale_session();
    app_core::take_exit_snapshot(&state);

    // Keep primary instance mutex guard alive until process exit
    drop(single_instance_main);

    if let Err(ref e) = res {
        crate::logger::log_error(&format!("eframe::run_native returned error: {e}"));
    }
    res
}

#[cfg(test)]
mod perdrive_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_start_minimized() {
        let s = |vals: &[&str]| vals.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        assert!(!parse_start_minimized(&s(&[])));
        assert!(!parse_start_minimized(&s(&["estus.exe"])));
        assert!(!parse_start_minimized(&s(&["--minimized"]))); // argv[0] skipped
        assert!(parse_start_minimized(&s(&["estus.exe", "--minimized"])));
        assert!(parse_start_minimized(&s(&["estus.exe", "--MINIMIZED"])));
        assert!(parse_start_minimized(&s(&["estus.exe", "  --Minimized  "])));
        assert!(parse_start_minimized(&s(&["estus.exe", "--tray"])));
        assert!(parse_start_minimized(&s(&["estus.exe", " --TRAY "])));
        assert!(parse_start_minimized(&s(&["estus.exe", "--foo", "--tray"])));
        assert!(!parse_start_minimized(&s(&["estus.exe", "--other"])));
    }
}
