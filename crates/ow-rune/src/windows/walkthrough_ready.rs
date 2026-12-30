//! Non-activating floating bottom-right Walkthrough Ready Card (`420x236`), mirroring
//! `ui/src/components/WalkthroughReadyWindow.tsx`: preview thumbnail, Reference chip copy,
//! clickable & OS-draggable (`El::drag_out`) PDF / Word / Markdown file chips, Copy Format
//! switcher, "Send to Agent" popover, Review button, and hover-aware auto-dismiss.

use crate::icons;
use crate::state::{AppState, Page, ToastTone};
use crate::theme::{Theme, font, theme};
use crate::widgets::{badge, divider, fmt_clock, icon_button, pill_button};
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use rune::{
    Color, Cx, DragItem, El, SharedWindowSpec, SurfaceFit, Tx, WindowOptions, col, el, icon, row,
    text,
};

const READY_SIZE: (f32, f32) = (432.0, 268.0);

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.walkthrough_ready_window.is_some() {
        return;
    }
    let mut options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((380.0, 180.0))
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| w.tool_window(true));

    let displays = rune::displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let w = (f64::from(READY_SIZE.0) * d.scale) as i32;
        let h = (f64::from(READY_SIZE.1) * d.scale) as i32;
        let x = d.position.0 + d.size.0 as i32 - w - (20.0 * d.scale) as i32;
        let y = d.position.1 + d.size.1 as i32 - h - (56.0 * d.scale) as i32;
        options = options.position((x, y));
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "walkthrough-ready",
            "OpenWhisper Walkthrough Ready",
            READY_SIZE,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .open_inactive(),
    );
    s.walkthrough_ready_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.walkthrough_ready_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let t = theme(dark);
    col()
        .key("wt-ready-win-root")
        .w_full()
        .h_full()
        .justify_end()
        .padding(8.0)
        .child(ready_card(s, &t).w_full())
}

/// Reusable Walkthrough Ready card view (for native floating window & headless scenes).
#[must_use]
pub fn ready_card(s: &AppState, t: &Theme) -> El {
    let Some(ready) = &s.walkthrough_ready else {
        return el().key("wt-ready-empty");
    };
    let card = &ready.card;
    let id = card.id.clone();
    let version = card.version;
    let headline = format!(
        "{} {}",
        if card.written_up {
            "Write-up"
        } else {
            "Walkthrough"
        },
        if card.copied == Some(true) && card.paste_status.is_none() && !card.paste_pending {
            "copied"
        } else {
            "saved"
        }
    );
    let delivery_line = if let Some(status) = &card.paste_status {
        status.clone()
    } else if card.paste_pending {
        "Preparing to paste the PDF, then the instructions…".into()
    } else if card.copied == Some(false) {
        "Copy failed. Open a file below or try copying again.".into()
    } else if card.copied != Some(true) {
        "Your files are saved in the Walkthrough library.".into()
    } else if card.export_format == "agent_task" {
        "Paste the instructions, then attach the PDF to your chat.".into()
    } else if card.write_up_error.is_some() {
        "Copied the as-spoken version.".into()
    } else {
        "Ready to paste or drag into your app.".into()
    };

    let ref_chip = if let Some(ref_code) = &card.reference {
        let cid = id.clone();
        let rc = ref_code.clone();
        row()
            .key("wt-ready-ref")
            .role("button")
            .label(format!("Copy reference {ref_code}"))
            .focusable(true)
            .px(8.0)
            .h(24.0)
            .center()
            .radius(6.0)
            .fill(t.tint)
            .border(1.0, t.accent.alpha(0.45))
            .hover_fill(t.accent.alpha(0.26))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(b) = s.backend.clone() {
                    b.copy_ready_reference(cid.clone(), version);
                } else {
                    s.copy_text("wt-ready-ref", rc.clone(), tx);
                }
            })
            .child(
                text(ref_code.clone())
                    .font(font(11.0, 650.0))
                    .color(t.accent_soft),
            )
    } else {
        el()
    };

    let dismiss_id = id.clone();
    let header = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::CHECK, 16.0).color(t.green))
                .child(text(headline).font(font(13.5, 650.0)).color(t.text))
                .child(ref_chip),
        )
        .child(
            icon_button(t, "wt-ready-close", "Dismiss", &icons::X, t.muted, 26.0).on_press(
                move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.dismiss_walkthrough_ready(dismiss_id.clone(), version);
                    } else {
                        s.walkthrough_ready = None;
                        close(s);
                    }
                },
            ),
        );

    // Preview thumbnail (matches shot-1 or wt-ready-thumb)
    let thumb = if let Some(px) = s
        .media
        .pixels("wt-ready-thumb")
        .or_else(|| s.media.pixels("shot-1"))
    {
        el().size(88.0, 56.0)
            .radius(8.0)
            .pixels_fit(px, SurfaceFit::Fill)
            .border(1.0, t.border)
    } else {
        el().size(88.0, 56.0)
            .radius(8.0)
            .center()
            .fill(t.field)
            .border(1.0, t.border)
            .child(icon(&icons::CAMERA, 18.0).color(t.faint))
    };

    let summary = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(if card.title.is_empty() {
                        "Untitled Walkthrough".to_string()
                    } else {
                        card.title.clone()
                    })
                    .font(font(13.5, 620.0))
                    .color(t.text)
                    .truncate()
                    .w_full(),
                )
                .child(
                    text(format!(
                        "{} steps · {}",
                        card.shot_count,
                        fmt_clock(card.duration_sec)
                    ))
                    .font(font(11.5, 450.0))
                    .color(t.muted),
                )
                .child(
                    text(delivery_line)
                        .font(font(11.5, 430.0))
                        .color(t.faint)
                        .wrap()
                        .w_full(),
                ),
        );

    // Draggable + clickable file chips
    let file_chip = |key: &'static str, label: &'static str, fmt: &'static str| {
        let export_id = id.clone();
        row()
            .key(key)
            .role("button")
            .label(format!("Open or drag {label}"))
            .focusable(true)
            .px(10.0)
            .h(30.0)
            .gap(5.0)
            .center()
            .radius(8.0)
            .fill(t.field)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .drag_out(move |s: &AppState| {
                let r = s.walkthrough_ready.as_ref()?;
                let p = match fmt {
                    "pdf" => r.pdf_path.as_ref(),
                    "docx" => r.docx_path.as_ref(),
                    _ => r.md_path.as_ref(),
                }?;
                Some(DragItem::new().file(p))
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let existing = s.walkthrough_ready.as_ref().and_then(|r| match fmt {
                    "pdf" => r.pdf_path.clone(),
                    "docx" => r.docx_path.clone(),
                    _ => r.md_path.clone(),
                });
                if let Some(p) = existing {
                    let _ = ow_app::logging::reveal(&p);
                } else if let Some(b) = s.backend.clone() {
                    b.export_walkthrough(export_id.clone(), fmt.to_string());
                } else {
                    s.toast(format!("Opened {label} export"), ToastTone::Info, tx);
                }
            })
            .child(icon(&icons::FILE_TEXT, 13.0).color(t.accent_soft))
            .child(text(label).font(font(12.0, 560.0)).color(t.text))
    };

    let review_id = id.clone();
    let actions = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .center_y()
        .child(file_chip("wt-ready-pdf", "PDF", "pdf"))
        .child(file_chip("wt-ready-docx", "Word", "docx"))
        .child(file_chip("wt-ready-md", "Markdown", "markdown"))
        .child(el().grow(1.0))
        .child(
            pill_button(t, "wt-ready-send", "Send", Some(&icons::SEND), false).on_press(
                |s: &mut AppState| {
                    if let Some(r) = &mut s.walkthrough_ready {
                        r.send_open = !r.send_open;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.load_walkthrough_send_options();
                    }
                },
            ),
        )
        .child(
            pill_button(t, "wt-ready-review", "Review", None, true).on_press(
                move |s: &mut AppState| {
                    s.page = Page::Walkthrough;
                    s.walkthrough_ui.review_mode = true;
                    if let Some(b) = s.backend.clone() {
                        b.load_walkthrough_detail(review_id.clone());
                    }
                    s.walkthrough_ready = None;
                    close(s);
                },
            ),
        );

    let mut root = col()
        .key("wt-ready-card")
        .radius(16.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 36.0, t.shadow)
        .on_hover_change(|s: &mut AppState, hovered, _| {
            if let Some(r) = &mut s.walkthrough_ready {
                r.hovered = hovered;
                if hovered {
                    r.visited = true;
                } else if r.visited {
                    r.remaining_secs = r.remaining_secs.min(4.0);
                }
            }
        })
        .child(header)
        .child(divider(t))
        .child(summary);

    if ready.send_open {
        let agents: Vec<String> = s
            .walkthrough_ui
            .send_options
            .as_ref()
            .map(|o| o.agents.clone())
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| vec!["claude_code".into(), "codex".into(), "opencode".into()]);
        let mut send_row = row().w_full().px(14.0).pb(8.0).gap(6.0).center_y();
        for ag in agents {
            let sid = id.clone();
            let agent_name = ag.clone();
            let label = match ag.as_str() {
                "claude_code" => "Claude Code".to_string(),
                "codex" => "Codex".to_string(),
                "opencode" | "opencode_cli" => "OpenCode".to_string(),
                other => other.to_string(),
            };
            send_row = send_row.child(
                pill_button(
                    t,
                    format!("wt-ready-agent-{ag}"),
                    label.clone(),
                    Some(&icons::TERMINAL),
                    false,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(b) = s.backend.clone() {
                        b.send_walkthrough_to_agent(
                            sid.clone(),
                            version,
                            WalkthroughSendDestination {
                                target: agent_name.clone(),
                                folder: s.walkthrough_ui.send_folder_input.text.clone(),
                                thread_id: String::new(),
                                thread_title: String::new(),
                                remember: true,
                            },
                        );
                    } else {
                        s.toast(
                            format!("Sent walkthrough to {label}"),
                            ToastTone::Success,
                            tx,
                        );
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.send_open = false;
                        }
                    }
                }),
            );
        }
        root = root.child(divider(t)).child(
            col()
                .w_full()
                .pt(8.0)
                .gap(4.0)
                .child(
                    row()
                        .px(14.0)
                        .gap(6.0)
                        .center_y()
                        .child(text("SEND TO AGENT").font(font(10.5, 700.0)).color(t.faint))
                        .child(badge("PDF + Instructions", Color::WHITE, t.accent)),
                )
                .child(send_row),
        );
    }

    root.child(divider(t)).child(actions)
}
