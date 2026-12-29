//! Native libraries with process-global GGML registrations require their own executable.
use ow_engine::runtime::{NemoApi, find_runtime_library};
use std::path::Path;

#[test]
#[ignore = "requires an installed NeMo runtime in OPENWHISPER_RUNTIME_DIR, off PATH"]
fn load_runtime_with_sibling_dlls() {
    let root = std::env::var_os("OPENWHISPER_RUNTIME_DIR").expect("set OPENWHISPER_RUNTIME_DIR");
    let dll = find_runtime_library(Path::new(&root)).expect("locate NeMo runtime");
    NemoApi::load_or_get(&dll).expect("resolve bundled DLLs and bind the NeMo API");
}
