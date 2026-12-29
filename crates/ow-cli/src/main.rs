#![forbid(unsafe_code)]

fn main() {
    ow_engine::native_worker::run_if_requested();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = ow_cli::run_cli(&args);
    std::process::exit(code);
}
