//! API rate-limit recovery using only the configured repository's public release.
use super::*;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

pub(super) fn package_names(edition: Edition, version: &str) -> [String; 3] {
    let prefix = if edition == Edition::Client {
        "RustyWhisper-Client"
    } else {
        "RustyWhisper"
    };
    [
        format!("{prefix}-Setup-{version}.exe"),
        format!("{prefix}-{version}-win64.zip"),
        format!("{prefix}-{version}-macos-arm64.dmg"),
    ]
}

fn safe_redirect(source: &Url, next: &Url) -> bool {
    if next.fragment().is_some() || !next.username().is_empty() || next.password().is_some() {
        return false;
    }
    if is_loopback_feed_url(source.as_str()) {
        return next.origin() == source.origin();
    }
    if next.scheme() != "https" || next.port_or_known_default() != Some(443) {
        return false;
    }
    let github = matches!(source.host_str(), Some("github.com" | "api.github.com"));
    github
        && (source.origin() == next.origin()
            || matches!(
                next.host_str(),
                Some(
                    "release-assets.githubusercontent.com"
                        | "github-releases.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            ))
}

pub(super) fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > 5
            || !attempt
                .previous()
                .first()
                .is_some_and(|source| safe_redirect(source, attempt.url()))
        {
            attempt.error("Unexpected release download redirect.")
        } else {
            attempt.follow()
        }
    })
}

impl ReleaseFeedClient<'_> {
    /// The saved timestamp uses the Python settings format and spans channels.
    pub fn restore_cooldown(&mut self, saved: Option<&Value>) {
        self.rate_limit.retry_after_unix_s = saved
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .and_then(|dt| u64::try_from(dt.timestamp()).ok());
    }

    pub fn persisted_cooldown(&self) -> Option<Value> {
        let timestamp = i64::try_from(self.rate_limit.retry_after_unix_s?).ok()?;
        Some(Value::String(
            DateTime::<Utc>::from_timestamp(timestamp, 0)?.to_rfc3339(),
        ))
    }

    pub(super) fn public_release(&self) -> PlatformResult<ReleaseInfo> {
        let UpdateSource::GitHub { repo } = &self.config.source else {
            return Err(PlatformError::Updater(
                "No public release page is configured.".into(),
            ));
        };
        let root = format!("https://github.com/{repo}/releases");
        let page = self.http.head(&format!("{root}/latest"))?;
        let tag = page
            .body
            .strip_prefix(&format!("{root}/tag/"))
            .filter(|tag| {
                page.status == 200 && !tag.starts_with('V') && parse_strict_version(tag).is_some()
            })
            .ok_or_else(|| {
                PlatformError::Updater("GitHub did not report a stable release version.".into())
            })?;
        let base = format!("{root}/download/{tag}");
        let mut assets = Vec::new();
        for sidecar in ["SHA256SUMS.txt", "SHA256SUMS"] {
            let Ok(response) = self.http.get_text(&format!("{base}/{sidecar}")) else {
                break;
            };
            if response.status == 404 {
                continue;
            }
            if response.status != 200 {
                break;
            }
            let Ok(hashes) = parse_release_checksums(&response.body) else {
                break;
            };
            for name in package_names(self.config.edition, &normalize_version(tag)) {
                let Some(hash) = hashes.get(&name) else {
                    continue;
                };
                let url = format!("{base}/{name}");
                let Ok(meta) = self.http.head(&url) else {
                    continue;
                };
                if meta.status == 200
                    && let Some(bytes) = meta
                        .headers
                        .get("content-length")
                        .and_then(|s| s.parse::<u64>().ok())
                {
                    assets.push(json!({"name":name, "browser_download_url":url,
                        "size":bytes, "digest":format!("sha256:{hash}")}));
                }
            }
            break;
        }
        parse_release_payload(
            &self.config,
            &json!({"tag_name":tag, "html_url":page.body, "assets":assets}),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::delivery::{Delivery, InstallTarget, PackageKind, packages};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BASE: &str = "https://github.com/test/desktop/releases";
    struct Fake {
        calls: AtomicUsize,
        tag: String,
        digest: String,
        api_status: u16,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                tag: format!("{BASE}/tag/v9.1.5"),
                digest: "a".repeat(64),
                api_status: 403,
            }
        }
    }
    impl FeedHttpClient for Fake {
        fn get_text(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
            if url.starts_with("https://api.github.com/repos/test/desktop/releases") {
                self.calls.fetch_add(1, Ordering::SeqCst);
                return Ok(FeedHttpResponse {
                    status: self.api_status,
                    headers: BTreeMap::from([
                        ("retry-after".into(), "90".into()),
                        ("x-ratelimit-reset".into(), "1200".into()),
                    ]),
                    body: String::new(),
                });
            }
            assert_eq!(url, format!("{BASE}/download/v9.1.5/SHA256SUMS.txt"));
            let body = package_names(Edition::Client, "9.1.5")
                .map(|name| format!("{}  {name}", self.digest))
                .join("\n");
            Ok(FeedHttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body,
            })
        }
        fn head(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
            if url == format!("{BASE}/latest") {
                return Ok(FeedHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: self.tag.clone(),
                });
            }
            assert!(url.starts_with(&format!("{BASE}/download/v9.1.5/RustyWhisper-Client")));
            Ok(FeedHttpResponse {
                status: 200,
                headers: BTreeMap::from([("content-length".into(), "4321".into())]),
                body: url.into(),
            })
        }
    }
    fn github() -> FeedConfig {
        let mut config = FeedConfig::resolve(
            UpdateSource::GitHub {
                repo: "test/desktop".to_owned(),
            },
            None,
        );
        config.edition = Edition::Client;
        config
    }

    #[test]
    fn public_release_recovers_after_primary_or_secondary_limit_across_restarts() {
        for api_status in [403, 429] {
            let http = Fake {
                api_status,
                ..Fake::default()
            };
            let mut first = ReleaseFeedClient::new(&http, github());
            let release = first.fetch_latest(ReleaseTrack::Beta, 1000).unwrap();
            assert_eq!(release.version, "9.1.5");
            assert_eq!(first.rate_limit().retry_after_unix_s, Some(1200));
            let saved = first.persisted_cooldown();
            let mut second = ReleaseFeedClient::new(&http, github());
            second.restore_cooldown(saved.as_ref());
            assert_eq!(
                second.fetch_latest(ReleaseTrack::Stable, 1199).unwrap(),
                release
            );
            assert_eq!(http.calls.load(Ordering::SeqCst), 1);
            second.fetch_latest(ReleaseTrack::Stable, 1201).unwrap();
            assert_eq!(http.calls.load(Ordering::SeqCst), 2);
            assert_eq!(second.rate_limit().retry_after_unix_s, Some(1291));
        }
    }

    #[test]
    fn valid_fallback_tag_still_needs_a_verified_asset_and_a_supported_target() {
        let http = Fake::default();
        let stable = ReleaseTrack::Stable;
        let release = ReleaseFeedClient::new(&http, github())
            .fetch_latest(stable, 1000)
            .unwrap();
        let choices = |target| packages(&release, "1.0.0", stable, target);
        let native = choices(InstallTarget::NativeWindows);
        assert_eq!(
            native.iter().map(|p| p.kind).collect::<Vec<_>>(),
            [PackageKind::Archive, PackageKind::Setup]
        );
        assert_eq!(
            choices(InstallTarget::AppleSilicon)[0].kind,
            PackageKind::DiskImage
        );
        assert_eq!(
            choices(InstallTarget::WindowsSetup)[0].kind,
            PackageKind::Setup
        );
        assert!(choices(InstallTarget::Manual).is_empty());
        assert!(packages(&release, "9.1.5", stable, InstallTarget::NativeWindows).is_empty());
        let url = native[0].asset.download_url.clone();
        let delivery = Delivery::default();
        delivery.offer(native);
        assert!(
            delivery
                .selected(stable, &url, &http.digest, "9.1.5")
                .is_some()
        );
        assert!(
            delivery
                .selected(stable, &url, &"b".repeat(64), "9.1.5")
                .is_none()
        );
        assert!(
            delivery
                .selected(stable, &url, &http.digest, "9.9.9")
                .is_none()
        );
        assert!(
            delivery
                .selected(ReleaseTrack::Beta, &url, &http.digest, "9.1.5")
                .is_none()
        );
        assert!(
            delivery
                .selected(stable, &url.replace("Client-", ""), &http.digest, "9.1.5")
                .is_none()
        );
        let bad = Fake {
            digest: "malformed".into(),
            ..Fake::default()
        };
        let release = ReleaseFeedClient::new(&bad, github())
            .fetch_latest(stable, 1000)
            .unwrap();
        assert!(packages(&release, "1.0.0", stable, InstallTarget::NativeWindows).is_empty());
        assert!(packages(&release, "1.0.0", stable, InstallTarget::AppleSilicon).is_empty());
    }

    #[test]
    fn only_the_beta_track_offers_alphas() {
        let asset = |tag: &str, name: &str| {
            json!({"name": name, "size": 10, "state": "uploaded",
                "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url": format!("{BASE}/download/{tag}/{name}")})
        };
        // GitHub lists newest first, whatever the version. One box was left unticked.
        let row = |version: &str, prerelease: bool| {
            let tag = format!("v{version}");
            json!({"tag_name": tag, "prerelease": prerelease, "assets": [
                asset(&tag, &format!("RustyWhisper-Client-Setup-{version}.exe")),
                asset(&tag, &format!("RustyWhisper-Client-{version}-win64.zip")),
            ]})
        };
        struct Feed(Value);
        impl FeedHttpClient for Feed {
            fn get_text(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
                let latest = url.ends_with("/latest");
                Ok(FeedHttpResponse {
                    status: if latest { 404 } else { 200 },
                    headers: BTreeMap::new(),
                    body: self.0.to_string(),
                })
            }
            fn head(&self, _: &str) -> PlatformResult<FeedHttpResponse> {
                unreachable!()
            }
        }
        let http = Feed(json!([
            row("0.1.0-alpha.9", true),
            row("0.1.0-alpha.10", false),
            {"tag_name": "nightly", "prerelease": true, "assets": []},
        ]));
        let release = ReleaseFeedClient::new(&http, github())
            .fetch_latest(ReleaseTrack::Beta, 1000)
            .unwrap();
        assert_eq!(release.version, "0.1.0-alpha.10");
        assert!(release.prerelease);
        let offers = |current, track| {
            packages(&release, current, track, InstallTarget::NativeWindows)
                .iter()
                .map(|p| p.asset.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            offers("0.1.0-alpha.2", ReleaseTrack::Beta),
            [
                "RustyWhisper-Client-0.1.0-alpha.10-win64.zip",
                "RustyWhisper-Client-Setup-0.1.0-alpha.10.exe"
            ]
        );
        assert!(offers("0.1.0-alpha.2", ReleaseTrack::Stable).is_empty());
        assert!(offers("0.1.0", ReleaseTrack::Beta).is_empty());

        // While only alphas exist, the stable track is up to date rather than broken.
        for (feed, track) in [
            (http, ReleaseTrack::Stable),
            (Feed(json!([])), ReleaseTrack::Beta),
        ] {
            assert!(matches!(
                ReleaseFeedClient::new(&feed, github()).fetch_latest(track, 1000),
                Err(PlatformError::NoPublishedRelease)
            ));
        }
    }

    #[test]
    fn fallback_refuses_mismatched_tags_and_ordinary_service_errors() {
        for tag in [
            format!("{BASE}/tag/v1.2.3-beta"),
            format!("{BASE}/tag/v1.2.3?x"),
            "https://github.com/someone/else/releases/tag/v9.1.5".to_owned(),
        ] {
            let bad = Fake {
                tag,
                ..Fake::default()
            };
            assert!(
                ReleaseFeedClient::new(&bad, github())
                    .fetch_latest(ReleaseTrack::Stable, 1000)
                    .is_err()
            );
        }
        let bad = Fake {
            api_status: 500,
            ..Fake::default()
        };
        let mut client = ReleaseFeedClient::new(&bad, github());
        assert!(client.fetch_latest(ReleaseTrack::Stable, 1000).is_err());
        assert_eq!(client.persisted_cooldown(), None);
    }

    #[test]
    fn redirects_preserve_loopback_origin_and_reject_other_asset_hosts() {
        let test = |base: &str, next: &str| {
            safe_redirect(&Url::parse(base).unwrap(), &Url::parse(next).unwrap())
        };
        assert!(test("http://127.0.0.1:9876/a", "http://127.0.0.1:9876/b"));
        assert!(!test("http://127.0.0.1:9876/a", "http://127.0.0.1:5555/b"));
        assert!(!test(BASE, "https://example.org/download"));
        assert!(!test(BASE, "http://github.com/releases"));
        assert!(test(
            BASE,
            "https://release-assets.githubusercontent.com/content"
        ));
        assert!(!test(
            BASE,
            "https://alice@release-assets.githubusercontent.com/content"
        ));
    }
}
