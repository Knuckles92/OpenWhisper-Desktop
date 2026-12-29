//! Installed entry point for the same updater used by the CLI.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    let code = ow_cli::updater::run_updater_with_reporter(
        &args,
        ow_platform::updater::windows_reporter::show_update_error,
    );
    #[cfg(not(windows))]
    let code = ow_cli::updater::run_updater_command(&args);
    std::process::exit(code);
}
