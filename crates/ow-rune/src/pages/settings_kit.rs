//! The tiles, fields and switches every Settings page is laid out with.

use crate::app_models::HotkeyCaptureState;
use crate::icons;
use crate::pages::extra_modals::apply_captured_hotkey;
use crate::state::{AppState, ChoiceMenu, SettingsPage};
use crate::theme::{Theme, blend, font};
use crate::widgets::{pill_button, switch};
use rune::{Color, Cursor, El, Icon, TextEdit, Tx, col, el, icon, row, text, text_input};
use serde_json::Value;
use std::rc::Rc;

type Toggle = (String, bool, Box<dyn Fn(&mut AppState, &mut Tx)>);

/// What a page needs to draw itself.
pub struct Kit<'a> {
    pub s: &'a AppState,
    pub t: &'a Theme,
    /// Whether tiles fit two to a row.
    pub wide: bool,
}

/// One card of a page: its icon, name and description, and the control that goes with them.
pub struct Tile<'a> {
    t: &'a Theme,
    mark: &'static Icon,
    title: String,
    detail: String,
    badge: Option<&'static str>,
    enabled: bool,
    toggle: Option<Toggle>,
    side: Option<El>,
    below: Vec<El>,
    warning: bool,
    plain: bool,
}

impl Tile<'_> {
    /// Greys the tile out and holds its switch still.
    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// A small amber word after the name, such as "Experimental".
    #[must_use]
    pub fn badge(mut self, label: &'static str) -> Self {
        self.badge = Some(label);
        self
    }

    /// Leaves the icon out, as lists of many short tiles do.
    #[must_use]
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// The control at the right edge.
    #[must_use]
    pub fn side(mut self, control: El) -> Self {
        self.side = Some(control);
        self
    }

    /// A control under the description, as wide as the tile's words.
    #[must_use]
    pub fn below(mut self, control: El) -> Self {
        self.below.push(control);
        self
    }

    #[must_use]
    pub fn el(self) -> El {
        let t = self.t;
        let on = self.enabled;
        let (tone, name, words) = if !on {
            (t.faint, t.faint, t.faint)
        } else if self.warning {
            (t.amber_text, t.text, t.muted)
        } else {
            (icons::tint(t, self.mark, t.muted), t.text, t.muted)
        };
        let mut heading = row().w_full().gap(8.0).center_y().child(
            text(self.title.clone())
                .font(font(13.0, 600.0).lh(17.0))
                .color(name)
                .wrap()
                .shrink_by(1.0)
                .min_w(0.0),
        );
        if let Some(label) = self.badge {
            heading = heading.child(el().px(8.0).shrink_by(0.0).fill(t.amber_wash).child(
                text(label).font(font(10.5, 650.0).lh(14.0)).color(if on {
                    t.amber_text
                } else {
                    t.faint
                }),
            ));
        }
        let stacked = !self.below.is_empty();
        // Beside the name when more comes under it, else in the middle of the tile.
        let (corner, side) = if stacked {
            (self.side, None)
        } else {
            (None, self.side)
        };
        let mut body = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(col().grow(1.0).min_w(0.0).gap(1.0).child(heading).children(
                        (!self.detail.is_empty()).then(|| {
                            text(self.detail)
                                .font(font(12.0, 420.0).lh(15.0))
                                .color(words)
                                .wrap()
                                .w_full()
                        }),
                    ))
                    .children(corner.map(|side| side.shrink_by(0.0))),
            )
            .children(self.below);
        if !on {
            body = body.opacity(0.75);
        }
        let mut tile = row()
            .w_full()
            .px(15.0)
            .py(12.0)
            .gap(13.0)
            .radius(12.0)
            .fill(if self.warning {
                blend(t.bg, t.amber, 0.1)
            } else if on {
                t.surface
            } else {
                blend(t.bg, t.surface, 0.45)
            })
            .border(
                1.0,
                if self.warning {
                    blend(t.bg, t.amber, 0.5)
                } else if on {
                    t.border
                } else {
                    blend(t.bg, t.border, 0.6)
                },
            )
            .children((!self.plain).then(|| icon(self.mark, 18.0).color(tone).a11y_hidden()))
            .child(body);
        if let Some((key, checked, flip)) = self.toggle {
            tile = tile.child(if on {
                switch(t, key, self.title, checked, flip)
            } else {
                still_switch(t, key, self.title, checked)
            });
        }
        if let Some(side) = side {
            tile = tile.child(col().h_full().justify_center().child(side));
        }
        tile
    }
}

/// A switch that can't be moved for now.
fn still_switch(t: &Theme, key: String, label: String, on: bool) -> El {
    el().key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .disabled(true)
        .size(42.0, 24.0)
        .radius(12.0)
        .fill(t.border)
        .child(
            el().size(18.0, 18.0)
                .absolute(if on { 21.0 } else { 3.0 }, 3.0)
                .radius(9.0)
                .fill(t.faint)
                .a11y_hidden(),
        )
}

impl<'a> Kit<'a> {
    #[must_use]
    pub fn tile(
        &self,
        mark: &'static Icon,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Tile<'a> {
        Tile {
            t: self.t,
            mark,
            title: title.into(),
            detail: detail.into(),
            badge: None,
            enabled: true,
            toggle: None,
            side: None,
            below: Vec::new(),
            warning: false,
            plain: false,
        }
    }

    /// A tile that is one switch.
    #[must_use]
    pub fn toggle(
        &self,
        key: &str,
        mark: &'static Icon,
        [title, detail]: [&str; 2],
        on: bool,
        flip: impl Fn(&mut AppState, bool) + 'static,
    ) -> Tile<'a> {
        let mut tile = self.tile(mark, title, detail);
        tile.toggle = Some((key.to_owned(), on, Box::new(move |s, _| flip(s, !on))));
        tile
    }

    /// A tile whose switch is the core setting `key`.
    #[must_use]
    pub fn core_toggle(
        &self,
        key: &'static str,
        mark: &'static Icon,
        words: [&str; 2],
    ) -> Tile<'a> {
        self.toggle(
            &format!("set-{key}"),
            mark,
            words,
            self.s.set_deep.core_on(key),
            move |s, on| s.save_core(key, on),
        )
    }

    /// An amber tile about something that has to be done first.
    #[must_use]
    pub fn warning(&self, title: impl Into<String>, detail: impl Into<String>) -> Tile<'a> {
        let mut tile = self.tile(&icons::WARNING, title, detail);
        tile.warning = true;
        tile
    }

    /// The name of a group of tiles, with an optional line about them.
    #[must_use]
    pub fn group(&self, title: &str, note: &str) -> El {
        col()
            .w_full()
            .pt(8.0)
            .px(4.0)
            .gap(2.0)
            .child(
                text(title)
                    .font(font(14.0, 600.0).lh(19.0))
                    .color(self.t.body),
            )
            .children((!note.is_empty()).then(|| {
                text(note)
                    .font(font(12.0, 420.0).lh(16.0))
                    .color(self.t.muted)
                    .wrap()
                    .w_full()
            }))
    }

    /// Two tiles side by side, or one under the other when there is no room.
    #[must_use]
    pub fn pair(&self, first: Tile<'a>, second: Tile<'a>) -> El {
        let half = |tile: Tile<'a>| {
            let tile = tile.el();
            if self.wide {
                tile.flex_basis(0.0).grow(1.0).min_w(0.0)
            } else {
                tile
            }
        };
        if self.wide { row() } else { col() }
            .w_full()
            .gap(12.0)
            .child(half(first))
            .child(half(second))
    }

    #[must_use]
    pub fn button(
        &self,
        key: impl Into<String>,
        label: impl Into<String>,
        run: impl Fn(&mut AppState, &mut Tx) + 'static,
    ) -> El {
        pill_button(self.t, key, label, None, false)
            .shrink_by(0.0)
            .on_press(run)
    }

    #[must_use]
    pub fn go(&self, key: impl Into<String>, label: impl Into<String>, page: SettingsPage) -> El {
        self.button(key, label, move |s, _| {
            super::settings::open_page(s, page);
        })
    }

    /// A drop-down as wide as its place.
    #[must_use]
    pub fn choice(
        &self,
        key: impl Into<String>,
        name: &str,
        options: &[(&str, &str)],
        current: &str,
        enabled: bool,
        pick: impl Fn(&mut AppState, &str) + 'static,
    ) -> El {
        let options = options
            .iter()
            .map(|(value, label)| ((*value).to_owned(), (*label).to_owned()))
            .collect();
        self.choice_of(key, name, options, current, enabled, pick)
    }

    /// `choice` for values that are only known while the app runs.
    #[must_use]
    pub fn choice_of(
        &self,
        key: impl Into<String>,
        name: &str,
        options: Vec<(String, String)>,
        current: &str,
        enabled: bool,
        pick: impl Fn(&mut AppState, &str) + 'static,
    ) -> El {
        let t = self.t;
        let key = key.into();
        let shown = options
            .iter()
            .find(|(value, _)| value == current)
            .map_or_else(|| current.to_owned(), |(_, label)| label.clone());
        let field = row()
            .key(key.clone())
            .role("button")
            .label(format!("{name}: {shown}"))
            .w_full()
            .h(38.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .radius(9.0)
            .fill(t.field)
            .border(1.0, if enabled { t.border_strong } else { t.border })
            .child(
                text(shown)
                    .font(font(13.0, 500.0).lh(18.0))
                    .color(if enabled { t.text } else { t.faint })
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(
                icon(&icons::CHEVRON_DOWN, 14.0)
                    .color(if enabled { t.muted } else { t.faint })
                    .a11y_hidden(),
            );
        if !enabled {
            return field.disabled(true);
        }
        let menu = ChoiceMenu {
            anchor: key,
            title: name.to_owned(),
            options,
            current: current.to_owned(),
            pick: Rc::new(pick),
        };
        field
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover_border(t.off)
            .focus_ring(2.0, -1.0, t.focus_ring_color())
            .on_press(move |s: &mut AppState| s.open_choice(menu.clone()))
    }

    /// A drop-down for the core setting `key`.
    #[must_use]
    pub fn core_choice(
        &self,
        key: &'static str,
        name: &str,
        options: &[(&str, &str)],
        enabled: bool,
    ) -> El {
        self.choice(
            format!("set-{key}"),
            name,
            options,
            self.s.set_deep.core_str(key),
            enabled,
            move |s, picked| s.save_core(key, picked),
        )
    }

    /// A few choices side by side, each a name over what it means.
    #[must_use]
    pub fn options(
        &self,
        key: &str,
        options: &[(&'static str, &str, &str)],
        current: &str,
        enabled: bool,
        pick: impl Fn(&mut AppState, &'static str, &mut Tx) + Copy + 'static,
    ) -> El {
        let t = self.t;
        let mut bar = row()
            .w_full()
            .padding(3.0)
            .gap(3.0)
            .radius(9.0)
            .fill(if enabled {
                t.field
            } else {
                blend(t.bg, t.surface, 0.3)
            })
            .border(1.0, t.border);
        for (value, title, detail) in options.iter().copied() {
            let on = value == current;
            let (name, words) = match (enabled, on) {
                (true, true) => (if t.dark { t.accent } else { t.accent_soft }, t.muted),
                (true, false) => (t.text, t.muted),
                (false, _) => (t.faint, t.faint),
            };
            let cell = col()
                .key(format!("{key}-{value}"))
                .role("radio")
                .label(title)
                .checked(on)
                .grow(1.0)
                // Bare names share the room by their length, so that a long one stays whole.
                .flex_basis(if detail.is_empty() {
                    title.chars().count() as f32 * 7.0
                } else {
                    0.0
                })
                .min_w(0.0)
                .min_h(if detail.is_empty() { 28.0 } else { 46.0 })
                .px(4.0)
                .py(4.0)
                .center()
                .radius(7.0)
                .fill(match (on, enabled) {
                    (true, true) => blend(t.field, t.accent, 0.22),
                    (true, false) => t.border,
                    _ => Color::TRANSPARENT,
                })
                .border(
                    1.0,
                    if on && enabled {
                        t.accent
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .child(
                    text(title)
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(name)
                        .truncate()
                        .a11y_hidden(),
                )
                .children((!detail.is_empty()).then(|| {
                    text(detail)
                        .font(font(12.0, 420.0).lh(15.0))
                        .color(words)
                        .truncate()
                }));
            bar = bar.child(if enabled {
                cell.focusable(true)
                    .cursor(Cursor::Pointer)
                    .hover_fill(if on {
                        blend(t.field, t.accent, 0.22)
                    } else {
                        t.hover
                    })
                    .focus_ring(2.0, 0.0, t.focus_ring_color())
                    .on_press(move |s: &mut AppState, tx: &mut Tx| pick(s, value, tx))
            } else {
                cell.disabled(true)
            });
        }
        bar
    }

    /// A small line of help under a control.
    #[must_use]
    pub fn note(&self, words: impl Into<String>) -> El {
        text(words.into())
            .font(font(12.0, 420.0).lh(16.0))
            .color(self.t.muted)
            .wrap()
            .w_full()
    }

    /// A named control inside a tile.
    #[must_use]
    pub fn field(&self, name: &str, control: El) -> El {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(5.0)
            .child(
                text(name)
                    .font(font(12.0, 600.0).lh(16.0))
                    .color(self.t.body),
            )
            .child(control)
    }

    /// A number with steps up and down. It saves when the field is left or Enter is pressed.
    #[must_use]
    pub fn number(
        &self,
        key: &'static str,
        name: &str,
        value: u32,
        (range, step): (std::ops::RangeInclusive<u32>, u32),
        enabled: bool,
        save: fn(&mut AppState, u32),
    ) -> El {
        let t = self.t;
        let (low, high) = (*range.start(), *range.end());
        let commit = move |s: &mut AppState| {
            if let Some(draft) = s.set_deep.number_drafts.remove(key)
                && let Ok(typed) = draft.text.trim().parse::<u32>()
                && typed.clamp(low, high) != value
            {
                save(s, typed.clamp(low, high));
            }
        };
        let saved = TextEdit::new(value.to_string());
        let shown = self.s.set_deep.number_drafts.get(key).unwrap_or(&saved);
        let input: El = if enabled {
            text_input(shown, font(14.0, 440.0).lh(20.0))
                .key(key)
                .label(name)
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .on_edit(move |s: &mut AppState| {
                    s.set_deep
                        .number_drafts
                        .entry(key)
                        .or_insert_with(|| TextEdit::new(value.to_string()))
                })
                .on_submit(move |s: &mut AppState, _| commit(s))
                .on_focus_change(move |s: &mut AppState, focused, _| {
                    if !focused {
                        commit(s);
                    }
                })
        } else {
            text(value.to_string())
                .font(font(14.0, 440.0).lh(20.0))
                .color(t.faint)
                .grow(1.0)
        };
        let step_button = |mark, word: &str, to: u32| {
            let button = el()
                .key(format!("{key}-{word}"))
                .role("button")
                .label(format!("{name}: {word}"))
                .w(24.0)
                .flex_basis(0.0)
                .grow(1.0)
                .center()
                .child(icon(mark, 11.0).color(if enabled { t.muted } else { t.faint }));
            if enabled {
                button
                    .hover_fill(t.hover)
                    .on_press(move |s: &mut AppState| {
                        s.set_deep.number_drafts.remove(key);
                        save(s, to);
                    })
            } else {
                button
            }
        };
        row()
            .w(156.0)
            .h(38.0)
            .pl(14.0)
            .center_y()
            .radius(9.0)
            .clip_rounded(9.0)
            .fill(t.field)
            .border(1.0, if enabled { t.border_strong } else { t.border })
            .focus_within_ring(2.0, -1.0, t.focus_ring_color())
            .child(input)
            .child(el().w(1.0).h_full().fill(t.border))
            .child(
                col()
                    .h_full()
                    .child(step_button(
                        &icons::CHEVRON_UP,
                        "more",
                        value.saturating_add(step).min(high),
                    ))
                    .child(el().w_full().h(1.0).fill(t.border))
                    .child(step_button(
                        &icons::CHEVRON_DOWN,
                        "less",
                        value.saturating_sub(step).max(low),
                    )),
            )
    }

    /// A shortcut's field, and the button that turns it off.
    #[must_use]
    pub fn shortcut(&self, field: &'static str, name: &'static str, keys: &str) -> El {
        let now = keys.to_owned();
        self.shortcut_row(format!("set-hk-{field}"), name, keys)
            .child(
                self.shortcut_field(format!("set-hk-{field}"), name, keys)
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_hotkey_capture(true);
                        }
                        s.hotkey_capture = Some(HotkeyCaptureState {
                            field_key: field.to_owned(),
                            field_label: name.to_owned(),
                            candidate: now.clone(),
                            conflict: None,
                        });
                    }),
            )
            .child(
                // Nothing to clear when the shortcut is already off.
                if keys.is_empty() {
                    pill_button(
                        self.t,
                        format!("set-hk-{field}-clear"),
                        "Clear",
                        None,
                        false,
                    )
                    .shrink_by(0.0)
                    .disabled(true)
                    .opacity(0.5)
                } else {
                    self.button(format!("set-hk-{field}-clear"), "Clear", move |s, _| {
                        apply_captured_hotkey(s, field, String::new());
                    })
                },
            )
    }

    fn shortcut_row(&self, key: String, name: &str, _keys: &str) -> El {
        row()
            .key(format!("{key}-row"))
            .label(name)
            .shrink_by(0.0)
            .gap(8.0)
            .center_y()
    }

    /// Where a shortcut shows its keys, in blue, or that it is off.
    #[must_use]
    pub fn shortcut_field(&self, key: String, name: &str, keys: &str) -> El {
        let t = self.t;
        let off = keys.is_empty();
        row()
            .key(key)
            .role("button")
            .label(format!(
                "{name} shortcut: {}",
                if off { "Off" } else { keys }
            ))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w(178.0)
            .h(36.0)
            .px(12.0)
            .center_y()
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border_strong)
            .hover_border(t.off)
            .focus_ring(2.0, -1.0, t.focus_ring_color())
            .child(
                text(if off { "Off — click to set" } else { keys })
                    .font(font(13.0, if off { 440.0 } else { 650.0 }).lh(18.0))
                    .color(if off { t.faint } else { t.accent_soft })
                    .truncate()
                    .a11y_hidden(),
            )
    }

    /// A tile for one shortcut.
    #[must_use]
    pub fn shortcut_tile(
        &self,
        mark: &'static Icon,
        field: &'static str,
        name: &'static str,
        detail: &str,
        keys: &str,
    ) -> El {
        self.tile(mark, name, detail)
            .plain()
            .side(self.shortcut(field, name, keys))
            .el()
    }
}

/// Reads a whole-number core setting.
#[must_use]
pub fn core_number(s: &AppState, key: &str) -> u32 {
    s.set_deep
        .core_value(key)
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_default()
}

/// The strings of a core setting that is a list.
#[must_use]
pub fn core_list(s: &AppState, key: &str) -> Vec<String> {
    s.set_deep
        .core_value(key)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
