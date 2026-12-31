//! Python-compatible speaker model discovery and verified CPU package installation.
//! Nothing is fetched by discovery, including during a meeting or a retry.

use crate::components::{
    ChangeOutcome, ComponentManifest, ComponentStore, DownloadOptions, DownloadPhase, HttpTransfer,
    VerifiedDownloader,
};
use crate::process::CancelToken;
use crate::{PlatformError, PlatformResult};
use ow_core::{
    HfAccessPolicy,
    catalog::{self, PlatformTag, component_id::ONNXRUNTIME_CPU},
};
use serde::Serialize;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MODEL_FILENAME: &str = "voxceleb_resnet34_LM.onnx";
pub const MODEL_BYTES: u64 = 26_530_309;
const MODEL_URL: &str = "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/main/voxceleb_resnet34_LM.onnx";
const MODEL_SHA256: &str = "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068";
static INSTALL: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub struct SpeakerFiles {
    models: PathBuf,
    override_path: Option<PathBuf>,
    store: ComponentStore,
    platform: Option<PlatformTag>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SpeakerSetup {
    pub model_ready: bool,
    pub runtime_ready: bool,
    pub download_bytes: u64,
    pub requires_consent: bool,
    pub blocked: Option<String>,
}

fn first_model(root: &Path) -> Option<PathBuf> {
    find_model(root, false, 0)
}

fn find_model(root: &Path, named_only: bool, depth: u8) -> Option<PathBuf> {
    if depth > 12 {
        return None;
    }
    let is_model = |file: &Path| {
        if !file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
        {
            return false;
        }
        !named_only
            || file.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.eq_ignore_ascii_case(MODEL_FILENAME)
                    || name.to_ascii_lowercase().contains("speaker")
            })
    };
    if root.is_file() {
        return is_model(root).then(|| root.to_owned());
    }
    let mut children: Vec<_> = fs::read_dir(root).ok()?.flatten().collect();
    children.sort_by_key(|entry| entry.file_name());
    let mut directories = Vec::new();
    for entry in children {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() && is_model(&entry.path()) {
            return Some(entry.path());
        }
        if kind.is_dir() && !kind.is_symlink() {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                // Junctions can point back to a parent or outside the cache.
                if !entry
                    .metadata()
                    .is_ok_and(|meta| meta.file_attributes() & 0x400 == 0)
                {
                    continue;
                }
            }
            directories.push(entry.path());
        }
    }
    directories
        .iter()
        .find_map(|dir| find_model(dir, named_only, depth + 1))
}

impl SpeakerFiles {
    pub fn new(models: &Path, store: ComponentStore) -> Self {
        Self {
            models: models.to_owned(),
            override_path: std::env::var_os("OPENWHISPER_SPEAKER_MODEL")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            store,
            platform: PlatformTag::current(),
        }
    }

    pub fn model(&self) -> Option<PathBuf> {
        self.override_path
            .as_deref()
            .and_then(first_model)
            .or_else(|| first_model(&self.models.join("speaker-id")))
            // Earlier Rust builds looked for a named WeSpeaker file in models.
            .or_else(|| find_model(&self.models, true, 0))
    }

    fn library(&self) -> Option<PathBuf> {
        let name = match self.platform? {
            PlatformTag::WinAmd64 => "onnxruntime.dll",
            PlatformTag::LinuxX86_64 | PlatformTag::LinuxAarch64 => "libonnxruntime.so",
            PlatformTag::DarwinArm64 | PlatformTag::DarwinX86_64 => "libonnxruntime.dylib",
        };
        let root = self.store.component_dir(ONNXRUNTIME_CPU);
        ["lib", "", "bin"]
            .into_iter()
            .map(|sub| root.join(sub).join(name))
            .find(|file| file.is_file())
    }

    /// Pin only when a session is about to load the library, never while browsing Settings.
    pub fn resolve(&self, pin: bool) -> Option<(PathBuf, PathBuf)> {
        let pair = (self.library()?, self.model()?);
        if pin {
            self.store.pin_runtime(ONNXRUNTIME_CPU);
        }
        Some(pair)
    }

    fn package(&self) -> Option<&'static catalog::ComponentPlatformEntry> {
        catalog::find_component_entry(ONNXRUNTIME_CPU, self.platform?).filter(|p| p.is_published())
    }

    pub fn status(&self, policy: HfAccessPolicy, offline: bool) -> SpeakerSetup {
        let model_ready = self.model().is_some();
        let runtime_ready = self.library().is_some();
        let runtime_bytes = self.package().map_or(0, |p| p.download_bytes());
        let blocked = if !runtime_ready && runtime_bytes == 0 {
            Some("No CPU speaker runtime is available for this platform.".into())
        } else if !model_ready && offline {
            Some("Hugging Face downloads are disabled by HF_HUB_OFFLINE, so the speaker model can't download.".into())
        } else if !model_ready && policy == HfAccessPolicy::Never {
            Some(
                "Hugging Face access is set to Never connect, so the speaker model can't download."
                    .into(),
            )
        } else {
            None
        };
        SpeakerSetup {
            model_ready,
            runtime_ready,
            download_bytes: (if model_ready { 0 } else { MODEL_BYTES })
                + if runtime_ready { 0 } else { runtime_bytes },
            requires_consent: !model_ready && policy == HfAccessPolicy::Ask,
            blocked,
        }
    }

    pub fn install(
        &self,
        transfer: &dyn HttpTransfer,
        policy: HfAccessPolicy,
        offline: bool,
        consent: bool,
        cancel: &CancelToken,
        mut progress: impl FnMut(DownloadPhase, u64, u64),
    ) -> PlatformResult<()> {
        let _claim = INSTALL.try_lock().map_err(|_| {
            PlatformError::Component("Speaker identification is already being installed.".into())
        })?;
        let status = self.status(policy, offline);
        if let Some(reason) = status.blocked {
            return Err(PlatformError::Component(reason));
        }
        if status.requires_consent && !consent {
            return Err(PlatformError::Component(
                "Confirm the speaker model download from Hugging Face first.".into(),
            ));
        }
        let mut done = 0;
        if !status.model_ready {
            let dest = self.models.join("speaker-id").join(MODEL_FILENAME);
            VerifiedDownloader::new(transfer).download_file(
                MODEL_URL,
                &dest,
                MODEL_BYTES,
                MODEL_SHA256,
                cancel,
                &DownloadOptions::default(),
                |phase, bytes, _| progress(phase, bytes, status.download_bytes),
            )?;
            done = MODEL_BYTES;
        }
        if !status.runtime_ready {
            let pkg = self
                .package()
                .ok_or_else(|| PlatformError::Unavailable("Missing CPU speaker package.".into()))?;
            let archive = &pkg.archives[0];
            let manifest = ComponentManifest {
                component_id: ONNXRUNTIME_CPU.into(),
                platform: pkg.platform.as_str().into(),
                version: pkg.version.into(),
                component_api: pkg.component_api,
                archive_sha256: Some(archive.sha256.into()),
            };
            let outcome = self.store.install_from_archive(
                transfer,
                &manifest,
                archive.url,
                archive.name,
                archive.size_bytes,
                archive.sha256,
                cancel,
                |phase, bytes, _| progress(phase, done + bytes, status.download_bytes),
            )?;
            if outcome == ChangeOutcome::StagedForRestart {
                return Err(PlatformError::Component(
                    "Restart RustyWhisper to finish installing the speaker runtime.".into(),
                ));
            }
        }
        Ok(())
    }
}

// The official archives contain SDKs, symbols, and Unix library aliases.
// Copy only the CPU libraries and notices to fixed paths. Never follow links.
pub(crate) fn extract_cpu_runtime(
    archive: &Path,
    root: &Path,
    cancel: &CancelToken,
) -> PlatformResult<()> {
    let invalid = || PlatformError::Component("Invalid ONNX Runtime package.".into());
    let file_name = archive
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or_else(invalid)?;
    let prefix = file_name
        .strip_suffix(".zip")
        .or_else(|| file_name.strip_suffix(".tgz"))
        .ok_or_else(invalid)?;
    let prefix = format!("{prefix}/");
    fs::create_dir_all(root.join("lib"))?;
    let mut library = false;
    let mut copy = |name: &str, reader: &mut dyn Read| -> PlatformResult<()> {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "Speaker installation canceled.".into(),
            ));
        }
        let Some(name) = name.trim_start_matches("./").strip_prefix(&prefix) else {
            return Ok(());
        };
        let relative = match name {
            "lib/onnxruntime.dll" => {
                library = true;
                name
            }
            "lib/libonnxruntime.so.1.29.0" => {
                library = true;
                "lib/libonnxruntime.so"
            }
            "lib/libonnxruntime.dylib" => {
                library = true;
                name
            }
            "lib/onnxruntime_providers_shared.dll"
            | "lib/libonnxruntime_providers_shared.so"
            | "LICENSE"
            | "ThirdPartyNotices.txt" => name,
            _ => return Ok(()),
        };
        let mut out = File::create_new(root.join(relative))?;
        let limit = 64 * 1024 * 1024;
        if !(1..=limit).contains(&std::io::copy(&mut reader.take(limit + 1), &mut out)?) {
            return Err(invalid());
        }
        Ok(())
    };
    let file = File::open(archive)?;
    if file_name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file).map_err(|_| invalid())?;
        for i in 0..zip.len() {
            let mut member = zip.by_index(i).map_err(|_| invalid())?;
            if member.is_file() && !member.is_symlink() {
                let name = member.name().to_owned();
                copy(&name, &mut member)?;
            }
        }
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for member in tar.entries()? {
            let mut member = member?;
            if member.header().entry_type().is_file() {
                let name = member.path()?.to_string_lossy().into_owned();
                copy(&name, &mut member)?;
            }
        }
    }
    if !library || !root.join("LICENSE").is_file() || !root.join("ThirdPartyNotices.txt").is_file()
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{ComponentLeases, HttpRangeResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn files(root: &Path) -> SpeakerFiles {
        SpeakerFiles {
            models: root.join("models"),
            override_path: None,
            store: ComponentStore::new(root.join("components"), ComponentLeases::new()),
            platform: Some(PlatformTag::WinAmd64),
        }
    }

    #[test]
    fn discover_python_cache_and_respect_environment_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let mut files = files(temp.path());
        let nested = files.models.join("speaker-id/weights");
        fs::create_dir_all(&nested).unwrap();
        let model = nested.join(MODEL_FILENAME);
        fs::write(&model, b"onnx").unwrap();
        let custom = temp.path().join("my-model.ONNX");
        fs::write(&custom, b"onnx").unwrap();
        assert_eq!(files.model(), Some(model.clone()));
        files.override_path = Some(custom.clone());
        assert_eq!(files.model(), Some(custom));
        files.override_path = Some(nested);
        assert_eq!(files.model(), Some(model));
        let status = files.status(HfAccessPolicy::Never, true);
        assert!(status.model_ready && status.blocked.is_none());
        assert!(!status.requires_consent);
    }

    #[test]
    fn discovers_legacy_nested_speakers_without_picking_an_asr_model() {
        let temp = tempfile::tempdir().unwrap();
        let files = files(temp.path());
        let legacy = files.models.join("extras/resnet");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("encoder.onnx"), b"asr").unwrap();
        assert!(files.model().is_none());
        let model = legacy.join("WeSpeaker.onnx");
        fs::write(&model, b"speaker").unwrap();
        assert_eq!(files.model(), Some(model));
    }

    struct LocalPackage(PathBuf, AtomicUsize);
    impl HttpTransfer for LocalPackage {
        fn get_range(
            &self,
            url: &str,
            range_start: Option<u64>,
        ) -> PlatformResult<HttpRangeResponse> {
            self.1.fetch_add(1, Ordering::SeqCst);
            assert!(range_start.is_none());
            let file = File::open(self.0.join(url.rsplit('/').next().unwrap()))?;
            Ok(HttpRangeResponse {
                status: 200,
                content_length: Some(file.metadata()?.len()),
                content_range: None,
                body: Box::new(file),
            })
        }
    }

    #[test]
    fn policy_is_checked_before_any_transfer_and_a_bad_hash_never_activates() {
        let root = tempfile::tempdir().unwrap();
        let files = files(root.path());
        let local = LocalPackage(root.path().to_owned(), AtomicUsize::new(0));
        let install = |policy, offline, consent| {
            files.install(
                &local,
                policy,
                offline,
                consent,
                &CancelToken::new(),
                |_, _, _| {},
            )
        };
        assert!(install(HfAccessPolicy::Ask, false, false).is_err());
        assert!(install(HfAccessPolicy::Always, true, true).is_err());
        assert!(install(HfAccessPolicy::Never, false, true).is_err());
        assert_eq!(local.1.load(Ordering::SeqCst), 0);
        File::create(root.path().join(MODEL_FILENAME))
            .unwrap()
            .set_len(MODEL_BYTES)
            .unwrap();
        assert!(install(HfAccessPolicy::Ask, false, true).is_err());
        assert_eq!(local.1.load(Ordering::SeqCst), 1);
        assert!(files.model().is_none() && files.library().is_none());
    }

    #[test]
    #[ignore = "requires the official CPU packages and pinned speaker model on disk"]
    fn install_official_speaker_assets_without_network() {
        let local = LocalPackage(
            PathBuf::from(std::env::var_os("OW_SPEAKER_FIXTURES").unwrap()),
            AtomicUsize::new(0),
        );
        for platform in [
            PlatformTag::WinAmd64,
            PlatformTag::LinuxX86_64,
            PlatformTag::LinuxAarch64,
            PlatformTag::DarwinArm64,
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut files = files(root.path());
            files.platform = Some(platform);
            let bytes = files.status(HfAccessPolicy::Ask, false).download_bytes;
            let mut last = 0;
            files
                .install(
                    &local,
                    HfAccessPolicy::Ask,
                    false,
                    true,
                    &CancelToken::new(),
                    |_, pos, total| {
                        assert_eq!(total, bytes);
                        last = pos;
                    },
                )
                .unwrap();
            assert_eq!(last, bytes);
            let (lib, model) = files.resolve(true).unwrap();
            assert!(lib.metadata().unwrap().len() > 10_000_000);
            assert_eq!(model.metadata().unwrap().len(), MODEL_BYTES);
            assert!(files.store.is_installed(ONNXRUNTIME_CPU));
            assert_eq!(files.status(HfAccessPolicy::Never, true).download_bytes, 0);
            files
                .install(
                    &local,
                    HfAccessPolicy::Never,
                    true,
                    false,
                    &CancelToken::new(),
                    |_, _, _| {},
                )
                .unwrap();
        }
        assert_eq!(local.1.load(Ordering::SeqCst), 8);
    }
}
