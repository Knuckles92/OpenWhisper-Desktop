use openwhisper_app_lib::bootstrap::BootstrapReport;
use openwhisper_app_lib::controller::{AppController, AppControllerDeps, RecordingEventEmitter};
use ow_ai::llm::client::MockLlmClient;
use ow_audio::{FakeAudioBackend, FakeAudioSource, FakePlaybackBackend};
use ow_core::{AppIdentity, AppPaths, AppSettings, MapEnv, TargetOs};
use ow_db::Database;
use ow_engine::backend::FakeSpeechBackend;
use ow_meeting::capture::FakeMeetingAudioPort;
use ow_meeting::consent::{ConsentDecision, ScriptedConsentGate};
use ow_platform::autopaste::FakeSyntheticKeys;
use ow_platform::clipboard::FakeClipboard;
use ow_platform::components::{ComponentLeases, ComponentStore};
use ow_platform::credentials::MemoryCredentialStore;
use ow_platform::focus::FakeFocusContext;
use ow_platform::hotkeys::{FakeHotkeyBackend, Vocabulary};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

#[allow(dead_code)]
pub struct TestHarness {
    pub discovery_targets: Arc<std::sync::Mutex<Vec<std::net::SocketAddr>>>,
    pub audio: Arc<FakeAudioBackend>,
    #[allow(dead_code)]
    pub hotkeys: Arc<FakeHotkeyBackend>,
    pub focus: Arc<FakeFocusContext>,
    pub meeting_audio: Arc<FakeMeetingAudioPort>,
    pub _temp: TempDir,
    pub controller: AppController,
    pub speech: Arc<FakeSpeechBackend>,
    pub playback: Arc<FakePlaybackBackend>,
    pub llm: Arc<MockLlmClient>,
    pub clipboard: Arc<FakeClipboard>,
    pub agents: Arc<ow_automation::actions::FakeAgentDispatcher>,
    pub links: Arc<ow_automation::actions::FakeLinkOpener>,
    pub keys: Arc<FakeSyntheticKeys>,
    pub consent_gate: Arc<ScriptedConsentGate>,
    pub emitter: Arc<RecordingEventEmitter>,
}

pub fn make_test_paths(root: &std::path::Path) -> AppPaths {
    let env = MapEnv::new()
        .with_var("LOCALAPPDATA", root.to_string_lossy())
        .with_var("HOME", root.to_string_lossy())
        .with_var("XDG_DATA_HOME", root.to_string_lossy())
        .with_var("OPENWHISPER_DATA_DIR", root.to_string_lossy());
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::current());
    std::fs::create_dir_all(&paths.data_dir).expect("create data_dir");
    std::fs::create_dir_all(&paths.backups_dir).expect("create backups_dir");
    std::fs::create_dir_all(&paths.meetings_dir).expect("create meetings_dir");
    std::fs::create_dir_all(&paths.walkthroughs_dir).expect("create walkthroughs_dir");
    std::fs::create_dir_all(&paths.runtimes_dir).expect("create runtimes_dir");
    std::fs::create_dir_all(&paths.models_dir).expect("create models_dir");
    std::fs::create_dir_all(&paths.log_dir).expect("create log_dir");
    std::fs::create_dir_all(&paths.recordings_dir).expect("create recordings_dir");
    paths
}

pub fn build_harness(consent_decisions: Vec<ConsentDecision>) -> TestHarness {
    make_harness(consent_decisions, false)
}

pub fn make_harness(
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
) -> TestHarness {
    with_runtime(consent_decisions, persist_settings, false)
}

pub fn with_runtime(
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    unloaded: bool,
) -> TestHarness {
    let source = FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16_000,
        channels: 1,
    };
    let backend = unloaded.then(|| {
        Arc::new(ow_engine::backend::ParakeetBackend::isolated(
            env!("CARGO_BIN_EXE_openwhisper-tauri").into(),
        )) as Arc<dyn ow_engine::backend::SpeechBackend>
    });
    with_input(consent_decisions, persist_settings, source, backend)
}

pub fn with_input(
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    source: FakeAudioSource,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
) -> TestHarness {
    let audio = Arc::new(FakeAudioBackend::scripted(source));
    audio.set_scripted_pacing(320, Duration::from_millis(2));
    with_audio(consent_decisions, persist_settings, audio, backend)
}

pub fn with_audio(
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    audio: Arc<FakeAudioBackend>,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
) -> TestHarness {
    with_test_profile(
        TempDir::new().expect("temp dir"),
        consent_decisions,
        persist_settings,
        audio,
        backend,
    )
}

pub fn with_test_profile(
    temp: TempDir,
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    audio: Arc<FakeAudioBackend>,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
) -> TestHarness {
    with_initial_settings(
        temp,
        consent_decisions,
        persist_settings,
        audio,
        backend,
        AppSettings::default(),
    )
}

pub fn with_initial_settings(
    temp: TempDir,
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    audio: Arc<FakeAudioBackend>,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
    settings: AppSettings,
) -> TestHarness {
    with_action_prompts(
        temp,
        consent_decisions,
        persist_settings,
        audio,
        backend,
        settings,
        false,
    )
}

pub fn with_action_prompts(
    temp: TempDir,
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    audio: Arc<FakeAudioBackend>,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
    settings: AppSettings,
    prompt: bool,
) -> TestHarness {
    with_test_report(
        temp,
        consent_decisions,
        persist_settings,
        audio,
        backend,
        (settings, BootstrapReport::default()),
        prompt,
    )
}

pub fn with_test_report(
    temp: TempDir,
    consent_decisions: Vec<ConsentDecision>,
    persist_settings: bool,
    audio: Arc<FakeAudioBackend>,
    backend: Option<Arc<dyn ow_engine::backend::SpeechBackend>>,
    (settings, bootstrap_report): (AppSettings, BootstrapReport),
    prompt: bool,
) -> TestHarness {
    let paths = make_test_paths(temp.path());
    let database = if paths.database_file().is_file() {
        Database::open(paths.database_file()).expect("restored sqlite")
    } else {
        Database::in_memory().expect("in-memory sqlite")
    };

    let speech = Arc::new(FakeSpeechBackend::ready());
    let clipboard = Arc::new(FakeClipboard::new());
    let agents = Arc::new(ow_automation::actions::FakeAgentDispatcher::new());
    let links = Arc::new(ow_automation::actions::FakeLinkOpener::new());
    let keys = Arc::new(FakeSyntheticKeys::new());
    let focus = Arc::new(FakeFocusContext::new(None));
    let creds = Arc::new(MemoryCredentialStore::new());
    let hotkeys = Arc::new(FakeHotkeyBackend::new(Vocabulary::Windows));
    let meeting_audio = Arc::new(FakeMeetingAudioPort::new());
    let consent_gate = Arc::new(ScriptedConsentGate::with_insights_sequence(
        consent_decisions,
    ));
    let emitter = Arc::new(RecordingEventEmitter::new());
    let component_store = ComponentStore::new(&paths.runtimes_dir, ComponentLeases::new());
    let playback = Arc::new(FakePlaybackBackend::new());
    let llm_client = Arc::new(MockLlmClient::new());

    let discovery_targets = Arc::new(std::sync::Mutex::new(Vec::new()));
    let targets = discovery_targets.clone();
    let gate = prompt.then(|| {
        Arc::new(openwhisper_app_lib::consent::DesktopConsentGate::new(
            emitter.clone(),
        ))
    });
    let controller = AppController::new_with_fakes(AppControllerDeps {
        remote_discovery_targets: Box::new(move || targets.lock().unwrap().clone()),
        paths,
        settings,
        database,
        audio_backend: audio.clone(),
        playback_backend: playback.clone(),
        speech_backend: backend.unwrap_or_else(|| speech.clone()),
        llm_client: Some(llm_client.clone()),
        clipboard: clipboard.clone(),
        synthetic_keys: keys.clone(),
        focus_context: focus.clone(),
        credential_store: creds,
        hotkey_backend: hotkeys.clone(),
        meeting_audio_port: meeting_audio.clone(),
        meeting_consent_gate: consent_gate.clone(),
        desktop_consent_gate: gate.clone(),
        action_secrets: None,
        action_links: Some(links.clone()),
        action_clipboard: None,
        action_agents: Some(agents.clone()),
        action_consent: gate
            .map(|g| g as Arc<dyn ow_automation::actions::consent::ActionConsentGate>),
        component_store,
        single_instance_guard: None,
        bootstrap_report,
        event_emitter: emitter.clone(),
        persist_settings,
    });

    TestHarness {
        discovery_targets,
        audio,
        hotkeys,
        focus,
        meeting_audio,
        _temp: temp,
        controller,
        speech,
        llm: llm_client,
        clipboard,
        agents,
        links,
        keys,
        playback,
        consent_gate,
        emitter,
    }
}
