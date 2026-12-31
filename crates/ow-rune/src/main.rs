//! Binary entry point for `openwhisper-rune`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use openwhisper_rune::{LaunchConfig, run, verify_bundled_ui};
use ow_app::bootstrap::maybe_run_update_health;
use ow_app::logging;
use std::path::PathBuf;

fn main() {
    // The speech engine re-executes the desktop binary for each local model.
    // Its inherited pipes must be handled before profile locking or UI startup.
    ow_engine::native_worker::run_if_requested();
    let args: Vec<String> = std::env::args().collect();
    // Setup and installed self-tests run this before opening the user profile.
    if args.get(1).is_some_and(|a| a == "--verify-bundled-ui") {
        std::process::exit(i32::from(!verify_bundled_ui()));
    }
    // The channel configuration copied from Settings points at current_exe().
    // Match the other desktop entry point before initializing any UI or hooks.
    if matches!(
        args.get(1).map(String::as_str),
        Some(
            "-h" | "--help"
                | "--version"
                | "--diagnostics"
                | "--export-log"
                | "--self-test"
                | "--workflow-smoke"
                | "--api"
                | "--mcp"
                | "--channel"
        )
    ) {
        std::process::exit(ow_cli::run_cli(&args[1..]));
    }

    // Headless tooling mode (`--snap`, `--scene`, `--video`, `--script`, `--strip`, `--tree`)
    // skips DB & locks and refuses to open a GUI window if `snap-tooling` is not compiled in.
    let headless_snap = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--snap"
                | "--scene"
                | "--video"
                | "--script"
                | "--strip"
                | "--tree"
                | "--list-scenes"
                | "--plan"
                | "--rune-snap"
                | "--rune-scene"
                | "--rune-video"
                | "--rune-script"
        ) || a.starts_with("--snap=")
            || a.starts_with("--scene=")
            || a.starts_with("--video=")
            || a.starts_with("--script=")
    });
    if headless_snap && !cfg!(feature = "snap-tooling") {
        eprintln!(
            "Headless tooling flags (--snap/--scene/--video/--script) require `--features snap-tooling` (refusing to open a GUI window)."
        );
        std::process::exit(2);
    }
    let demo_mode = args.iter().any(|a| a == "--demo");

    if !headless_snap {
        let _ = logging::init();
        if let Some(code) = maybe_run_update_health(&args, None, None, None) {
            std::process::exit(code);
        }
    }

    let mut data_dir = std::env::var_os("OPENWHISPER_DATA_DIR").map(PathBuf::from);
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--data-dir" && i + 1 < args.len() {
            data_dir = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    run(LaunchConfig {
        data_dir,
        demo_mode,
        headless_snap,
    });
}
