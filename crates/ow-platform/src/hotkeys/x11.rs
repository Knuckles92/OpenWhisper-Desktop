//! Passive X11 keyboard grabs and optional XI2 side-button notifications.
//! Only the worker owns the X connection. Binding changes wake poll through
//! a private socket so an idle desktop costs no timer ticks.
use super::{LinuxHotkeyState, PlatformResult, dispatch_linux, hyprland_modmask, x11_keysym_for};
use rustix::event::{PollFd, PollFlags, poll};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::{
        ErrorKind, Event,
        xinput::{ConnectionExt as _, Device, EventMask, XIEventMask},
        xkb::{self, ConnectionExt as _},
        xproto::{ConnectionExt as _, GrabMode, Mapping, Window},
    },
    rust_connection::RustConnection,
};

type State = Arc<Mutex<LinuxHotkeyState>>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) struct Worker {
    signal: UnixStream,
    done: mpsc::Receiver<()>,
    id: Arc<()>,
}

impl Worker {
    pub(super) fn start(display: String, shared: State) -> PlatformResult<Self> {
        let (signal, listener) = UnixStream::pair()?;
        signal.set_nonblocking(true)?;
        listener.set_nonblocking(true)?;
        let (tx, done) = mpsc::channel();
        let id = Arc::new(());
        let current = id.clone();
        std::thread::Builder::new()
            .name("ow-x11-shortcuts".into())
            .spawn(move || {
                let clock = Instant::now();
                if let Err(err) = listen(&display, listener, &shared, &current, clock) {
                    tracing::warn!(%err, "X11 shortcuts unavailable, using focused shortcuts");
                }
                let mut state = shared.lock().expect("lock linux hotkey state");
                if state
                    .x11
                    .as_ref()
                    .is_some_and(|w| Arc::ptr_eq(&w.id, &current))
                {
                    state.x11 = None;
                    super::disconnect_linux(state, clock.elapsed().as_secs_f64());
                }
                let _ = tx.send(());
            })?;
        Ok(Self { signal, done, id })
    }

    pub(super) fn wake(&self) {
        // A full buffer already guarantees a refresh.
        let _ = (&self.signal).write(&[1]);
    }

    pub(super) fn refresh_layout(&self) {
        let _ = (&self.signal).write(&[2]);
    }

    pub(super) fn stop(self) {
        let _ = self.signal.shutdown(Shutdown::Both);
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}

#[derive(Default)]
struct KeyboardMap {
    // Prefer symbols on the base level over their shifted equivalents.
    codes: HashMap<u32, (u8, u16)>,
    num_lock: u16,
}

impl KeyboardMap {
    fn read(conn: &RustConnection) -> Result<Self> {
        let setup = conn.setup();
        let first = setup.min_keycode;
        let mapping = conn.get_keyboard_mapping(first, setup.max_keycode - first + 1)?;
        let modifiers = conn.get_modifier_mapping()?;
        let keys = mapping.reply()?;
        let mods = modifiers.reply()?;
        Ok(Self::from_rows(
            first,
            keys.keysyms_per_keycode,
            &keys.keysyms,
            &mods.keycodes,
        ))
    }

    fn from_rows(first: u8, width: u8, keysyms: &[u32], modifiers: &[u8]) -> Self {
        let mut map = Self::default();
        let per_mod = modifiers.len() / 8;
        for (index, row) in keysyms.chunks_exact(usize::from(width.max(1))).enumerate() {
            let Some(code) = u8::try_from(index).ok().and_then(|v| first.checked_add(v)) else {
                break;
            };
            if row.contains(&0xff7f)
                && per_mod != 0
                && let Some(pos) = modifiers.iter().position(|&c| c == code)
            {
                map.num_lock = 1 << (pos / per_mod);
            }
            for (level, &sym) in row.iter().enumerate().filter(|(_, s)| **s != 0) {
                // Treat the keypad navigation and number levels as the same
                // physical key. An ordinary shifted '*' must never swallow '8'.
                let shift = u16::from(level % 2 == 1 && !(0xff80..=0xffbd).contains(&sym));
                let entry = map.codes.entry(sym).or_insert((code, shift));
                if shift < entry.1 {
                    *entry = (code, shift);
                }
            }
        }
        map
    }

    fn wanted(&self, state: &LinuxHotkeyState) -> Bindings {
        let mut desired = Bindings::default();
        if state.capturing {
            return desired;
        }
        for binding in &state.matcher.bindings {
            let action = &binding.registration.action;
            if !state.matcher.is_enabled() && action != "enable_disable" {
                continue;
            }
            let Some(key) = binding.parsed.main_key.as_deref() else {
                continue;
            };
            let mask = hyprland_modmask(&binding.parsed.modifiers) as u16;
            if let Some(btn) = match key {
                "mouse4" => Some(8),
                "mouse5" => Some(9),
                _ => None,
            } {
                desired
                    .mouse
                    .entry((btn, mask))
                    .or_insert_with(|| action.clone());
                continue;
            }
            let Some(&(code, shift)) = x11_keysym_for(key).and_then(|sym| self.codes.get(&sym))
            else {
                tracing::warn!(%action, "No matching key in the current X11 layout");
                continue;
            };
            for locks in [0, 2, self.num_lock, 2 | self.num_lock] {
                desired
                    .keys
                    .entry((code, mask | shift | locks))
                    .or_insert_with(|| action.clone());
            }
        }
        desired
    }
}

#[derive(Default)]
struct Bindings {
    buttons_active: bool,
    keys: BTreeMap<(u8, u16), String>,
    mouse: BTreeMap<(u32, u16), String>,
}

fn listen_buttons(conn: &RustConnection, root: Window, on: bool) -> Result<()> {
    if on {
        // XI 2.0 stops forwarding raw releases while another window holds
        // the implicit grab caused by its click. A hold could get stranded.
        let reply = conn.xinput_xi_query_version(2, 1)?.reply()?;
        if (reply.major_version, reply.minor_version) < (2, 1) {
            return Err("Mouse shortcuts require XInput 2.1".into());
        }
    }
    let mask = if on {
        vec![XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_BUTTON_RELEASE]
    } else {
        vec![]
    };
    conn.xinput_xi_select_events(
        root,
        &[EventMask {
            deviceid: Device::ALL_MASTER.into(),
            mask,
        }],
    )?
    .check()?;
    Ok(())
}

impl Bindings {
    fn apply(
        &mut self,
        conn: &RustConnection,
        root: Window,
        mut next: Self,
        button_held: bool,
    ) -> Result<()> {
        let mut requests = Vec::new();
        for &(code, mask) in self.keys.keys().filter(|key| !next.keys.contains_key(key)) {
            requests.push(conn.ungrab_key(code, root, mask.into())?);
        }
        let mut grabs = Vec::new();
        for &(code, mask) in next.keys.keys().filter(|key| !self.keys.contains_key(key)) {
            grabs.push((
                (code, mask),
                conn.grab_key(
                    false,
                    root,
                    mask.into(),
                    code,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?,
            ));
        }
        // Queue all changes before the first round trip.
        for request in requests {
            request.check()?;
        }
        let mut refused = 0;
        for (key, grab) in grabs {
            match grab.check() {
                Ok(()) => {}
                Err(ReplyError::X11Error(err)) if err.error_kind == ErrorKind::Access => {
                    next.keys.remove(&key);
                    refused += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if refused > 0 {
            tracing::warn!(
                refused,
                "X11 shortcuts already owned by another application"
            );
        }
        let buttons = !next.mouse.is_empty() || button_held;
        if buttons != self.buttons_active {
            match listen_buttons(conn, root, buttons) {
                Ok(()) => self.buttons_active = buttons,
                Err(err) => tracing::warn!(%err,"XInput2 mouse shortcuts unavailable"),
            }
        }
        self.keys = next.keys;
        self.mouse = next.mouse;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Input {
    Key(u8),
    Button(u32),
}

#[derive(Default)]
struct Active {
    bindings: Bindings,
    down: HashMap<Input, String>,
}

impl Active {
    fn button_held(&self) -> bool {
        self.down.keys().any(|v| matches!(v, Input::Button(_)))
    }

    fn press(&mut self, shared: &State, input: Input, mods: u16, at: f64) {
        let action = match input {
            Input::Key(code) => self.bindings.keys.get(&(code, mods & 0xff)),
            Input::Button(detail) => self.bindings.mouse.get(&(detail, mods & 0x4d)),
        };
        if let Some(action) = action
            && let std::collections::hash_map::Entry::Vacant(entry) = self.down.entry(input)
        {
            entry.insert(action.clone());
            dispatch_linux(shared, action, false, at);
        }
    }

    fn release(&mut self, shared: &State, input: Input, at: f64) {
        if let Some(action) = self.down.remove(&input) {
            dispatch_linux(shared, &action, true, at);
        }
    }
}

fn enable_detectable_repeat(conn: &RustConnection) -> Result<bool> {
    let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
    if !conn.xkb_use_extension(1, 0)?.reply()?.supported {
        return Ok(false);
    }
    let none = xkb::BoolCtrl::default();
    let flags = conn
        .xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), flag, flag, none, none, none)?
        .reply()?;
    Ok(u32::from(flags.value) & u32::from(flag) != 0)
}

fn listen(
    display: &str,
    mut control: UnixStream,
    shared: &State,
    id: &Arc<()>,
    clock: Instant,
) -> Result<()> {
    let (conn, screen) = x11rb::connect(Some(display))?;
    let root = conn.setup().roots[screen].root;
    let detectable = enable_detectable_repeat(&conn).unwrap_or(false);
    let mut active = Active::default();
    let mut layout = KeyboardMap::read(&conn)?;
    let mut dirty = true;
    let mut pending = None;
    loop {
        if dirty {
            let desired = {
                let state = shared.lock().expect("lock linux hotkey state");
                if !state.x11.as_ref().is_some_and(|w| Arc::ptr_eq(&w.id, id)) {
                    return Ok(());
                }
                layout.wanted(&state)
            };
            active
                .bindings
                .apply(&conn, root, desired, active.button_held())?;
            let mut state = shared.lock().expect("lock linux hotkey state");
            if !state.x11.as_ref().is_some_and(|w| Arc::ptr_eq(&w.id, id)) {
                return Ok(());
            }
            state.listener_attached = true;
            state.installed = true;
            dirty = false;
        }
        // Replies can queue input before the underlying socket becomes readable.
        while let Some(event) = match pending.take() {
            Some(e) => Some(e),
            None => conn.poll_for_event()?,
        } {
            let at = clock.elapsed().as_secs_f64();
            match event {
                Event::KeyPress(ev) => {
                    active.press(shared, Input::Key(ev.detail), ev.state.into(), at)
                }
                Event::KeyRelease(ev) => {
                    if !detectable {
                        pending = conn.poll_for_event()?;
                        if matches!(&pending, Some(Event::KeyPress(p)) if p.detail == ev.detail && ev.time == p.time)
                        {
                            pending = None;
                            continue;
                        }
                    }
                    active.release(shared, Input::Key(ev.detail), at);
                }
                Event::XinputRawButtonPress(ev) if matches!(ev.detail, 8 | 9) => {
                    let mods = conn.query_pointer(root)?.reply()?.mask;
                    active.press(shared, Input::Button(ev.detail), mods.into(), at);
                }
                Event::XinputRawButtonRelease(ev) if matches!(ev.detail, 8 | 9) => {
                    active.release(shared, Input::Button(ev.detail), at);
                    if active.bindings.mouse.is_empty() {
                        dirty = true;
                    }
                }
                Event::MappingNotify(ev)
                    if matches!(ev.request, Mapping::MODIFIER | Mapping::KEYBOARD) =>
                {
                    layout = KeyboardMap::read(&conn)?;
                    dirty = true;
                }
                _ => {}
            }
        }
        if dirty {
            continue;
        }
        let mut fds = [
            PollFd::new(&control, PollFlags::IN),
            PollFd::new(conn.stream(), PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
        if fds.iter().any(|fd| {
            fd.revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
        }) {
            return Ok(());
        }
        if fds[0].revents().contains(PollFlags::IN) {
            let mut buf = [0; 256];
            let mut reload = false;
            loop {
                match control.read(&mut buf) {
                    Ok(0) => return Ok(()),
                    Ok(count) => {
                        dirty = true;
                        reload |= buf[..count].contains(&2);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                }
            }
            if reload {
                layout = KeyboardMap::read(&conn)?;
            }
        }
    }
}

#[cfg(test)]
mod tests;
