use super::*;
use crate::ResolvedLayoutStyle;
use taffy::WritingMode;

fn text_world(retained: bool) -> LayoutWorld<u8> {
    let text = "alpha beta gamma delta epsilon zeta eta theta";
    let mut fonts = parley::FontContext::new();
    let mut layouts = parley::LayoutContext::<crate::stylo_to_parley::TextBrush>::new();
    let mut builder = layouts.style_run_builder(&mut fonts, text, 1.0, true);
    let style = builder.push_style(parley::TextStyle::default());
    builder.push_style_run(style, ..);
    let mut inline = empty_inline_context(LayoutBoxId::from_index(0));
    inline.text = text.to_owned();
    inline.measurement_layout = Some(builder.build(text).into());
    let mut style = ResolvedLayoutStyle::from_stylo(
        style::properties::ComputedValues::initial_values_with_font_override(
            style::properties::style_structs::Font::initial_values(),
        ),
    );
    style.force_layout_display(crate::LayoutDisplay::Block);
    let layout_box = LayoutWorld::new_box(
        Some(0),
        None,
        None,
        "text".to_owned(),
        None,
        None,
        None,
        LayoutBoxKind::PrincipalBlock,
        style,
        None,
    );
    let mut world = LayoutWorld::new(layout_box, false);
    world.boxes[0].inline_layout = Some(Box::new(inline));
    if retained {
        world.inline_numeric_reuse = Some(Box::new(crate::inline::InlineNumericReuse::new()));
    }
    world
}

fn inputs() -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::InherentSize,
        sizing_purpose: SizingPurpose::Layout,
        axis: taffy::RequestedAxis::Both,
        known_dimensions: Size {
            width: Some(60.0),
            height: Some(20.0),
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: Some(240.0),
            height: None,
        },
        percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
        parent_writing_mode: WritingMode::HorizontalTb,
        available_space: Size {
            width: AvailableSpace::Definite(60.0),
            height: AvailableSpace::MaxContent,
        },
        block_auto_behavior: AutoSizeBehavior::FitContent,
        vertical_margins_are_collapsible: taffy::Line::FALSE,
    }
}

fn measure(world: &mut LayoutWorld<u8>, inputs: LayoutInput, baselines: bool) -> LayoutOutput {
    world.measure_baselines = baselines;
    let output = world.compute_inline_formatting_context(world.root(), inputs, None, None);
    world.measure_baselines = false;
    output
}

#[test]
fn button_size_probe_does_not_hide_its_baselines() {
    let mut world = text_world(false);
    let root = world.root();
    let button = &mut world.boxes[root];
    button.inline_formatting_context = true;
    button.style.mark_intrinsic_form_control_container();

    let size_only = world.compute_child_layout(root.to_taffy(), inputs());
    assert!(size_only.baselines.first.is_none());
    let complete = world.measure_complete_layout(root.to_taffy(), inputs(), None);
    assert_eq!(complete.size, size_only.size);
    assert!(complete.baselines.first.is_some());
    assert!(complete.baselines.last.is_some());
}

#[test]
fn nested_flex_baseline_measurement_reuses_intrinsic_sizes() {
    let measure = |depth| {
        let make_box = |kind, display, style| {
            LayoutWorld::<u8>::new_box(
                None,
                None,
                None,
                "nested-flex".to_owned(),
                None,
                None,
                None,
                kind,
                ResolvedLayoutStyle::synthetic(display, style, crate::PaintColor::TRANSPARENT),
                None,
            )
        };
        let flex_style = || Style {
            display: Display::Flex,
            ..Style::default()
        };
        let mut world = LayoutWorld::new(
            make_box(
                LayoutBoxKind::PrincipalInlineFlex,
                crate::LayoutDisplay::InlineFlex,
                flex_style(),
            ),
            false,
        );
        let root = world.root();
        let mut parent = root;
        for _ in 1..depth {
            let child = world.allocate(make_box(
                LayoutBoxKind::PrincipalFlex,
                crate::LayoutDisplay::Flex,
                flex_style(),
            ));
            world.boxes[parent].children.push(child);
            world.boxes[child].parent = Some(parent);
            parent = child;
        }
        let leaf = world.allocate(make_box(
            LayoutBoxKind::PrincipalBlock,
            crate::LayoutDisplay::Block,
            Style {
                display: Display::Block,
                size: Size {
                    width: taffy::Dimension::length(16.0),
                    height: taffy::Dimension::length(12.0),
                },
                ..Style::default()
            },
        ));
        world.boxes[parent].children.push(leaf);
        world.boxes[leaf].parent = Some(parent);
        let _prepared =
            prepare_world_layout(&mut world, crate::PaintViewport::new(240, 80, 1.0), false)
                .expect("prepare nested flex tree");
        let output = world.measure_complete_layout(
            root.to_taffy(),
            LayoutInput {
                known_dimensions: Size::NONE,
                ..inputs()
            },
            None,
        );
        assert_eq!(
            output.size,
            Size {
                width: 16.0,
                height: 12.0
            }
        );
        assert_eq!(output.baselines.first, Some(12.0));
        world.uncached_layout_calls
    };

    let shallow = measure(4);
    let deep = measure(8);
    assert!(
        deep <= 3 * shallow,
        "four levels required {shallow} uncached layouts, eight required {deep}"
    );
}

#[test]
fn baseline_aligned_nested_flex_reuses_complete_measurements() {
    let measure = |depth, auto_margin| {
        let make_box = |kind, display, style| {
            LayoutWorld::<u8>::new_box(
                None,
                None,
                None,
                "baseline-aligned-flex".to_owned(),
                None,
                None,
                None,
                kind,
                ResolvedLayoutStyle::synthetic(display, style, crate::PaintColor::TRANSPARENT),
                None,
            )
        };
        let flex_style = |remaining| Style {
            display: Display::Flex,
            align_items: taffy::AlignItems::BASELINE,
            size: Size {
                width: Dimension::length(32.0 + 16.0 * remaining as f32),
                height: Dimension::length(24.0),
            },
            flex_shrink: 0.0,
            margin: taffy::Rect {
                left: if auto_margin {
                    taffy::LengthPercentageAuto::auto()
                } else {
                    taffy::LengthPercentageAuto::length(0.0)
                },
                ..taffy::Rect::ZERO.map(taffy::LengthPercentageAuto::length)
            },
            ..Style::default()
        };
        let peer = || {
            make_box(
                LayoutBoxKind::PrincipalBlock,
                crate::LayoutDisplay::Block,
                Style {
                    display: Display::Block,
                    size: Size {
                        width: Dimension::length(8.0),
                        height: Dimension::length(12.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
            )
        };
        let mut world = LayoutWorld::new(
            make_box(
                LayoutBoxKind::PrincipalInlineFlex,
                crate::LayoutDisplay::InlineFlex,
                flex_style(depth),
            ),
            false,
        );
        let root = world.root();
        let mut parent = root;
        for remaining in (1..=depth).rev() {
            let child = world.allocate(if remaining > 1 {
                make_box(
                    LayoutBoxKind::PrincipalFlex,
                    crate::LayoutDisplay::Flex,
                    flex_style(remaining - 1),
                )
            } else {
                peer()
            });
            let peer_id = world.allocate(peer());
            world.boxes[parent].children.extend([child, peer_id]);
            world.boxes[child].parent = Some(parent);
            world.boxes[peer_id].parent = Some(parent);
            parent = child;
        }
        let _prepared =
            prepare_world_layout(&mut world, crate::PaintViewport::new(240, 80, 1.0), false)
                .expect("prepare baseline-aligned flex tree");
        let input = LayoutInput {
            known_dimensions: Size::NONE,
            ..inputs()
        };
        let measured = world.measure_complete_layout(root.to_taffy(), input, None);
        let work = world.uncached_layout_calls;
        let final_input = LayoutInput {
            run_mode: RunMode::PerformLayout,
            ..input
        };
        assert!(world.complete_measurements.is_none());
        assert!(world.cache_get(root.to_taffy(), &final_input).is_none());
        let final_output = world.compute_child_layout(root.to_taffy(), final_input);
        assert_eq!(measured.size, final_output.size);
        assert_eq!(measured.baselines, final_output.baselines);
        assert_eq!(measured.baselines.first, Some(12.0));
        work
    };

    for auto_margin in [false, true] {
        let shallow = measure(4, auto_margin);
        let deep = measure(10, auto_margin);
        assert!(
            deep <= 4 * shallow,
            "auto_margin={auto_margin}: four levels required {shallow} uncached layouts, ten required {deep}"
        );
    }
}

#[test]
fn nested_inline_floats_do_not_inherit_baseline_measurement() {
    const DEPTH: usize = 8;
    let measure = |needs_baselines| {
        let make_box = |kind, style, text| {
            LayoutWorld::<u8>::new_box(
                None,
                None,
                None,
                "nested-inline-float".to_owned(),
                None,
                None,
                None,
                kind,
                style,
                text,
            )
        };
        let root_style = ResolvedLayoutStyle::synthetic(
            crate::LayoutDisplay::InlineBlock,
            Style::default(),
            crate::PaintColor::TRANSPARENT,
        );
        let text_style = ResolvedLayoutStyle::text_leaf_from(&root_style);
        let float_style = ResolvedLayoutStyle::synthetic(
            crate::LayoutDisplay::Block,
            Style::default(),
            crate::PaintColor::TRANSPARENT,
        )
        .with_float(taffy::Float::Left, Clear::None);
        let mut world = LayoutWorld::new(
            make_box(LayoutBoxKind::PrincipalInlineBlock, root_style, None),
            false,
        );
        let root = world.root();
        let mut parent = root;
        for depth in 0..=DEPTH {
            world.boxes[parent].inline_formatting_context = true;
            let text = world.allocate(make_box(
                LayoutBoxKind::Text,
                text_style.clone(),
                Some("x".into()),
            ));
            world.boxes[parent].children.push(text);
            world.boxes[text].parent = Some(parent);
            if depth < DEPTH {
                let child = world.allocate(make_box(
                    LayoutBoxKind::PrincipalBlock,
                    float_style.clone(),
                    None,
                ));
                world.boxes[parent].children.push(child);
                world.boxes[child].parent = Some(parent);
                parent = child;
            }
        }
        crate::inline::prepare_inline_contexts(
            &mut world,
            &mut crate::DocumentLayoutServices::new(),
        );
        let _prepared =
            prepare_world_layout(&mut world, crate::PaintViewport::new(240, 80, 1.0), false)
                .expect("prepare floated inline contexts");
        let input = LayoutInput {
            known_dimensions: Size::NONE,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            ..inputs()
        };
        let output = if needs_baselines {
            world.measure_complete_layout(root.to_taffy(), input, None)
        } else {
            world.compute_child_layout(root.to_taffy(), input)
        };
        (output, world.uncached_layout_calls)
    };

    let (ordinary, ordinary_work) = measure(false);
    let (complete, complete_work) = measure(true);
    assert_eq!(complete.size, ordinary.size);
    assert!(complete.baselines.last.is_some());
    assert_eq!(
        complete_work, ordinary_work,
        "completing the enclosing baseline should not repeat float layouts"
    );
}

#[test]
fn releasing_screen_paint_preserves_retained_inline_work() {
    let mut world = text_world(true);
    world.retained_inline_fonts =
        Some(Box::new(crate::DocumentLayoutServices::new().font_inputs()));
    let final_inputs = LayoutInput {
        run_mode: RunMode::PerformLayout,
        ..inputs()
    };
    let expected = measure(&mut world, final_inputs, false);
    world.release_paint_storage(false, false);
    world.inline_numeric_reuse.as_mut().unwrap().begin_pass();
    assert_eq!(measure(&mut world, final_inputs, false), expected);
    assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 1);
    assert!(
        !world.boxes[0]
            .inline_layout
            .as_ref()
            .unwrap()
            .fragments
            .lines
            .is_empty()
    );

    world.release_numeric_cache_storage();
    world.release_paint_storage(false, false);
    assert!(world.inline_numeric_reuse.is_none());
    assert!(world.boxes[0].inline_layout.is_none());
}

#[test]
fn inline_measurement_baselines_and_purposes_do_not_alias_final_layout() {
    let mut world = text_world(true);
    let final_inputs = LayoutInput {
        run_mode: RunMode::PerformLayout,
        ..inputs()
    };
    let accepted_output = measure(&mut world, final_inputs, false);
    let signature = |world: &LayoutWorld<u8>| {
        let inline = world.boxes[0].inline_layout.as_ref().unwrap();
        let accepted = inline.laid_out.as_ref().unwrap();
        (
            accepted.len(),
            accepted.width(),
            accepted.height(),
            inline.line_placements.clone(),
            inline.fragments.lines.clone(),
        )
    };
    let accepted = signature(&world);
    assert!(!accepted.4.is_empty());
    let plain = measure(&mut world, inputs(), false);
    assert!(
        !world
            .inline_numeric_reuse
            .as_ref()
            .unwrap()
            .has_measurement_storage_for_test(),
        "known-size shortcuts must not allocate measurement storage"
    );
    let baseline = measure(&mut world, inputs(), true);
    assert!(plain.baselines.first.is_none());
    assert!(baseline.baselines.first.is_some());
    assert_ne!(plain, baseline);
    world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
    assert_eq!(measure(&mut world, inputs(), true), baseline);
    assert_eq!(measure(&mut world, inputs(), false), plain);
    assert_eq!(
        world
            .inline_numeric_reuse
            .as_ref()
            .unwrap()
            .measurement_hits(),
        1
    );
    assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);
    assert_eq!(signature(&world), accepted);

    for width in [
        AvailableSpace::MinContent,
        AvailableSpace::MaxContent,
        AvailableSpace::Definite(180.0),
    ] {
        for purpose in [SizingPurpose::IntrinsicContribution, SizingPurpose::Layout] {
            let probe = LayoutInput {
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size {
                    width: false,
                    height: false,
                },
                available_space: Size {
                    width,
                    height: AvailableSpace::MaxContent,
                },
                sizing_purpose: purpose,
                ..inputs()
            };
            let expected = measure(&mut text_world(false), probe, true);
            assert_eq!(measure(&mut world, probe, true), expected);
            world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
            assert_eq!(measure(&mut world, probe, true), expected);
            assert_eq!(
                world
                    .inline_numeric_reuse
                    .as_ref()
                    .unwrap()
                    .measurement_hits(),
                1
            );
            assert_eq!(signature(&world), accepted);
        }
    }
    assert_eq!(measure(&mut world, final_inputs, false), accepted_output);
    assert_eq!(signature(&world), accepted);
    assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 1);
}

#[test]
fn inline_measurements_revalidate_full_constraints_and_numeric_style() {
    let mut world = text_world(true);
    let base = inputs();
    let probes = [
        base,
        LayoutInput {
            known_dimensions: Size {
                width: Some(180.0),
                height: None,
            },
            ..base
        },
        LayoutInput {
            known_dimensions_are_definite: Size {
                width: false,
                height: false,
            },
            ..base
        },
        LayoutInput {
            parent_size: Size {
                width: Some(320.0),
                height: Some(80.0),
            },
            ..base
        },
        LayoutInput {
            parent_writing_mode: WritingMode::VerticalRl,
            ..base
        },
        LayoutInput {
            available_space: Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::Definite(40.0),
            },
            ..base
        },
        LayoutInput {
            axis: taffy::RequestedAxis::Horizontal,
            ..base
        },
        LayoutInput {
            vertical_margins_are_collapsible: taffy::Line {
                start: true,
                end: true,
            },
            ..base
        },
    ];
    for (index, probe) in probes.into_iter().enumerate() {
        for baselines in [false, true] {
            let mut cold = text_world(false);
            if index % 2 == 1 {
                for world in [&mut world, &mut cold] {
                    let style = &mut world.boxes[0].style.numeric;
                    style.set_min_size(
                        style
                            .view()
                            .min_size()
                            .map_width(|_| taffy::style_helpers::length(80.0)),
                    );
                }
            } else {
                let style = &mut world.boxes[0].style.numeric;
                style.set_min_size(
                    style
                        .view()
                        .min_size()
                        .map_width(|_| taffy::style_helpers::auto()),
                );
            }
            let expected = measure(&mut cold, probe, baselines);
            assert_eq!(measure(&mut world, probe, baselines), expected);
            world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
            assert_eq!(measure(&mut world, probe, baselines), expected);
            if baselines {
                assert_eq!(
                    world
                        .inline_numeric_reuse
                        .as_ref()
                        .unwrap()
                        .measurement_hits(),
                    1
                );
            }
        }
    }
    world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
    measure(
        &mut world,
        LayoutInput {
            percentage_resolution_context: taffy::PercentageResolutionContext::TableCell,
            ..base
        },
        true,
    );
    assert_eq!(
        world
            .inline_numeric_reuse
            .as_ref()
            .unwrap()
            .measurement_hits(),
        0
    );
}

#[test]
fn inline_measurement_fixed_width_survives_unused_parent_width_changes() {
    let narrow = inputs();
    let wide = LayoutInput {
        parent_size: Size {
            width: Some(480.0),
            ..narrow.parent_size
        },
        available_space: Size {
            width: AvailableSpace::Definite(320.0),
            ..narrow.available_space
        },
        ..narrow
    };
    for absolute_edges in [false, true] {
        let mut world = text_world(true);
        let mut cold = text_world(false);
        if absolute_edges {
            for world in [&mut world, &mut cold] {
                let style = &mut world.boxes[0].style.numeric;
                style.set_padding(taffy::Rect {
                    left: taffy::style_helpers::length(8.0),
                    ..style.view().padding()
                });
                style.set_border(taffy::Rect {
                    right: taffy::style_helpers::length(1.0),
                    ..style.view().border()
                });
                style.set_min_size(
                    style
                        .view()
                        .min_size()
                        .map_width(|_| taffy::style_helpers::length(40.0)),
                );
                style.set_max_size(
                    style
                        .view()
                        .max_size()
                        .map_width(|_| taffy::style_helpers::length(90.0)),
                );
            }
        }
        let first = measure(&mut world, narrow, true);
        let expected = measure(&mut cold, wide, true);
        assert_eq!(
            expected, first,
            "the shared cold algorithm consumes the same width"
        );
        world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
        assert_eq!(measure(&mut world, wide, true), expected);
        assert_eq!(
            world
                .inline_numeric_reuse
                .as_ref()
                .unwrap()
                .measurement_hits(),
            1
        );
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);
    }

    // A different purpose or known size still changes the measurement key.
    for changed in [
        LayoutInput {
            sizing_purpose: SizingPurpose::IntrinsicContribution,
            ..wide
        },
        LayoutInput {
            known_dimensions: Size {
                width: Some(80.0),
                ..wide.known_dimensions
            },
            ..wide
        },
    ] {
        let mut world = text_world(true);
        measure(&mut world, narrow, true);
        world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
        let expected = measure(&mut text_world(false), changed, true);
        assert_eq!(measure(&mut world, changed, true), expected);
        assert_eq!(
            world
                .inline_numeric_reuse
                .as_ref()
                .unwrap()
                .measurement_hits(),
            0
        );
    }

    // Definiteness affects child constraints. These pure-text probes have
    // no inline objects, so the result can be shared with a nondefinite probe.
    let mut world = text_world(true);
    let indefinite = LayoutInput {
        known_dimensions_are_definite: Size {
            width: false,
            height: false,
        },
        ..wide
    };
    measure(&mut world, narrow, true);
    world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
    let expected = measure(&mut text_world(false), indefinite, true);
    assert_eq!(measure(&mut world, indefinite, true), expected);
    assert_eq!(
        world
            .inline_numeric_reuse
            .as_ref()
            .unwrap()
            .measurement_hits(),
        1
    );
}

#[test]
fn inline_measurement_reuse_matches_the_complete_uncached_output() {
    use crate::{LayoutDisplay, PaintColor};
    use taffy::{Dimension, RequestedAxis, Style};

    let cases = [
        ("auto height", Style::default(), true),
        (
            "aspect ratio",
            Style {
                aspect_ratio: Some(1.5),
                ..Style::default()
            },
            true,
        ),
        (
            "intrinsic height",
            Style {
                size: Size {
                    width: Dimension::auto(),
                    height: Dimension::min_content(),
                },
                ..Style::default()
            },
            false,
        ),
        (
            "percentage height",
            Style {
                size: Size {
                    width: Dimension::auto(),
                    height: Dimension::percent(0.5),
                },
                ..Style::default()
            },
            false,
        ),
    ];
    let mut retained = text_world(true);
    let mut cold = text_world(false);

    for (name, mut style, share_height) in cases {
        style.padding.top = taffy::style_helpers::percent(0.1);
        let style =
            ResolvedLayoutStyle::synthetic(LayoutDisplay::Block, style, PaintColor::TRANSPARENT);
        retained.boxes[0].style = style.clone();
        cold.boxes[0].style = style;

        for sizing_mode in [SizingMode::ContentSize, SizingMode::InherentSize] {
            for sizing_purpose in [SizingPurpose::Layout, SizingPurpose::IntrinsicContribution] {
                for baselines in [false, true] {
                    retained.inline_numeric_reuse =
                        Some(Box::new(crate::inline::InlineNumericReuse::new()));
                    let first = LayoutInput {
                        sizing_mode,
                        sizing_purpose,
                        parent_size: Size {
                            height: Some(80.0),
                            ..inputs().parent_size
                        },
                        known_dimensions: Size {
                            height: None,
                            ..inputs().known_dimensions
                        },
                        available_space: Size {
                            height: AvailableSpace::Definite(80.0),
                            ..inputs().available_space
                        },
                        ..inputs()
                    };
                    assert_eq!(
                        measure(&mut retained, first, baselines),
                        measure(&mut cold, first, baselines)
                    );
                    let measurement_stored = retained
                        .inline_numeric_reuse
                        .as_ref()
                        .unwrap()
                        .has_measurement_storage_for_test();
                    if baselines {
                        assert!(measurement_stored);
                    }

                    for axis in [RequestedAxis::Horizontal, RequestedAxis::Vertical] {
                        // Start every lookup from the first probe. A missed equivalent
                        // axis must not be hidden by a measurement from the other probe.
                        retained.inline_numeric_reuse =
                            Some(Box::new(crate::inline::InlineNumericReuse::new()));
                        measure(&mut retained, first, baselines);
                        let second = LayoutInput {
                            axis,
                            parent_size: Size {
                                height: Some(240.0),
                                ..first.parent_size
                            },
                            available_space: Size {
                                height: AvailableSpace::Definite(12.0),
                                ..first.available_space
                            },
                            known_dimensions_are_definite: Size {
                                width: false,
                                height: false,
                            },
                            vertical_margins_are_collapsible: taffy::Line {
                                start: true,
                                end: true,
                            },
                            ..first
                        };
                        let expected = measure(&mut cold, second, baselines);
                        retained.inline_numeric_reuse.as_mut().unwrap().reset_hits();
                        assert_eq!(
                            measure(&mut retained, second, baselines),
                            expected,
                            "{name}, {sizing_mode:?}, {sizing_purpose:?}, {axis:?}, baselines={baselines}"
                        );
                        assert_eq!(
                            retained
                                .inline_numeric_reuse
                                .as_ref()
                                .unwrap()
                                .measurement_hits(),
                            usize::from(share_height && measurement_stored),
                            "{name}, {sizing_mode:?}, {sizing_purpose:?}, {axis:?}, baselines={baselines}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn inline_measurement_width_dependencies_remain_in_the_key() {
    for dependency in 0..3 {
        let mut world = text_world(true);
        let mut cold = text_world(false);
        let mut narrow = inputs();
        if dependency == 0 {
            narrow.known_dimensions.width = None;
            narrow.known_dimensions_are_definite.width = false;
        } else {
            for world in [&mut world, &mut cold] {
                let style = &mut world.boxes[0].style.numeric;
                let mut padding = style.view().padding();
                if dependency == 1 {
                    padding.top = taffy::style_helpers::percent(0.5);
                } else {
                    padding.left = taffy::style_helpers::percent(0.5);
                }
                style.set_padding(padding);
            }
        }
        let wide = LayoutInput {
            parent_size: Size {
                width: Some(480.0),
                ..narrow.parent_size
            },
            available_space: Size {
                width: AvailableSpace::Definite(320.0),
                ..narrow.available_space
            },
            ..narrow
        };
        let first = measure(&mut world, narrow, true);
        let expected = measure(&mut cold, wide, true);
        assert_ne!(first, expected, "actual width dependence {dependency}");
        world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
        assert_eq!(measure(&mut world, wide, true), expected);
        assert_eq!(
            world
                .inline_numeric_reuse
                .as_ref()
                .unwrap()
                .measurement_hits(),
            0
        );
    }
}

#[test]
fn numeric_cache_growth_keeps_box_viewport_and_invalidation_owners_distinct() {
    let mut world = text_world(false);
    let output = measure(&mut world, inputs(), true);
    let input = LayoutInput {
        run_mode: RunMode::PerformLayout,
        ..inputs()
    };
    let root = world.root().to_taffy();
    assert_eq!(world.cache_get(root, &input), None);
    world.cache_store(root, &input, output.clone());
    assert_eq!(world.cache_get(root, &input), Some(output.clone()));
    assert_eq!(
        world.cache_get(
            root,
            &LayoutInput {
                sizing_purpose: SizingPurpose::IntrinsicContribution,
                ..input
            }
        ),
        None
    );

    // Viewport work and box work keep disjoint identities during growth.
    let viewport = world.viewport_taffy_node();
    let mut viewport_output = output.clone();
    viewport_output.size.width += 10.0;
    world.cache_store(viewport, &input, viewport_output.clone());
    let mut extra = text_world(false).boxes.pop().unwrap();
    extra.source = Some(1);
    let sibling = world.boxes.insert(extra).to_taffy();
    assert_ne!(sibling, viewport);
    assert_eq!(world.viewport_taffy_node(), viewport);
    assert_eq!(world.cache_get(sibling, &input), None);
    assert_eq!(
        world.cache_get(viewport, &input),
        Some(viewport_output.clone())
    );

    let mut sibling_output = output;
    sibling_output.size.width += 20.0;
    world.cache_store(sibling, &input, sibling_output.clone());
    world.cache_clear(root);
    assert_eq!(world.cache_get(root, &input), None);
    assert_eq!(
        world.cache_get(sibling, &input),
        Some(sibling_output.clone())
    );
    assert_eq!(world.cache_get(viewport, &input), Some(viewport_output));
    world.cache_clear(viewport);
    assert_eq!(world.cache_get(viewport, &input), None);
    assert_eq!(world.cache_get(sibling, &input), Some(sibling_output));
}
