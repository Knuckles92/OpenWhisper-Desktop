//! OpenWhisper's Hyprland session-bus protocol and private status file.
//! Keep GIO and compositor calls away from the application event loop.
use super::{
    LinuxHotkeyState, dispatch_linux,
    hyprland::{Bindings, INTERFACE, OBJECT, SERVICE},
};
use crate::command::{CommandRunner, SystemCommandRunner};
use gtk::{
    gio,
    glib::{self, variant::ToVariant},
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant, SystemTime};

const XML: &str = r#"<node><interface name="org.openwhisper.Control">
  <method name="Trigger"><arg type="s" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="out"/></method>
  <method name="Button"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
  <method name="Status"><arg type="s" direction="out"/></method>
  <method name="UpdateStatus"><arg type="s" direction="out"/></method>
  <method name="PrepareUpdate"><arg type="s" direction="out"/></method>
  <method name="CancelUpdate"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
</interface></node>"#;

#[derive(Default, Serialize)]
pub struct Status {
    pub recording: bool,
    pub transcribing: bool,
    pub meeting: bool,
    pub enabled: bool,
    pub window_active: bool,
    pub hands_free: bool,
    pub language: String,
    pub language_name: String,
    #[serde(skip)]
    pub preview: String,
}

pub trait Controls: Send + Sync + 'static {
    fn button(&self, action: &str) -> bool;
    fn status(&self) -> Status;
    fn update_status(&self) -> Value;
    fn prepare_update(&self) -> Value;
    fn cancel_update(&self, token: &str) -> bool;
}

#[derive(Clone)]
pub struct Keyboard(pub(super) Arc<Mutex<LinuxHotkeyState>>);

impl Keyboard {
    fn desired(&self) -> BTreeMap<String, String> {
        let state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.installed {
            return BTreeMap::new();
        }
        state
            .registrations
            .values()
            .filter(|r| {
                !state.capturing && (state.matcher.is_enabled() || r.action == "enable_disable")
            })
            .chain(state.held.values())
            .map(|r| (r.action.clone(), r.hotkey.clone()))
            .collect()
    }

    fn trigger(&self, action: &str, released: bool, at: f64) -> bool {
        {
            let state = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.installed
                || !(state.registrations.values().any(|r| r.action == action)
                    || released && state.held.contains_key(action))
            {
                return false;
            }
        }
        dispatch_linux(&self.0, action, released, at);
        true
    }

    fn attach(&self) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.listener_attached = true;
        // The focused shortcut loop may have started while GIO was connecting.
        state.installed = state.callback.is_some();
    }

    fn detach(&self, at: f64) {
        let state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::disconnect_linux(state, at);
    }
}

struct Bridge {
    client: Arc<dyn Controls>,
    keys: Keyboard,
    started: Instant,
    shortcuts: Mutex<String>,
    stop: AtomicBool,
}

impl Bridge {
    fn status(&self, bar: bool) -> Value {
        let status = self.client.status();
        let mut data = serde_json::json!(&status);
        data["shortcuts"] = Value::String(
            self.shortcuts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );
        if bar {
            let available = !self.stop.load(Ordering::Acquire);
            let preview = if available && status.recording {
                let start = status
                    .preview
                    .char_indices()
                    .rev()
                    .nth(1599)
                    .map_or(0, |(pos, _)| pos);
                &status.preview[start..]
            } else {
                ""
            };
            data["preview"] = Value::from(preview);
            data["available"] = Value::from(available);
        }
        data
    }

    fn method(&self, method: &str, params: &glib::Variant) -> Option<glib::Variant> {
        Some(match method {
            "Trigger" => {
                let (name, release) = params.get::<(String, bool)>()?;
                let accepted = if name == "show" && !release {
                    self.client.button("show")
                } else {
                    self.keys
                        .trigger(&name, release, self.started.elapsed().as_secs_f64())
                };
                (accepted,).to_variant()
            }
            "Button" => (self.client.button(&params.get::<(String,)>()?.0),).to_variant(),
            "Status" => (self.status(false).to_string(),).to_variant(),
            "UpdateStatus" => (self.client.update_status().to_string(),).to_variant(),
            "PrepareUpdate" => (self.client.prepare_update().to_string(),).to_variant(),
            "CancelUpdate" => {
                (self.client.cancel_update(&params.get::<(String,)>()?.0),).to_variant()
            }
            _ => return None,
        })
    }

    fn reconcile(&self, runner: &dyn CommandRunner) {
        let mut bindings = Bindings::default();
        let mut previous = None;
        let mut next = Instant::now();
        while !self.stop.load(Ordering::Acquire) {
            let desired = self.keys.desired();
            if previous.as_ref() != Some(&desired) || Instant::now() >= next {
                let status = bindings.sync(runner, &desired).unwrap_or_else(|e| e);
                let mut last = self
                    .shortcuts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if *last != status {
                    tracing::info!(%status,"Hyprland shortcut status changed");
                    *last = status;
                }
                previous = Some(desired);
                next = Instant::now() + Duration::from_secs(3);
            }
            std::thread::park_timeout(Duration::from_millis(100));
        }
        let _ = bindings.sync(runner, &BTreeMap::new());
    }
}

struct Bar {
    folder: PathBuf,
    previous: Option<(Value, Instant)>,
}

impl Bar {
    fn new(runtime: PathBuf) -> Option<Self> {
        let dir = runtime.symlink_metadata().ok()?;
        if !dir.is_dir() || dir.mode() & 0o077 != 0 {
            return None;
        }
        let folder = runtime.join("openwhisper");
        if !folder.exists() {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&folder)
                .ok()?;
        }
        let meta = folder.symlink_metadata().ok()?;
        if !meta.is_dir() || meta.uid() != dir.uid() || meta.mode() & 0o022 != 0 {
            return None;
        }
        Some(Self {
            folder,
            previous: None,
        })
    }

    fn write(&mut self, mut data: Value) -> std::io::Result<()> {
        if let Some((previous, at)) = &self.previous
            && *previous == data
            && at.elapsed() < Duration::from_secs(3)
        {
            return Ok(());
        }
        let last = data.clone();
        data["updated"] = serde_json::json!(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        let mut file = tempfile::NamedTempFile::new_in(&self.folder)?;
        serde_json::to_writer(file.as_file_mut(), &data)?;
        file.persist(self.folder.join("status.json"))?;
        self.previous = Some((last, Instant::now()));
        Ok(())
    }
}

pub struct Session {
    bridge: Arc<Bridge>,
    finished: mpsc::Receiver<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.bridge.stop.store(true, Ordering::Release);
        let _ = self.finished.recv_timeout(Duration::from_secs(3));
    }
}

impl Session {
    pub fn start(keys: Keyboard, client: Arc<dyn Controls>) -> Result<Self, String> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(|_| "No session bus")?;
        let path = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        Self::connect(keys, client, address, path, Box::new(SystemCommandRunner))
    }

    fn connect(
        keys: Keyboard,
        client: Arc<dyn Controls>,
        address: String,
        path: Option<PathBuf>,
        runner: Box<dyn CommandRunner>,
    ) -> Result<Self, String> {
        let bridge = Arc::new(Bridge {
            client,
            keys,
            started: Instant::now(),
            stop: AtomicBool::new(false),
            shortcuts: Mutex::new("Starting desktop shortcuts".into()),
        });
        let (ready, rx) = mpsc::channel();
        let (tx, finished) = mpsc::channel();
        let worker = bridge.clone();
        std::thread::Builder::new()
            .name("ow-desktop-controls".into())
            .spawn(move || {
                let context = glib::MainContext::new();
                let result = context.with_thread_default(|| {
                    serve(&context, &address, &worker, &ready, path, runner)
                });
                if let Err(error) = result.map_err(|e| e.to_string()).and_then(|r| r) {
                    let _ = ready.send(Err(error));
                }
                let _ = tx.send(());
            })
            .map_err(|e| e.to_string())?;
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self { bridge, finished }),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                bridge.stop.store(true, Ordering::Release);
                Err("Session bus did not respond".into())
            }
        }
    }
}

fn serve(
    context: &glib::MainContext,
    address: &str,
    bridge: &Arc<Bridge>,
    ready: &mpsc::Sender<Result<(), String>>,
    path: Option<PathBuf>,
    runner: Box<dyn CommandRunner>,
) -> Result<(), String> {
    use gio::{Cancellable, DBusConnectionFlags as Flags};
    let bus = gio::DBusConnection::for_address_sync(
        address,
        Flags::AUTHENTICATION_CLIENT | Flags::MESSAGE_BUS_CONNECTION,
        None,
        None::<&Cancellable>,
    )
    .map_err(|e| e.to_string())?;
    bus.set_exit_on_close(false);
    let node = gio::DBusNodeInfo::for_xml(XML).map_err(|e| e.to_string())?;
    let interface = node
        .lookup_interface(INTERFACE)
        .ok_or("Missing control interface")?;
    let calls = bridge.clone();
    let registration = bus
        .register_object(OBJECT, &interface)
        .method_call(move |_, _, _, _, method, args, reply| {
            if let Some(result) = calls.method(method, &args) {
                reply.return_value(Some(&result));
            } else {
                reply.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    "Invalid RustyWhisper action",
                );
            }
        })
        .build()
        .map_err(|e| e.to_string())?;
    // DO_NOT_QUEUE prevents a second profile from inheriting existing bindings.
    let request = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(SERVICE, 4u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            1500,
            None::<&Cancellable>,
        )
        .map_err(|e| e.to_string())?;
    if request.get::<(u32,)>() != Some((1,)) || bridge.stop.load(Ordering::Acquire) {
        let _ = bus.unregister_object(registration);
        let _ = bus.close_sync(None::<&Cancellable>);
        return Err("RustyWhisper controls are already in use".into());
    }
    let sync = bridge.clone();
    let worker = std::thread::Builder::new()
        .name("ow-hyprland".into())
        .spawn(move || sync.reconcile(runner.as_ref()))
        .map_err(|e| e.to_string())?;
    let event_loop = glib::MainLoop::new(Some(context), false);
    let running = event_loop.clone();
    let shared = bridge.clone();
    let connection = bus.clone();
    let mut bar = path.and_then(Bar::new);
    let tick = glib::timeout_source_new(
        Duration::from_millis(250),
        None,
        glib::Priority::DEFAULT,
        move || {
            let stop = shared.stop.load(Ordering::Acquire) || connection.is_closed();
            if stop {
                shared.stop.store(true, Ordering::Release);
            }
            if let Some(bar) = bar.as_mut() {
                let _ = bar.write(shared.status(true));
            }
            if stop {
                running.quit();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        },
    );
    tick.attach(Some(context));
    bridge.keys.attach();
    if ready.send(Ok(())).is_err() {
        bridge.stop.store(true, Ordering::Release);
    }
    event_loop.run();
    bridge.keys.detach(bridge.started.elapsed().as_secs_f64());
    worker.thread().unpark();
    let _ = worker.join();
    let _ = bus.unregister_object(registration);
    let _ = bus.close_sync(None::<&Cancellable>);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::MockCommandRunner;
    use crate::hotkeys::{
        HotkeyBackend, HotkeyEventKind, HotkeyRegistration, LinuxHotkeyBackend, TriggerMode,
    };
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::{Child, Command, Stdio};

    fn runtime() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[test]
    fn bar_skips_unchanged_data_and_rejects_public_or_redirected_directories() {
        let dir = runtime();
        let dest = runtime();
        let path = dir.path().join("openwhisper");
        symlink(dest.path(), &path).unwrap();
        assert!(Bar::new(dir.path().into()).is_none());
        std::fs::remove_file(&path).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Bar::new(dir.path().into()).is_none());
        let dir = runtime();
        let mut bar = Bar::new(dir.path().into()).unwrap();
        let path = bar.folder.join("status.json");
        let status = serde_json::json!({"available":true});
        bar.write(status.clone()).unwrap();
        let first = path.metadata().unwrap();
        assert_eq!(first.mode() & 0o777, 0o600);
        bar.write(status.clone()).unwrap();
        assert_eq!(path.metadata().unwrap().ino(), first.ino());
        bar.previous.as_mut().unwrap().1 -= Duration::from_secs(4);
        bar.write(status).unwrap();
        assert_ne!(path.metadata().unwrap().ino(), first.ino());
    }

    #[test]
    fn late_bus_connection_keeps_the_original_callback_and_restores_focused_keys_on_disconnect() {
        let backend = LinuxHotkeyBackend::new(
            MockCommandRunner::new()
                .with_env("HYPRLAND_INSTANCE_SIGNATURE", "test")
                .with_tool("hyprctl")
                .with_tool("gdbus"),
        );
        let keys = backend.omarchy_keyboard().unwrap();
        keys.0.lock().unwrap().focused_fallback = true;
        let (tx, rx) = mpsc::channel();
        assert!(
            backend
                .install(Arc::new(move |ev| tx.send(ev.kind).unwrap()))
                .is_err()
        );
        assert!(backend.has_focused_fallback());
        keys.attach();
        assert!(backend.is_installed());
        assert!(!backend.has_focused_fallback());
        backend
            .register_binding(HotkeyRegistration {
                id: "record".into(),
                action: "record_toggle".into(),
                hotkey: "kp *".into(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
        assert!(keys.trigger("record_toggle", false, 1.0));
        keys.detach(1.8);
        keys.detach(2.0);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [HotkeyEventKind::Pressed, HotkeyEventKind::Released]
        );
        assert!(backend.has_focused_fallback());
        backend.uninstall().unwrap();
        keys.attach();
        assert!(!backend.is_installed());
        assert!(!backend.has_focused_fallback());
    }

    struct FakeControls;
    impl Controls for FakeControls {
        fn status(&self) -> Status {
            Status {
                recording: true,
                preview: "\u{754c}".repeat(1700),
                ..Default::default()
            }
        }
        fn button(&self, action: &str) -> bool {
            matches!(action, "record" | "show")
        }
        fn update_status(&self) -> Value {
            serde_json::json!({"idle":true})
        }
        fn prepare_update(&self) -> Value {
            serde_json::json!({"token":"fixture"})
        }
        fn cancel_update(&self, token: &str) -> bool {
            token == "fixture"
        }
    }

    struct PrivateBus(Child);
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "requires dbus-daemon for an isolated session bus"]
    fn private_session_routes_controls_and_withdraws_recording_preview() {
        // Always create a private bus. Never request a name on the real desktop.
        let mut bus = PrivateBus(
            Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let address = BufReader::new(bus.0.stdout.take().unwrap())
            .lines()
            .next()
            .unwrap()
            .unwrap();
        assert!(address.starts_with("unix:"));
        let dir = runtime();
        let runner = MockCommandRunner::new()
            .with_env("HYPRLAND_INSTANCE_SIGNATURE", "test")
            .with_tool("hyprctl")
            .with_tool("gdbus");
        runner.push_ok("[]");
        let backend = LinuxHotkeyBackend::new(runner.clone());
        let keys = backend.omarchy_keyboard().unwrap();
        let connect = || {
            Session::connect(
                keys.clone(),
                Arc::new(FakeControls),
                address.clone(),
                Some(dir.path().into()),
                Box::new(runner.clone()),
            )
        };
        let session = connect().unwrap();
        assert!(connect().is_err());
        let (tx, rx) = mpsc::channel();
        backend
            .install(Arc::new(move |ev| tx.send(ev.kind).unwrap()))
            .unwrap();
        let bind = HotkeyRegistration {
            id: "rec".into(),
            action: "record_toggle".into(),
            hotkey: "kp -".into(),
            trigger_mode: TriggerMode::Hold,
            suppress: true,
        };
        backend.register_binding(bind.clone()).unwrap();
        use gio::{Cancellable, DBusConnectionFlags as Flags};
        let client = gio::DBusConnection::for_address_sync(
            &address,
            Flags::AUTHENTICATION_CLIENT | Flags::MESSAGE_BUS_CONNECTION,
            None,
            None::<&Cancellable>,
        )
        .unwrap();
        client.set_exit_on_close(false);
        let call = |name: &str, args: glib::Variant| {
            client
                .call_sync(
                    Some(SERVICE),
                    OBJECT,
                    INTERFACE,
                    name,
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    1500,
                    None::<&Cancellable>,
                )
                .unwrap()
        };
        let accepted =
            |name: &str, args: glib::Variant| call(name, args).get::<(bool,)>().unwrap().0;
        let query = |name: &str| -> Value {
            serde_json::from_str(&call(name, ().to_variant()).get::<(String,)>().unwrap().0)
                .unwrap()
        };
        assert!(!accepted("Trigger", ("unknown", false).to_variant()));
        assert!(accepted("Trigger", ("show", false).to_variant()));
        assert!(accepted("Trigger", ("record_toggle", false).to_variant()));
        assert_eq!(rx.try_recv().unwrap(), HotkeyEventKind::Pressed);
        backend.set_enabled(false);
        backend.clear_bindings().unwrap();
        assert_eq!(keys.desired()["record_toggle"], "kp -");
        assert!(accepted("Trigger", ("record_toggle", true).to_variant()));
        assert_eq!(rx.try_recv().unwrap(), HotkeyEventKind::Released);
        assert!(keys.desired().is_empty());
        backend.register_binding(bind).unwrap();
        assert!(accepted("Trigger", ("record_toggle", false).to_variant()));
        backend.set_enabled(true);
        backend.set_capturing(true);
        assert!(keys.desired().is_empty());
        assert!(accepted("Trigger", ("record_toggle", false).to_variant()));
        assert!(rx.try_recv().is_err());
        assert!(accepted("Button", ("record",).to_variant()));
        assert!(!accepted("Button", ("unknown",).to_variant()));
        assert_eq!(query("UpdateStatus")["idle"], true);
        assert_eq!(query("PrepareUpdate")["token"], "fixture");
        assert!(!accepted("CancelUpdate", ("invalid",).to_variant()));
        assert!(accepted("CancelUpdate", ("fixture",).to_variant()));
        let state = query("Status");
        assert_eq!(state["recording"], true);
        assert!(state.get("preview").is_none());
        let path = dir.path().join("openwhisper/status.json");
        let snapshot =
            || -> Value { serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            snapshot()["preview"].as_str().unwrap().chars().count(),
            1600
        );
        drop(session);
        assert!(!backend.is_installed());
        assert_eq!(snapshot()["available"], false);
        assert_eq!(snapshot()["preview"], "");
        client.close_sync(None::<&Cancellable>).unwrap();
    }
}
