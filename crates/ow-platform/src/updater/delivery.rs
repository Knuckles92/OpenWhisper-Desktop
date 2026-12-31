//! Select an edition-specific verified package, download it, and hand it off
//! once. Only the release check can authorize a production download.

use super::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum PackageKind {
    Archive,
    Setup,
    DiskImage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallTarget {
    NativeWindows,
    WindowsSetup,
    AppleSilicon,
    Manual,
}

pub fn installed_target(dir: &Path) -> InstallTarget {
    if cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && dir.ends_with("Contents/MacOS")
        && dir.join("../Info.plist").is_file()
    {
        return InstallTarget::AppleSilicon;
    }
    if !cfg!(windows) {
        return InstallTarget::Manual;
    }
    let probe = probe_install(&WindowsRegistryReader, DEFAULT_APP_ID, dir.to_owned());
    if !probe.is_packaged() {
        return InstallTarget::Manual;
    }
    if probe.eligible_for_native_update()
        && dir.join(UPDATER_EXE_NAME).is_file()
        && probe.registration.as_ref().is_some_and(|reg| {
            let uninstall = Path::new(reg.uninstall_string.trim().trim_matches('"'));
            uninstall.is_file()
                && uninstall
                    .parent()
                    .is_some_and(|parent| paths_refer_to_same_dir(parent, dir))
                && parse_release_version(&reg.display_version).is_some()
        })
    {
        InstallTarget::NativeWindows
    } else {
        InstallTarget::WindowsSetup
    }
}

#[derive(Clone, Debug)]
pub struct Package {
    pub asset: ReleaseAsset,
    pub version: String,
    pub kind: PackageKind,
    pub track: ReleaseTrack,
}

pub fn packages(
    release: &ReleaseInfo,
    current_version: &str,
    track: ReleaseTrack,
    target: InstallTarget,
) -> Vec<Package> {
    if !is_newer_version(&release.version, current_version)
        || release.prerelease && track == ReleaseTrack::Stable
    {
        return Vec::new();
    }
    let mut choices = Vec::new();
    let mut add = |asset: &Option<ReleaseAsset>, kind| {
        if let Some(asset) = asset
            && asset.sha256.is_some()
            && (1..=MAX_RELEASE_ASSET_BYTES).contains(&asset.size_bytes)
        {
            choices.push(Package {
                asset: asset.clone(),
                version: release.version.clone(),
                track,
                kind,
            });
        }
    };
    if target == InstallTarget::NativeWindows {
        add(&release.archive_asset, PackageKind::Archive);
    }
    if matches!(
        target,
        InstallTarget::WindowsSetup | InstallTarget::NativeWindows
    ) {
        add(&release.setup_asset, PackageKind::Setup);
    }
    if target == InstallTarget::AppleSilicon {
        add(&release.macos_asset, PackageKind::DiskImage);
    }
    choices
}

#[derive(Default)]
struct State {
    offers: Vec<Package>,
    current: Option<(String, CancelToken)>,
    progress: Option<UpdateProgress>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UpdateProgress {
    pub id: String,
    pub transaction_id: String,
    pub status: String,
    pub message: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub percent: u64,
}

/// Stays alive when the user closes Settings or the update dialog.
#[derive(Default)]
pub struct Delivery {
    inner: Mutex<State>,
}

impl Delivery {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn offer(&self, offers: Vec<Package>) {
        self.lock().offers = offers;
    }

    pub fn selected(
        &self,
        track: ReleaseTrack,
        url: &str,
        sha: &str,
        version: &str,
    ) -> Option<Package> {
        self.lock()
            .offers
            .iter()
            .find(|package| {
                package.track == track
                    && package.version == version
                    && package.asset.download_url == url
                    && package.asset.sha256.as_deref() == Some(sha)
            })
            .cloned()
    }

    pub fn progress(&self) -> Option<UpdateProgress> {
        self.lock().progress.clone()
    }

    /// An old dialog cannot stop a newer attempt. Handoff is irreversible.
    pub fn stop(&self, attempt: Option<&str>) -> bool {
        let state = self.lock();
        if let Some((id, token)) = &state.current
            && attempt.is_none_or(|requested| id == requested)
            && state
                .progress
                .as_ref()
                .is_none_or(|progress| progress.status != "handoff")
        {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn start(self: &Arc<Self>, request: InstallRequest) -> Result<(), String> {
        let cancel = CancelToken::new();
        let id = request.id.clone();
        {
            let mut state = self.lock();
            if state.current.is_some()
                || state
                    .progress
                    .as_ref()
                    .is_some_and(|p| p.status == "applying")
            {
                return Err("An update is already in progress.".into());
            }
            state.current = Some((id.clone(), cancel.clone()));
            state.progress = None;
        }
        let delivery = Arc::clone(self);
        std::thread::Builder::new()
            .name("ow-update".into())
            .spawn(move || {
                let worker = Worker {
                    delivery,
                    request,
                    cancel,
                };
                let outcome = worker.run();
                match outcome {
                    Ok((status, message)) => {
                        worker.publish(status, worker.request.package.asset.size_bytes, &message)
                    }
                    Err(_) if worker.cancel.is_canceled() => {
                        worker.publish("canceled", 0, "Update canceled.")
                    }
                    Err(err) => worker.publish("error", 0, &err.to_string()),
                }
            })
            .map_err(|err| {
                self.lock().current = None;
                err.to_string()
            })?;
        Ok(())
    }
}

pub type HelperLauncher =
    Arc<dyn Fn(&JournalPaths, &UpdateJournal) -> Result<String, String> + Send + Sync>;

pub struct InstallRequest {
    pub id: String,
    pub package: Package,
    pub context: JournalContext,
    pub old_version: String,
    pub launcher: Option<HelperLauncher>,
    pub emit: Arc<dyn Fn(UpdateProgress) + Send + Sync>,
}

struct Worker {
    delivery: Arc<Delivery>,
    request: InstallRequest,
    cancel: CancelToken,
}

impl Worker {
    fn publish(&self, status: &str, downloaded: u64, message: &str) {
        let total = self.request.package.asset.size_bytes;
        let progress = UpdateProgress {
            id: "app-update".into(),
            transaction_id: self.request.id.clone(),
            status: status.into(),
            bytes_downloaded: downloaded,
            total_bytes: total,
            message: message.into(),
            percent: (downloaded * 100).checked_div(total).unwrap_or(0).min(100),
        };
        {
            let mut state = self.delivery.lock();
            if state
                .current
                .as_ref()
                .is_none_or(|(id, _)| *id != self.request.id)
            {
                return;
            }
            if matches!(status, "applying" | "opened" | "error" | "canceled") {
                state.current = None;
            }
            state.progress = Some(progress.clone());
        }
        (self.request.emit)(progress);
    }

    fn check(&self) -> PlatformResult<()> {
        if self.cancel.is_canceled() {
            Err(PlatformError::Updater("Update canceled.".into()))
        } else {
            Ok(())
        }
    }

    fn download(&self, path: &Path) -> PlatformResult<()> {
        let asset = &self.request.package.asset;
        self.publish("downloading", 0, "Downloading update…");
        self.check()?;
        let client = reqwest::blocking::Client::builder()
            .user_agent(format!("OpenWhisper/{}", env!("CARGO_PKG_VERSION")))
            .redirect(feed::redirect_policy())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(900))
            .build()
            .map_err(|err| PlatformError::Updater(err.to_string()))?;
        let fetch = |url: &str| {
            client
                .get(url)
                .header(reqwest::header::ACCEPT, "application/octet-stream")
                .send()
                .map_err(|e| PlatformError::Updater(format!("Update transfer failed: {e}")))
        };
        let mut response = fetch(&asset.download_url)?;
        if matches!(response.status().as_u16(), 502..=504)
            && let Some(api_url) = &asset.api_url
        {
            self.check()?;
            response = fetch(api_url)?;
        }
        if response.status().as_u16() != 200 {
            return Err(PlatformError::Updater(format!(
                "Update transfer returned HTTP {}.",
                response.status()
            )));
        }
        if asset.size_bytes != 0
            && response
                .content_length()
                .is_some_and(|size| size != asset.size_bytes)
        {
            return Err(PlatformError::Updater(
                "The update size has changed. Check again.".into(),
            ));
        }
        let mut file = File::create_new(path)?;
        let mut downloaded = 0u64;
        let mut buf = [0u8; 65_536];
        let mut last_percent = 0;
        loop {
            self.check()?;
            let n = response.read(&mut buf)?;
            if n == 0 {
                break;
            }
            downloaded += n as u64;
            if downloaded > MAX_RELEASE_ASSET_BYTES
                || asset.size_bytes != 0 && downloaded > asset.size_bytes
            {
                return Err(PlatformError::Updater(
                    "The update exceeds its advertised size.".into(),
                ));
            }
            file.write_all(&buf[..n])?;
            let percent = (downloaded * 100)
                .checked_div(asset.size_bytes)
                .unwrap_or(0);
            if percent > last_percent {
                self.publish("downloading", downloaded, "Downloading update…");
                last_percent = percent;
            }
        }
        if downloaded == 0 || asset.size_bytes != 0 && downloaded != asset.size_bytes {
            return Err(PlatformError::Updater(
                "The update download is incomplete.".into(),
            ));
        }
        file.sync_all()?;
        drop(file);
        self.publish("verifying", downloaded, "Verifying update…");
        self.check()?;
        let digest = sha256_file_cancelable(path, &self.cancel)?;
        if asset.sha256.as_ref() != Some(&digest) {
            return Err(PlatformError::Updater(
                "The update failed verification. Check again.".into(),
            ));
        }
        Ok(())
    }

    fn run(&self) -> PlatformResult<(&'static str, String)> {
        let req = &self.request;
        let paths = req.context.paths(&req.id)?;
        fs::create_dir_all(&paths.updates_root)?;
        let ext = match req.package.kind {
            PackageKind::Archive => "zip",
            PackageKind::Setup => "exe",
            PackageKind::DiskImage => "dmg",
        };
        let file = paths.updates_root.join(format!("{}.{}", req.id, ext));
        let part = paths.updates_root.join(format!("{}.part", req.id));
        if [&part, &file, &paths.candidate_dir, &paths.transaction_dir]
            .iter()
            .any(|entry| entry.exists())
        {
            return Err(PlatformError::Updater(
                "This update attempt already exists.".into(),
            ));
        }
        let result = (|| {
            self.download(&part)?;
            self.check()?;
            fs::rename(&part, &file)?;
            let total = req.package.asset.size_bytes;
            let journal = if req.package.kind == PackageKind::Archive {
                self.publish("preparing", total, "Preparing verified files…");
                Some(prepare_transaction(
                    &req.context,
                    &req.id,
                    &file,
                    &req.old_version,
                    &req.package.version,
                    std::process::id(),
                    &self.cancel,
                )?)
            } else {
                None
            };
            // Once this status is published, Stop will refuse the request.
            self.publish("handoff", total, "Opening the updater…");
            self.check()?;
            if let Some(journal) = journal {
                let message = if let Some(launch) = &req.launcher {
                    launch(&paths, &journal).map_err(PlatformError::Updater)?
                } else {
                    launch_prepared_helper(&paths, &req.id)?;
                    "Quit RustyWhisper within 30 seconds to finish the update.".into()
                };
                return Ok(("applying", message));
            }
            let message = match req.package.kind {
                PackageKind::Setup if cfg!(windows) => {
                    std::process::Command::new(&file).spawn()?;
                    "Verified setup opened. Quit RustyWhisper and continue in the installer."
                }
                PackageKind::DiskImage if cfg!(target_os = "macos") => {
                    std::process::Command::new("/usr/bin/open")
                        .arg(&file)
                        .spawn()?;
                    "Verified disk image opened. Quit RustyWhisper and drag the app to Applications."
                }
                _ => {
                    return Err(PlatformError::Updater(
                        "This package cannot be opened on this system.".into(),
                    ));
                }
            };
            Ok(("opened", message.into()))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(&file);
            if req.package.kind == PackageKind::Archive {
                let _ = fs::remove_dir_all(&paths.candidate_dir);
                let _ = fs::remove_dir_all(&paths.transaction_dir);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    const PAYLOAD: &[u8] = b"test package contents";

    // A synthetic response and a fake helper. No test installs or opens a file.
    fn attempt(statuses: &[u16], size: u64, hash: &str, cancel_at: &str) -> Vec<UpdateProgress> {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/release", listener.local_addr().unwrap());
        let responses = statuses.to_vec();
        let server = std::thread::spawn(move || {
            for code in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 2048];
                assert!(stream.read(&mut request).unwrap() > 0);
                write!(
                    stream,
                    "HTTP/1.1 {code} Test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    PAYLOAD.len()
                )
                .unwrap();
                let _ = stream.write_all(PAYLOAD);
            }
        });
        let session = Arc::new(Delivery::default());
        let handle = Arc::clone(&session);
        let (events, receive) = mpsc::channel();
        let phase = cancel_at.to_owned();
        let request = InstallRequest {
            id: "test-id".into(),
            old_version: "1.0.0".into(),
            context: JournalContext {
                data_root: temp.path().join("profile"),
                install_dir: temp.path().join("app"),
                app_id: DEFAULT_APP_ID.into(),
            },
            package: Package {
                kind: PackageKind::Archive,
                track: ReleaseTrack::Stable,
                version: "2.0.0".into(),
                asset: ReleaseAsset {
                    name: "test.zip".into(),
                    download_url: url.clone(),
                    size_bytes: size,
                    sha256: Some(hash.into()),
                    api_url: (statuses.len() > 1).then(|| format!("{url}/fallback")),
                },
            },
            launcher: Some(Arc::new(|_, _| {
                panic!("a failed attempt reached the helper")
            })),
            emit: Arc::new(move |event| {
                assert_eq!(event.transaction_id, "test-id");
                assert!(!handle.stop(Some("stale")));
                if event.status == phase {
                    assert!(handle.stop(Some("test-id")));
                }
                events.send(event).unwrap();
            }),
        };
        let paths = request.context.paths(&request.id).unwrap();
        session.start(request).unwrap();
        let mut progress = Vec::new();
        loop {
            let event = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            let terminal = matches!(event.status.as_str(), "canceled" | "error");
            progress.push(event);
            if terminal {
                break;
            }
        }
        server.join().unwrap();
        assert!(!session.stop(Some("test-id")));
        assert!(!paths.candidate_dir.exists());
        assert!(!paths.transaction_dir.exists());
        assert_eq!(fs::read_dir(&paths.updates_root).unwrap().count(), 0);
        progress
    }

    #[test]
    fn cancel_during_verification_or_preparation_never_launches() {
        for phase in ["verifying", "preparing"] {
            let events = attempt(
                &[200],
                PAYLOAD.len() as u64,
                &sha256_bytes_hex(PAYLOAD),
                phase,
            );
            assert_eq!(events.last().unwrap().status, "canceled");
            assert!(
                events
                    .iter()
                    .any(|p| p.percent == 100 && p.bytes_downloaded == PAYLOAD.len() as u64)
            );
        }
    }

    #[test]
    fn gateway_retry_preserves_size_and_digest_checks() {
        let events = attempt(&[503, 200], PAYLOAD.len() as u64, &"a".repeat(64), "");
        assert!(
            events
                .last()
                .unwrap()
                .message
                .contains("failed verification")
        );
        let events = attempt(&[200], 1, &sha256_bytes_hex(PAYLOAD), "");
        assert!(events.last().unwrap().message.contains("size has changed"));
    }
}
