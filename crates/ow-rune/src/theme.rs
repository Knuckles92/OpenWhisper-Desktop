//! OpenWhisper colour tokens (matching `ui/src/theme/tokens.css`), elevation helpers,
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
        if self.dark {
            Color::WHITE.alpha(0.085)
        } else {
            Color::BLACK.alpha(0.085)
        }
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

    /// Crisp near-surface contact shadow under cards and raised buttons.
    #[must_use]
    pub fn card_shadow(&self) -> Color {
        Color::BLACK.alpha(if self.dark { 0.28 } else { 0.065 })
    }

    /// Soft ambient elevation shadow under panels, cards, and floating sheets.
    #[must_use]
    pub fn card_shadow_ambient(&self) -> Color {
        Color::BLACK.alpha(if self.dark { 0.16 } else { 0.045 })
    }

    /// Hairline contact edge under knobs and raised primary controls.
    #[must_use]
    pub fn control_edge(&self) -> Color {
        Color::BLACK.alpha(if self.dark { 0.34 } else { 0.16 })
    }

    /// Subtle top-to-bottom sheen gradient for solid primary accent buttons (`rune-kit` style).
    #[must_use]
    pub fn accent_sheen(&self) -> [Color; 2] {
        [
            Color::WHITE.alpha(if self.dark { 0.16 } else { 0.20 }),
            Color::WHITE.alpha(0.0),
        ]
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
            bg: c(0x18181b),
            rail: c(0x121215),
            surface: c(0x26262b),
            hover: c(0x323238),
            sunken: c(0x1e1e22),
            field: c(0x16161a),
            border: c(0x34343c),
            border_strong: c(0x4a4a54),
            text: c(0xf5f5f7),
            body: c(0xd8d8df),
            muted: c(0x9b9ba4),
            faint: c(0x74747e),
            accent: c(0x0a84ff),
            accent_soft: c(0x6cb4ff),
            tint: c(0x163154),
            green: c(0x30d158),
            green_text: c(0x34d860),
            green_wash: c(0x173121),
            red: c(0xff453a),
            red_text: c(0xff6b63),
            red_wash: c(0x3b1c1e),
            amber: c(0xff9f0a),
            amber_text: c(0xffb84d),
            amber_wash: c(0x372814),
            purple: c(0xbf5af2),
            purple_text: c(0xd49ff7),
            purple_wash: c(0x311e3e),
            icon_blue: c(0x72baff),
            icon_green: c(0x42df91),
            icon_amber: c(0xe0a052),
            icon_purple: c(0x8078ff),
            off: c(0x46464f),
            pill: c(0x18181c).alpha(0.93),
            pill_border: c(0x5a5a66).alpha(0.65),
            shadow: Color::BLACK.alpha(0.52),
        }
    } else {
        Theme {
            dark,
            bg: c(0xf3f3f7),
            rail: c(0xeaeaef),
            surface: c(0xffffff),
            hover: c(0xe6e6ec),
            sunken: c(0xfafafc),
            field: c(0xf1f1f6),
            border: c(0xd8d8e0),
            border_strong: c(0xc2c2cc),
            text: c(0x18181b),
            body: c(0x36363c),
            muted: c(0x5e5e68),
            faint: c(0x7b7b86),
            accent: c(0x007aff),
            accent_soft: c(0x0060df),
            tint: c(0xdbeafe),
            green: c(0x34c759),
            green_text: c(0x1b8739),
            green_wash: c(0xe2f6e8),
            red: c(0xff3b30),
            red_text: c(0xd40014),
            red_wash: c(0xfde8e7),
            amber: c(0xff9500),
            amber_text: c(0xab4d00),
            amber_wash: c(0xfef3e0),
            purple: c(0xaf52de),
            purple_text: c(0x8838bf),
            purple_wash: c(0xf3e8fa),
            icon_blue: c(0x0068d6),
            icon_green: c(0x1b8739),
            icon_amber: c(0xab5a00),
            icon_purple: c(0x5b50d6),
            off: c(0xcacad2),
            pill: c(0xfcfcfd).alpha(0.96),
            pill_border: Color::BLACK.alpha(0.14),
            shadow: Color::BLACK.alpha(0.18),
        }
    }
}

/// Profile accent tone by index.
#[must_use]
pub fn profile_tone(t: &Theme, index: usize) -> Color {
    match index % 4 {
        0 => t.accent_soft,
        1 => t.green_text,
        2 => t.amber_text,
        _ => t.purple_text,
    }
}

/// Soft background wash for a profile card.
#[must_use]
pub fn profile_wash(t: &Theme, index: usize) -> Color {
    let dark = [0x1c324e, 0x1d3824, 0x352917, 0x362242];
    let light = [0xe2edfd, 0xe2f6e8, 0xfef3e0, 0xf3e8fa];
    Color::srgb(if t.dark { dark } else { light }[index % 4])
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
