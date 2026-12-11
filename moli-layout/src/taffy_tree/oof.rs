//! Complete each geometry owner's out-of-flow work with its producers' accepted anchors.

use std::{fmt::Debug, hash::Hash};

use taffy::{
    AbsoluteAxis, AxisStaticAlign, AxisStaticEdge, AxisStaticPosition, CoreStyle, Display,
    FlexDirection, FlexWrap, FlexboxContainerStyle, GridContainerStyle, GridItemStyle, LayoutInput,
    LayoutOutput, LayoutPartialTree, Line, NodeId, OofCandidate, OofContainingBlock,
    OofLayoutInput, OofPositioningArea, Point, Rect, ResolveOrZero, Size,
};

use crate::{
    LayoutBoxId, LayoutPoint, LayoutWorld,
    inline::InlineFragments,
    positioned::{LogicalStaticEdge, StaticSelfAlignment, flex_main_axis_static_edge},
    style::resolve_stylo_calc_value,
};

use super::PositionedStaticSource;

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    pub(super) fn complete_oof_layout(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        output: &mut LayoutOutput,
    ) {
        let owner = (!self.is_viewport_taffy_node(node)).then(|| LayoutBoxId::from_taffy(node));
        if let Some(id) = owner {
            self.physicalize_vertical_block_children(id, inputs, output);
            if self
                .numeric_tree
                .as_ref()
                .is_some_and(|tree| tree.adapter_oof_owners.contains(&id))
            {
                // The virtual table grid and IFC own their flow children; register
                // their positioned numeric children here, once, at the same owner.
                for (order, &child) in self.boxes[id].layout_children.iter().enumerate() {
                    let style = self.boxes[child].style.numeric();
                    if style.position().is_out_of_flow() && style.display() != Display::None {
                        output.oof_candidates.push(OofCandidate {
                            node: child.to_taffy(),
                            order: order as u32,
                            position: style.position(),
                            static_position: None,
                        });
                    }
                }
                if output.oof_positioning_area.is_none() {
                    let style = self.boxes[id].style.numeric();
                    let basis = inputs
                        .constraint_space(self.boxes[id].style.writing_mode())
                        .margin_padding_percentage_basis();
                    let insets = style
                        .border()
                        .resolve_or_zero(basis, resolve_stylo_calc_value)
                        + self.get_scrollbar_insets(node);
                    output.oof_positioning_area = Some(OofPositioningArea {
                        size: (output.size - insets.sum_axes()).map(|value| value.max(0.0)),
                        offset: Point {
                            x: insets.left,
                            y: insets.top,
                        },
                    });
                }
            }
        }
        if owner.is_some() || node == self.viewport_taffy_node() {
            super::relayout_scope::observe_positioning(self, owner, output);
        }
        taffy::compute_oof_layout(self, node, output);
    }

    pub(super) fn record_inline_containing_areas(
        &mut self,
        owner: LayoutBoxId,
        fragments: &InlineFragments,
        content_offset: Point<f32>,
        containing_width: Option<f32>,
    ) {
        let Some(tree) = self.numeric_tree.as_ref() else {
            return;
        };
        if tree.inline_containing_blocks.is_empty() || !tree.adapter_oof_owners.contains(&owner) {
            return;
        }
        let owner_style = &self.boxes[owner].style;
        let mode = owner_style.writing_mode();
        let direction = owner_style.numeric().direction();
        let reverse_x = mode.is_axis_flow_reversed(AbsoluteAxis::Horizontal, direction);
        let reverse_y = mode.is_axis_flow_reversed(AbsoluteAxis::Vertical, direction);
        let origin = LayoutPoint::new(content_offset.x, content_offset.y);
        for &child in &self.boxes[owner].layout_children {
            if let Some(cb) = self.boxes[child].positioned_containing_block
                && tree.inline_containing_blocks.contains(&cb)
            {
                // An empty inline can establish a zero-area containing block.
                self.inline_containing_areas.insert(
                    cb,
                    OofPositioningArea {
                        offset: content_offset,
                        size: Size::ZERO,
                    },
                );
            }
        }
        // Fragments are grouped by inline box, in line order. The first
        // fragment supplies the logical start and the last supplies the end.
        for group in fragments.boxes.chunk_by(|a, b| a.box_id == b.box_id) {
            let first = &group[0];
            if !tree.inline_containing_blocks.contains(&first.box_id) {
                continue;
            }
            let style = &self.boxes[first.box_id].style;
            let start = first.box_model(style, origin, containing_width);
            let end = if group.len() == 1 {
                start
            } else {
                group[group.len() - 1].box_model(style, origin, containing_width)
            };
            // Opposite inline directions use the same flow-relative corner
            // selection but leave inline borders outside the edge adjustment.
            let same_direction = style.numeric().direction() == direction;
            let along_axis = |start: f32, start_size: f32, end: f32, end_size: f32, reverse| {
                if reverse {
                    let start_edge = start + start_size;
                    let extent = (start_edge - end).max(0.0);
                    (start_edge - extent, extent)
                } else {
                    (start, (end + end_size - start).max(0.0))
                }
            };
            let horizontal = if same_direction || !mode.is_horizontal() {
                (start.padding, end.padding)
            } else {
                (start.border, end.border)
            };
            let vertical = if same_direction || mode.is_horizontal() {
                (start.padding, end.padding)
            } else {
                (start.border, end.border)
            };
            let (x, width) = along_axis(
                horizontal.0.x,
                horizontal.0.width,
                horizontal.1.x,
                horizontal.1.width,
                reverse_x,
            );
            let (y, height) = along_axis(
                vertical.0.y,
                vertical.0.height,
                vertical.1.y,
                vertical.1.height,
                reverse_y,
            );
            self.inline_containing_areas.insert(
                first.box_id,
                OofPositioningArea {
                    offset: Point { x, y },
                    size: Size { width, height },
                },
            );
        }
    }

    pub(super) fn resolve_positioned_input(
        &self,
        owner: NodeId,
        candidate: OofCandidate,
        mut containing_block: OofContainingBlock,
        pending: &[OofCandidate],
    ) -> Result<OofLayoutInput, NodeId> {
        let id = LayoutBoxId::from_taffy(candidate.node);
        let child = &self.boxes[id];
        if let Some(cb) = child.positioned_containing_block
            && self.boxes[cb].inline_flattened
        {
            let cb_box = &self.boxes[cb];
            // A flattened containing block belongs to the IFC that emitted its padding edges.
            let area = self.inline_containing_areas[&cb];
            containing_block = OofContainingBlock {
                area,
                direction: cb_box.style.numeric().direction(),
                writing_mode: cb_box.style.writing_mode(),
                overflow: cb_box.style.numeric().overflow(),
                grid_owner: None,
            };
        }
        let static_position = if !child.style.has_auto_inset_axis() {
            candidate
                .static_position
                .unwrap_or_else(|| flow_start(containing_block))
        } else if let Some(inline_owner) = child.inline_context_owner {
            let origin = self.origin_for_oof(owner, inline_owner, pending)?;
            let anchor = self
                .inline_static_positions
                .get(&id)
                .expect("inline producer published an accepted static position");
            debug_assert_eq!(anchor.owner, inline_owner);
            let point = origin + anchor.point;
            let rtl = self.boxes[anchor.owner]
                .style
                .numeric()
                .direction()
                .is_rtl();
            Point {
                x: AxisStaticPosition::from_edge(
                    point.x,
                    if rtl {
                        AxisStaticEdge::End
                    } else {
                        AxisStaticEdge::Start
                    },
                ),
                y: AxisStaticPosition::from_edge(point.y, AxisStaticEdge::Start),
            }
        } else if let Some(&source) = self
            .numeric_tree
            .as_ref()
            .and_then(|tree| tree.static_sources.get(&id))
        {
            let container = source.container();
            let origin = self.origin_for_oof(owner, container, pending)?;
            match source {
                PositionedStaticSource::BlockPlaceholder { placeholder, .. } => {
                    self.block_anchor(placeholder, container, origin)
                }
                PositionedStaticSource::FlexContainer { .. } => {
                    self.flex_or_grid_anchor(id, container, origin, containing_block, true)
                }
                PositionedStaticSource::GridContainer { .. } => {
                    self.flex_or_grid_anchor(id, container, origin, containing_block, false)
                }
                PositionedStaticSource::TablePart { .. } if container.to_taffy() == owner => {
                    flow_start(containing_block)
                }
                PositionedStaticSource::TablePart { .. } => {
                    let source_box = &self.boxes[container];
                    flow_start(OofContainingBlock {
                        area: OofPositioningArea {
                            offset: origin,
                            size: source_box.unrounded_layout.size,
                        },
                        writing_mode: source_box.style.writing_mode(),
                        direction: source_box.style.numeric().direction(),
                        ..containing_block
                    })
                }
            }
        } else {
            candidate
                .static_position
                .expect("out-of-flow candidate needs an accepted formatting anchor")
        };
        Ok(OofLayoutInput {
            containing_block,
            static_position,
        })
    }

    fn origin_for_oof(
        &self,
        owner: NodeId,
        mut id: LayoutBoxId,
        pending: &[OofCandidate],
    ) -> Result<Point<f32>, NodeId> {
        let mut origin = Point::ZERO;
        while id.to_taffy() != owner {
            let item = &self.boxes[id];
            if item.style.is_out_of_flow()
                && pending.iter().any(|entry| entry.node == id.to_taffy())
            {
                return Err(id.to_taffy());
            }
            origin = origin + item.unrounded_layout.location;
            let Some(parent) = item.layout_parent else {
                // Both virtual viewports share the canvas origin. A source may
                // reach the document viewport before its fixed viewport owner.
                debug_assert!(self.is_viewport_taffy_node(owner));
                break;
            };
            id = parent;
        }
        Ok(origin)
    }

    fn block_anchor(
        &self,
        placeholder: LayoutBoxId,
        container: LayoutBoxId,
        origin: Point<f32>,
    ) -> Point<AxisStaticPosition> {
        let layout = self.boxes[placeholder].unrounded_layout;
        let style = &self.boxes[container].style;
        let direction = style.numeric().direction();
        let mode = style.writing_mode();
        let position = |axis, offset, extent, margin_start, margin_end| {
            if mode.is_axis_flow_reversed(axis, direction) {
                AxisStaticPosition::from_edge(offset + extent + margin_end, AxisStaticEdge::End)
            } else {
                AxisStaticPosition::from_edge(offset - margin_start, AxisStaticEdge::Start)
            }
        };
        let offset = origin + layout.location;
        Point {
            x: position(
                AbsoluteAxis::Horizontal,
                offset.x,
                layout.size.width,
                layout.margin.left,
                layout.margin.right,
            ),
            y: position(
                AbsoluteAxis::Vertical,
                offset.y,
                layout.size.height,
                layout.margin.top,
                layout.margin.bottom,
            ),
        }
    }

    fn flex_or_grid_anchor(
        &self,
        child: LayoutBoxId,
        container: LayoutBoxId,
        origin: Point<f32>,
        containing_block: OofContainingBlock,
        flex: bool,
    ) -> Point<AxisStaticPosition> {
        let parent = &self.boxes[container];
        let style = parent.style.numeric();
        let child_box = &self.boxes[child];
        let child_style = child_box.style.numeric();
        let mode = parent.style.writing_mode();
        let direction = style.direction();
        let layout = parent.unrounded_layout;
        let insets =
            layout.border + layout.padding + self.get_scrollbar_insets(container.to_taffy());
        let area = Rect {
            left: origin.x + insets.left,
            right: origin.x + (layout.size.width - insets.right).max(insets.left),
            top: origin.y + insets.top,
            bottom: origin.y + (layout.size.height - insets.bottom).max(insets.top),
        };
        let align = |physical_axis, align_self, align_items, flex_wrap| {
            // The solver applies safe fallback in the inset-modified CB.
            let containing_block_start = LogicalStaticEdge::Start.physical(
                containing_block
                    .writing_mode
                    .is_axis_flow_reversed(physical_axis, containing_block.direction),
            );
            StaticSelfAlignment {
                align_self,
                align_items,
                flex_wrap,
                child_writing_mode: child_box.style.writing_mode(),
                child_direction: child_style.direction(),
                container_writing_mode: mode,
                container_direction: direction,
                physical_axis,
            }
            .resolve(containing_block_start)
        };
        let inline_axis = mode.inline_axis();
        let block_axis = mode.block_axis();
        let (inline, block) = if flex {
            let flex_direction = style.flex_direction();
            let column = matches!(
                flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            );
            let reverse = matches!(
                flex_direction,
                FlexDirection::RowReverse | FlexDirection::ColumnReverse
            );
            let (main_axis, cross_axis) = if column {
                (block_axis, inline_axis)
            } else {
                (inline_axis, block_axis)
            };
            let main = AxisStaticAlign::from_keyword(
                flex_main_axis_static_edge(Some(style.justify_content()), reverse)
                    .physical(mode.is_axis_flow_reversed(main_axis, direction)),
            );
            let cross = align(
                cross_axis,
                child_style.align_self(),
                Some(style.align_items()),
                style.flex_wrap(),
            );
            if column { (cross, main) } else { (main, cross) }
        } else {
            (
                align(
                    inline_axis,
                    child_style.justify_self(),
                    Some(style.justify_items()),
                    FlexWrap::NoWrap,
                ),
                align(
                    block_axis,
                    child_style.align_self(),
                    Some(style.align_items()),
                    FlexWrap::NoWrap,
                ),
            )
        };
        let (x, y) = if mode.is_horizontal() {
            (inline, block)
        } else {
            (block, inline)
        };
        Point {
            x: AxisStaticPosition {
                area: Line {
                    start: area.left,
                    end: area.right,
                },
                align: x,
            },
            y: AxisStaticPosition {
                area: Line {
                    start: area.top,
                    end: area.bottom,
                },
                align: y,
            },
        }
    }
}

fn flow_start(block: OofContainingBlock) -> Point<AxisStaticPosition> {
    let position = |axis, start, size| {
        if block
            .writing_mode
            .is_axis_flow_reversed(axis, block.direction)
        {
            AxisStaticPosition::from_edge(start + size, AxisStaticEdge::End)
        } else {
            AxisStaticPosition::from_edge(start, AxisStaticEdge::Start)
        }
    };
    Point {
        x: position(
            taffy::AbsoluteAxis::Horizontal,
            block.area.offset.x,
            block.area.size.width,
        ),
        y: position(
            taffy::AbsoluteAxis::Vertical,
            block.area.offset.y,
            block.area.size.height,
        ),
    }
}
