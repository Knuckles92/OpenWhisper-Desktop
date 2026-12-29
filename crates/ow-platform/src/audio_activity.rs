//! Which other apps use the microphone or play sound now. Only app names are read, never audio.

/// An app with an audio stream, by executable or package name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioUser {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Recording from a microphone.
    Capture,
    Playback,
}

/// Apps with a running stream in `direction`, without this one.
pub fn audio_users(direction: Direction) -> Result<Vec<AudioUser>, String> {
    let mut users = platform::audio_users(direction)?;
    let mut seen = std::collections::HashSet::new();
    users.retain(|u| seen.insert(u.id.to_lowercase()));
    Ok(users)
}

/// Titles of the visible windows whose executable satisfies `wanted`.
#[must_use]
pub fn window_titles(wanted: &dyn Fn(&str) -> bool) -> Vec<String> {
    platform::window_titles(wanted)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows::core::{BOOL, Interface, PWSTR};

    use super::{AudioUser, Direction};

    /// Executable file name of a process, or `None` when it has gone or may not be read.
    fn executable(pid: u32) -> Option<String> {
        let mut path = [0_u16; 1024];
        let mut len = path.len() as u32;
        // SAFETY: `path` and `len` outlive the call and `len` is the buffer's capacity. The handle
        // is closed exactly once.
        let read = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(process);
            read
        };
        read.ok()?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        path.rsplit('\\').next().map(str::to_owned)
    }

    pub fn audio_users(direction: Direction) -> Result<Vec<AudioUser>, String> {
        let flow = match direction {
            Direction::Capture => eCapture,
            Direction::Playback => eRender,
        };
        let mut pids = Vec::new();
        // SAFETY: every interface comes from a call that succeeded and is released by its wrapper.
        // An already initialized thread is fine: the interfaces used here are free-threaded.
        let read = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            (|| -> windows::core::Result<()> {
                let devices: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let endpoints = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
                for i in 0..endpoints.GetCount()? {
                    // A device can go away while its sessions are read; the others still count.
                    let Ok(sessions) = endpoints
                        .Item(i)
                        .and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
                        .and_then(|m| m.GetSessionEnumerator())
                    else {
                        continue;
                    };
                    for s in 0..sessions.GetCount()? {
                        let Ok(session) = sessions.GetSession(s) else {
                            continue;
                        };
                        if session.GetState() == Ok(AudioSessionStateActive)
                            && let Ok(pid) = session
                                .cast::<IAudioSessionControl2>()
                                .and_then(|c| c.GetProcessId())
                        {
                            pids.push(pid);
                        }
                    }
                }
                Ok(())
            })()
        };
        read.map_err(|err| format!("Could not read audio sessions: {err}"))?;
        Ok(pids
            .into_iter()
            .filter(|pid| *pid != 0 && *pid != std::process::id())
            .filter_map(executable)
            .map(|exe| AudioUser {
                name: exe.trim_end_matches(".exe").to_owned(),
                id: exe,
            })
            .collect())
    }

    unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `window_titles` passes a pointer to its own vector and waits for the enumeration.
        let found = unsafe { &mut *(found.0 as *mut Vec<(u32, String)>) };
        let mut title = [0_u16; 512];
        let mut pid = 0;
        // SAFETY: `title` and `pid` outlive the calls.
        let len = unsafe {
            if !IsWindowVisible(window).as_bool() {
                return true.into();
            }
            GetWindowThreadProcessId(window, Some(&mut pid));
            GetWindowTextW(window, &mut title)
        };
        if len > 0 {
            found.push((pid, String::from_utf16_lossy(&title[..len as usize])));
        }
        true.into()
    }

    pub fn window_titles(wanted: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut windows: Vec<(u32, String)> = Vec::new();
        // SAFETY: `collect` only runs during this call, while `windows` is alive and not used here.
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
        windows
            .into_iter()
            .filter(|(pid, _)| executable(*pid).is_some_and(|exe| wanted(&exe)))
            .map(|(_, title)| title)
            .collect()
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::process::Command;

    use super::{AudioUser, Direction};

    pub fn audio_users(direction: Direction) -> Result<Vec<AudioUser>, String> {
        let out = Command::new("pw-dump")
            .output()
            .map_err(|err| format!("pw-dump is unavailable: {err}"))?;
        let graph: serde_json::Value =
            serde_json::from_slice(&out.stdout).map_err(|err| err.to_string())?;
        Ok(super::pipewire_users(&graph, direction, std::process::id()))
    }

    /// Wayland does not let apps read other windows' titles.
    pub fn window_titles(_: &dyn Fn(&str) -> bool) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::{AudioUser, Direction};

    pub fn audio_users(_: Direction) -> Result<Vec<AudioUser>, String> {
        Err("Call detection is not available on this system.".to_owned())
    }

    pub fn window_titles(_: &dyn Fn(&str) -> bool) -> Vec<String> {
        Vec::new()
    }
}

/// Apps with a running stream in a `pw-dump` graph. A stream that records what is playing is not a
/// microphone user.
#[cfg(any(target_os = "linux", test))]
fn pipewire_users(graph: &serde_json::Value, direction: Direction, own: u32) -> Vec<AudioUser> {
    let objects = graph.as_array().map(Vec::as_slice).unwrap_or_default();
    let number = |v: &serde_json::Value| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    let class = match direction {
        Direction::Capture => "Stream/Input/Audio",
        Direction::Playback => "Stream/Output/Audio",
    };
    objects
        .iter()
        .filter(|o| o["info"]["state"] == "running")
        .map(|o| &o["info"]["props"])
        .filter(|props| props["media.class"] == class)
        .filter(|props| {
            let monitor = &props["stream.capture.sink"];
            !(monitor == true || monitor == "true")
        })
        .filter_map(|props| {
            let client = number(&props["client.id"]).and_then(|id| {
                objects
                    .iter()
                    .find(|o| o["id"].as_u64() == Some(id))
                    .map(|o| &o["info"]["props"])
            });
            let field = |key: &str| {
                [Some(props), client]
                    .into_iter()
                    .flatten()
                    .map(|p| &p[key])
                    .find(|v| !v.is_null())
            };
            if field("application.process.id").and_then(number) == Some(u64::from(own)) {
                return None;
            }
            let id = field("application.process.binary")?.as_str()?.to_owned();
            let name = field("application.name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            Some(AudioUser { id, name })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pipewire_streams_are_read_with_their_client_and_monitors_are_skipped() {
        let node = |id: u32, class: &str, state: &str, extra: serde_json::Value| {
            let mut props = json!({"media.class": class});
            for (k, v) in extra.as_object().unwrap() {
                props[k] = v.clone();
            }
            json!({"id": id, "info": {"state": state, "props": props}})
        };
        let graph = json!([
            node(1, "Stream/Input/Audio", "running", json!({"client.id": "9"})),
            node(2, "Stream/Input/Audio", "running",
                json!({"application.process.binary": "ow", "stream.capture.sink": "true"})),
            node(3, "Stream/Input/Audio", "suspended", json!({"application.process.binary": "idle"})),
            node(4, "Stream/Input/Audio", "running",
                json!({"application.process.binary": "self", "application.process.id": "42"})),
            node(5, "Stream/Output/Audio", "running", json!({"application.process.binary": "mpv"})),
            {"id": 9, "info": {"props": {
                "application.process.binary": "zoom", "application.name": "ZOOM VoiceEngine"}}},
        ]);
        let ids = |d| {
            pipewire_users(&graph, d, 42)
                .into_iter()
                .map(|u| u.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Direction::Capture), ["zoom"]);
        assert_eq!(ids(Direction::Playback), ["mpv"]);
    }

    /// Reads real audio sessions and window titles, and records nothing.
    #[test]
    #[ignore = "interactive"]
    fn real_audio_sessions_can_be_read() {
        let users = audio_users(Direction::Capture).expect("capture sessions");
        println!("{} apps use the microphone", users.len());
        audio_users(Direction::Playback).expect("playback sessions");
        println!("{} windows", window_titles(&|_| true).len());
    }
}
