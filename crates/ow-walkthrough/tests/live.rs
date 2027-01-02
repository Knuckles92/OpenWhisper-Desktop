use ow_walkthrough::live::{Action, Board, Display, Tool};
use ow_walkthrough::snap::{Color, Point, PointF, REDACTION_COLOR, Rect, RgbaImage};

fn board(auto: bool) -> Board {
    Board::new(
        vec![
            Display {
                name: "Laptop".into(),
                bounds: Rect::new(0, 0, 800, 600),
                scale: 1.,
                targets: vec![],
            },
            Display {
                name: "Desk".into(),
                bounds: Rect::new(-1200, -100, 1200, 900),
                scale: 1.5,
                targets: vec![Rect::new(75, 150, 300, 210)],
            },
        ],
        auto,
        Default::default(),
    )
}
fn draw(b: &mut Board, i: usize, tool: Tool, pinned: bool, now: u64) {
    if b.tool != Some(tool) {
        b.apply(None, Action::Tool { tool }, now).unwrap();
    }
    b.apply(
        Some(i),
        Action::Draw {
            tool,
            points: vec![PointF::new(100., 120.), PointF::new(140., 150.)],
            text: "demo".into(),
            pinned,
        },
        now,
    )
    .unwrap();
}

#[test]
fn scaled_window_crop_composites_redactions_only_on_the_target_display() {
    let mut b = board(false);
    draw(&mut b, 0, Tool::Pen, false, 0);
    draw(&mut b, 1, Tool::Window, false, 0);
    draw(&mut b, 1, Tool::Redact, false, 0);
    assert!(b.due(60000).is_none());
    b.manual(Some(0), false, 60000);
    let shot = b.due(60000).unwrap();
    assert_eq!(shot.bounds, Rect::new(-1125, 50, 300, 210));
    let paper = Color::rgb(250, 251, 252);
    let mut image = RgbaImage::new_solid(300, 210, paper);
    shot.paint(&mut image);
    assert_eq!(image.get_pixel(76, 31), Some(REDACTION_COLOR));
    // Qt aligns outward and includes one extra logical pixel on each edge.
    assert_eq!(image.get_pixel(73, 29), Some(REDACTION_COLOR));
    assert_eq!(image.get_pixel(72, 29), Some(paper));
    b.complete(1, true, 60100);
    assert!(b.has_ink(0) && !b.has_ink(1));
    b.manual(Some(0), true, 60101);
    assert_eq!(b.due(60101).unwrap().bounds, Rect::new(0, 0, 800, 600));
}

#[test]
fn auto_click_keeps_pinned_redaction_aligned_with_retina_pixels() {
    let mut b = board(true);
    draw(&mut b, 0, Tool::Redact, true, 0);
    b.due(500).unwrap();
    b.complete(0, true, 501);
    b.cancel(502);
    assert!(b.click(Point::new(780, 580), 600));
    let shot = b.due(1000).unwrap();
    assert_eq!(shot.bounds, Rect::new(0, 0, 800, 600));
    let paper = Color::rgb(250, 251, 252);
    let mut image = RgbaImage::new_solid(1600, 1200, paper);
    shot.paint(&mut image);
    assert_eq!(image.get_pixel(240, 270), Some(REDACTION_COLOR));
    assert_eq!(image.get_pixel(120, 135), Some(paper));
}

#[test]
fn a_single_pen_or_highlighter_click_survives_capture_and_undo_reuses_the_step_number() {
    for tool in [Tool::Pen, Tool::Highlight] {
        let mut b = board(false);
        b.apply(None, Action::Tool { tool }, 0).unwrap();
        b.apply(
            Some(0),
            Action::Draw {
                tool,
                points: vec![PointF::new(24., 24.)],
                text: String::new(),
                pinned: false,
            },
            1,
        )
        .unwrap();
        b.manual(Some(0), false, 2);
        let shot = b.due(2).unwrap();
        let paper = Color::rgb(255, 255, 255);
        let mut image = RgbaImage::new_solid(800, 600, paper);
        shot.paint(&mut image);
        assert_ne!(image.get_pixel(24, 24), Some(paper));
        assert_eq!(image.get_pixel(24, 36), Some(paper));
    }
    let mut b = board(false);
    draw(&mut b, 1, Tool::Step, false, 0);
    draw(&mut b, 0, Tool::Step, false, 1);
    b.apply(None, Action::Undo, 2).unwrap();
    assert_eq!(b.view(Some(0), 3).canvas.unwrap().step, 1);
    assert_eq!(b.view(Some(1), 3).canvas.unwrap().step, 2);
    b.apply(None, Action::Redo, 4).unwrap();
    assert_eq!(b.view(Some(0), 5).canvas.unwrap().step, 2);
    b.apply(None, Action::Undo, 6).unwrap();
    draw(&mut b, 0, Tool::Step, false, 7);
    assert_eq!(b.view(Some(0), 8).canvas.unwrap().marks[0].step, 1);
}

#[test]
fn manual_history_keeps_pins_and_resets_step_numbers_after_clear() {
    let mut b = board(false);
    draw(&mut b, 1, Tool::Step, true, 0);
    draw(&mut b, 1, Tool::Step, false, 1);
    b.apply(None, Action::Undo, 2).unwrap();
    assert_eq!(b.view(Some(1), 3).canvas.unwrap().marks.len(), 1);
    b.apply(None, Action::Redo, 4).unwrap();
    let c = b.view(Some(1), 5).canvas.unwrap();
    assert_eq!(c.marks[1].step, 2);
    b.manual(None, false, 6);
    assert_eq!(b.due(6).unwrap().screen, 1);
    b.complete(1, true, 7);
    let c = b.view(Some(1), 8).canvas.unwrap();
    assert_eq!(c.marks.len(), 1);
    assert!(c.marks[0].pinned);
    b.apply(None, Action::Clear, 9).unwrap();
    assert_eq!(b.view(Some(1), 10).canvas.unwrap().step, 1);
}

#[test]
fn auto_clicks_use_the_region_and_never_capture_a_partial_stroke() {
    let mut b = board(true);
    draw(&mut b, 1, Tool::Region, false, 0);
    assert!(b.click(Point::new(30, 40), 1));
    assert!(b.due(350).is_none());
    let shot = b.due(351).unwrap();
    assert_eq!(shot.bounds, Rect::new(-1050, 80, 60, 45));
    b.complete(1, true, 352);
    b.apply(None, Action::Delay { seconds: 2 }, 400).unwrap();
    draw(&mut b, 1, Tool::Box, false, 500);
    assert!(!b.click(Point::new(200, 200), 600));
    b.apply(Some(1), Action::Begin, 2400).unwrap();
    assert!(b.due(4000).is_none());
    draw(&mut b, 1, Tool::Arrow, true, 4100);
    assert!(b.due(6099).is_none());
    assert!(b.due(6100).is_some());
    b.complete(1, false, 6200);
    assert!(b.due(7699).is_none());
    assert_eq!(b.view(Some(1), 7699).canvas.unwrap().marks.len(), 2);
    b.due(7700);
    assert_eq!(b.view(Some(1), 7701).canvas.unwrap().marks.len(), 1);
}

#[test]
fn drawings_on_separate_displays_are_not_merged_and_escape_cancels_delay() {
    let mut b = board(true);
    b.apply(None, Action::Delay { seconds: 3 }, 0).unwrap();
    draw(&mut b, 0, Tool::Pen, false, 1);
    draw(&mut b, 1, Tool::Pen, false, 2);
    assert_eq!(b.due(2).unwrap().screen, 0);
    b.complete(0, true, 3);
    assert!(!b.has_ink(0) && b.has_ink(1));
    assert_eq!(b.deadline(), Some(3003));
    b.apply(None, Action::Drop, 50).unwrap();
    assert!(b.due(3003).is_none());
    assert!(!b.has_ink(1));
}

#[test]
fn snap_waits_for_the_editor_and_preserves_the_manual_deadline() {
    let mut b = board(false);
    b.apply(None, Action::Tool { tool: Tool::Text }, 0).unwrap();
    b.apply(Some(1), Action::Begin, 5).unwrap();
    b.manual(None, false, 3005);
    assert!(b.view(Some(1), 6).finish_text && !b.view(Some(0), 6).finish_text);
    assert!(b.deadline().is_none());
    draw(&mut b, 1, Tool::Text, false, 10);
    assert_eq!(b.tool, None);
    assert!(b.due(3004).is_none());
    let shot = b.due(3005).unwrap();
    assert_eq!(shot.screen, 1);
    assert_eq!(b.view(Some(1), 3005).canvas.unwrap().marks[0].text, "demo");
}

#[test]
fn pixel_redactions_use_qt_scaling_and_never_touch_neighboring_pixels() {
    use ow_core::settings::SnapRedactStyle::{Blur, Pixelate};
    use ow_walkthrough::snap::{Annotation, paint_annotations};
    let mut source = RgbaImage::new_solid(192, 144, REDACTION_COLOR);
    for y in 0..144 {
        for x in 0..192 {
            let blue = if (x / 3 + y / 7) % 2 == 0 { 0 } else { 255 };
            source.set_pixel(x, y, Color::rgb(x as u8, (y * 3) as u8, blue));
        }
    }
    // Samples from Qt _pixelate_patch and _blur_patch on this exact pattern,
    // src=QRect(24,18,126,84), devicePixelRatio=1.5. Qt rounds down at
    // intermediate resizes, so allow a small per-channel rounding difference.
    let offsets = [
        (0, 0),
        (8, 4),
        (20, 5),
        (28, 33),
        (32, 42),
        (67, 52),
        (94, 61),
        (125, 83),
    ];
    for (style, reference) in [
        (
            Pixelate,
            [
                [33, 83, 128],
                [33, 83, 128],
                [33, 83, 128],
                [54, 146, 128],
                [54, 209, 126],
                [96, 209, 126],
                [117, 209, 128],
                [138, 77, 128],
            ],
        ),
        (
            Blur,
            [
                [22, 52, 127],
                [30, 64, 127],
                [42, 67, 127],
                [50, 151, 127],
                [54, 178, 127],
                [88, 196, 127],
                [116, 150, 127],
                [147, 69, 127],
            ],
        ),
    ] {
        let mut image = source.clone();
        let annotation = Annotation::Redact {
            start: PointF::new(98.6, 66.7),
            end: PointF::new(17.25, 13.25),
            style,
        };
        paint_annotations(&mut image, &[annotation], 1.5, PointF::new(0., 0.));
        let image = RgbaImage::from_png_bytes(&image.to_png_bytes().unwrap()).unwrap();
        for ((x, y), expected) in offsets.into_iter().zip(reference) {
            let p = image.get_pixel(x + 24, y + 18).unwrap();
            assert!(
                [p.r, p.g, p.b]
                    .into_iter()
                    .zip(expected)
                    .all(|(c, e)| c.abs_diff(e) <= 4),
                "{style:?} at ({x},{y}) gave {p:?}, expected {expected:?}"
            );
        }
        for y in 0..144 {
            for x in 0..192 {
                let pixel = image.get_pixel(x, y);
                if (24..150).contains(&x) && (18..102).contains(&y) {
                    assert_ne!(pixel, source.get_pixel(x, y));
                    assert_eq!(pixel.unwrap().a, 255);
                } else {
                    assert_eq!(pixel, source.get_pixel(x, y));
                }
            }
        }
    }
}

#[test]
fn redaction_style_is_per_mark_and_survives_undo_and_redo() {
    use ow_core::settings::SnapRedactStyle::{Blackout, Blur, Pixelate};
    let mut b = board(false);
    assert_eq!(b.view(None, 0).redact_style, Blackout);
    for (i, style) in [Blackout, Blur, Pixelate].into_iter().enumerate() {
        b.apply(None, Action::RedactStyle { style }, i as u64)
            .unwrap();
        draw(&mut b, 0, Tool::Redact, true, i as u64);
    }
    b.apply(None, Action::Undo, 5).unwrap();
    b.apply(None, Action::RedactStyle { style: Blur }, 6)
        .unwrap();
    b.apply(None, Action::Redo, 7).unwrap();
    let c = b.view(Some(0), 8).canvas.unwrap();
    assert_eq!(
        c.marks.iter().map(|m| m.redact_style).collect::<Vec<_>>(),
        [Blackout, Blur, Pixelate]
    );
}

#[test]
fn display_removal_retains_other_marks_and_discards_stale_crops_and_timers() {
    let mut b = board(false);
    draw(&mut b, 0, Tool::Region, false, 0);
    draw(&mut b, 0, Tool::Text, true, 1);
    draw(&mut b, 1, Tool::Step, true, 2);
    draw(&mut b, 1, Tool::Arrow, false, 3);
    b.apply(None, Action::Undo, 4).unwrap();
    let mut desk = b.displays[1].clone();
    assert!(!b.update_displays(vec![desk.clone(), b.displays[0].clone()], 5));
    assert_eq!(b.displays[0].name, "Laptop");
    b.manual(None, false, 3010);
    assert!(b.update_displays(vec![desk.clone()], 10));
    assert!(b.region.is_none());
    assert!(b.due(5000).is_none());
    b.apply(None, Action::Redo, 5010).unwrap();
    let c = b.view(Some(0), 5010).canvas.unwrap();
    assert_eq!(c.marks.len(), 2);
    assert_eq!(c.marks[0].tool, Tool::Step);
    assert_eq!(c.marks[1].tool, Tool::Arrow);
    assert_eq!(c.step, 2);
    draw(&mut b, 0, Tool::Region, false, 5011);
    desk.scale = 1.25;
    assert!(b.update_displays(vec![desk], 5012));
    assert!(b.tool.is_none() && b.region.is_none() && b.last_region.is_none());
    assert!(b.has_ink(0));
}

#[test]
fn auto_hold_pauses_clicks_auto_drop_clears_tool_and_repeat_area_reuses_region() {
    let mut b = board(true);
    draw(&mut b, 0, Tool::Arrow, false, 10);
    assert_eq!(b.tool, Some(Tool::Arrow));
    let shot = b.due(10).unwrap();
    assert_eq!(shot.screen, 0);
    b.complete(0, true, 12);
    // Auto Mode returns pointer control to the user's app after capture lands.
    assert_eq!(b.tool, None);

    // Holding Auto cancels a pending click shot and ignores subsequent clicks.
    assert!(b.click(Point::new(100, 100), 20));
    assert!(b.deadline().is_some());
    b.set_auto_held(true);
    assert!(b.deadline().is_none());
    assert!(!b.click(Point::new(120, 120), 30));
    b.set_auto_held(false);
    assert!(b.click(Point::new(120, 120), 40));
    assert!(b.due(400).is_some());
    b.complete(0, true, 405);

    // Repeat area works even after ClearRegion and restores the validated bounds.
    draw(&mut b, 0, Tool::Region, false, 500);
    let expected = b.region.unwrap();
    b.apply(None, Action::ClearRegion, 510).unwrap();
    assert!(b.region.is_none());
    assert_eq!(b.repeatable_region(), Some(expected));
    assert!(b.repeat_last_region(520));
    let repeated = b.due(520).unwrap();
    assert_eq!(repeated.bounds, expected.1);
}
