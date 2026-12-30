// Prevents additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    ow_engine::native_worker::run_if_requested();
    // The public Python entry point also works without a desktop. Dispatch
    // before setup, single-instance handling, OS hooks or profile migration.
    if let Some(first) = std::env::args_os().nth(1)
        && matches!(
            first.to_str(),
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
        )
    {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        std::process::exit(ow_cli::run_cli(&args));
    }
    openwhisper_app_lib::run();
}
