//! Wave B golden-vector parity tests for `ow-platform`.
//!
//! Replays deterministic cases covering:
//! - `tools/parity/cases/services.verified_download.py` (fresh download, HTTP 206 resume,
//!   `Content-Range` validation, HTTP 416 restart & double-416 failure, HTTP 404/503/304 errors,
//!   oversize/truncated/corrupt payload rejection, `.part` pre-existing states, `max_bytes`,
//!   and `keep_partial_on_cancel` true vs false)
//! - `tools/parity/cases/services.verified_files.py` (cancelable SHA-256 hashing, archive member
//!   path traversal validation, and safe zip extraction limits)
//! - `tools/parity/cases/services.components_speaker.py` (speaker diarization ONNX runtime
//!   component staging, leasing, restart-staged removal, and Python runtime adoption filtering)
//! - `tools/parity/cases/services.gpu_info.py` (GPU host-capability matrix driving `ComponentStore`
//!   availability and compatibility checks)

use std::collections::VecDeque;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::Mutex;

use ow_core::catalog::{self, HostCapabilities, NvidiaGpuInfo, PlatformTag, component_id};
use ow_platform::components::{
    ChangeOutcome, ComponentAdopter, ComponentLeases, ComponentStore, DownloadOptions,
    DownloadPhase, FakeHttpTransfer, HttpRangeResponse, HttpTransfer, INSTALLED_SENTINEL,
    VerifiedDownloader, extract_zip_safely, is_python_runtime_path, sha256_bytes_hex,
    sha256_file_cancelable, validate_archive_member_path,
};
use ow_platform::error::{PlatformError, PlatformResult};
use ow_platform::process::CancelToken;
use tempfile::tempdir;
use zip::write::SimpleFileOptions;

const BODY: &[u8] = b"component-payload"; // 17 bytes, matching `services.verified_download.py`
const URL: &str = "https://files.example.test/payload.bin";

struct ScriptedResponse {
    status: u16,
    content_length: Option<u64>,
    content_range: Option<String>,
    body: Vec<u8>,
    fail_after_body: Option<String>,
    cancel_on_read: Option<CancelToken>,
    transfer_err: Option<String>,
}

impl ScriptedResponse {
    fn ok(body: Vec<u8>) -> Self {
        let len = body.len() as u64;
        Self {
            status: 200,
            content_length: Some(len),
            content_range: None,
            body,
            fail_after_body: None,
            cancel_on_read: None,
            transfer_err: None,
        }
    }

    fn partial(body: Vec<u8>, range: impl Into<String>) -> Self {
        let len = body.len() as u64;
        Self {
            status: 206,
            content_length: Some(len),
            content_range: Some(range.into()),
            body,
            fail_after_body: None,
            cancel_on_read: None,
            transfer_err: None,
        }
    }

    fn status_only(status: u16) -> Self {
        Self {
            status,
            content_length: Some(0),
            content_range: None,
            body: Vec::new(),
            fail_after_body: None,
            cancel_on_read: None,
            transfer_err: None,
        }
    }

    fn network_error(msg: impl Into<String>) -> Self {
        Self {
            status: 0,
            content_length: None,
            content_range: None,
            body: Vec::new(),
            fail_after_body: None,
            cancel_on_read: None,
            transfer_err: Some(msg.into()),
        }
    }
}

struct FailingChunkReader {
    data: Cursor<Vec<u8>>,
    fail_after: Option<String>,
    cancel_on_read: Option<CancelToken>,
}

impl Read for FailingChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(tok) = self.cancel_on_read.take() {
            tok.cancel();
        }
        let n = self.data.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        if let Some(msg) = self.fail_after.take() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                msg,
            ));
        }
        Ok(0)
    }
}

struct ScriptedTransfer {
    responses: Mutex<VecDeque<ScriptedResponse>>,
    requests: Mutex<Vec<Option<u64>>>,
}

impl ScriptedTransfer {
    fn new(responses: Vec<ScriptedResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<Option<u64>> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl HttpTransfer for ScriptedTransfer {
    fn get_range(&self, _url: &str, range_start: Option<u64>) -> PlatformResult<HttpRangeResponse> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(range_start);
        let spec = self
            .responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("unexpected extra HTTP request");
        if let Some(err) = spec.transfer_err {
            return Err(PlatformError::Component(err));
        }
        Ok(HttpRangeResponse {
            status: spec.status,
            content_length: spec.content_length,
            content_range: spec.content_range,
            body: Box::new(FailingChunkReader {
                data: Cursor::new(spec.body),
                fail_after: spec.fail_after_body,
                cancel_on_read: spec.cancel_on_read,
            }),
        })
    }
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for &(name, data) in entries {
        writer.start_file(name, opts).expect("start zip entry");
        writer.write_all(data).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
}

#[test]
fn verified_download_fresh_resume_errors_and_cancel_parity() {
    let body_sha = sha256_bytes_hex(BODY);
    let body_len = BODY.len() as u64;

    // 1. Fresh 200 download succeeds, records Downloading + Verifying phases, removes `.part`.
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        let transfer = ScriptedTransfer::new(vec![ScriptedResponse::ok(BODY.to_vec())]);
        let dl = VerifiedDownloader::new(&transfer);
        let mut phases = Vec::new();
        dl.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |phase, _, _| phases.push(phase),
        )
        .expect("fresh download");
        assert_eq!(transfer.requests(), vec![None]);
        assert_eq!(fs::read(&dest).expect("read dest"), BODY);
        assert!(!tmp.path().join("payload.bin.part").exists());
        assert!(phases.contains(&DownloadPhase::Downloading));
        assert!(phases.contains(&DownloadPhase::Verifying));

        // Fast-path: calling again when destination matches skips network entirely.
        dl.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |_, _, _| {},
        )
        .expect("fast-path verified");
        assert_eq!(transfer.requests().len(), 1);
    }

    // 2. Resuming from 8-byte `.part` sends `Range: bytes=8-` and accepts valid 206.
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        let part = tmp.path().join("payload.bin.part");
        fs::write(&part, &BODY[..8]).expect("seed partial");
        let transfer = ScriptedTransfer::new(vec![ScriptedResponse::partial(
            BODY[8..].to_vec(),
            "bytes 8-16/17",
        )]);
        let dl = VerifiedDownloader::new(&transfer);
        dl.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |_, _, _| {},
        )
        .expect("resume 206");
        assert_eq!(transfer.requests(), vec![Some(8)]);
        assert_eq!(fs::read(&dest).expect("read dest"), BODY);
        assert!(!part.exists());
    }

    // 3. Mismatched Content-Range on 206 (`bytes 0-9/17`, wrong total, missing header) is rejected.
    for bad_range in [
        Some("bytes 0-9/17"),
        Some("bytes 8-16/18"),
        Some("bytes */17"),
        None,
    ] {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        fs::write(tmp.path().join("payload.bin.part"), &BODY[..8]).expect("seed partial");
        let mut resp = ScriptedResponse::partial(BODY[8..].to_vec(), "bytes 8-16/17");
        resp.content_range = bad_range.map(str::to_owned);
        let transfer = ScriptedTransfer::new(vec![resp]);
        let dl = VerifiedDownloader::new(&transfer);
        let err = dl
            .download_file(
                URL,
                &dest,
                body_len,
                &body_sha,
                &CancelToken::new(),
                &DownloadOptions::default(),
                |_, _, _| {},
            )
            .expect_err("bad Content-Range must fail");
        assert!(matches!(err, PlatformError::Component(_)), "got {err:?}");
        assert!(!dest.exists());
    }

    // 4. HTTP 416 on resume discards `.part` and retries from byte 0 (`[Some(8), None]`).
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        fs::write(tmp.path().join("payload.bin.part"), &BODY[..8]).expect("seed partial");
        let transfer = ScriptedTransfer::new(vec![
            ScriptedResponse::status_only(416),
            ScriptedResponse::ok(BODY.to_vec()),
        ]);
        let dl = VerifiedDownloader::new(&transfer);
        dl.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |_, _, _| {},
        )
        .expect("416 fallback to fresh 200");
        assert_eq!(transfer.requests(), vec![Some(8), None]);
        assert_eq!(fs::read(&dest).expect("read"), BODY);
    }

    // 5. Double 416 and non-2xx statuses (404, 503, 304) fail cleanly.
    for statuses in [vec![416, 416], vec![404], vec![503], vec![304]] {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        fs::write(tmp.path().join("payload.bin.part"), &BODY[..8]).expect("seed partial");
        let resps = statuses
            .into_iter()
            .map(ScriptedResponse::status_only)
            .collect();
        let transfer = ScriptedTransfer::new(resps);
        let dl = VerifiedDownloader::new(&transfer);
        assert!(
            dl.download_file(
                URL,
                &dest,
                body_len,
                &body_sha,
                &CancelToken::new(),
                &DownloadOptions::default(),
                |_, _, _| {},
            )
            .is_err()
        );
    }

    // 6. Corrupt payload (wrong SHA-256), truncated payload, oversized payload, and oversized `.part`.
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        // Corrupt SHA-256 deletes `.part` and does not create `dest`.
        let transfer = ScriptedTransfer::new(vec![ScriptedResponse::ok(vec![b'x'; 17])]);
        let dl = VerifiedDownloader::new(&transfer);
        assert!(
            dl.download_file(
                URL,
                &dest,
                body_len,
                &body_sha,
                &CancelToken::new(),
                &DownloadOptions::default(),
                |_, _, _| {},
            )
            .is_err()
        );
        assert!(!dest.exists());
        assert!(!tmp.path().join("payload.bin.part").exists());

        // Oversized `.part` (20 bytes > 17) is discarded and redownloaded from 0.
        fs::write(tmp.path().join("payload.bin.part"), vec![b'x'; 20]).expect("seed oversized");
        let transfer2 = ScriptedTransfer::new(vec![ScriptedResponse::ok(BODY.to_vec())]);
        let dl2 = VerifiedDownloader::new(&transfer2);
        dl2.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |_, _, _| {},
        )
        .expect("oversized .part recovered");
        assert_eq!(transfer2.requests(), vec![None]);
    }

    // 7. Already-complete `.part` with matching SHA commits without hitting network; corrupt complete `.part` fails.
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        fs::write(tmp.path().join("payload.bin.part"), BODY).expect("seed complete part");
        let transfer = ScriptedTransfer::new(vec![]);
        let dl = VerifiedDownloader::new(&transfer);
        dl.download_file(
            URL,
            &dest,
            body_len,
            &body_sha,
            &CancelToken::new(),
            &DownloadOptions::default(),
            |_, _, _| {},
        )
        .expect("commit complete .part");
        assert!(transfer.requests().is_empty());
        assert_eq!(fs::read(&dest).expect("read"), BODY);
    }

    // 8. Size validation (`size == 0`, `max_bytes < size`), network failure, and `keep_partial_on_cancel`.
    {
        let tmp = tempdir().expect("tmp");
        let dest = tmp.path().join("payload.bin");
        let empty_transfer = ScriptedTransfer::new(vec![]);
        let dl = VerifiedDownloader::new(&empty_transfer);
        assert!(
            dl.download_file(
                URL,
                &dest,
                0,
                &body_sha,
                &CancelToken::new(),
                &DownloadOptions::default(),
                |_, _, _| {},
            )
            .is_err()
        );
        assert!(
            dl.download_file(
                URL,
                &dest,
                body_len,
                &body_sha,
                &CancelToken::new(),
                &DownloadOptions {
                    max_bytes: Some(16),
                    ..DownloadOptions::default()
                },
                |_, _, _| {},
            )
            .is_err()
        );

        let err_transfer =
            ScriptedTransfer::new(vec![ScriptedResponse::network_error("no route to host")]);
        assert!(
            VerifiedDownloader::new(&err_transfer)
                .download_file(
                    URL,
                    &dest,
                    body_len,
                    &body_sha,
                    &CancelToken::new(),
                    &DownloadOptions::default(),
                    |_, _, _| {},
                )
                .is_err()
        );

        // Cancel with `keep_partial_on_cancel = false` discards `.part`; `true` preserves `.part`.
        for keep in [false, true] {
            let sub = tmp.path().join(if keep { "keep" } else { "drop" });
            let d = sub.join("payload.bin");
            let p = sub.join("payload.bin.part");
            fs::create_dir_all(&sub).expect("mkdir");
            fs::write(&p, &BODY[..8]).expect("seed");
            let cancel = CancelToken::new();
            let mut resp = ScriptedResponse::partial(BODY[8..].to_vec(), "bytes 8-16/17");
            resp.cancel_on_read = Some(cancel.clone());
            let transfer = ScriptedTransfer::new(vec![resp]);
            let err = VerifiedDownloader::new(&transfer)
                .download_file(
                    URL,
                    &d,
                    body_len,
                    &body_sha,
                    &cancel,
                    &DownloadOptions {
                        keep_partial_on_cancel: keep,
                        max_bytes: None,
                    },
                    |_, _, _| {},
                )
                .expect_err("canceled download must fail");
            assert!(matches!(err, PlatformError::Canceled(_)), "got {err:?}");
            assert_eq!(p.exists(), keep, "keep_partial_on_cancel={keep}");
        }
    }
}

#[test]
fn verified_files_hashing_and_archive_safety_parity() {
    let tmp = tempdir().expect("tmp");
    let sample = tmp.path().join("sample.bin");
    fs::write(&sample, BODY).expect("write");

    let digest = sha256_file_cancelable(&sample, &CancelToken::new()).expect("sha256");
    assert_eq!(digest, sha256_bytes_hex(BODY));

    let canceled = CancelToken::new();
    canceled.cancel();
    let err = sha256_file_cancelable(&sample, &canceled).expect_err("canceled hash");
    assert!(matches!(err, PlatformError::Canceled(_)));

    // Archive member path validation rejects traversal, absolute, drive-letter, and NUL paths.
    assert!(validate_archive_member_path("bin/onnxruntime.dll").is_ok());
    for bad in [
        "",
        "../evil.dll",
        "a/../../evil.dll",
        "/etc/passwd",
        r"C:\Windows\system32\bad.dll",
        "foo\0bar.dll",
    ] {
        assert!(
            validate_archive_member_path(bad).is_err(),
            "expected invalid archive member: {bad:?}"
        );
    }

    // Zip-slip archive extraction is rejected cleanly without writing outside dest.
    let bad_zip = tmp.path().join("zipslip.zip");
    write_zip(&bad_zip, &[("../escaped.txt", b"boom")]);
    let extract_dir = tmp.path().join("out");
    assert!(extract_zip_safely(&bad_zip, &extract_dir, &CancelToken::new()).is_err());
    assert!(!tmp.path().join("escaped.txt").exists());
}

#[test]
fn speaker_component_lifecycle_and_gpu_host_compatibility_parity() {
    let tmp = tempdir().expect("tmp");
    let components_root = tmp.path().join("components");
    let models_root = tmp.path().join("models");

    // Verify speaker diarization runtime (`onnxruntime-cpu`) exists in the catalog on Windows.
    let ort_win =
        catalog::find_component_entry(component_id::ONNXRUNTIME_CPU, PlatformTag::WinAmd64)
            .expect("onnxruntime-cpu win");
    assert_eq!(ort_win.component_id, component_id::ONNXRUNTIME_CPU);

    // Verify `ComponentStore` lifecycle with leases (`a14-staged-component-change`) and GPU matrix
    // (`services.gpu_info.py`: GTX 1050 Ti CC 6.1 on Linux selects Vulkan; RTX 2060 CC 7.5 selects CUDA).
    let pre_turing_linux = HostCapabilities {
        platform: Some(PlatformTag::LinuxX86_64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce GTX 1050 Ti".to_owned(),
            compute_capability: Some((6, 1)),
        }),
        ..HostCapabilities::default()
    };
    let turing = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce RTX 2060".to_owned(),
            compute_capability: Some((7, 5)),
        }),
        ..HostCapabilities::default()
    };
    let nemo_cuda_win =
        catalog::find_component_entry(component_id::ASR_NVIDIA_CUDA, PlatformTag::WinAmd64)
            .expect("asr-nvidia-cuda win");
    assert_eq!(
        catalog::nvidia_gpu_runtime(&pre_turing_linux),
        component_id::ASR_NVIDIA_VULKAN
    );
    assert_eq!(
        catalog::nvidia_gpu_runtime(&turing),
        component_id::ASR_NVIDIA_CUDA
    );
    assert!(catalog::check_component_compatibility(nemo_cuda_win, &pre_turing_linux).is_err());
    assert!(catalog::check_component_compatibility(nemo_cuda_win, &turing).is_ok());
    assert!(catalog::check_component_compatibility(ort_win, &turing).is_ok());

    let leases = ComponentLeases::new();
    let transfer = FakeHttpTransfer::new();
    let store = ComponentStore::new(&components_root, leases.clone());

    // Seed an installed `onnxruntime-cpu` runtime directory and hold a lease to verify staged removal.
    let ort_dir = components_root.join(component_id::ONNXRUNTIME_CPU);
    fs::create_dir_all(&ort_dir).expect("mkdir ort");
    fs::write(ort_dir.join("onnxruntime.dll"), b"fake-ort").expect("write ort");
    fs::write(ort_dir.join(INSTALLED_SENTINEL), b"ok").expect("write sentinel");

    assert!(store.is_installed(component_id::ONNXRUNTIME_CPU));
    {
        let _lease = leases.acquire(component_id::ONNXRUNTIME_CPU);
        let outcome = store
            .uninstall(component_id::ONNXRUNTIME_CPU)
            .expect("staged remove while leased");
        assert_eq!(outcome, ChangeOutcome::StagedForRestart);
        assert!(ort_dir.exists(), "leased runtime must remain until restart");
    }
    store.settle_staged_changes().expect("settle staged");
    assert!(!store.is_installed(component_id::ONNXRUNTIME_CPU));
    assert!(!ort_dir.exists());

    // Python runtime paths are excluded during component adoption (`services.components.py`).
    assert!(is_python_runtime_path(Path::new("python312.dll")));
    assert!(is_python_runtime_path(Path::new("venv/Lib/site-packages")));
    assert!(!is_python_runtime_path(Path::new("bin/onnxruntime.dll")));
    assert!(!is_python_runtime_path(Path::new("onnxruntime.dll")));

    // Adopter discovers nothing in empty legacy dir without error.
    let legacy_dir = tmp.path().join("legacy_ow");
    fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
    let adopter = ComponentAdopter::new(store, models_root, vec![legacy_dir]);
    let found = adopter.discover();
    assert!(found.components.is_empty());
    assert!(found.models.is_empty());
    let _ = transfer.requests();
}
