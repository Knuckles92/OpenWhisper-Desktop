//! Bundled Downloads profiles. Derive release identifiers, sizes and checks from
//! the same pinned artifacts as the installer. Never trust URLs from a profile.
use crate::{
    AppSettings, ComponentPlatformEntry, MeetingAsrSource, PlatformTag, SpeechBackendKind,
    SpeechModelDescriptor, catalog, custom_speech, format_download_size,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum LinkKind {
    Repository,
    Origin,
    License,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Link {
    pub kind: LinkKind,
    pub label: &'static str,
    pub url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DownloadProfile {
    pub id: String,
    pub tags: String,
    pub description: String,
    pub usage: &'static str,
    pub notice: &'static str,
    pub facts: Vec<(&'static str, String)>,
    pub best_for: String,
    pub tradeoffs: Vec<&'static str>,
    pub source_note: &'static str,
    pub links: Vec<Link>,
}

fn engine(backend: &str) -> &str {
    match SpeechBackendKind::from_id(backend) {
        Some(kind) => kind.label(),
        None => backend,
    }
}

fn parameters(key: &str) -> &'static str {
    match key.trim_end_matches(".en") {
        "parakeet-v3" | "nemotron-3.5" | "qwen-0.6b" => "600 million",
        "orukeet-v0.1" => "627 million",
        "parakeet-unified-en" => "618 million",
        "parakeet-110m-en" => "114 million",
        "moonshine-small" => "123 million",
        "moonshine-medium" => "245 million",
        "qwen-1.7b" => "1.7 billion",
        "fourier-2b" => "2.04 billion",
        "cohere-transcribe-2.0-nano" => "456 million",
        "cohere-transcribe-2.0" => "2.1 billion",
        "tiny" => "39 million",
        "base" => "74 million",
        "small" => "244 million",
        "medium" => "769 million",
        "large-v1" | "large-v2" | "large-v3" => "1.55 billion",
        "turbo" => "809 million",
        _ => "Unspecified",
    }
}

fn performance(key: &str) -> String {
    // These are comparison figures from the Python catalog, not local benchmarks.
    let relative = match key.trim_end_matches(".en") {
        "tiny" => "10×",
        "base" => "7×",
        "small" => "4×",
        "medium" => "2×",
        "large-v1" | "large-v2" | "large-v3" => "1×",
        "turbo" => "8×",
        "cohere-transcribe-2.0-nano" => return "About 15× real time on a four-core CPU".into(),
        "cohere-transcribe-2.0" => return "About 4× real time on a four-core CPU".into(),
        _ => {
            return "Test on this computer. Throughput varies with hardware and audio length."
                .into();
        }
    };
    format!(
        "About {relative} the speed of Whisper Large on an NVIDIA A100 for English transcription"
    )
}

fn model_origin(m: &SpeechModelDescriptor) -> String {
    match m.key {
        "qwen-0.6b" => "Qwen/Qwen3-ASR-0.6B".into(),
        "qwen-1.7b" => "Qwen/Qwen3-ASR-1.7B".into(),
        "cohere-transcribe-2.0" | "cohere-transcribe-2.0-nano" => format!("CohereLabs/{}", m.key),
        "turbo" => "openai/whisper-large-v3-turbo".into(),
        "large-v1" => "openai/whisper-large".into(),
        _ if m.family == "whisper" => format!("openai/whisper-{}", m.key),
        _ => m.repo.into(),
    }
}

fn model_links(m: &SpeechModelDescriptor, origin: &str) -> Vec<Link> {
    let repository = format!("https://huggingface.co/{}", m.repo);
    let original = match m.family {
        "moonshine" => "https://github.com/moonshine-ai/moonshine".to_owned(),
        _ => format!("https://huggingface.co/{origin}"),
    };
    let license = match m.key {
        "orukeet-v0.1" => format!("{repository}/blob/main/NOTICE.md"),
        "fourier-2b" => format!("{repository}/blob/{}/README.md#license", m.revision),
        _ if m.artifacts.iter().any(|a| a.name == "LICENSE") => {
            format!("{repository}/blob/{}/LICENSE", m.revision)
        }
        _ if m.family == "cohere" => original.clone(),
        _ if m.family == "moonshine" => format!("{original}#license"),
        _ => format!("{repository}#license"),
    };
    vec![
        Link {
            kind: LinkKind::Repository,
            label: "Hugging Face",
            url: repository,
        },
        Link {
            kind: LinkKind::Origin,
            label: "Original",
            url: original,
        },
        Link {
            kind: LinkKind::License,
            label: "License",
            url: license,
        },
    ]
}

fn model_profile(m: &SpeechModelDescriptor) -> DownloadProfile {
    let source = model_origin(m);
    let maintainer = m.repo.split('/').next().unwrap_or(m.repo);
    let engine = engine(m.backend);
    let native = if catalog::uses_transcribe_cpp(m.backend) {
        "transcribe.cpp"
    } else {
        "NeMo-Speech.cpp"
    };
    let mut tradeoffs = match m.family {
        "whisper" => vec![match m.key.trim_end_matches(".en") {
            "tiny" | "base" => {
                "Fast for short drafts. Test noisy audio and unfamiliar names before relying on the transcript."
            }
            "small" => {
                "More memory than Tiny or Base. Larger Whisper models can recover more detail in difficult audio."
            }
            "turbo" => {
                "Designed for fast transcription. Choose another model if you need translation."
            }
            _ => {
                "Longer recordings may take more time and memory than they do with the smaller Whisper models."
            }
        }],
        "qwen" => {
            vec!["Larger models need more RAM. A compatible GPU can shorten transcription time."]
        }
        "cohere" => vec!["Language detection is less reliable on clips under four seconds."],
        "moonshine" => {
            vec!["Runs on the CPU. Longer recordings can take more time with the Medium model."]
        }
        _ => vec![
            "Install a compatible runtime separately. GPU acceleration depends on the graphics driver.",
        ],
    };
    match m.key {
        "parakeet-unified-en" => tradeoffs.push("The preview streams words as you speak."),
        "parakeet-110m-en" => tradeoffs.push("The preview processes short windows of audio."),
        "orukeet-v0.1" => tradeoffs.extend([
            "One reported evaluation set also contributed to training. Check results on your own recordings.",
            "The weights carry CC BY-SA 4.0 attribution and ShareAlike terms.",
        ]),
        _ => {}
    }
    if m.language_codes == ["en"] {
        tradeoffs.push("English speech only.");
    }
    if !m.preview {
        tradeoffs.push("No live preview.");
    }
    if !m.meeting_supported {
        tradeoffs.push("Unavailable for live meeting transcription.");
    }
    let hosts = m
        .artifacts
        .iter()
        .filter_map(|a| a.url.strip_prefix("https://")?.split('/').next())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    let memory = if m.key == "cohere-transcribe-2.0" {
        "Allow about 2.4 GB for the weights plus working memory. A GPU is recommended."
    } else {
        "Allow space for the weights and additional RAM or GPU memory for decoding and audio buffers."
    };
    let notice = if m.key == "fourier-2b" {
        "Noncommercial use only. Oruk permits personal use on your own devices, including Host Mode. Commercial use, integration into a commercial product or serving others requires a separate license. See the model card for terms."
    } else {
        ""
    };
    DownloadProfile {
        id: m.key.into(),
        tags: format!("{engine} · {}", m.languages_summary),
        description: format!("{} runs locally with {native}.", m.label),
        usage: "",
        notice,
        facts: vec![
            ("Origin", source.clone()),
            ("Repository", m.repo.into()),
            ("Maintainer", maintainer.into()),
            ("Engine", engine.into()),
            ("Family", m.family.into()),
            ("Languages", m.languages_summary.into()),
            (
                "Tasks",
                if m.meeting_supported {
                    "Speech transcription and meetings"
                } else {
                    "Speech transcription"
                }
                .into(),
            ),
            ("Parameters", parameters(m.key).into()),
            ("Published speed", performance(m.key)),
            ("Memory guidance", memory.into()),
            ("Download size", format_download_size(m.key)),
            ("Local format", format!("GGUF Q8 · {native}")),
            ("License", m.license.into()),
            ("Download host", hosts),
            ("Version", m.revision.into()),
            (
                "Download checks",
                "Pinned revision, file size and SHA-256".into(),
            ),
        ],
        best_for: m.purpose.into(),
        tradeoffs,
        source_note: "Publisher figures vary with hardware, audio and decoding settings. Third-party models and runtimes can contain vulnerabilities. Keep them updated and check important transcripts for errors.",
        links: model_links(m, &source),
    }
}

fn custom_profile(m: custom_speech::CustomSpeechModel) -> DownloadProfile {
    let engine = engine(&m.backend);
    let languages = match m.multilingual {
        Some(true) => "Multilingual",
        Some(false) => "English",
        None => "Check the model card",
    };
    let meetings = m.supports_meetings();
    DownloadProfile {
        id: m.key,
        tags: format!("{engine} · Local file"),
        usage: "",
        description: "A GGUF model you added on this computer.".into(),
        notice: "RustyWhisper has not reviewed this file. Only load models from publishers you trust.",
        facts: vec![
            ("Origin", m.path),
            ("Engine", engine.into()),
            ("Languages", languages.into()),
            (
                "Tasks",
                if meetings {
                    "Speech transcription and meetings"
                } else {
                    "Speech transcription"
                }
                .into(),
            ),
            ("Local format", "GGUF".into()),
            ("License", "Check with the publisher".into()),
            ("Download host", "Local file".into()),
            ("Download checks", "No bundled checksum".into()),
        ],
        best_for: "Using your own local speech model.".into(),
        tradeoffs: vec!["Moving or renaming this file breaks its saved location."],
        source_note: "Removing this entry keeps the original file.",
        links: vec![],
    }
}

fn size(bytes: u64) -> String {
    if bytes == 0 {
        "Unknown".into()
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.)
    }
}

fn runtime_profile(c: &ComponentPlatformEntry) -> DownloadProfile {
    use catalog::component_id::*;
    let (maintainer, license, requirements, purpose) = match c.component_id {
        ASR_TRANSCRIBE => (
            "handy-computer",
            "MIT",
            "Windows x64 or Linux x86_64. GPU acceleration requires Vulkan.",
            "Parakeet Unified, Cohere Transcribe, Qwen3-ASR, Moonshine and Whisper models",
        ),
        ONNXRUNTIME_CPU => (
            "Microsoft",
            "MIT",
            "A supported CPU and operating system",
            "Local speaker identification during meetings",
        ),
        ASR_NVIDIA_CUDA => (
            "NVIDIA",
            "Apache-2.0 and NVIDIA CUDA terms",
            "An NVIDIA GPU (Turing or newer) and current driver",
            "GPU acceleration for Parakeet, Orukeet and Nemotron",
        ),
        ASR_NVIDIA_VULKAN => (
            "NVIDIA",
            "Apache-2.0",
            "Linux x86_64, graphics driver and Vulkan loader",
            "Older NVIDIA GPUs such as the GTX 10 series",
        ),
        ASR_NVIDIA_METAL => (
            "NVIDIA",
            "Apache-2.0",
            "An Apple Silicon Mac with Metal",
            "Running Parakeet, Orukeet and Nemotron on the Apple GPU",
        ),
        _ => (
            "NVIDIA",
            "Apache-2.0",
            "Windows x64, Linux x86_64 or macOS",
            "Parakeet, Orukeet and Nemotron without a dedicated GPU",
        ),
    };
    let payload = c
        .archives
        .iter()
        .map(|a| a.name)
        .collect::<Vec<_>>()
        .join(", ");
    let mut links = vec![];
    if let Some((repo, release)) = c
        .archives
        .first()
        .and_then(|a| a.url.split_once("/releases/download/"))
    {
        let tag = release.split('/').next().unwrap_or_default();
        links.push(Link {
            kind: LinkKind::Repository,
            label: "Releases",
            url: format!("{repo}/releases/tag/{tag}"),
        });
        links.push(Link {
            kind: LinkKind::Origin,
            label: "Project",
            url: repo.to_owned(),
        });
    }
    let speakers = c.component_id == ONNXRUNTIME_CPU;
    DownloadProfile {
        id: c.component_id.into(),
        usage: "",
        notice: "",
        tags: format!(
            "{} · {}",
            if speakers {
                "Speaker identification"
            } else {
                "Local speech"
            },
            c.platform.as_str()
        ),
        description: c.summary.into(),
        facts: vec![
            ("Origin", c.display_name.into()),
            ("Source", format!("Pinned release {}", c.version)),
            ("Maintainer", maintainer.into()),
            ("Requires", requirements.into()),
            ("Payload", payload),
            ("Download size", size(c.download_bytes())),
            ("Install size", size(c.install_bytes)),
            (
                "Local format",
                if speakers {
                    "Native CPU libraries"
                } else {
                    "Native libraries in a separate speech worker"
                }
                .into(),
            ),
            ("License", license.into()),
        ],
        best_for: purpose.into(),
        tradeoffs: vec![if speakers {
            "Speaker identification also needs speaker models."
        } else {
            "Speech models download separately."
        }],
        source_note: "RustyWhisper checks archive sizes and SHA-256 before extraction. These libraries run third-party code. Keep them up to date.",
        links,
    }
}

/// Build the local downloads inventory without probing a network or running a model.
#[must_use]
pub fn profiles(
    settings: &AppSettings,
    loaded: Option<&str>,
    platform: Option<PlatformTag>,
) -> Vec<DownloadProfile> {
    let backend = &settings.speech.selected_model;
    let mut dictation = catalog::selected_model_for_backend(settings, backend).ok();
    if backend == "local_whisper"
        && !settings.speech.local_asr_models.contains_key(backend)
        && settings
            .extra
            .get("whisper_model")
            .and_then(serde_json::Value::as_str)
            == Some("auto")
        && let Some(key) = loaded
        && custom_speech::descriptor(settings, key).is_some_and(|m| m.backend == backend)
    {
        dictation = Some(key.into());
    }
    let meetings = &settings.meetings;
    let meeting = if meetings.meeting_speech_separate
        && meetings.meeting_asr_source == MeetingAsrSource::Remote
    {
        None
    } else {
        Some(catalog::resolve_meeting_speech(settings).model_key)
    };
    let mut result: Vec<_> = catalog::SPEECH_MODELS
        .iter()
        .map(model_profile)
        .chain(custom_speech::registered(settings).map(custom_profile))
        .collect();
    for p in &mut result {
        p.usage = match (
            dictation.as_ref() == Some(&p.id),
            meeting.as_ref() == Some(&p.id),
        ) {
            (true, true) => "Dictation · Meetings",
            (true, false) => "Dictation",
            (false, true) => "Meetings",
            _ => "",
        };
    }
    for c in catalog::COMPONENT_CATALOG {
        if platform.is_none_or(|p| p == c.platform)
            && !result.iter().any(|p| p.id == c.component_id)
        {
            result.push(runtime_profile(c));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_downloadable_model_and_runtime_has_a_profile_from_its_artifacts() {
        for m in catalog::SPEECH_MODELS {
            let p = model_profile(m);
            assert_eq!(p.facts.len(), 16);
            assert!(
                p.facts
                    .iter()
                    .all(|(_, v)| !v.is_empty() && v != "Unspecified")
            );
            assert!(p.facts.contains(&("Version", m.revision.into())));
            assert!(
                p.facts
                    .contains(&("Download size", format_download_size(m.key)))
            );
            assert!(p.facts.contains(&("License", m.license.into())));
            assert_eq!(p.links.len(), 3);
            assert!(p.links.iter().all(|l| l.url.starts_with("https://")));
            assert!(p.links[0].url.ends_with(m.repo));
            assert!(!p.best_for.is_empty() && !p.tradeoffs.is_empty());
            if m.key == "fourier-2b" {
                assert!(p.notice.contains("Noncommercial"));
                assert!(p.links[2].url.contains(m.revision));
            }
        }
        for c in catalog::COMPONENT_CATALOG {
            let p = runtime_profile(c);
            assert_eq!(p.facts.len(), 9);
            assert!(p.facts.contains(&("Install size", size(c.install_bytes))));
            assert!(
                p.facts
                    .contains(&("Download size", size(c.download_bytes())))
            );
            assert_eq!(p.links.len(), 2);
            assert!(p.links[0].url.contains("/releases/tag/"));
            assert!(
                c.archives
                    .iter()
                    .all(|a| a.url.starts_with(&p.links[1].url))
            );
        }
    }

    #[test]
    fn assignments_match_engine_choices_and_never_label_remote_meetings_as_local() {
        let mut s = AppSettings::default();
        let active = |s: &AppSettings, loaded: Option<&str>| {
            profiles(s, loaded, Some(PlatformTag::WinAmd64))
                .into_iter()
                .filter(|p| !p.usage.is_empty())
                .map(|p| (p.id, p.usage))
                .collect::<Vec<_>>()
        };
        s.speech.selected_model = "parakeet".into();
        s.speech
            .local_asr_models
            .insert("parakeet".into(), "orukeet-v0.1".into());
        assert_eq!(
            active(&s, None),
            vec![("orukeet-v0.1".into(), "Dictation · Meetings")]
        );
        s.meetings.meeting_speech_separate = true;
        s.meetings.meeting_asr_model = "base".into();
        assert_eq!(
            active(&s, None),
            vec![
                ("orukeet-v0.1".into(), "Dictation"),
                ("base".into(), "Meetings")
            ]
        );
        s.meetings.meeting_asr_source = MeetingAsrSource::Remote;
        assert_eq!(active(&s, None), vec![("orukeet-v0.1".into(), "Dictation")]);
        s.speech.selected_model = "remote".into();
        assert!(active(&s, Some("orukeet-v0.1")).is_empty());
        s.speech.selected_model = "local_whisper".into();
        s.speech.local_asr_models.remove("local_whisper");
        s.extra.insert("whisper_model".into(), "auto".into());
        assert_eq!(
            active(&s, Some("medium")),
            vec![("medium".into(), "Dictation")]
        );
    }

    #[test]
    fn custom_models_never_inherit_publisher_claims_or_links_from_their_base() {
        let mut s = AppSettings::default();
        let key = custom_speech::register(
            &mut s,
            custom_speech::CustomSpeechModel {
                label: "Mine".into(),
                path: "local.gguf".into(),
                backend: "local_whisper".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let ps = profiles(&s, None, Some(PlatformTag::WinAmd64));
        let p = ps.iter().find(|p| p.id == key).unwrap();
        assert!(p.links.is_empty());
        assert!(p.facts.contains(&("Origin", "local.gguf".into())));
        assert!(!p.notice.is_empty());
        assert!(
            !ps.iter()
                .any(|p| p.id == catalog::component_id::ASR_NVIDIA_METAL)
        );
    }
}
