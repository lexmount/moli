use super::*;
use crate::FrozenLayoutTree;

struct Branch {
    insert_child: bool,
}

impl LayoutSource for Branch {
    type NodeId = u8;
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, u8>>;

    fn root(&self) -> u8 {
        0
    }

    fn flat_parent(&self, node: u8) -> Option<u8> {
        match node {
            1 | 2 => Some(0),
            3 => Some(1),
            4 => Some(3),
            5 => Some(4),
            7 => Some(2),
            6 if self.insert_child => Some(4),
            _ => None,
        }
    }

    fn flat_children(&self, node: u8) -> Self::ChildIter<'_> {
        let children: &[u8] = match node {
            0 => &[1, 2],
            1 => &[3],
            2 => &[7],
            3 => &[4],
            4 if self.insert_child => &[5, 6],
            4 => &[5],
            _ => &[],
        };
        children.iter().copied()
    }

    fn node_kind(&self, _: u8) -> crate::LayoutSourceKind {
        crate::LayoutSourceKind::Element
    }

    fn element_semantics(&self, _: u8) -> Option<crate::LayoutElementSemantics> {
        Some(crate::LayoutElementSemantics::new(
            crate::LayoutNamespace::Html,
            "div",
            crate::LayoutElementCategory::Generic,
            None,
        ))
    }

    fn text(&self, _: u8) -> Option<&str> {
        None
    }

    fn label(&self, node: u8) -> String {
        format!("branch-{node}")
    }
}

struct BranchStyles;

impl LayoutStyleResolver<u8> for BranchStyles {
    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<crate::ResolvedLayoutElementStyles>, LayoutError> {
        use taffy::{Dimension, Position, Rect, Size, Style};

        let size = |width, height| Size {
            width: Dimension::length(width),
            height: Dimension::length(height),
        };
        let mut style = Style::default();
        let display = match node {
            1 => {
                style.position = Position::Relative;
                style.size = size(200.0, 90.0);
                style.margin.left = taffy::LengthPercentageAuto::length(0.012);
                style.inset.top = taffy::LengthPercentageAuto::length(0.009);
                crate::LayoutDisplay::Block
            }
            2 => {
                style.size = size(180.0, 40.0);
                style.grid_template_columns =
                    vec![taffy::style_helpers::fr(1.0), taffy::style_helpers::fr(2.0)];
                style.grid_template_column_names = vec![Vec::new(); 3];
                crate::LayoutDisplay::Grid
            }
            3 => {
                style.position = Position::Absolute;
                let zero = taffy::LengthPercentageAuto::length(0.0);
                style.inset = Rect {
                    left: taffy::LengthPercentageAuto::length(0.006),
                    right: zero,
                    top: zero,
                    bottom: zero,
                };
                crate::LayoutDisplay::Flex
            }
            4 => {
                style.size = size(100.0, 40.0);
                crate::LayoutDisplay::Flex
            }
            0 => crate::LayoutDisplay::Block,
            _ => {
                style.size = size(20.007, 20.011);
                crate::LayoutDisplay::Block
            }
        };
        Ok(Some(crate::ResolvedLayoutElementStyles::from_primary(
            crate::ResolvedLayoutStyle::synthetic(display, style, crate::PaintColor::TRANSPARENT),
        )))
    }

    fn can_reuse_element_style(&mut self, _: u8, _: &crate::ResolvedLayoutStyle) -> bool {
        true
    }
}

#[test]
fn positioned_scope_retains_outside_geometry_across_child_insertion() {
    for retain_paint in [false, true] {
        check_positioned_scope(retain_paint);
    }
}

fn assert_same_source_geometry(
    retained: &FrozenLayoutTree<u8>,
    fresh: &FrozenLayoutTree<u8>,
    source: u8,
) {
    // Compare the geometry through the source node. Output indices belong to
    // each frozen tree and can change when boxes are inserted or removed.
    assert_eq!(
        retained.box_model_for_source(source).unwrap(),
        fresh.box_model_for_source(source).unwrap(),
        "box model of {source}"
    );
    assert_eq!(
        retained.client_rects_for_source(source),
        fresh.client_rects_for_source(source),
        "client rects of {source}"
    );
}

fn check_positioned_scope(retain_paint: bool) {
    let request =
        LayoutPassRequest::new(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world()
            .with_screen_paint(retain_paint)
            .with_environment(crate::LayoutEnvironment {
                scrollbars_hidden: true,
            });
    let mut styles = BranchStyles;
    let mut services =
        DocumentLayoutServices::with_system_font_policy(crate::SystemFontPolicy::Disabled);
    let before = Branch {
        insert_child: false,
    };
    let mut first = build_layout_pass(&before, &mut styles, &mut services, request).unwrap();
    let prior = first.take_retained_layout().unwrap();
    let outside = prior.world.source_box(2).unwrap();
    let after = Branch { insert_child: true };
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut styles,
        request,
        Some(prior),
        Some(&[LayoutSourceChange::Node(4)]),
    )
    .unwrap();
    assert!(prepared.positioned_scope.is_some());
    assert_eq!(prepared.world.source_box(2), Some(outside));

    let retained =
        finish_prepared_layout_pass(prepared, &after, &mut services, &mut NoEmbeddedFrames)
            .unwrap();
    let exact = build_layout_pass(&after, &mut styles, &mut services, request).unwrap();
    assert!(exact.used_grid_tracks_for_source(2).is_some());
    assert_eq!(
        retained.used_grid_tracks_for_source(2),
        exact.used_grid_tracks_for_source(2)
    );
    for node in 0..=7 {
        assert_same_source_geometry(&retained, &exact, node);
    }
}
