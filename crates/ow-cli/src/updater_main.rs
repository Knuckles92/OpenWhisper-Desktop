//! Installed entry point for the same updater used by the CLI.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(ow_cli::updater::run_updater_command(&args));
}
