//! Preflight a meeting without starting either recorder. Only diagnostic
//! commands are shown. The app never changes the user's audio service.
use crate::backend::{LinuxAudioCapability, LinuxAudioProbeReason as Reason};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioIssue {
    pub platform: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
    pub commands: &'static str,
    pub guide: &'static str,
    pub collapsed: bool,
}

const DIAGNOSTICS: &str = "pactl info\npactl get-default-sink\npactl list short sources";
const GUIDE: &str = "Choose an output device in Sound settings, play a short clip and check for a monitor source for that output. RustyWhisper uses pactl to find the output and libpulse to record its monitor. If either is missing, install your distribution’s PulseAudio utilities and client library. On PipeWire, enable the PulseAudio compatibility service in the same desktop session. Leave an existing PulseAudio server in place. Then retry detection.";

pub fn linux_issue(capability: &LinuxAudioCapability, has_libpulse: bool) -> Option<AudioIssue> {
    let reason = capability.reason;
    let detail = match reason {
        Reason::Ready if capability.ready && has_libpulse => return None,
        Reason::Ready if !has_libpulse => {
            "The output is available, but the PulseAudio client library (libpulse.so.0) could not be loaded."
        }
        Reason::PactlMissing => "RustyWhisper needs pactl to find the system output.",
        Reason::PipeWirePulseMissing => {
            "PipeWire’s PulseAudio compatibility service is unavailable."
        }
        Reason::AudioServerUnavailable => {
            "The audio server is unreachable. Check the sound output in this desktop session."
        }
        Reason::DefaultSinkMissing => "Choose a default sound output, then retry.",
        Reason::MonitorSourceMissing => {
            "The selected sound output has no available monitor source."
        }
        Reason::MonitorOpenFailed => "RustyWhisper could not open the output monitor.",
        _ => {
            "RustyWhisper could not verify system audio. Check the audio server and selected output."
        }
    };
    Some(AudioIssue {
        platform: "linux",
        title: "Check system audio",
        detail,
        commands: if reason == Reason::PactlMissing || !has_libpulse {
            "command -v pactl\nldconfig -p | grep libpulse.so.0"
        } else {
            DIAGNOSTICS
        },
        guide: GUIDE,
        collapsed: reason == Reason::AudioServerUnavailable,
    })
}

pub fn mac_issue() -> AudioIssue {
    AudioIssue {
        platform: "macos",
        title: "Allow RustyWhisper to record system audio",
        detail: "System audio is unavailable. Check Screen & System Audio Recording in System Settings → Privacy & Security.",
        commands: "",
        guide: "On macOS 14.2 and newer, enable RustyWhisper under System Audio Recording Only. The fallback recorder needs Screen Recording access. If macOS asks you to restart the app, close this prompt and restart before recording. A configured CoreAudio loopback device can also supply the meeting output.",
        collapsed: false,
    }
}

pub fn open_failed() -> AudioIssue {
    if cfg!(target_os = "macos") {
        let mut issue = mac_issue();
        issue.detail = "RustyWhisper could not open system audio. Check the recording permission and selected output, then retry or use your microphone only.";
        return issue;
    }
    AudioIssue {
        platform: "linux",
        title: "Check system audio",
        detail: "System audio became unavailable while starting. Retry detection or use your microphone only.",
        commands: DIAGNOSTICS,
        guide: GUIDE,
        collapsed: false,
    }
}

pub fn timed_out() -> AudioIssue {
    if cfg!(target_os = "macos") {
        return mac_issue();
    }
    AudioIssue {
        platform: "linux",
        title: "Check system audio",
        detail: "The audio server did not finish the check. You can retry or start with your microphone only.",
        commands: DIAGNOSTICS,
        guide: GUIDE,
        collapsed: false,
    }
}

/// Called only for a real desktop meeting requesting system audio. Skipping
/// this probe for demos and mic-only sessions avoids touching audio services.
#[cfg(target_os = "linux")]
pub fn check() -> Option<AudioIssue> {
    linux_issue(
        &crate::backend::probe_linux_loopback(),
        crate::pulse::available(),
    )
}

#[cfg(target_os = "macos")]
pub fn check() -> Option<AudioIssue> {
    let cap = crate::probe_macos_loopback_with(&crate::DefaultMacOsLoopbackProbe);
    (!cap.ready).then(mac_issue)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn check() -> Option<AudioIssue> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_results_distinguish_missing_tools_from_an_unreachable_server() {
        let mut cap = LinuxAudioCapability {
            ready: true,
            reason: Reason::Ready,
            server_kind: crate::LinuxAudioServerKind::PulseAudio,
            default_sink: None,
            monitor_source: None,
            sources: vec![],
            detail: String::new(),
        };
        assert!(linux_issue(&cap, true).is_none());
        let missing = linux_issue(&cap, false).unwrap();
        assert!(missing.detail.contains("libpulse.so.0"));
        assert!(missing.commands.contains("libpulse.so.0"));
        cap.ready = false;
        for reason in [
            Reason::PactlMissing,
            Reason::DefaultSinkMissing,
            Reason::MonitorSourceMissing,
            Reason::AudioServerUnavailable,
            Reason::UnknownFailure,
            Reason::PipeWirePulseMissing,
            Reason::MonitorOpenFailed,
        ] {
            cap.reason = reason;
            let issue = linux_issue(&cap, true).unwrap();
            assert_eq!(issue.collapsed, reason == Reason::AudioServerUnavailable);
            assert!(!issue.commands.contains("sudo"));
            assert!(!issue.commands.is_empty() && !issue.guide.is_empty());
        }
        assert!(mac_issue().commands.is_empty());
    }
}
