//! Tests for Snap multi-monitor/region geometry, pointed-window hit-testing,
//! annotation vector objects, undo/redo history, and PNG raster compositing.

use ow_walkthrough::{
    Annotation, AnnotationStack, Color, Grab, MonitorInfo, Point, PointF, REDACTION_COLOR, Rect,
    RectF, RgbaImage, SWATCHES, Size, SnapTool, WindowInfo, annotation_bounds, badge_rect,
    composite_annotations, crop_and_composite, device_rect, extend_draft, grab_at, ink_for,
    logical_frame, meaningful, monitor_at, new_draft, place_toolbar, resized, snap_point, span,
    virtual_bounds, window_targets, window_under_pointer,
};

#[test]
fn multi_monitor_and_selection_geometry() {
    let m1 = MonitorInfo {
        id: "m1".into(),
        name: "Left".into(),
        bounds: Rect::new(0, 0, 1920, 1080),
        device_pixel_ratio: 1.25,
        primary: true,
    };
    let m2 = MonitorInfo {
        id: "m2".into(),
        name: "Right".into(),
        bounds: Rect::new(1920, 0, 2560, 1440),
        device_pixel_ratio: 1.5,
        primary: false,
    };
    let monitors = vec![m1.clone(), m2.clone()];

    assert_eq!(
        monitor_at(&monitors, Point::new(100, 100)).unwrap().id,
        "m1"
    );
    assert_eq!(
        monitor_at(&monitors, Point::new(2000, 500)).unwrap().id,
        "m2"
    );
    assert_eq!(
        virtual_bounds(&monitors),
        Rect::new(0, 0, 1920 + 2560, 1440)
    );

    // Reverse drag produces normalized positive dimensions
    assert_eq!(
        span(Point::new(300, 200), Point::new(100, 50)),
        Rect::new(100, 50, 200, 150)
    );

    // Fractional DPI rounds outward so no pixels inside selection are shaved off
    let dev = device_rect(Rect::new(1, 1, 10, 10), 1.25, Rect::new(0, 0, 1000, 1000));
    assert_eq!(dev, Rect::new(1, 1, 13, 13)); // floor(1.25)=1, ceil(13.75)=14 -> 13px

    // Physical-to-logical frame conversion with banker's rounding
    assert_eq!(
        logical_frame(150, 300, 450, 600, Point::new(0, 0), 1.5),
        Rect::new(100, 200, 200, 200)
    );

    // Edge snapping favors corner over single edge
    let target = Rect::new(100, 100, 200, 150);
    let snapped = snap_point(PointF::new(106.0, 104.0), &[target]);
    assert_eq!(snapped, PointF::new(100.0, 100.0));

    // Grabbing corners, edges, and flipping via resized()
    let sel = Rect::new(100, 100, 200, 120);
    assert_eq!(grab_at(sel, Point::new(100, 100)), Some(Grab::new(-1, -1)));
    assert_eq!(grab_at(sel, Point::new(300, 160)), Some(Grab::new(1, 0)));
    assert_eq!(grab_at(sel, Point::new(200, 160)), None); // interior
    let flipped = resized(sel, Grab::new(1, 0), Point::new(50, 160));
    assert_eq!(flipped, Rect::new(50, 100, 50, 120));

    // Toolbar placement: below, flipped above when near bottom, inside when full-height
    let screen = Rect::new(0, 0, 1000, 600);
    let tb = Size::new(200, 40);
    let below = place_toolbar(tb, Rect::new(100, 100, 300, 200), screen, 10, 8);
    assert_eq!(below.y, 310);
    let above = place_toolbar(tb, Rect::new(100, 400, 300, 180), screen, 10, 8);
    assert_eq!(above.y, 350);
    let inside = place_toolbar(tb, Rect::new(0, 0, 1000, 600), screen, 10, 8);
    assert_eq!(inside.y, 550);

    // Size badge sits above selection, or inside when near top edge
    assert_eq!(
        badge_rect(Size::new(70, 20), Rect::new(100, 50, 200, 100), screen, 6),
        Rect::new(100, 24, 70, 20)
    );
    assert_eq!(
        badge_rect(Size::new(70, 20), Rect::new(100, 10, 200, 100), screen, 6),
        Rect::new(100, 16, 70, 20)
    );
}

#[test]
fn pointed_window_hit_testing_and_occlusion_culling() {
    let screen = Rect::new(0, 0, 1920, 1080);
    let monitors = vec![MonitorInfo {
        id: "m1".into(),
        name: "Primary".into(),
        bounds: screen,
        device_pixel_ratio: 1.0,
        primary: true,
    }];

    let windows = vec![
        // OpenWhisper's own floating toolbar — always excluded
        WindowInfo {
            id: 1,
            title: "OpenWhisper".into(),
            frame: Rect::new(50, 50, 100, 100),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: true,
        },
        // Front browser window
        WindowInfo {
            id: 2,
            title: "Browser".into(),
            frame: Rect::new(100, 100, 600, 400),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
        // Fully occluded behind Browser -> dropped from window_targets
        WindowInfo {
            id: 3,
            title: "Hidden".into(),
            frame: Rect::new(150, 150, 200, 200),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
        // Partially visible editor extending past Browser
        WindowInfo {
            id: 4,
            title: "Editor".into(),
            frame: Rect::new(500, 200, 700, 500),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
        // Tiny tooltip < 24px -> dropped from window_targets
        WindowInfo {
            id: 5,
            title: "Tiny".into(),
            frame: Rect::new(1500, 50, 16, 16),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
        // Cloaked UWP window -> ignored
        WindowInfo {
            id: 6,
            title: "Cloaked".into(),
            frame: Rect::new(1200, 100, 400, 400),
            visible: true,
            minimized: false,
            cloaked: true,
            is_own_window: false,
        },
    ];

    // Pointer inside Browser finds Browser
    assert_eq!(
        window_under_pointer(&monitors, &windows, Point::new(200, 200), false),
        Some(Rect::new(100, 100, 600, 400))
    );
    // Pointer over OpenWhisper's own window with prefer_foreground=true falls back to Browser
    assert_eq!(
        window_under_pointer(&monitors, &windows, Point::new(60, 60), true),
        Some(Rect::new(100, 100, 600, 400))
    );
    // Pointer over exposed region of Editor finds Editor
    assert_eq!(
        window_under_pointer(&monitors, &windows, Point::new(900, 400), false),
        Some(Rect::new(500, 200, 700, 500))
    );

    // Occlusion culling keeps Browser & Editor, drops OpenWhisper, Hidden, Tiny, and Cloaked
    let targets = window_targets(screen, &windows);
    assert_eq!(
        targets,
        vec![Rect::new(100, 100, 600, 400), Rect::new(500, 200, 700, 500)]
    );
}

#[test]
fn annotation_swatches_constraints_and_undo_redo_stack() {
    // Ink contrast: white on Coral, Blue, Green; dark #2A1A06 on Amber
    assert_eq!(ink_for(SWATCHES[0].color), Color::rgb(255, 255, 255)); // Coral
    assert_eq!(ink_for(SWATCHES[1].color), Color::rgb(0x2A, 0x1A, 0x06)); // Amber
    assert_eq!(ink_for(SWATCHES[2].color), Color::rgb(255, 255, 255)); // Blue
    assert_eq!(ink_for(SWATCHES[3].color), Color::rgb(255, 255, 255)); // Green

    // Shift-constrained box makes an exact square
    let mut box_draft = new_draft(
        SnapTool::Box,
        PointF::new(10.0, 10.0),
        SWATCHES[0].color,
        true,
    )
    .unwrap();
    extend_draft(
        &mut box_draft,
        PointF::new(60.0, 30.0),
        true,
        Some(RectF::new(0.0, 0.0, 200.0, 200.0)),
    );
    assert_eq!(
        box_draft,
        Annotation::rect_box(
            PointF::new(10.0, 10.0),
            PointF::new(60.0, 60.0),
            SWATCHES[0].color,
            true
        )
    );
    assert!(meaningful(&box_draft));

    // Tiny drag is not meaningful
    let tiny = Annotation::arrow(
        PointF::new(0.0, 0.0),
        PointF::new(2.0, 2.0),
        SWATCHES[0].color,
    );
    assert!(!meaningful(&tiny));

    // Undo / redo stack & step numbering
    let mut stack = AnnotationStack::new();
    assert_eq!(stack.next_step_number(), 1);
    assert!(!stack.can_undo());
    assert!(!stack.can_redo());

    stack.add(Annotation::step_number(
        PointF::new(30.0, 30.0),
        stack.next_step_number(),
        SWATCHES[0].color,
    ));
    assert_eq!(stack.next_step_number(), 2);
    stack.add(Annotation::step_number(
        PointF::new(80.0, 30.0),
        stack.next_step_number(),
        SWATCHES[2].color,
    ));
    assert_eq!(stack.next_step_number(), 3);

    // Undoing step 2 gives number 2 back
    let undone = stack.undo().unwrap();
    assert!(matches!(undone, Annotation::StepNumber { number: 2, .. }));
    assert_eq!(stack.next_step_number(), 2);
    assert!(stack.can_redo());

    // Redo restores step 2
    stack.redo().unwrap();
    assert_eq!(stack.next_step_number(), 3);
    assert!(!stack.can_redo());

    // Undo then adding a new mark forgets the redo branch
    stack.undo();
    stack.add(Annotation::text_label(
        PointF::new(10.0, 80.0),
        "Click here",
        SWATCHES[3].color,
    ));
    assert!(!stack.can_redo());
    assert_eq!(stack.len(), 2);
    assert!(annotation_bounds(&stack.items()[1]).width > 20.0);
}

#[test]
fn arrows_in_both_directions_bow_upward_at_display_scale() {
    let background = Color::rgb(20, 30, 40);
    let base = RgbaImage::new_solid(720, 180, background);
    let ink = SWATCHES[0].color;
    for (start, end) in [(20.0, 340.0), (340.0, 20.0)] {
        let arrow = Annotation::arrow(PointF::new(start, 50.0), PointF::new(end, 50.0), ink);
        let painted = composite_annotations(&base, &[arrow], 2.0, PointF::new(0.0, 0.0));
        assert_eq!(painted.get_pixel(360, 74), Some(ink));
        assert_eq!(painted.get_pixel(360, 126), Some(background));
    }
}

#[test]
fn png_compositing_draws_all_annotations_clips_and_round_trips() {
    // Build a 160x120 checkerboard image so blur and redaction effects are clearly verifiable
    let mut base = RgbaImage::new_solid(160, 120, Color::rgb(255, 255, 255));
    for y in 0..120 {
        for x in 0..160 {
            if (x / 2 + y / 2) % 2 == 0 {
                base.set_pixel(x, y, Color::rgb(200, 220, 240));
            } else {
                base.set_pixel(x, y, Color::rgb(250, 250, 250));
            }
        }
    }

    let annotations = vec![
        Annotation::arrow(
            PointF::new(10.0, 10.0),
            PointF::new(70.0, 30.0),
            SWATCHES[0].color,
        ),
        Annotation::rect_box(
            PointF::new(15.0, 45.0),
            PointF::new(65.0, 85.0),
            SWATCHES[2].color,
            true,
        ),
        Annotation::step_number(PointF::new(110.0, 25.0), 1, SWATCHES[0].color),
        Annotation::text_label(PointF::new(80.0, 55.0), "OK", SWATCHES[3].color),
        Annotation::freehand_pen(
            vec![
                PointF::new(5.0, 100.0),
                PointF::new(25.0, 105.0),
                PointF::new(45.0, 98.0),
            ],
            SWATCHES[1].color,
        ),
        Annotation::highlight(
            vec![PointF::new(10.0, 112.0), PointF::new(60.0, 112.0)],
            SWATCHES[1].color,
        ),
        Annotation::redact(PointF::new(120.0, 80.0), PointF::new(150.0, 110.0)),
        Annotation::blur(PointF::new(80.0, 85.0), PointF::new(110.0, 115.0)),
    ];

    let composited = composite_annotations(&base, &annotations, 1.0, PointF::new(0.0, 0.0));
    assert_eq!((composited.width, composited.height), (160, 120));

    // Redaction overwrites every covered pixel with exact #181A20
    assert_eq!(composited.get_pixel(135, 95), Some(REDACTION_COLOR));
    assert_eq!(composited.get_pixel(125, 85), Some(REDACTION_COLOR));

    // Blur replaces checkerboard pixels inside a block with identical averaged RGB
    let b0 = composited.get_pixel(81, 86).unwrap();
    let b1 = composited.get_pixel(83, 86).unwrap();
    assert_eq!(b0, b1);
    assert_ne!(b0, Color::rgb(200, 220, 240));
    assert_ne!(b0, Color::rgb(250, 250, 250));

    // Step badge center has coral fill or white digit ink (no longer background)
    let badge_px = composited.get_pixel(110, 25).unwrap();
    assert!(badge_px == SWATCHES[0].color || badge_px == Color::rgb(255, 255, 255));

    // PNG encode/decode lossless round-trip
    let png_bytes = composited.to_png_bytes().unwrap();
    assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    let decoded = RgbaImage::from_png_bytes(&png_bytes).unwrap();
    assert_eq!(decoded, composited);

    // crop_and_composite clips marks outside selection cleanly
    let cropped = crop_and_composite(&base, Rect::new(115, 75, 40, 40), 1.0, &annotations);
    assert_eq!((cropped.width, cropped.height), (40, 40));
    // (135, 95) in screen coords -> (20, 20) in crop coords -> redacted!
    assert_eq!(cropped.get_pixel(20, 20), Some(REDACTION_COLOR));
}

#[test]
fn live_preview_bounds_both_orientations_and_preserves_the_source() {
    let color = Color::rgb(60, 100, 200);
    for (w, h, expected) in [
        (1920, 1080, (540, 304)),
        (600, 1200, (270, 540)),
        (1, 800, (1, 540)),
    ] {
        let original = RgbaImage::new_solid(w, h, color);
        let small =
            RgbaImage::from_png_bytes(&original.walkthrough_thumbnail().unwrap().unwrap()).unwrap();
        assert_eq!((small.width, small.height), expected);
        assert_eq!(
            small.get_pixel(small.width - 1, small.height - 1),
            Some(color)
        );
        assert_eq!((original.width, original.height), (w, h));
        assert!(small.walkthrough_thumbnail().unwrap().is_none());
    }
}
