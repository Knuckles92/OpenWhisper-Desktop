//! OpenWhisper colour tokens (the Python app's `ui_qt/utils/palette.py`), surface helpers,
//! typography helpers, and Rune motion tokens inspired by `kit-gallery` & `rune-kit`.

use rune::tok::motion;
use rune::{Color, Spring, TextStyle};

/// Signature morph spring for overlay transitions and navigation indicators.
pub const MORPH: Spring = Spring::new(0.38, 0.18);

/// Pointer-tied fast spring for micro-feedback (hover borders, scrubber segments).
pub const MOTION_INSTANT: Spring = motion::INSTANT;
/// Snappy control spring for buttons, switches, chips, and active pills.
pub const MOTION_SNAP: Spring = motion::SNAP;
/// Calm default settle spring for panel/surface transitions.
pub const MOTION_SETTLE: Spring = motion::SETTLE;
/// Smooth surface glide for drawers and side panels.
pub const MOTION_GLIDE: Spring = motion::GLIDE;
/// Tactile pop spring for dialogs, dropdowns, and toast entrances.
pub const MOTION_POP: Spring = motion::POP;
/// Calm reflow spring for theme-mode colour crossfades.
pub const MOTION_CALM: Spring = motion::CALM;
/// Leading-edge spring for sliding indicators.
pub const MOTION_LEAD: Spring = motion::LEAD;

pub const fn font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

pub const fn mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).mono()
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub rail: Color,
    pub surface: Color,
    pub hover: Color,
    pub sunken: Color,
    pub field: Color,
    pub border: Color,
    pub border_strong: Color,
    pub text: Color,
    pub body: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub tint: Color,
    pub green: Color,
    pub green_text: Color,
    pub green_wash: Color,
    pub red: Color,
    pub red_text: Color,
    pub red_wash: Color,
    pub amber: Color,
    pub amber_text: Color,
    pub amber_wash: Color,
    pub purple: Color,
    pub purple_text: Color,
    pub purple_wash: Color,
    /// Teal, the fourth colour a cleanup profile can have.
    pub cyan: Color,
    /// Icon tones shared by every accent preset (see `icons::tint`).
    pub icon_blue: Color,
    pub icon_green: Color,
    pub icon_amber: Color,
    pub icon_purple: Color,
    pub off: Color,
    pub pill: Color,
    pub pill_border: Color,
    pub shadow: Color,
}

impl Theme {
    /// Crisp 1-point hairline border width for desktop chrome dividers and rules.
    #[must_use]
    pub const fn hairline(&self) -> f32 {
        1.0
    }

    /// Subtle hairline divider colour tuned for dark & light layering (inspired by `rune-kit` `border_weak`).
    #[must_use]
    pub fn border_subtle(&self) -> Color {
        if self.dark { self.surface } else { self.border }
    }

    /// Subtle translucent hover tint for ghost/flat interactive controls.
    #[must_use]
    pub fn hover_overlay(&self) -> Color {
        if self.dark {
            Color::WHITE.alpha(0.06)
        } else {
            Color::BLACK.alpha(0.05)
        }
    }

    /// Tactile pressed overlay tint for interactive controls.
    #[must_use]
    pub fn press_overlay(&self) -> Color {
        if self.dark {
            Color::WHITE.alpha(0.11)
        } else {
            Color::BLACK.alpha(0.095)
        }
    }

    /// Solid pressed fill for neutral raised controls (`pill_button`, `icon_button`, tiles).
    #[must_use]
    pub fn pressed_surface(&self) -> Color {
        if self.dark {
            self.hover.mix(Color::WHITE, 0.08)
        } else {
            self.hover.mix(Color::BLACK, 0.06)
        }
    }

    /// Crisp keyboard focus ring tone matching the active accent.
    #[must_use]
    pub fn focus_ring_color(&self) -> Color {
        self.accent.alpha(if self.dark { 0.86 } else { 0.78 })
    }

    /// Crisp keyboard focus ring tone for destructive controls.
    #[must_use]
    pub fn danger_focus_ring(&self) -> Color {
        self.red.alpha(if self.dark { 0.84 } else { 0.76 })
    }

    /// Sunken surface fill for inline code pills and fenced code blocks.
    #[must_use]
    pub fn code_bg(&self) -> Color {
        if self.dark {
            Color::srgb(0x141418)
        } else {
            Color::srgb(0xefeff5)
        }
    }

    /// Soft tinted wash for markdown blockquotes and callout blocks.
    #[must_use]
    pub fn quote_bg(&self) -> Color {
        if self.dark {
            self.surface.mix(self.tint, 0.22)
        } else {
            self.sunken.mix(self.tint, 0.26)
        }
    }
}

#[must_use]
pub fn theme(dark: bool) -> Theme {
    let c = Color::srgb;
    if dark {
        Theme {
            dark,
            bg: c(0x1c1c1e),
            rail: c(0x161618),
            surface: c(0x2c2c2e),
            hover: c(0x3a3a3c),
            sunken: c(0x232326),
            field: c(0x1c1c1e),
            border: c(0x3a3a3c),
            border_strong: c(0x48484a),
            text: c(0xf5f5f7),
            body: c(0xd1d1d6),
            muted: c(0x98989d),
            faint: c(0x757579),
            accent: c(0x0a84ff),
            accent_soft: c(0x6fb1ff),
            tint: c(0x17345a),
            green: c(0x30d158),
            green_text: c(0x30d158),
            green_wash: c(0x203d28),
            red: c(0xff453a),
            red_text: c(0xff6961),
            red_wash: c(0x3a2023),
            amber: c(0xff9f0a),
            amber_text: c(0xe0a052),
            amber_wash: c(0x3a2f1a),
            purple: c(0xbf5af2),
            purple_text: c(0xd29bf5),
            purple_wash: c(0x392744),
            cyan: c(0x64d2ff),
            icon_blue: c(0x6fb1ff),
            icon_green: c(0x30d158),
            icon_amber: c(0xe0a052),
            icon_purple: c(0xd29bf5),
            off: c(0x545456),
            pill: c(0x1c1c1e).alpha(0.93),
            pill_border: c(0x545456).alpha(0.67),
            shadow: Color::BLACK.alpha(0.52),
        }
    } else {
        Theme {
            dark,
            bg: c(0xf2f2f7),
            rail: c(0xe9e9ee),
            surface: c(0xffffff),
            hover: c(0xe9e9ee),
            sunken: c(0xf7f7f9),
            field: c(0xf2f2f7),
            border: c(0xd9d9de),
            border_strong: c(0xc7c7cc),
            text: c(0x1d1d1f),
            body: c(0x3a3a3c),
            muted: c(0x636368),
            faint: c(0x7c7c82),
            accent: c(0x007aff),
            accent_soft: c(0x0066cc),
            tint: c(0xd6e7fb),
            green: c(0x34c759),
            green_text: c(0x1e8e3e),
            green_wash: c(0xd0eadb),
            red: c(0xff3b30),
            red_text: c(0xd70015),
            red_wash: c(0xfde8e7),
            amber: c(0xff9500),
            amber_text: c(0xb25e00),
            amber_wash: c(0xfdf0dc),
            purple: c(0xaf52de),
            purple_text: c(0x8e3fc4),
            purple_wash: c(0xe6d5f3),
            cyan: c(0x0b7fcf),
            icon_blue: c(0x0066cc),
            icon_green: c(0x1e8e3e),
            icon_amber: c(0xb25e00),
            icon_purple: c(0x8e3fc4),
            off: c(0xc7c7cc),
            pill: c(0xfcfcfd).alpha(0.96),
            pill_border: Color::BLACK.alpha(0.14),
            shadow: Color::BLACK.alpha(0.18),
        }
    }
}

/// A linear colour channel as its 0-255 sRGB value.
fn encode_srgb(c: f32) -> f32 {
    let encoded = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    encoded * 255.0
}

/// `amount` of `top` over `under`, blended as the Python app's painter does.
#[must_use]
pub fn blend(under: Color, top: Color, amount: f32) -> Color {
    let [u, t] = [under, top].map(|color| [color.r, color.g, color.b].map(encode_srgb));
    let [r, g, b] = [0, 1, 2].map(|i| (u[i] + (t[i] - u[i]) * amount).round() as u8);
    Color::srgb_u8(r, g, b)
}

/// How much of a profile's colour shows over the window: its tile, and the tile under the pointer.
const TINT_REST: f32 = 0.18;
const TINT_HOVER: f32 = 0.28;

/// One colour a cleanup profile's tile, stage and recordings are drawn in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ProfileTint {
    pub ink: Color,
    pub rest: Color,
    pub hover: Color,
}

/// The colour saved for a profile, else the one its place in the list gives.
#[must_use]
pub fn profile_tint(t: &Theme, color: &str, place: usize) -> ProfileTint {
    const ORDER: [&str; 5] = ["blue", "purple", "amber", "teal", "green"];
    let index = ORDER
        .iter()
        .position(|name| *name == color)
        .unwrap_or(place % ORDER.len());
    let (fill, ink) = [
        (t.accent, t.accent_soft),
        (t.purple, t.purple_text),
        (t.amber, t.amber_text),
        (t.cyan, t.cyan),
        (t.green, t.green_text),
    ][index];
    ProfileTint {
        ink,
        rest: blend(t.bg, fill, TINT_REST),
        hover: blend(t.bg, fill, TINT_HOVER),
    }
}

/// Speaker badge colour by speaker index.
#[must_use]
pub fn speaker_tone(t: &Theme, index: usize) -> Color {
    match index % 5 {
        0 => t.accent_soft,
        1 => t.amber_text,
        2 => t.purple_text,
        3 => t.green_text,
        _ => t.red_text,
    }
}

/// Official accent color presets mirroring `ui/src/theme/tokens.css`.
pub const ACCENT_PRESETS: &[(&str, &str, u32)] = &[
    ("blue", "Blue", 0x0a84ff),
    ("indigo", "Indigo", 0x5e5ce6),
    ("violet", "Violet", 0xbf5af2),
    ("emerald", "Emerald", 0x28c76f),
    ("amber", "Amber", 0xff9f0a),
    ("rose", "Rose", 0xff375f),
];

/// Build the resolved OpenWhisper theme applying accent color presets (`blue`, `indigo`,
/// `violet`, `emerald`, `amber`, `rose`, or `#RRGGBB`) and optional Linux Omarchy desktop
/// palette overrides (`desktopPalette.ts` parity).
#[must_use]
pub fn resolve_theme(
    dark: bool,
    accent_color: &str,
    accent_pinned: bool,
    palette: Option<&ow_platform::desktop_theme::DesktopPalette>,
    theme_mode: &str,
) -> Theme {
    let mut t = theme(dark);

    // Apply accent preset or custom hex first.
    let key = accent_color.trim().to_ascii_lowercase();
    match key.as_str() {
        "" | "blue" | "#0a84ff" | "#007aff" => {}
        "indigo" => {
            t.accent = Color::srgb(0x5e5ce6);
            t.accent_soft = Color::srgb(0x8d8bff);
            t.tint = Color::srgb(if dark { 0x1d1c36 } else { 0xededfc });
        }
        "violet" | "purple" => {
            t.accent = Color::srgb(0xbf5af2);
            t.accent_soft = Color::srgb(0xd591f8);
            t.tint = Color::srgb(if dark { 0x2a1933 } else { 0xf6ebfd });
        }
        "emerald" | "green" => {
            t.accent = Color::srgb(0x28c76f);
            t.accent_soft = Color::srgb(0x5fe097);
            t.tint = Color::srgb(if dark { 0x142b1f } else { 0xe6f9ee });
        }
        "amber" | "orange" => {
            t.accent = Color::srgb(0xff9f0a);
            t.accent_soft = Color::srgb(0xffc466);
            t.tint = Color::srgb(if dark { 0x2c2114 } else { 0xfff4e5 });
        }
        "rose" | "pink" | "red" => {
            t.accent = Color::srgb(0xff375f);
            t.accent_soft = Color::srgb(0xff7a95);
            t.tint = Color::srgb(if dark { 0x311720 } else { 0xffebf0 });
        }
        other => {
            let custom = parse_hex_color(other, t.accent);
            if custom != t.accent {
                t.accent = custom;
                t.accent_soft = if dark {
                    custom.mix(Color::WHITE, 0.35)
                } else {
                    custom.mix(Color::BLACK, 0.14)
                };
                t.tint = t.bg.mix(custom, if dark { 0.22 } else { 0.14 });
            }
        }
    }

    // Apply Omarchy / desktop palette when active and populated.
    let follows_desktop =
        theme_mode == "omarchy" || (theme_mode == "system" && palette.is_some_and(|p| p.desktop));
    if follows_desktop
        && let Some(pal) = palette
        && let (Some(bg_hex), Some(fg_hex)) = (
            pal.colors.get("background").map(String::as_str),
            pal.colors.get("foreground").map(String::as_str),
        )
    {
        let bg = parse_hex_color(bg_hex, t.bg);
        let fg = parse_hex_color(fg_hex, t.text);
        let surface = pal
            .colors
            .get("surface")
            .map(|h| parse_hex_color(h, bg.mix(fg, 0.06)))
            .unwrap_or_else(|| bg.mix(fg, 0.06));
        t.bg = bg;
        t.rail = bg;
        t.sunken = bg;
        t.surface = surface;
        t.field = surface;
        t.hover = bg.mix(fg, 0.12);
        t.border = bg.mix(fg, 0.24);
        t.border_strong = bg.mix(fg, 0.34);
        t.text = fg;
        t.body = fg;
        t.muted = bg.mix(fg, 0.72);
        t.faint = bg.mix(fg, 0.48);
        t.pill = bg.alpha(0.95);
        t.pill_border = t.border;
        if !accent_pinned && let Some(acc_hex) = pal.colors.get("accent") {
            let acc = parse_hex_color(acc_hex, t.accent);
            t.accent = acc;
            t.accent_soft = acc;
            t.tint = bg.mix(acc, 0.18);
        }
        if let Some(hex) = pal.colors.get("success") {
            let col = parse_hex_color(hex, t.green);
            t.green = col;
            t.green_text = col;
            t.icon_green = col;
            t.green_wash = bg.mix(col, 0.18);
        }
        if let Some(hex) = pal.colors.get("danger") {
            let col = parse_hex_color(hex, t.red);
            t.red = col;
            t.red_text = col;
            t.red_wash = bg.mix(col, 0.18);
        }
        if let Some(hex) = pal.colors.get("warning") {
            let col = parse_hex_color(hex, t.amber);
            t.amber = col;
            t.amber_text = col;
            t.icon_amber = col;
            t.amber_wash = bg.mix(col, 0.18);
        }
        if let Some(hex) = pal.colors.get("purple") {
            let col = parse_hex_color(hex, t.purple);
            t.purple = col;
            t.purple_text = col;
            t.icon_purple = col;
            t.purple_wash = bg.mix(col, 0.18);
        }
    }

    t
}

/// Resolve the active theme directly from `AppState` and the system dark flag.
#[must_use]
pub fn theme_for_state(s: &crate::state::AppState, system_dark: bool) -> Theme {
    let dark = if s.settings.theme_mode == "omarchy"
        || (s.settings.theme_mode == "system"
            && s.desktop_palette.as_ref().is_some_and(|p| p.desktop))
    {
        match s.desktop_palette.as_ref().and_then(|p| p.mode) {
            Some(ow_core::UiTheme::Light) => false,
            Some(ow_core::UiTheme::Dark | ow_core::UiTheme::Omarchy) => true,
            _ => s.dark_override.unwrap_or(system_dark),
        }
    } else {
        s.dark_override.unwrap_or(system_dark)
    };
    resolve_theme(
        dark,
        &s.settings.accent_color,
        s.settings.accent_pinned,
        s.desktop_palette.as_ref(),
        &s.settings.theme_mode,
    )
}

/// Parse a `#RRGGBB` hex string into a Rune `Color`, falling back to `default`.
#[must_use]
pub fn parse_hex_color(hex: &str, default: Color) -> Color {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6
        && let Ok(rgb) = u32::from_str_radix(clean, 16)
    {
        return Color::srgb(rgb);
    }
    default
}
