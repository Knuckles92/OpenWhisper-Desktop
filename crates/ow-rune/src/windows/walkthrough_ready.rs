//! Non-activating floating bottom-right Walkthrough Ready Card (`432px`), mirroring
//! `ui/src/components/WalkthroughReadyWindow.tsx`: preview thumbnail, real `copy_ready_reference`
//! chip, clickable & OS-draggable (`El::drag_out`) PDF / Word / Markdown file chips wired to
//! `open_walkthrough_document`, `More` menu with Open/Reveal + `copy_walkthrough` format switcher,
//! full `Send to Agent` popover with real T3 Code threads (`walkthrough_send_threads`) + coding
//! agents + folder picker, Review jump, and hover-aware auto-dismiss.

use crate::icons;
use crate::state::{AppState, Page, ToastTone};
use crate::state_walkthrough::{COPY_FORMAT_CHOICES, copy_confirmation_message};
use crate::theme::{Theme, blend, font};
use crate::widgets::{badge, divider, fmt_clock, icon_button, pill_button};
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_walkthrough::desktop::WalkthroughDocumentAction;
use rune::{
    Color, Cursor, Cx, DragItem, El, ScrollSpec, SharedWindowSpec, SurfaceFit, Tx, WindowOptions,
    col, el, icon, row, text,
};

const READY_SIZE: (f32, f32) = (444.0, 320.0);

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if let Some(r) = &s.walkthrough_ready
        && let Some(b) = s.backend.clone()
    {
        let key = (r.card.id.clone(), r.card.version);
        if s.wt_deep.ready_hydrated_key.as_ref() != Some(&key) {
            s.media.remove("wt-ready-thumb");
            b.hydrate_walkthrough_ready(key.0, key.1);
        }
    }
    if rune::is_headless() {
        return;
    }
    if s.walkthrough_ready_window
        .as_ref()
        .is_some_and(|w| !w.is_closed())
    {
        return;
    }
    s.walkthrough_ready_window = None;
    let mut options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((380.0, 180.0))
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });

    let displays = rune::displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (work_origin, work_size) = d.work_area();
        let w = (f64::from(READY_SIZE.0) * d.scale).round() as i32;
        let h = (f64::from(READY_SIZE.1) * d.scale).round() as i32;
        let margin = (18.0 * d.scale).round() as i32;
        let x = work_origin.0 + work_size.0 as i32 - w - margin;
        let y = work_origin.1 + work_size.1 as i32 - h - margin;
        options = options.position((x, y));
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "walkthrough-ready",
            "RustyWhisper Walkthrough Ready",
            READY_SIZE,
            window_view,
        )
        .options(options)
        .fit_content_height()
        .resize_anchor(rune::ResizeAnchor::Bottom)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.walkthrough_ready_window = None;
        })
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
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    col()
        .key("wt-ready-win-root")
        .w_full()
        .h_full()
        .justify_end()
        .padding(8.0)
        .child(ready_card(s, &t).w_full())
}

fn agent_label(id: &str) -> String {
    match id {
        "t3" => "T3 Code".to_owned(),
        "claude_code" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "opencode" | "opencode_cli" => "OpenCode".to_owned(),
        other => other.to_owned(),
    }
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
    let disabled = card.paste_pending || s.wt_deep.copy_busy || s.wt_deep.send_busy;

    let headline = if let Some(receipt) = &s.wt_deep.ready_receipt_label {
        receipt.clone()
    } else {
        format!(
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
        )
    };
    let delivery_line = if let Some((msg, _)) = &ready.notice {
        msg.clone()
    } else if let Some(status) = &card.paste_status {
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
    let notice_is_err = ready.notice.as_ref().is_some_and(|(_, err)| *err);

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
                if disabled {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    b.copy_walkthrough_reference(cid.clone(), version);
                } else {
                    s.copy_text("wt-ready-ref", rc.clone(), tx);
                    if let Some(r) = &mut s.walkthrough_ready {
                        r.notice = Some(("Reference copied.".to_owned(), false));
                    }
                }
            })
            .child(
                text(ref_code.clone())
                    .font(font(11.0, 650.0))
                    .color(t.accent_soft),
            )
    } else {
        el().key("wt-ready-no-ref")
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

    let thumb = if let Some(px) = s.media.pixels("wt-ready-thumb") {
        el().size(88.0, 56.0)
            .radius(8.0)
            .pixels_fit(px, SurfaceFit::Fit)
            .border(1.0, t.border)
    } else {
        el().size(88.0, 56.0)
            .radius(8.0)
            .center()
            .fill(t.field)
            .border(1.0, t.border)
            .child(icon(&icons::CAMERA, 18.0).color(t.faint))
    };

    let mut summary_text = col()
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
                "{} screenshot{} · {}",
                card.shot_count,
                if card.shot_count == 1 { "" } else { "s" },
                fmt_clock(card.duration_sec)
            ))
            .font(font(11.5, 450.0))
            .color(t.muted),
        )
        .child(
            text(delivery_line)
                .font(font(11.5, 430.0))
                .color(if notice_is_err { t.red_text } else { t.faint })
                .wrap()
                .w_full(),
        );

    if let Some(err) = &card.write_up_error {
        let msg = if err == "canceled" {
            "AI write-up canceled.".to_owned()
        } else {
            format!("Write-up failed: {err}")
        };
        summary_text = summary_text.child(
            text(msg)
                .font(font(11.0, 500.0))
                .color(if err == "canceled" {
                    t.muted
                } else {
                    t.red_text
                })
                .wrap()
                .w_full(),
        );
    }

    let summary = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(thumb)
        .child(summary_text);

    // Draggable (`El::drag_out`) + clickable (`open_walkthrough_document`) file chips
    let file_chip = |key: &'static str,
                     label: &'static str,
                     fmt: &'static str,
                     action: WalkthroughDocumentAction| {
        let doc_id = id.clone();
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
                if disabled {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.wt_deep.copy_busy = true;
                    b.open_walkthrough_document(doc_id.clone(), version, action, true);
                } else {
                    s.toast(format!("Opened {label} export"), ToastTone::Info, tx);
                }
            })
            .child(icon(&icons::FILE_TEXT, 13.0).color(t.accent_soft))
            .child(text(label).font(font(12.0, 560.0)).color(t.text))
    };

    let pinned_target = s
        .wt_deep
        .done_destination
        .as_ref()
        .or(s.wt_deep.last_sent_target.as_ref())
        .cloned();
    let sent_receipt = s.wt_deep.ready_receipt_label.is_some();

    let review_id = id.clone();
    let review_dismiss_id = id.clone();
    let mut actions = row()
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(5.0)
        .center_y()
        .child(file_chip(
            "wt-ready-pdf",
            "PDF",
            "pdf",
            WalkthroughDocumentAction::OpenPdf,
        ))
        .child(file_chip(
            "wt-ready-docx",
            "Word",
            "docx",
            WalkthroughDocumentAction::OpenWord,
        ))
        .child(file_chip(
            "wt-ready-md",
            "MD",
            "markdown",
            WalkthroughDocumentAction::OpenMarkdown,
        ))
        .child(el().grow(1.0));

    if pinned_target.is_none() && !sent_receipt {
        actions = actions.child(
            pill_button(
                t,
                "wt-ready-send",
                "Send",
                Some(&icons::SEND),
                ready.send_open,
            )
            .on_press(|s: &mut AppState| {
                let opening = if let Some(r) = &mut s.walkthrough_ready {
                    r.send_open = !r.send_open;
                    if r.send_open {
                        r.more_open = false;
                        r.notice = None;
                    }
                    r.send_open
                } else {
                    false
                };
                s.wt_deep.ready_send_target = None;
                if opening && let Some(b) = s.backend.clone() {
                    s.wt_deep.send_loading_options = true;
                    b.open_walkthrough_send_picker();
                }
            }),
        );
    }

    actions = actions
        .child(
            pill_button(
                t,
                "wt-ready-review",
                "Review",
                None,
                sent_receipt || pinned_target.is_none(),
            )
            .on_press(move |s: &mut AppState| {
                s.switch_window_mode(crate::app_models::WindowMode::Normal);
                if s.settings_open {
                    crate::pages::settings_window::close(s);
                }
                s.apply_page_switch(Page::Walkthrough);
                s.walkthrough_ui.review_mode = true;
                if let Some(h) = &s.main_handle {
                    h.show();
                    h.focus();
                }
                crate::pages::walkthrough::select_walkthrough(s, &review_id);
                if let Some(b) = s.backend.clone() {
                    b.dismiss_walkthrough_ready(review_dismiss_id.clone(), version);
                } else {
                    s.walkthrough_ready = None;
                    close(s);
                }
            }),
        )
        .child(
            icon_button(
                t,
                "wt-ready-more",
                "Copy format & folder actions",
                &icons::SLIDERS_HORIZONTAL,
                if ready.more_open {
                    t.accent_soft
                } else {
                    t.muted
                },
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(r) = &mut s.walkthrough_ready {
                    r.more_open = !r.more_open;
                    if r.more_open {
                        r.send_open = false;
                    }
                }
            }),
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
        .child(header.key("wt-ready-head"))
        .child(divider(t).key("wt-ready-div-1"))
        .child(summary.key("wt-ready-summary"));

    // Expandable `More` drawer: Reveal in folder + Copy Format switcher (no duplicate Open PDF/Word)
    if ready.more_open && !ready.send_open {
        let mut copy_row = row().w_full().gap(5.0).center_y();
        for &(fmt, key_str, lbl) in COPY_FORMAT_CHOICES {
            let cid = id.clone();
            let active = ready.copy_format == key_str;
            let short_lbl = match key_str {
                "both" => "PDF + MD",
                "markdown" => "MD",
                _ => lbl,
            };
            copy_row = copy_row.child(
                pill_button(
                    t,
                    format!("wt-ready-copy-{key_str}"),
                    short_lbl,
                    None,
                    active,
                )
                .h(26.0)
                .grow(1.0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(b) = s.backend.clone() {
                        s.wt_deep.copy_busy = true;
                        b.copy_walkthrough(cid.clone(), fmt, Some(version));
                    } else {
                        let msg = copy_confirmation_message(fmt);
                        if let Some(r) = &mut s.walkthrough_ready {
                            r.copy_format = key_str.to_owned();
                            r.notice = Some((msg.clone(), false));
                        }
                        s.toast(msg, ToastTone::Success, tx);
                    }
                }),
            );
        }

        let reveal_id = id.clone();
        root = root.child(divider(t).key("wt-ready-div-more")).child(
            col()
                .key("wt-ready-more-drawer")
                .w_full()
                .px(14.0)
                .py(9.0)
                .gap(7.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(text("Copy format").font(font(10.0, 700.0)).color(t.faint))
                        .child(
                            pill_button(
                                t,
                                "wt-ready-more-reveal",
                                "Show in folder",
                                Some(&icons::FOLDER),
                                false,
                            )
                            .h(24.0)
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.open_walkthrough_document(
                                        reveal_id.clone(),
                                        version,
                                        WalkthroughDocumentAction::Reveal,
                                        false,
                                    );
                                }
                            }),
                        ),
                )
                .child(copy_row),
        );
    }

    // Expandable `Send to Agent` drawer with real T3 Code threads + coding agents
    if ready.send_open {
        root = root
            .child(divider(t).key("wt-ready-div-send"))
            .child(ready_send_drawer(s, t, &id, version));
    }

    // 1-click pinned destination bar (when not already delivered via Done)
    if !sent_receipt && let Some(pinned) = pinned_target {
        let sid = id.clone();
        let dest = pinned.destination.clone();
        let disp = pinned.display_name.clone();
        let pinned_lbl = pinned.label.clone();
        let lbl = format!("Send → {pinned_lbl}");
        let pinned_row = row()
            .key("wt-ready-pinned-row")
            .w_full()
            .px(14.0)
            .pt(9.0)
            .pb(2.0)
            .child(
                row()
                    .w_full()
                    .child(
                        row()
                            .key("wt-ready-send-pinned")
                            .role("button")
                            .label(lbl.clone())
                            .focusable(true)
                            .cursor(Cursor::Pointer)
                            .grow(1.0)
                            .min_w(0.0)
                            .h(32.0)
                            .px(12.0)
                            .gap(6.0)
                            .center()
                            .corners([8.0, 0.0, 0.0, 8.0])
                            .fill(t.accent)
                            .hover_brightness(1.08)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                if disabled {
                                    return;
                                }
                                if let Some(b) = s.backend.clone() {
                                    s.wt_deep.send_busy = true;
                                    b.send_walkthrough_to_agent_checked(
                                        sid.clone(),
                                        version,
                                        dest.clone(),
                                        disp.clone(),
                                    );
                                } else {
                                    s.wt_deep.ready_receipt_label =
                                        Some(format!("Sent to {pinned_lbl}"));
                                    s.toast(
                                        format!("Sent to {pinned_lbl}"),
                                        ToastTone::Success,
                                        tx,
                                    );
                                }
                            })
                            .child(icon(&icons::SEND, 13.0).color(Color::WHITE))
                            .child(
                                text(lbl)
                                    .font(font(12.0, 620.0))
                                    .color(Color::WHITE)
                                    .truncate(),
                            ),
                    )
                    .child(
                        el().w(1.0)
                            .h(32.0)
                            .fill(blend(t.accent, Color::WHITE, 0.25)),
                    )
                    .child(
                        el().key("wt-ready-send")
                            .role("button")
                            .label("Choose another agent or thread")
                            .focusable(true)
                            .cursor(Cursor::Pointer)
                            .w(30.0)
                            .h(32.0)
                            .center()
                            .corners([0.0, 8.0, 8.0, 0.0])
                            .fill(t.accent)
                            .hover_brightness(1.08)
                            .on_press(|s: &mut AppState| {
                                let opening = if let Some(r) = &mut s.walkthrough_ready {
                                    r.send_open = !r.send_open;
                                    if r.send_open {
                                        r.more_open = false;
                                        r.notice = None;
                                    }
                                    r.send_open
                                } else {
                                    false
                                };
                                s.wt_deep.ready_send_target = None;
                                if opening && let Some(b) = s.backend.clone() {
                                    s.wt_deep.send_loading_options = true;
                                    b.open_walkthrough_send_picker();
                                }
                            })
                            .child(icon(&icons::CHEVRON_DOWN, 12.0).color(Color::WHITE)),
                    ),
            );
        root = root
            .child(divider(t).key("wt-ready-div-actions"))
            .child(pinned_row)
            .child(actions.key("wt-ready-actions-row"));
        return root;
    }

    root.child(divider(t).key("wt-ready-div-actions"))
        .child(actions.key("wt-ready-actions-row"))
}

fn ready_send_drawer(s: &AppState, t: &Theme, id: &str, version: u32) -> El {
    let mut box_col = col()
        .key("wt-ready-send-drawer")
        .w_full()
        .max_h(168.0)
        .px(14.0)
        .py(9.0)
        .gap(6.0)
        .scroll(ScrollSpec::default());

    if let Some(target) = s.wt_deep.ready_send_target.clone() {
        let name = agent_label(&target);
        box_col = box_col.child(
            row().w_full().gap(6.0).center_y().child(
                pill_button(
                    t,
                    "wt-ready-send-back",
                    format!("Back · {name}"),
                    Some(&icons::CHEVRON_LEFT),
                    false,
                )
                .on_press(|s: &mut AppState| s.wt_deep.ready_send_target = None),
            ),
        );

        let mut places: Vec<(String, String)> = Vec::new();
        if let Some(opts) = &s.walkthrough_ui.send_options {
            for p in &opts.projects {
                places.push((p.title.clone(), p.folder.clone()));
            }
            if target != "t3" {
                for folder in &opts.recent_folders {
                    let lbl = std::path::Path::new(folder)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(folder)
                        .to_owned();
                    places.push((lbl, folder.clone()));
                }
            }
        }
        for (idx, (title, folder)) in places.into_iter().enumerate() {
            let sid = id.to_owned();
            let tgt = target.clone();
            let disp = name.clone();
            box_col = box_col.child(
                pill_button(
                    t,
                    format!("wt-ready-place-{idx}"),
                    title,
                    Some(&icons::FOLDER),
                    false,
                )
                .w_full()
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(b) = s.backend.clone() {
                        s.wt_deep.send_busy = true;
                        b.send_walkthrough_to_agent_checked(
                            sid.clone(),
                            version,
                            WalkthroughSendDestination {
                                target: tgt.clone(),
                                folder: folder.clone(),
                                thread_id: String::new(),
                                thread_title: String::new(),
                                remember: false,
                            },
                            disp.clone(),
                        );
                    } else {
                        s.toast(
                            format!("Sent walkthrough to {disp}"),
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
        if target != "t3" {
            let sid = id.to_owned();
            let tgt = target;
            let disp = name;
            box_col = box_col.child(
                pill_button(
                    t,
                    "wt-ready-browse-folder",
                    "Choose a folder…",
                    Some(&icons::PLUS),
                    true,
                )
                .w_full()
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_walkthrough_send_folder(
                            tgt.clone(),
                            disp.clone(),
                            sid.clone(),
                            version,
                        );
                    }
                }),
            );
        }
        return box_col;
    }

    if s.wt_deep.send_loading_options && s.walkthrough_ui.send_options.is_none() {
        return box_col.child(
            text("Looking for coding agents…")
                .font(font(11.5, 450.0))
                .color(t.muted),
        );
    }

    let opts = s.walkthrough_ui.send_options.as_ref();
    let has_t3 = opts.is_some_and(|o| o.t3);
    if has_t3 {
        box_col = box_col.child(
            row()
                .gap(6.0)
                .center_y()
                .child(text("T3 Code").font(font(10.0, 700.0)).color(t.faint))
                .child(badge("Recent Threads", t.accent_soft, t.tint)),
        );
        if opts.is_some_and(|o| !o.projects.is_empty()) {
            box_col = box_col.child(
                pill_button(
                    t,
                    "wt-ready-t3-new",
                    "New thread in…",
                    Some(&icons::PLUS),
                    false,
                )
                .w_full()
                .on_press(|s: &mut AppState| {
                    s.wt_deep.ready_send_target = Some("t3".to_owned());
                }),
            );
        }
        if s.wt_deep.send_loading_threads {
            box_col = box_col.child(
                text("Looking for open threads…")
                    .font(font(11.0, 420.0))
                    .color(t.faint),
            );
        } else if s.wt_deep.send_threads.is_empty() {
            let msg = s
                .wt_deep
                .send_threads_error
                .as_deref()
                .unwrap_or("No open threads.");
            box_col = box_col.child(text(msg).font(font(11.0, 420.0)).color(t.faint));
        } else {
            for thread in &s.wt_deep.send_threads {
                let sid = id.to_owned();
                let folder = thread.project.folder.clone();
                let tid = thread.id.clone();
                let title = thread.title.clone();
                let label = format!("{} · {}", thread.title, thread.project.title);
                box_col = box_col.child(
                    row()
                        .key(format!("wt-ready-t3-{}", thread.id))
                        .role("button")
                        .label(format!("Send to T3 thread {label}"))
                        .focusable(true)
                        .w_full()
                        .px(9.0)
                        .h(30.0)
                        .gap(6.0)
                        .center_y()
                        .radius(8.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                s.wt_deep.send_busy = true;
                                b.send_walkthrough_to_agent_checked(
                                    sid.clone(),
                                    version,
                                    WalkthroughSendDestination {
                                        target: "t3".to_owned(),
                                        folder: folder.clone(),
                                        thread_id: tid.clone(),
                                        thread_title: title.clone(),
                                        remember: false,
                                    },
                                    "T3 Code".to_owned(),
                                );
                            } else {
                                s.toast("Sent to T3 Code thread", ToastTone::Success, tx);
                            }
                        })
                        .child(badge(thread.state.clone(), t.accent_soft, t.tint))
                        .child(
                            text(label)
                                .font(font(11.5, 520.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        ),
                );
            }
        }
    }

    let agents: Vec<String> = opts
        .map(|o| o.agents.clone())
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| vec!["claude_code".into(), "codex".into(), "opencode_cli".into()]);
    let mut agent_row = row().w_full().gap(6.0).center_y();
    for ag in agents {
        let tgt = ag.clone();
        let lbl = agent_label(&ag);
        agent_row = agent_row.child(
            pill_button(
                t,
                format!("wt-ready-agent-{ag}"),
                lbl,
                Some(&icons::TERMINAL),
                false,
            )
            .on_press(move |s: &mut AppState| {
                s.wt_deep.ready_send_target = Some(tgt.clone());
            }),
        );
    }

    box_col
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(text("New session").font(font(10.0, 700.0)).color(t.faint))
                .child(badge("PDF + Instructions", Color::WHITE, t.accent)),
        )
        .child(agent_row)
}
