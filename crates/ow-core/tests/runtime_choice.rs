use ow_core::catalog::{self, HostCapabilities, NvidiaGpuInfo, PlatformTag, component_id::*};
use ow_core::hf_access::bundled_download_policy;
use ow_core::{AppSettings, HfAccessPolicy};

#[test]
fn offline_exception_needs_both_a_matching_catalog_model_and_explicit_consent() {
    use HfAccessPolicy::*;
    let id = "parakeet-v3";
    let allow = |model, consent, once| bundled_download_policy(Never, model, consent, once);
    assert_eq!(allow(id, true, Some(id)), Ask);
    assert_eq!(allow(id, false, Some(id)), Never);
    assert_eq!(allow(id, true, Some("tiny")), Never);
    assert_eq!(allow(id, true, None), Never);
    for other in [ASR_NVIDIA_CPU, "custom-work", "publisher/repo"] {
        assert_eq!(allow(other, true, Some(other)), Never);
    }
    assert_eq!(bundled_download_policy(Always, id, true, None), Always);
}

#[test]
fn runtime_offers_follow_device_driver_platform_and_existing_packages() {
    let mut host = HostCapabilities {
        platform: Some(PlatformTag::WinAmd64),
        nvidia_gpu: Some(NvidiaGpuInfo {
            name: "NVIDIA GeForce RTX 2060".into(),
            compute_capability: Some((7, 5)),
        }),
        ..Default::default()
    };
    let mut s = AppSettings::default();
    let offer = |s: &AppSettings, h: &HostCapabilities, loader| {
        catalog::gpu_runtime_offer("parakeet-v3", s, h, loader)
    };
    let plan =
        |s: &AppSettings, h: &HostCapabilities| catalog::runtime_for_download("parakeet", s, h);
    assert_eq!(plan(&s, &host), ASR_NVIDIA_CPU);
    assert_eq!(offer(&s, &host, false), Some(ASR_NVIDIA_CUDA));
    assert_eq!(
        catalog::runtime_for_download("local_whisper", &s, &host),
        ASR_TRANSCRIBE
    );
    host.installed_components.insert(ASR_NVIDIA_CPU.into());
    assert!(offer(&s, &host, false).is_none());
    host.installed_components.clear();
    host.nvidia_gpu.as_mut().unwrap().compute_capability = None;
    assert!(offer(&s, &host, false).is_none());
    host.nvidia_gpu.as_mut().unwrap().compute_capability = Some((6, 1));
    assert!(offer(&s, &host, true).is_none());
    host.platform = Some(PlatformTag::LinuxX86_64);
    assert!(offer(&s, &host, false).is_none());
    assert_eq!(offer(&s, &host, true), Some(ASR_NVIDIA_VULKAN));
    for (choice, runtime) in [("cpu", ASR_NVIDIA_CPU), ("vulkan", ASR_NVIDIA_VULKAN)] {
        s.speech
            .local_asr_devices
            .insert("parakeet".into(), choice.into());
        assert_eq!(plan(&s, &host), runtime);
        assert!(offer(&s, &host, true).is_none());
    }
    s.speech.local_asr_devices.clear();
    host.installed_components.insert(ASR_NVIDIA_VULKAN.into());
    assert_eq!(plan(&s, &host), ASR_NVIDIA_VULKAN);
    assert!(offer(&s, &host, true).is_none());
    host.installed_components.clear();
    host.platform = Some(PlatformTag::DarwinArm64);
    host.nvidia_gpu = None;
    assert_eq!(plan(&s, &host), ASR_NVIDIA_METAL);
}
