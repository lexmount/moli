use super::*;

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];
const ACCENT: [u8; 3] = [0, 117, 255];
const ACCENT_EDGE: [u8; 3] = [59, 117, 186];
const EMPTY: [u8; 3] = [239; 3];
const EMPTY_EDGE: [u8; 3] = [178; 3];

const SIDE: usize = 200;
const CONTROL_START: usize = 10;

fn control_page(markup: &str) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://gauge-controls.test/",
        &format!(
            "<!doctype html><style>
             input, meter, progress {{ position:absolute; left:10px; top:10px; margin:0 }}
             </style><body style='margin:0'>{markup}"
        ),
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm
}

/// Compares pixels that are counted from the corner of the control.
#[track_caller]
fn assert_pixels(
    vm: &mut StandaloneScriptVmHarness,
    expected: &[((usize, usize), [u8; 3])],
    context: &str,
) {
    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(
            SIDE as u32,
            SIDE as u32,
            1.0,
        ))
        .unwrap()
        .unwrap();
    let pixels = moli_paint::raster_snapshot(&snapshot).unwrap().rgba;

    for &((x, y), color) in expected {
        let offset = ((y + CONTROL_START) * SIDE + x + CONTROL_START) * 4;
        let actual = &pixels[offset..offset + 3];
        let is_near = actual
            .iter()
            .zip(color)
            .all(|(actual, expected)| actual.abs_diff(expected) <= 2);
        assert!(
            is_near,
            "{actual:?}, not {color:?} at {:?}: {context}",
            (x, y)
        );
    }
}

#[track_caller]
fn assert_control(markup: &str, expected: &[((usize, usize), [u8; 3])]) {
    assert_pixels(&mut control_page(markup), expected, markup);
}

#[test]
fn a_slider_shows_its_value() {
    assert_control(
        "<input type=range>",
        &[
            ((20, 1), WHITE),
            ((20, 4), ACCENT_EDGE),
            ((20, 8), ACCENT),
            ((65, 2), ACCENT),
            ((100, 4), EMPTY_EDGE),
            ((100, 8), EMPTY),
        ],
    );
    assert_control(
        "<input type=range min=0 max=10 value=10>",
        &[((100, 8), ACCENT), ((121, 2), ACCENT)],
    );
    assert_control(
        "<input type=range min=20 max=10 value=15>",
        &[((8, 2), ACCENT), ((30, 8), EMPTY)],
    );
    assert_control(
        "<input type=range value=25 dir=rtl>",
        &[((30, 8), EMPTY), ((92, 2), ACCENT), ((115, 8), ACCENT)],
    );
    assert_control(
        "<input type=range value=0 style='width:16px;height:129px;writing-mode:vertical-lr'>",
        &[((2, 8), ACCENT), ((8, 30), EMPTY)],
    );
}

#[test]
fn a_slider_shows_its_state_and_accent() {
    for disabled in [
        "<input type=range disabled>",
        "<fieldset disabled style='border:0'><input type=range style='accent-color:red'></fieldset>",
    ] {
        assert_control(
            disabled,
            &[
                ((20, 8), [203; 3]),
                ((65, 2), [203; 3]),
                ((100, 8), [250; 3]),
            ],
        );
    }
    assert_control(
        "<input type=range style='accent-color:red'>",
        &[((20, 8), RED), ((65, 2), RED), ((100, 8), EMPTY)],
    );
    // The thumb keeps the look of the theme.
    assert_control(
        "<input type=range value=0 style='appearance:none'>",
        &[((8, 2), ACCENT), ((30, 8), WHITE)],
    );
}

#[test]
fn a_progress_bar_shows_its_value() {
    assert_control(
        "<progress value=.5></progress>",
        &[
            ((20, 1), WHITE),
            ((20, 4), ACCENT_EDGE),
            ((20, 8), ACCENT),
            ((100, 4), EMPTY_EDGE),
            ((100, 8), EMPTY),
        ],
    );
    assert_control(
        "<progress value=.25 dir=rtl></progress>",
        &[((100, 8), EMPTY), ((140, 8), ACCENT)],
    );
    assert_control("<progress></progress>", &[((60, 8), EMPTY)]);
    // A background or border takes the look of the theme away.
    assert_control(
        "<progress value=.5 style='border:0'></progress>",
        &[
            ((20, 1), [0, 128, 0]),
            ((79, 14), [0, 128, 0]),
            ((81, 1), [128; 3]),
            ((158, 14), [128; 3]),
        ],
    );
}

#[test]
fn a_meter_shows_how_good_its_value_is() {
    const LIMITS: &str = "min=0 max=100 low=30 high=60 optimum=80";

    for (value, color) in [(80, [16, 124, 16]), (50, [255, 185, 0]), (20, [216, 59, 1])] {
        assert_control(
            &format!("<meter {LIMITS} value={value}></meter>"),
            &[
                ((8, 1), WHITE),
                ((8, 4), [203; 3]),
                ((8, 8), color),
                ((74, 8), EMPTY),
            ],
        );
    }
}

#[test]
fn a_script_moves_the_value() {
    let mut vm = control_page("<input id=slider type=range value=0>");
    assert_pixels(&mut vm, &[((8, 2), ACCENT), ((90, 8), EMPTY)], "start");

    vm.eval("slider.value = 100").unwrap();
    assert_pixels(&mut vm, &[((8, 2), WHITE), ((90, 8), ACCENT)], "value");

    vm.eval("slider.max = 200; slider.min = 100").unwrap();
    assert_pixels(&mut vm, &[((8, 2), ACCENT), ((90, 8), EMPTY)], "limits");

    let mut vm = control_page("<progress id=bar value=.2></progress>");
    assert_pixels(&mut vm, &[((90, 8), EMPTY)], "progress start");

    vm.eval("bar.value = .9").unwrap();
    assert_pixels(&mut vm, &[((90, 8), ACCENT)], "progress value");
}
