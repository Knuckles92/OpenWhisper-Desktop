use super::*;
use crate::command::MockCommandRunner;
use crate::hotkeys::{
    HotkeyBackend, HotkeyEventKind, HotkeyRegistration, LinuxHotkeyBackend, LinuxHotkeyMode,
    TriggerMode,
};
use x11rb::protocol::{xproto as x, xtest::ConnectionExt as _};

fn binding(action: &str, key: &str) -> HotkeyRegistration {
    HotkeyRegistration {
        id: action.to_owned(),
        action: action.to_owned(),
        hotkey: key.to_owned(),
        trigger_mode: TriggerMode::Hold,
        suppress: true,
    }
}

#[test]
fn layout_uses_the_servers_num_lock_mask_and_does_not_grab_the_digit_for_star() {
    let map = KeyboardMap::from_rows(
        10,
        2,
        &[0x38, 0x2a, 0xffaa, 0xffaa, 0xff7f, 0, 0xff96, 0xffb4],
        &[0, 0, 0, 0, 0, 12, 0, 0],
    );
    assert_eq!(map.num_lock, 32);
    let backend = LinuxHotkeyBackend::new(MockCommandRunner::new().with_env("DISPLAY", ":test"));
    for (action, key) in [
        ("record_toggle", "kp *"),
        ("asterisk", "*"),
        ("left", "ctrl+kp 4"),
        ("enable_disable", "alt+kp *"),
        ("back", "mouse4"),
    ] {
        backend.register_binding(binding(action, key)).unwrap();
    }
    let wanted = || map.wanted(&backend.inner.lock().unwrap());
    let all = wanted();
    for lock in [0, 2, 32, 34] {
        assert_eq!(all.keys[&(11, lock)], "record_toggle");
        assert_eq!(all.keys[&(13, lock | 4)], "left");
        assert_eq!(all.keys[&(10, lock | 1)], "asterisk");
        assert!(!all.keys.contains_key(&(10, lock)));
    }
    assert_eq!(all.mouse[&(8, 0)], "back");
    backend.set_enabled(false);
    assert!(wanted().keys.values().all(|v| v == "enable_disable"));
    assert!(wanted().mouse.is_empty());
    backend.set_capturing(true);
    assert!(wanted().keys.is_empty());
    assert_eq!(x11_keysym_for("vk65480"), Some(65480));
    assert_eq!(x11_keysym_for("vk0"), None);
    assert_eq!(x11_keysym_for("界"), Some(0x0100754c));
    assert_eq!(x11_keysym_for("caps_lock"), Some(0xffe5));
}

#[test]
fn repeated_down_and_early_modifier_release_deliver_one_hold_even_across_settings_changes() {
    let backend = LinuxHotkeyBackend::new(MockCommandRunner::new().with_env("DISPLAY", ":test"))
        .with_external_listener();
    backend
        .register_binding(binding("record_toggle", "ctrl+kp *"))
        .unwrap();
    let (tx, rx) = mpsc::channel();
    backend
        .install(Arc::new(move |ev| tx.send(ev.kind).unwrap()))
        .unwrap();
    let mut keys = Active::default();
    keys.bindings.keys.insert((55, 4), "record_toggle".into());
    keys.press(&backend.inner, Input::Key(55), 4, 1.0);
    keys.press(&backend.inner, Input::Key(55), 4, 1.6);
    backend.clear_bindings().unwrap();
    backend.set_capturing(true);
    keys.bindings.keys.clear();
    keys.release(&backend.inner, Input::Key(55), 1.9);
    keys.release(&backend.inner, Input::Key(55), 2.0);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [HotkeyEventKind::Pressed, HotkeyEventKind::Released]
    );
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the X11 worker"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The outer process has no display connection. The child gets a new server
/// and authorization file from xvfb-run, never the caller's desktop.
#[test]
#[ignore = "interactive"]
fn private_xvfb_routes_grabs_mouse_and_rebinding() -> Result<()> {
    let root = tempfile::tempdir()?;
    let auth = root.path().join("test.auth");
    let status = std::process::Command::new("xvfb-run")
        .env_remove("DISPLAY")
        .env_remove("XAUTHORITY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env("XDG_SESSION_TYPE", "x11")
        .env("OW_PRIVATE_X_TEST", &auth)
        .args(["-a", "-n", "180", "-f"])
        .arg(&auth)
        .arg(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "hotkeys::x11::tests::exercise_private_server",
            "--nocapture",
        ])
        .status()?;
    assert!(status.success());
    assert!(
        root.path().join("tested").exists(),
        "the child test did not run"
    );
    Ok(())
}

#[test]
#[ignore = "interactive"]
fn exercise_private_server() -> Result<()> {
    let Some(authority) = std::env::var_os("OW_PRIVATE_X_TEST") else {
        return Ok(());
    };
    assert_eq!(Some(&authority), std::env::var_os("XAUTHORITY").as_ref());
    let display = std::env::var("DISPLAY")?;
    assert!(display.starts_with(':') && display[1..].parse::<u32>().is_ok());
    let (conn, screen) = x11rb::connect(Some(&display))?;
    let root = conn.setup().roots[screen].root;
    let layout = KeyboardMap::read(&conn)?;
    let code = |name: &str| layout.codes[&x11_keysym_for(name).unwrap()].0;
    let (mul, minus) = (code("kp *"), code("kp -"));
    let mask = x::EventMask::KEY_PRESS
        | x::EventMask::KEY_RELEASE
        | x::EventMask::BUTTON_PRESS
        | x::EventMask::BUTTON_RELEASE;
    conn.change_window_attributes(root, &x::ChangeWindowAttributesAux::new().event_mask(mask))?
        .check()?;
    conn.set_input_focus(x::InputFocus::PARENT, root, x11rb::CURRENT_TIME)?
        .check()?;
    // A competing grab must survive registration and shutdown.
    let other = code("f8");
    let grab = |key| {
        conn.grab_key(
            false,
            root,
            x::ModMask::default(),
            key,
            x::GrabMode::ASYNC,
            x::GrabMode::ASYNC,
        )
        .unwrap()
        .check()
    };
    grab(other)?;
    let backend = LinuxHotkeyBackend::system();
    assert_eq!(backend.mode(), LinuxHotkeyMode::X11);
    let (tx, rx) = mpsc::channel();
    for (action, key) in [
        ("record_toggle", "kp *"),
        ("cancel", "kp -"),
        ("side", "mouse4"),
        ("forward", "mouse5"),
        ("chord", "ctrl+kp -"),
        ("busy", "f8"),
    ] {
        backend.register_binding(binding(action, key))?;
    }
    backend.install(Arc::new(move |ev| tx.send((ev.action, ev.kind)).unwrap()))?;
    wait_until(|| backend.is_installed());
    let send = |kind, detail| {
        conn.xtest_fake_input(kind, detail, 0, root, 0, 0, 0)
            .unwrap()
            .check()
            .unwrap()
    };
    let key = |code| {
        send(x::KEY_PRESS_EVENT, code);
        send(x::KEY_RELEASE_EVENT, code)
    };
    let pair = |name: &str| {
        for kind in [HotkeyEventKind::Pressed, HotkeyEventKind::Released] {
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(2))
                    .unwrap_or_else(|err| panic!("{name} {kind:?}: {err}")),
                (name.to_owned(), kind)
            );
        }
    };
    let mut seen = Vec::new();
    let mut drain = || -> Result<Vec<(u8, u8)>> {
        conn.get_input_focus()?.reply()?;
        while let Some(event) = conn.poll_for_event()? {
            match event {
                Event::KeyPress(ev) => seen.push((x::KEY_PRESS_EVENT, ev.detail)),
                Event::ButtonPress(ev) => seen.push((x::BUTTON_PRESS_EVENT, ev.detail)),
                _ => {}
            }
        }
        Ok(std::mem::take(&mut seen))
    };
    for lock in [
        None,
        Some(code("num_lock")),
        Some(code("caps_lock")),
        Some(code("num_lock")),
    ] {
        if let Some(k) = lock {
            key(k);
        }
        key(mul);
        pair("record_toggle");
        key(minus);
        pair("cancel");
        assert!(drain()?.iter().all(|&(_, key)| key != mul && key != minus));
    }
    key(code("caps_lock"));
    key(other);
    assert!(drain()?.contains(&(x::KEY_PRESS_EVENT, other)));
    send(x::BUTTON_PRESS_EVENT, 8);
    send(x::BUTTON_RELEASE_EVENT, 8);
    pair("side");
    assert!(drain()?.contains(&(x::BUTTON_PRESS_EVENT, 8)));
    let ctrl = layout.codes[&0xffe3].0;
    send(x::KEY_PRESS_EVENT, ctrl);
    send(x::KEY_PRESS_EVENT, minus);
    send(x::KEY_RELEASE_EVENT, ctrl);
    send(x::KEY_RELEASE_EVENT, minus);
    pair("chord");
    send(x::BUTTON_PRESS_EVENT, 9);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2))?,
        ("forward".into(), HotkeyEventKind::Pressed)
    );
    backend.set_capturing(true);
    wait_until(|| grab(mul).is_ok());
    send(x::BUTTON_RELEASE_EVENT, 9);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2))?,
        ("forward".into(), HotkeyEventKind::Released)
    );
    assert!(drain()?.contains(&(x::BUTTON_PRESS_EVENT, 9)));
    conn.ungrab_key(mul, root, x::ModMask::default())?.check()?;
    key(mul);
    assert!(drain()?.contains(&(x::KEY_PRESS_EVENT, mul)));
    assert!(rx.try_recv().is_err());
    backend.clear_bindings()?;
    backend.register_binding(binding("record_toggle", "kp -"))?;
    backend.set_capturing(false);
    // Acquiring the shortcut to check for readiness races with registration.
    // Instead, send a normal key until the worker owns it.
    wait_until(|| {
        key(minus);
        let Ok(ev) = rx.recv_timeout(Duration::from_millis(80)) else {
            return false;
        };
        assert_eq!(ev, ("record_toggle".to_owned(), HotkeyEventKind::Pressed));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            ("record_toggle".to_owned(), HotkeyEventKind::Released)
        );
        true
    });
    backend.refresh_keyboard();
    key(minus);
    pair("record_toggle");
    backend.uninstall()?;
    wait_until(|| grab(minus).is_ok());
    key(other);
    assert!(drain()?.contains(&(x::KEY_PRESS_EVENT, other)));
    std::fs::write(
        std::path::Path::new(&authority).with_file_name("tested"),
        b"ok",
    )?;
    Ok(())
}
