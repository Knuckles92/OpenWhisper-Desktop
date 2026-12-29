//! Plugins from adding one to its words in a dictation, with this computer's Python.

mod common;

use std::sync::Arc;

use common::build_harness;
use openwhisper_app_lib::controller_plugins::PluginChange;
use ow_automation::hooks::programs::TokioProgramLauncher;
use ow_automation::hooks::webhooks::{
    BoxFuture, HttpRequest, HttpResponse, HttpTransport, HttpTransportError,
};
use ow_automation::plugins::PluginOption;
use ow_engine::Transcript;

const SHOUT: &str = r##"# /// openwhisper
# {"api": 1, "id": "me.shout", "name": "Shout", "version": "1.0",
#  "triggers": ["after_cleanup"], "options": {"mark": "!"}}
# ///
def handle(request, options):
    import os
    home = os.path.expanduser("~")
    if os.path.isdir(home):
        assert os.path.samefile(".", home)
    if os.name == "nt":
        assert os.path.isabs(os.path.expandvars(r"%SystemDrive%\ProgramData"))
    assert not any(name.startswith("OPENWHISPER_") for name in os.environ)
    return {"text": request["text"].upper() + options["mark"]}
"##;

/// Hands out one page, whatever is asked for.
struct Page(u16, &'static str);

impl HttpTransport for Page {
    fn send(
        &self,
        request: HttpRequest,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        assert!(
            request
                .url
                .starts_with("https://raw.githubusercontent.com/")
        );
        assert!(!request.follow_redirects);
        Box::pin(async move {
            Ok(HttpResponse {
                status: self.0,
                body: self.1.as_bytes().to_vec(),
                headers: Default::default(),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_changes_a_dictation_only_once_the_user_turns_it_on() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    // Use the real desktop launcher, including its working directory and
    // the plugin's restricted environment. All dictation devices are fakes.
    let added = match ctrl.add_plugin(SHOUT).await {
        Ok(state) => state,
        Err(err) if err.to_string().contains("Python") => {
            eprintln!("skipped: {err}");
            return;
        }
        Err(err) => panic!("{err}"),
    };
    let plugin = &added.plugins[0].plugin;
    assert!(!plugin.enabled);
    let digest = plugin.digest.clone();
    let twice = ctrl.add_plugin(SHOUT).await.unwrap_err().to_string();
    assert!(twice.contains("already installed"));

    h.speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "hello there".into(),
            ..Transcript::default()
        })
    });
    let dictate = || {
        ctrl.start_dictation().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let done = tokio::task::block_in_place(|| ctrl.stop_dictation().unwrap());
        done.entry.unwrap().text
    };
    assert_eq!(dictate(), "hello there");

    // Another copy of the same plugin is not the one the user looked at.
    assert!(
        ctrl.change_plugin("me.shout", "0000", PluginChange::TurnOn)
            .is_err()
    );
    let options = [("mark".to_owned(), PluginOption::Text("?".into()))].into();
    ctrl.change_plugin("me.shout", &digest, PluginChange::Options { options })
        .unwrap();
    ctrl.change_plugin("me.shout", &digest, PluginChange::TurnOn)
        .unwrap();
    assert_eq!(dictate(), "HELLO THERE?");
    assert_eq!(
        ctrl.plugins_state().plugins[0].runs[0].trigger,
        "after_cleanup"
    );

    ctrl.disable_plugins().unwrap();
    assert_eq!(dictate(), "hello there");
    let left = ctrl
        .change_plugin("me.shout", &digest, PluginChange::Remove)
        .unwrap();
    assert!(left.plugins.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_from_github_is_fetched_once_and_stays_off() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    let launcher = Arc::new(TokioProgramLauncher);
    ctrl.set_hook_ports(Arc::new(Page(404, "")), launcher.clone());
    let link = "https://github.com/me/shout";
    let missing = ctrl.add_plugin_from_github(link).await.unwrap_err();
    assert!(missing.to_string().contains("HTTP 404"));
    let elsewhere = ctrl
        .add_plugin_from_github("https://example.com/x.py")
        .await;
    assert!(elsewhere.unwrap_err().to_string().contains("GitHub"));

    ctrl.set_hook_ports(Arc::new(Page(200, SHOUT)), launcher);
    match ctrl.add_plugin_from_github(link).await {
        Ok(state) => {
            assert_eq!(state.plugins[0].plugin.origin, link);
            assert!(!state.plugins[0].plugin.enabled);
        }
        Err(err) => assert!(err.to_string().contains("Python"), "{err}"),
    }
}
