//! OpenWhisper colour tokens (matching `ui/src/theme/tokens.css`) and typography helpers.

use rune::{Color, Spring, TextStyle};

pub const MORPH: Spring = Spring::new(0.38, 0.18);

pub const fn font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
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
    pub off: Color,
    pub pill: Color,
    pub pill_border: Color,
    pub shadow: Color,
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
            green_wash: c(0x1d3423),
            red: c(0xff453a),
            red_text: c(0xff6961),
            red_wash: c(0x3d1e1e),
            amber: c(0xff9f0a),
            amber_text: c(0xffb340),
            amber_wash: c(0x3b2c17),
            purple: c(0xbf5af2),
            purple_text: c(0xd29bf5),
            purple_wash: c(0x342140),
            off: c(0x48484a),
            pill: c(0x1c1c1e).alpha(0.92),
            pill_border: c(0x545456).alpha(0.67),
            shadow: Color::BLACK.alpha(0.5),
        }
    } else {
        Theme {
            dark,
            bg: c(0xf2f2f7),
            rail: c(0xe9e9ee),
            surface: c(0xffffff),
            hover: c(0xe9e9ee),
            sunken: c(0xf9f9fb),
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
            green_wash: c(0xe2f5e7),
            red: c(0xff3b30),
            red_text: c(0xd70015),
            red_wash: c(0xfde8e7),
            amber: c(0xff9500),
            amber_text: c(0xb25000),
            amber_wash: c(0xfef3e0),
            purple: c(0xaf52de),
            purple_text: c(0x8e3fc4),
            purple_wash: c(0xf3e8fa),
            off: c(0xd1d1d6),
            pill: c(0xfcfcfd).alpha(0.95),
            pill_border: Color::BLACK.alpha(0.14),
            shadow: Color::BLACK.alpha(0.20),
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
    let dark = [0x1f3550, 0x213b26, 0x352b1a, 0x3a2745];
    let light = [0xe3eefd, 0xe2f5e7, 0xfef3e0, 0xf3e8fa];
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
