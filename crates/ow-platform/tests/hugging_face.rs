//! Opt-in network check for the production model downloader. Request only the
//! tail of the pinned GGUF to exercise redirects, TLS and resumable transfers.
use ow_core::catalog::find_speech_model;
use ow_platform::components::{HttpTransfer, ReqwestHttpTransfer};
use std::io::Read;

#[test]
#[ignore = "contacts Hugging Face and its model storage service"]
fn resume_parakeet_v3_download() {
    let model = find_speech_model("parakeet-v3").unwrap();
    let weights = model
        .artifacts
        .iter()
        .find(|a| a.name.ends_with(".gguf"))
        .unwrap();
    let start = weights.size_bytes - 1024;
    let client = ReqwestHttpTransfer::new().unwrap();
    let response = client.get_range(weights.url, Some(start)).unwrap();
    assert_eq!(response.status, 206);
    let range = format!(
        "bytes {start}-{}/{}",
        weights.size_bytes - 1,
        weights.size_bytes
    );
    assert_eq!(response.content_range.as_deref(), Some(range.as_str()));
    let mut bytes = Vec::new();
    response.body.take(1025).read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len(), 1024);
}
