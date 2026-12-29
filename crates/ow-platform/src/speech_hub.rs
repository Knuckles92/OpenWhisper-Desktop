//! Explicit public repository lookups for user-selected GGUF speech models.
//! Never accept a download URL or destination path from the webview.
use crate::components::{
    DownloadOptions, DownloadPhase, HttpRangeResponse, HttpTransfer, ReqwestHttpTransfer,
    VerifiedDownloader, sha256_file_cancelable,
};
use crate::process::CancelToken;
use ow_core::settings::HfAccessPolicy;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use url::Url;

const MAX_CATALOG: u64 = 4 * 1024 * 1024;
const MAX_MODEL: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HubFile {
    pub repository: String,
    pub revision: String,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub struct AccessDenied {
    pub status: &'static str,
    pub message: &'static str,
}

/// Ask and offline apply to the metadata request as well as the weights.
pub fn authorize(
    policy: HfAccessPolicy,
    offline: Option<&str>,
    consent: bool,
) -> Result<(), AccessDenied> {
    if ow_core::hf_access::is_hf_hub_offline(offline) {
        return Err(AccessDenied {
            status: "offline",
            message: "Hugging Face access is disabled by HF_HUB_OFFLINE.",
        });
    }
    match policy {
        HfAccessPolicy::Never => Err(AccessDenied {
            status: "offline",
            message: "Hugging Face access is disabled by your offline policy.",
        }),
        HfAccessPolicy::Ask if !consent => Err(AccessDenied {
            status: "consent_required",
            message: "Confirm access to Hugging Face first.",
        }),
        _ => Ok(()),
    }
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            host == "huggingface.co"
                || host.ends_with(".huggingface.co")
                || host.ends_with(".hf.co")
        })
}

struct HubTransport(reqwest::blocking::Client);

impl HttpTransfer for HubTransport {
    fn get_range(&self, url: &str, start: Option<u64>) -> crate::PlatformResult<HttpRangeResponse> {
        let url = Url::parse(url)
            .ok()
            .filter(allowed)
            .ok_or_else(|| crate::PlatformError::InvalidInput("Invalid model host.".into()))?;
        let metadata = url.path().starts_with("/api/models/");
        let mut request = self.0.get(url);
        if metadata {
            request = request.timeout(Duration::from_secs(60));
        }
        ReqwestHttpTransfer::send_range(request, start)
    }
}

/// HTTPS and public Hugging Face origins only. No credentials or local tokens.
pub fn transport() -> Result<impl HttpTransfer, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("OpenWhisper/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(1800))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 8 && allowed(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| "Could not initialize the Hugging Face connection.".to_owned())?;
    Ok(HubTransport(client))
}

fn valid_repository(repository: &str) -> bool {
    repository.split('/').count() == 2
        && repository.split('/').all(|part| {
            (1..=96).contains(&part.len())
                && !part.starts_with(['.', '-'])
                && !part.ends_with(['.', '-'])
                && !part.contains("..")
                && !part.contains("--")
                && !part.ends_with(".git")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

fn relative(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.contains(['\\', ':', '*', '?', '[', ']', '#', '%'])
                && !part.chars().any(char::is_control)
        })
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolve only the file listing. A selected revision must still match this
/// public index when the user consents to fetching a file.
pub fn discover(
    http: &dyn HttpTransfer,
    repository: &str,
    subfolder: &str,
) -> Result<Vec<HubFile>, String> {
    let repo = repository.trim();
    if !valid_repository(repo) {
        return Err("Enter a Hugging Face repository as owner/model.".into());
    }
    let sub = subfolder.trim().replace('\\', "/");
    if sub.starts_with('/') || (!sub.is_empty() && !relative(sub.trim_end_matches('/'))) {
        return Err("Choose a relative repository subfolder.".into());
    }
    let folder = sub.trim_end_matches('/');
    let url = format!("https://huggingface.co/api/models/{repo}?blobs=true");
    let response = http
        .get_range(&url, None)
        .map_err(|_| "Could not reach Hugging Face.".to_owned())?;
    if response.status != 200 {
        return Err(format!(
            "Could not list this public repository (HTTP {}).",
            response.status
        ));
    }
    let mut bytes = Vec::new();
    response
        .body
        .take(MAX_CATALOG + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the repository file list.".to_owned())?;
    if bytes.len() as u64 > MAX_CATALOG {
        return Err("The repository file list is too large.".into());
    }
    let data: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "The repository returned invalid metadata.".to_owned())?;
    let revision = data["sha"]
        .as_str()
        .filter(|s| hex(s, 40))
        .ok_or("The repository did not supply a valid revision.")?;
    let files = data["siblings"]
        .as_array()
        .ok_or("Missing repository file list.")?;
    let mut found = Vec::new();
    for entry in files {
        let Some(name) = entry["rfilename"].as_str() else {
            continue;
        };
        if !relative(name)
            || !name.to_ascii_lowercase().ends_with(".gguf")
            || !(folder.is_empty()
                || name
                    .strip_prefix(folder)
                    .is_some_and(|p| p.starts_with('/')))
        {
            continue;
        }
        let Some(digest) = entry["lfs"]["sha256"].as_str().filter(|s| hex(s, 64)) else {
            continue;
        };
        let Some(size) = entry["lfs"]["size"]
            .as_u64()
            .filter(|n| (1..=MAX_MODEL).contains(n))
        else {
            continue;
        };
        found.push(HubFile {
            repository: repo.into(),
            revision: revision.into(),
            filename: name.into(),
            size_bytes: size,
            sha256: digest.to_ascii_lowercase(),
        });
    }
    found.sort_by(|a, b| a.filename.cmp(&b.filename));
    Ok(found)
}

/// Install verified data under its digest, without using remote filenames
/// for filesystem access. A failed inspection drops the private staging tree.
pub fn download(
    http: &dyn HttpTransfer,
    root: &Path,
    file: &HubFile,
    cancel: &CancelToken,
    inspect: impl FnOnce(&Path) -> Result<(), String>,
    progress: impl FnMut(DownloadPhase, u64, u64),
) -> Result<PathBuf, String> {
    if cancel.is_canceled() {
        return Err("Download canceled.".into());
    }
    if !discover(http, &file.repository, "")?.contains(file) {
        return Err("This repository changed. Find the model again before downloading.".into());
    }
    if cancel.is_canceled() {
        return Err("Download canceled.".into());
    }
    let mut url = Url::parse("https://huggingface.co/").expect("fixed origin");
    url.path_segments_mut()
        .expect("HTTPS URL")
        .extend(file.repository.split('/'))
        .push("resolve")
        .push(&file.revision)
        .extend(file.filename.split('/'));
    let directory = root.join("custom-gguf");
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    if !directory.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("The custom model folder must be a local directory.".into());
    }
    let destination = directory.join(format!("{}.gguf", file.sha256));
    if let Ok(meta) = destination.symlink_metadata() {
        if !meta.is_file()
            || meta.len() != file.size_bytes
            || sha256_file_cancelable(&destination, cancel).map_err(|e| e.to_string())?
                != file.sha256
        {
            return Err("A different file already exists at the model destination.".into());
        }
        inspect(&destination)?;
        if cancel.is_canceled() {
            return Err("Download canceled.".into());
        }
        return Ok(destination);
    }
    let stage = tempfile::tempdir_in(directory).map_err(|e| e.to_string())?;
    let path = stage.path().join("model.gguf");
    VerifiedDownloader::new(http)
        .download_file(
            url.as_str(),
            &path,
            file.size_bytes,
            &file.sha256,
            cancel,
            &DownloadOptions {
                max_bytes: Some(MAX_MODEL),
                ..Default::default()
            },
            progress,
        )
        .map_err(|e| e.to_string())?;
    inspect(&path)?;
    if cancel.is_canceled() {
        return Err("Download canceled.".into());
    }
    tempfile::TempPath::try_from_path(path)
        .and_then(|path| path.persist_noclobber(&destination).map_err(|e| e.error))
        .map_err(|e| e.to_string())?;
    Ok(destination)
}

/// Only one custom model transfer at once. Never cancel unrelated component
/// installs, and release the slot on every worker exit.
#[derive(Default)]
pub struct HubDownloads(Mutex<Option<CancelToken>>);
pub struct HubDownload<'a> {
    owner: &'a HubDownloads,
    pub cancel: CancelToken,
}
impl HubDownloads {
    pub fn start(&self) -> Result<HubDownload<'_>, String> {
        let mut slot = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return Err("A custom model download is already running.".into());
        }
        let cancel = CancelToken::new();
        *slot = Some(cancel.clone());
        Ok(HubDownload {
            owner: self,
            cancel,
        })
    }
    pub fn cancel(&self) {
        if let Some(token) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            token.cancel();
        }
    }
}
impl Drop for HubDownload<'_> {
    fn drop(&mut self) {
        self.owner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sha256_bytes_hex;
    use serde_json::json;
    use std::io::Cursor;

    #[derive(Default)]
    struct Fake(Mutex<Vec<String>>);
    impl HttpTransfer for Fake {
        fn get_range(&self, url: &str, _: Option<u64>) -> crate::PlatformResult<HttpRangeResponse> {
            self.0.lock().unwrap().push(url.into());
            let body = if url.contains("/api/models/") {
                let digest = sha256_bytes_hex(b"GGUF");
                let lfs = json!({"size":4,"sha256":digest});
                serde_json::to_vec(&json!({
                    "sha": "a".repeat(40), "siblings":[
                        {"rfilename":"nested/whisper small.gguf","lfs":lfs},
                        {"rfilename":"root.gguf","lfs":lfs},
                        {"rfilename":"nested2/other.gguf","lfs":lfs},
                        {"rfilename":"nested/unverified.gguf"},
                        {"rfilename":"nested/../unsafe.gguf","lfs":lfs},
                        {"rfilename":"nested/weights.bin","lfs":lfs},
                        {"rfilename":"nested/big.gguf","lfs":{"size":MAX_MODEL+1,"sha256":digest}}
                    ]
                }))
                .unwrap()
            } else {
                b"GGUF".to_vec()
            };
            Ok(HttpRangeResponse {
                status: 200,
                content_length: Some(body.len() as u64),
                content_range: None,
                body: Box::new(Cursor::new(body)),
            })
        }
    }

    #[test]
    fn consent_and_origin_are_checked_before_access() {
        for policy in [
            HfAccessPolicy::Ask,
            HfAccessPolicy::Never,
            HfAccessPolicy::Always,
        ] {
            for consent in [true, false] {
                let error = authorize(policy, Some(" YES "), consent).unwrap_err();
                assert_eq!(error.status, "offline");
                assert!(error.message.contains("HF_HUB_OFFLINE"));
            }
        }
        assert_eq!(
            authorize(HfAccessPolicy::Never, None, true)
                .unwrap_err()
                .status,
            "offline"
        );
        assert_eq!(
            authorize(HfAccessPolicy::Ask, None, false)
                .unwrap_err()
                .status,
            "consent_required"
        );
        assert!(authorize(HfAccessPolicy::Ask, None, true).is_ok());
        assert!(authorize(HfAccessPolicy::Always, None, false).is_ok());
        let http = Fake::default();
        for repo in [
            "../repo",
            "owner",
            "owner/repo/branch",
            "https://example.org/repo",
            "o/r?x=1",
            "o/r.git",
        ] {
            assert!(discover(&http, repo, "").is_err());
        }
        for path in [
            "/nested",
            "../models",
            "a//b",
            "bad:folder",
            r"C:\other",
            "a/%2e%2e",
        ] {
            assert!(discover(&http, "owner/repo", path).is_err());
        }
        assert!(http.0.lock().unwrap().is_empty());
        assert!(allowed(
            &Url::parse("https://cas-bridge.xethub.hf.co/weight").unwrap()
        ));
        for url in [
            "https://huggingface.co.evil.example/w",
            "https://localhost/",
            "http://huggingface.co/",
            "https://evil@huggingface.co/",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn canceled_download_never_publishes_a_file() {
        let http = Fake::default();
        let files = discover(&http, "owner/repo", "nested").unwrap();
        let temp = tempfile::tempdir().unwrap();
        let slots = HubDownloads::default();
        for phase in [DownloadPhase::Downloading, DownloadPhase::Verifying] {
            let guard = slots.start().unwrap();
            let result = download(
                &http,
                temp.path(),
                &files[0],
                &guard.cancel,
                |_| panic!("canceled download reached inspection"),
                |current, _, _| {
                    if current == phase {
                        slots.cancel();
                    }
                },
            );
            assert!(guard.cancel.is_canceled());
            assert!(result.is_err());
            assert_eq!(
                temp.path().join("custom-gguf").read_dir().unwrap().count(),
                0
            );
        }
    }

    #[test]
    fn listing_is_metadata_only_and_download_is_pinned_verified_and_inspected() {
        let http = Fake::default();
        let files = discover(&http, "owner/repo", "nested/").unwrap();
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(
            http.0.lock().unwrap().as_slice(),
            ["https://huggingface.co/api/models/owner/repo?blobs=true"]
        );
        let temp = tempfile::tempdir().unwrap();
        let slots = HubDownloads::default();
        let guard = slots.start().unwrap();
        assert!(slots.start().is_err());
        let get = |item: &HubFile, accept: bool| {
            download(
                &http,
                temp.path(),
                item,
                &guard.cancel,
                |path| {
                    assert_eq!(std::fs::read(path).unwrap(), b"GGUF");
                    if accept {
                        Ok(())
                    } else {
                        Err("wrong engine".into())
                    }
                },
                |_, _, _| {},
            )
        };
        let mut forged = file.clone();
        forged.sha256 = "b".repeat(64);
        assert!(get(&forged, true).is_err());
        assert!(
            http.0
                .lock()
                .unwrap()
                .iter()
                .all(|url| url.contains("/api/"))
        );
        assert!(get(file, false).is_err());
        assert_eq!(
            temp.path().join("custom-gguf").read_dir().unwrap().count(),
            0
        );
        let path = get(file, true).unwrap();
        assert!(path.starts_with(temp.path().join("custom-gguf")));
        let expected = format!(
            "https://huggingface.co/owner/repo/resolve/{}/nested/whisper%20small.gguf",
            "a".repeat(40)
        );
        assert_eq!(http.0.lock().unwrap().last(), Some(&expected));
        assert_eq!(get(file, true).unwrap(), path);
        std::fs::write(&path, "user").unwrap();
        assert!(get(file, true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"user");
        slots.cancel();
        assert!(guard.cancel.is_canceled());
        drop(guard);
        assert!(slots.start().is_ok());
    }
}
