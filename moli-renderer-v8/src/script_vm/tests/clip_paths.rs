use super::*;

const LIME: [u8; 4] = [0, 255, 0, 255];

/// Checks that the lime element with the ID `box` is painted and hit at the
/// `visible` points and neither painted nor hit at the `hidden` points.
#[track_caller]
fn assert_clipped(markup: &str, visible: &[(usize, usize)], hidden: &[(usize, usize)]) {
    let width = 400;
    let mut vm = new_rendered_test_vm(
        "https://clip-paths.test/",
        &format!("<!doctype html><body style='margin:0'>{markup}"),
    );
    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(width as u32, 200, 1.0))
        .unwrap()
        .unwrap();
    let pixels = moli_paint::raster_snapshot(&snapshot).unwrap().rgba;

    let points = visible.iter().map(|point| (point, true));
    for (&(x, y), is_visible) in points.chain(hidden.iter().map(|point| (point, false))) {
        let offset = (y * width + x) * 4;
        assert_eq!(
            pixels[offset..offset + 4] == LIME,
            is_visible,
            "paint at {x}, {y}: {markup}"
        );

        let hit = vm
            .eval(&format!(
                "document.elementFromPoint({x} + 0.5, {y} + 0.5)?.id === 'box'"
            ))
            .unwrap();
        assert_eq!(hit, is_visible.to_string(), "hit at {x}, {y}: {markup}");
    }
}

/// A box of 200 by 100 pixels that its content fills.
#[track_caller]
fn assert_box_clipped(style: &str, visible: &[(usize, usize)], hidden: &[(usize, usize)]) {
    let markup = format!(
        "<div style='box-sizing:border-box;width:200px;height:100px;{style}'>
         <div id=box style='width:100%;height:100%;background:lime'></div></div>"
    );
    assert_clipped(&markup, visible, hidden);
}

#[test]
fn insets_that_meet_hide_the_box() {
    assert_box_clipped("clip-path:inset(50%)", &[], &[(100, 50)]);
    assert_box_clipped("clip-path:inset(0 100% 0 0)", &[], &[(2, 50), (100, 50)]);
    assert_box_clipped("clip-path:inset(0 60%)", &[], &[(90, 50), (110, 50)]);
}

/// Hit testing still takes the whole rectangle of a rounded inset.
#[test]
fn an_inset_paints_rounded_corners() {
    let mut vm = new_rendered_test_vm(
        "https://clip-paths.test/",
        "<!doctype html><body style='margin:0'><div style='width:200px;height:100px;
         background:lime;clip-path:inset(10px round 30px)'></div>",
    );
    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(200, 100, 1.0))
        .unwrap()
        .unwrap();
    let pixels = moli_paint::raster_snapshot(&snapshot).unwrap().rgba;

    for (x, y, is_visible) in [
        (100, 50, true),
        (40, 12, true),
        (12, 40, true),
        (100, 5, false),
        (12, 12, false),
        (187, 87, false),
    ] {
        let offset = (y * 200 + x) * 4;
        assert_eq!(
            pixels[offset..offset + 4] == LIME,
            is_visible,
            "paint at {x}, {y}"
        );
    }
}

#[test]
fn circles_and_ellipses_use_the_size_of_the_box() {
    // The basis of the percentage is hypot(200, 100) / sqrt(2) = 158.1.
    assert_box_clipped(
        "clip-path:circle(50%)",
        &[(25, 50), (174, 50), (100, 2)],
        &[(15, 50), (184, 50)],
    );
    assert_box_clipped("clip-path:circle()", &[(55, 50)], &[(45, 50), (155, 50)]);
    assert_box_clipped("clip-path:ellipse()", &[(5, 50), (100, 3)], &[(10, 10)]);
    assert_box_clipped(
        "clip-path:circle(farthest-side at 0 0)",
        &[(190, 5)],
        &[(195, 95)],
    );
    assert_box_clipped(
        "clip-path:ellipse(farthest-side 20px at -40px 50px)",
        &[(150, 50)],
        &[(150, 80)],
    );
}

#[test]
fn arcs_turn_in_the_given_direction() {
    let (above, below) = ([(100, 10)], [(100, 90)]);
    for (shape, visible, hidden) in [
        (r#"path("M50 50A50 50 0 0 1 150 50Z")"#, &above, &below),
        (r#"path("M50 50A50 50 0 0 0 150 50Z")"#, &below, &above),
    ] {
        assert_box_clipped(&format!("clip-path:{shape}"), visible, hidden);
    }
}

#[test]
fn a_clip_path_reaches_positioned_descendants() {
    for position in ["absolute", "fixed"] {
        let markup = format!(
            "<div style='width:200px;height:100px;clip-path:inset(0)'>
             <div id=box style='position:{position};left:20px;top:20px;width:300px;height:50px;
                 background:lime'></div></div>"
        );
        assert_clipped(&markup, &[(100, 40)], &[(250, 40)]);
    }
}

#[test]
fn a_clip_path_follows_the_transform_of_its_box() {
    assert_box_clipped(
        "clip-path:inset(0 50% 0 0);transform:translateX(100px)",
        &[(150, 50)],
        &[(50, 50), (250, 50)],
    );
}

#[test]
fn a_clipped_svg_root_and_an_inline_element_keep_their_visible_content() {
    assert_clipped(
        "<svg width=200 height=100 style='display:block;clip-path:inset(0 50% 0 0)'>
         <rect id=box width=200 height=100 fill=lime /></svg>",
        &[(95, 50)],
        &[(105, 50)],
    );
    assert_clipped(
        "<span style='clip-path:inset(0)'><i id=box style='display:inline-block;
         width:50px;height:50px;background:lime'></i></span>",
        &[(25, 25)],
        &[],
    );
}

#[test]
fn realtime_hits_follow_a_changed_clip_path_and_box() {
    let mut vm = new_parsed_test_vm(
        "https://clip-paths.test/",
        "<!doctype html><style>body { margin:0 } #menu { width:200px; height:100px }</style>
         <div id=menu><button id=item style='width:100%;height:100%'></button></div>",
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);

    for (declarations, is_hit) in [
        ("", true),
        ("clip-path:inset(0 0 100% 0)", false),
        ("clip-path:inset(0 0 0 0)", true),
        ("clip-path:inset(0 0 60% 0)", false),
        ("clip-path:inset(0 0 60% 0);height:200px", true),
        ("", true),
    ] {
        vm.eval(&format!("menu.style.cssText = '{declarations}'"))
            .unwrap();

        assert_eq!(
            vm.eval("document.elementFromPoint(100, 70) === item")
                .unwrap(),
            is_hit.to_string(),
            "{declarations}"
        );
    }
}
