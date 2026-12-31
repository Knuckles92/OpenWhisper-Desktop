fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Rune opens secondary windows on the original Win32 UI thread. In debug
    // builds, two nested frames while opening the recording overlay alone
    // need nearly 1 MiB. Reserve address space, keeping the default commit.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        {
            const ICON: &str = "../../src-tauri/icons/icon.ico";
            println!("cargo:rerun-if-changed={ICON}");
            tauri_winres::WindowsResource::new()
                .set_icon(ICON)
                .set("ProductName", "RustyWhisper")
                .set("FileDescription", "RustyWhisper")
                .set("OriginalFilename", "openwhisper.exe")
                .compile()
                .expect("embed RustyWhisper Windows resources");
        }
        let arg = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            "/STACK:16777216"
        } else {
            "-Wl,--stack,16777216"
        };
        println!("cargo:rustc-link-arg-bin=openwhisper={arg}");
    }
}
