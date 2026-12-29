//! Binary entry point for `openwhisper-rune`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use openwhisper_rune::{LaunchConfig, run};
use ow_app::bootstrap::maybe_run_update_health;
use ow_app::logging;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Headless snapshot mode (`--snap out.png --scene quick --size 1220x760`) skips DB & locks.
    let headless_snap = args.iter().any(|a| a == "--snap" || a == "--scene");
    if headless_snap && !cfg!(feature = "snap-tooling") {
        eprintln!(
            "Headless --snap/--scene capture requires `--features snap-tooling` (refusing to open a GUI window)."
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
