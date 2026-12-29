//! Preferences shared with the original desktop app. Positions are relative
//! to the virtual desktop and may be negative on secondary displays.
use crate::settings::{AppSettings, GeneralSettings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum DesktopMode {
    #[default]
    Normal,
    Compact,
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HostView {
    Flow,
    Deck,
    Map,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum GuidedSetup {
    Pending,
    Started,
    Completed,
    Skipped,
    Existing,
}

impl GeneralSettings {
    #[must_use]
    pub fn setup_state(&self) -> GuidedSetup {
        match self.guided_setup_state.as_str() {
            "pending" => GuidedSetup::Pending,
            "started" => GuidedSetup::Started,
            "completed" => GuidedSetup::Completed,
            "skipped" => GuidedSetup::Skipped,
            _ => GuidedSetup::Existing,
        }
    }

    pub fn set_setup_progress(&mut self, state: GuidedSetup) {
        if self.setup_state() == GuidedSetup::Completed {
            return;
        }
        self.guided_setup_state = match state {
            GuidedSetup::Started => "started",
            GuidedSetup::Skipped => "skipped",
            GuidedSetup::Completed => "completed",
            GuidedSetup::Pending | GuidedSetup::Existing => return,
        }
        .into();
    }
}

impl AppSettings {
    #[must_use]
    pub fn host_view(&self) -> Option<HostView> {
        serde_json::from_value(self.extra.get("host_view")?.clone()).ok()
    }

    pub fn set_host_view(&mut self, view: HostView) {
        self.extra.insert("host_view".into(), json!(view));
    }
}

impl GeneralSettings {
    #[must_use]
    pub const fn desktop_mode(&self) -> DesktopMode {
        // Python restores Compact first, then Host (which exits Compact).
        if self.host_mode {
            DesktopMode::Host
        } else if self.compact_mode {
            DesktopMode::Compact
        } else {
            DesktopMode::Normal
        }
    }

    pub fn set_desktop_mode(&mut self, mode: DesktopMode) {
        self.host_mode = mode == DesktopMode::Host;
        self.compact_mode = mode == DesktopMode::Compact;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    Main(DesktopMode),
    Scratchpad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

impl WindowKind {
    #[must_use]
    pub fn restore(self, settings: &GeneralSettings) -> Option<Geometry> {
        let value = match self {
            Self::Main(DesktopMode::Normal) => &settings.window_geometry,
            Self::Main(DesktopMode::Compact) => &settings.compact_window_geometry,
            Self::Main(DesktopMode::Host) => &settings.host_window_geometry,
            Self::Scratchpad => &settings.scratchpad_geometry,
        };
        let g: Geometry = serde_json::from_value(value.as_ref()?.clone()).ok()?;
        if self == Self::Main(DesktopMode::Compact) {
            return Some(Geometry {
                width: 0,
                height: 0,
                ..g
            });
        }
        (g.width > 0 && g.height > 0).then_some(g)
    }

    pub fn remember(self, settings: &mut GeneralSettings, g: Geometry) {
        let mut value = json!({"x":g.x,"y":g.y});
        if self != Self::Main(DesktopMode::Compact) {
            value["width"] = Value::from(g.width);
            value["height"] = Value::from(g.height);
        }
        match self {
            Self::Main(DesktopMode::Normal) => {
                value["format"] = json!("collapsed_content_v1");
                settings.window_geometry = Some(value);
            }
            Self::Main(DesktopMode::Compact) => settings.compact_window_geometry = Some(value),
            Self::Main(DesktopMode::Host) => settings.host_window_geometry = Some(value),
            Self::Scratchpad => settings.scratchpad_geometry = Some(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_separate_python_layouts_and_rectangles_without_enabling_engine_sharing() {
        let mut s: AppSettings = serde_json::from_value(json!({
            "compact_mode":true, "host_mode":true, "host_view":"deck",
            "window_geometry":{"x":-1400,"y":25,"width":1200,"height":700,"format":"collapsed_content_v1"},
            "compact_window_geometry":{"x":70,"y":40},
            "host_window_geometry":{"x":0,"y":55,"width":1160,"height":840,"rail":48},
            "scratchpad_geometry":{"x":50,"y":5,"width":-1,"height":1234}
        })).unwrap();
        assert_eq!(s.general.desktop_mode(), DesktopMode::Host);
        assert_eq!(s.host_view(), Some(HostView::Deck));
        let normal = WindowKind::Main(DesktopMode::Normal);
        let compact = WindowKind::Main(DesktopMode::Compact);
        let host = WindowKind::Main(DesktopMode::Host);
        assert_eq!(normal.restore(&s.general).unwrap().x, -1400);
        assert_eq!(host.restore(&s.general).unwrap().height, 840);
        assert_eq!(compact.restore(&s.general).unwrap().x, 70);
        assert!(WindowKind::Scratchpad.restore(&s.general).is_none());
        s.general.set_desktop_mode(DesktopMode::Compact);
        s.set_host_view(HostView::Map);
        let rect = Geometry {
            x: -650,
            y: 0,
            width: 480,
            height: 520,
        };
        compact.remember(&mut s.general, rect);
        WindowKind::Scratchpad.remember(&mut s.general, rect);
        let saved = serde_json::to_value(&s).unwrap();
        assert_eq!(saved["compact_window_geometry"], json!({"x":-650,"y":0}));
        assert_eq!(saved["host_mode"], false);
        assert_eq!(saved["remote_host_enabled"], false);
        let loaded: AppSettings = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.general.desktop_mode(), DesktopMode::Compact);
        assert_eq!(loaded.host_view(), Some(HostView::Map));
        assert_eq!(WindowKind::Scratchpad.restore(&loaded.general), Some(rect));
        assert_eq!(normal.restore(&loaded.general), normal.restore(&s.general));
    }
}
