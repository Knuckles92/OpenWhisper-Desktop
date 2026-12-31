//! Plugins run with a real Python, when this computer has one.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use ow_automation::hooks::AutomationService;
use ow_automation::hooks::event_bus::EventBus;
use ow_automation::hooks::filters::{FilterContext, FilterLeaseRegistry, TextFilterPipeline};
use ow_automation::hooks::models::FilterStage;
use ow_automation::hooks::programs::TokioProgramLauncher;
use ow_automation::hooks::webhooks::ReqwestHttpTransport;
use ow_automation::plugins::{Plugin, PluginEngine, parse, saved};
use ow_core::events::EventAppInfo;
use ow_core::{AppEvent, AppSettings};
use serde_json::json;

struct World {
    settings: Arc<RwLock<AppSettings>>,
    engine: Arc<PluginEngine>,
    pipeline: TextFilterPipeline,
    bus: EventBus,
}

fn plugin(id: &str, triggers: &[&str], body: &str) -> Plugin {
    let header = json!({
        "api": 1, "id": id, "name": id, "version": "1.0", "triggers": triggers,
        "options": { "mark": "!" },
    });
    let source = format!(
        "# /// openwhisper\n# {header}\n# ///\ndef handle(request, options):\n    {body}\n"
    );
    parse(source.as_bytes(), "Local file").unwrap()
}

/// `None` when this computer has no Python to run plugins with.
async fn world() -> Option<World> {
    let settings = Arc::new(RwLock::new(AppSettings::default()));
    let bus = EventBus::default();
    let live = Arc::clone(&settings);
    let engine = Arc::new(PluginEngine::new(
        Arc::new(TokioProgramLauncher),
        Arc::new(move || live.read().unwrap().clone()),
        Arc::new(|| ["python3", "python", "py"].map(str::to_owned).to_vec()),
    ));
    if let Err(why) = engine.python().await {
        eprintln!("skipped: {why}");
        return None;
    }
    let pipeline = TextFilterPipeline::new(
        Arc::new(ReqwestHttpTransport::new()),
        Arc::new(TokioProgramLauncher),
        FilterLeaseRegistry::default(),
        bus.clone(),
    )
    .with_plugins(Arc::clone(&engine));
    Some(World {
        settings,
        engine,
        pipeline,
        bus,
    })
}

impl World {
    fn turn_on(&self, plugins: Vec<Plugin>) {
        let on: Vec<Plugin> = plugins
            .into_iter()
            .map(|p| Plugin { enabled: true, ..p })
            .collect();
        self.settings.write().unwrap().automation.automation_plugins = saved(&on);
        self.engine.plugins_changed();
    }

    async fn words(&self, text: &str) -> (String, bool, bool) {
        let context = FilterContext {
            mode: "dictation".into(),
            app: Some(EventAppInfo {
                id: "Notepad.exe".into(),
                name: "Notepad".into(),
                category: "other".into(),
            }),
            ..FilterContext::default()
        };
        let settings = self.settings.read().unwrap().clone();
        let done = self
            .pipeline
            .apply(FilterStage::AfterCleanup, text, &context, &settings, true)
            .await;
        (done.text, done.program_changed, done.canceled)
    }
}

const AFTER: &[&str] = &["after_cleanup"];

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_plugin_costs_only_its_own_edit() {
    let Some(w) = world().await else { return };
    let crash = plugin(
        "crash",
        AFTER,
        "print(request['text']); raise RuntimeError('private')",
    );
    let bad = plugin("bad", AFTER, "return {'text': 37}");
    let good = plugin(
        "good",
        AFTER,
        "return {'text': request['text'] + options['mark']}",
    );
    w.turn_on(vec![crash.clone(), bad.clone(), good.clone()]);
    assert_eq!(w.words("hello").await, ("hello!".into(), true, false));
    assert_eq!(w.engine.recent(&crash)[0].result, "Plugin error on line 5");
    assert!(!w.engine.recent(&bad)[0].ok);
    assert_eq!(w.engine.recent(&good)[0].result, "Changed the words");

    w.turn_on(vec![plugin("stop", AFTER, "return {'cancel': True}")]);
    assert!(w.words("hello").await.2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_example_adds_lines_only_in_writing_apps() {
    let Some(w) = world().await else { return };
    let raw = include_bytes!("../../../examples/plugins/separate_dictations.py");
    w.turn_on(vec![parse(raw, "Local file").unwrap()]);
    assert_eq!(w.words("hello").await.0, "hello\n\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_plugin_does_not_hold_up_dictation() {
    let Some(w) = world().await else { return };
    let slow = plugin("slow", AFTER, "import time; time.sleep(30)");
    w.turn_on(vec![slow.clone()]);
    let started = Instant::now();
    assert_eq!(w.words("hello").await.0, "hello");
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(w.engine.recent(&slow)[0].result.contains("Timed out"));
}

#[tokio::test]
async fn looking_for_python_cannot_outlive_the_filter_budget() {
    use ow_automation::hooks::{
        BoxFuture, MockHttpTransport, ProgramLauncher, ProgramOutput, ProgramSpec,
    };

    struct StalledProbe;
    impl ProgramLauncher for StalledProbe {
        fn run(&self, _: ProgramSpec) -> BoxFuture<'_, ProgramOutput> {
            Box::pin(std::future::pending())
        }
    }

    let mut settings = AppSettings::default();
    let mut probe = plugin("probe", AFTER, "return {}");
    probe.enabled = true;
    settings.automation.automation_plugins = saved(std::slice::from_ref(&probe));
    let snapshot = settings.clone();
    let engine = Arc::new(PluginEngine::new(
        Arc::new(StalledProbe),
        Arc::new(move || snapshot.clone()),
        Arc::new(|| vec!["test-python".into()]),
    ));
    let pipeline = TextFilterPipeline::new(
        Arc::new(MockHttpTransport::new()),
        Arc::new(StalledProbe),
        FilterLeaseRegistry::new(),
        EventBus::default(),
    )
    .with_plugins(engine.clone())
    .with_stage_budget(Duration::from_millis(100));
    let ctx = FilterContext {
        mode: "dictation".into(),
        ..Default::default()
    };
    let out = tokio::time::timeout(
        Duration::from_secs(2),
        pipeline.apply(FilterStage::AfterCleanup, "hello", &ctx, &settings, true),
    )
    .await
    .expect("the stage must time out even when the interpreter probe never returns");
    assert_eq!(out.text, "hello");
    assert!(!out.canceled);
    assert!(engine.recent(&probe)[0].result.contains("Timed out"));
}

#[tokio::test(flavor = "multi_thread")]
async fn checking_a_plugin_never_runs_it() {
    let Some(w) = world().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mark = dir.path().join("ran");
    let touch = format!("open({:?}, 'w').close()", mark.to_string_lossy());
    let mut eager = plugin("eager", AFTER, "return {}");
    eager.source.push_str(&format!("\n{touch}\n"));
    w.engine.check(&eager).await.unwrap();
    assert!(!mark.exists());

    let mut wrong = plugin("wrong", AFTER, "return {}");
    wrong.source = wrong.source.replace("request, options", "request");
    let why = w.engine.check(&wrong).await.unwrap_err().to_string();
    assert!(why.contains("two positional arguments"), "{why}");
    let mut broken = plugin("broken", AFTER, "return {}");
    broken.source.push_str("\nthis isn't python\n");
    let why = w.engine.check(&broken).await.unwrap_err().to_string();
    assert!(why.contains("line 7"), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn events_reach_plugins_that_asked_and_stop_when_they_are_turned_off() {
    let Some(w) = world().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log.txt");
    let path = format!("{:?}", log.to_string_lossy());
    let note = plugin(
        "note",
        &["meeting.ended"],
        &format!("open({path}, 'a').write(request['type'] + ' ')"),
    );
    let long = plugin("long", &["meeting.ended"], "import time; time.sleep(9)");
    w.turn_on(vec![note.clone(), long.clone()]);
    let live = Arc::clone(&w.settings);
    let service = AutomationService::new(
        w.bus.clone(),
        Arc::new(move || live.read().unwrap().clone()),
        None,
        None,
        None,
    )
    .with_plugins(Arc::clone(&w.engine));
    service.start();
    let ended = || {
        w.bus.publish_app_event(AppEvent::MeetingEnded {
            meeting_id: "m".into(),
            status: "ended".into(),
        });
    };
    ended();
    wait_for(|| !w.engine.recent(&note).is_empty()).await;
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "meeting.ended ");

    // The slow one is still running. Turning it off ends it.
    assert!(w.engine.recent(&long).is_empty());
    w.turn_on(vec![]);
    wait_for(|| !w.engine.recent(&long).is_empty()).await;
    assert_eq!(w.engine.recent(&long)[0].result, "Canceled");
    ended();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.engine.recent(&note).len(), 1);
    service.stop().await;
}

async fn wait_for(ready: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < until, "nothing happened");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn api_keys_in_the_environment_stay_out_of_plugins() {
    let Some(w) = world().await else { return };
    let names = plugin(
        "names",
        AFTER,
        "import os; return {'text': ' '.join(sorted(k.upper() for k in os.environ))}",
    );
    w.turn_on(vec![names]);
    let (seen, ..) = w.words("hello").await;
    let odd: Vec<&str> = seen
        .split(' ')
        .filter(|k| k.contains("KEY") || k.contains("TOKEN") || k.contains("CARGO"))
        .collect();
    assert_eq!(odd, Vec::<&str>::new());
}
