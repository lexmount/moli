use std::{collections::HashMap, fmt::Debug, hash::Hash};

use super::PaintMetadata;
use crate::{
    LayoutBoxId, LayoutClipChainId, LayoutFragment, LayoutFragmentId, LayoutFragmentKind,
    LayoutWorld,
    layout_tree::LayoutScrollbarControls,
    stacking::{PaintOrderEvent, build_paint_order},
};

/// Resolve the same ordering over fresh or previously published local geometry.
pub(super) fn assign_paint_order<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    paint_metadata: &mut PaintMetadata,
    fragments: &mut [LayoutFragment],
    scrollbar_controls: &mut [LayoutScrollbarControls],
    box_clip: impl Fn(usize) -> Option<LayoutClipChainId>,
    scrollbar_slot: impl Fn(usize) -> Option<usize>,
) {
    let mut order = FragmentPaintOrder {
        fragments,
        count: 0,
    };
    paint_metadata.events = build_paint_order(world);
    let mut text_owners = HashMap::new();
    for &event in &paint_metadata.events {
        match event {
            PaintOrderEvent::BoxBackground(id) => {
                let index = world.boxes.index_of(id);
                if let Some(fragment) = paint_metadata.boxes[index].direct_fragment {
                    order.assign_fragment_paint_metadata(fragment, box_clip(index));
                }
            }
            PaintOrderEvent::InlineContents(id) => {
                order.assign_owner_paint_metadata(world, paint_metadata, id, false);
            }
            PaintOrderEvent::BoxText(id) => {
                order.assign_owner_paint_metadata(world, paint_metadata, id, true)
            }
            PaintOrderEvent::InlineBox { owner, fragment } => {
                let metadata = &paint_metadata.boxes[world.boxes.index_of(owner)];
                let fragment = order.fragments[metadata.inline_fragments.clone()][fragment].id;
                order.assign_fragment_paint_metadata(fragment, metadata.content_clip);
            }
            PaintOrderEvent::InlineText { owner, line, item } => {
                let metadata = &paint_metadata.boxes[world.boxes.index_of(owner)];
                // Index the shaped line and its hit fragments once. Repeated
                // runs must not scan the paragraph or all its text nodes.
                let lines = text_owners.entry(owner).or_insert_with(|| {
                    let context = world.boxes[owner].inline_layout.as_ref().unwrap();
                    let layout = context.laid_out.as_ref().unwrap();
                    let mut lines = layout
                        .lines()
                        .map(|line| {
                            let ranges = line
                                .items()
                                .map(|item| match item {
                                    parley::PositionedLayoutItem::GlyphRun(run) => {
                                        Some(run.run().text_range())
                                    }
                                    parley::PositionedLayoutItem::InlineBox(_) => None,
                                })
                                .collect::<Vec<_>>();
                            (ranges, Vec::new())
                        })
                        .collect::<Vec<_>>();
                    let range = metadata.inline_fragments.clone();
                    let text_fragments = &order.fragments[range][context.fragments.boxes.len()..];
                    for (index, text) in
                        context.fragments.text.iter(&context.source_map).enumerate()
                    {
                        lines[text.line_index]
                            .1
                            .push((text.output_range.clone(), text_fragments[index].id));
                    }
                    for (_, fragments) in &mut lines {
                        fragments.sort_by_key(|(range, _)| (range.start, range.end));
                    }
                    lines
                });
                let (ranges, fragments) = &lines[line];
                let range = ranges[item].as_ref().unwrap();
                let start = fragments.partition_point(|(fragment, _)| fragment.end <= range.start);
                for (_, fragment) in fragments[start..]
                    .iter()
                    .take_while(|(fragment, _)| fragment.start < range.end)
                {
                    order.assign_fragment_paint_metadata(*fragment, metadata.content_clip);
                }
            }
            PaintOrderEvent::BoxOutline(id) => {
                let index = world.boxes.index_of(id);
                if let Some(slot) = scrollbar_slot(index) {
                    scrollbar_controls[slot].paint_order = Some(order.next_paint_order());
                }
            }
            PaintOrderEvent::BoxOutsetShadow(_)
            | PaintOrderEvent::BoxContents(_)
            | PaintOrderEvent::BoxCaret(_)
            | PaintOrderEvent::InlineSelection { .. }
            | PaintOrderEvent::PushStackingContext(_)
            | PaintOrderEvent::TableCollapsedBorders(_)
            | PaintOrderEvent::PopStackingContext(_) => {}
        }
    }
}

struct FragmentPaintOrder<'a> {
    fragments: &'a mut [LayoutFragment],
    count: usize,
}

impl FragmentPaintOrder<'_> {
    fn assign_owner_paint_metadata<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        paint_metadata: &PaintMetadata,
        id: LayoutBoxId,
        text: bool,
    ) {
        let index = world.boxes.index_of(id);
        let Some(context) = world.boxes[id].inline_layout.as_ref() else {
            return;
        };
        let visible_lines = context.visible_lines(context.fragments.lines.len());
        let metadata = &paint_metadata.boxes[index];
        let clip = metadata.content_clip;
        for fragment_index in metadata.inline_fragments.clone() {
            let line_index = match self.fragments[fragment_index].kind {
                LayoutFragmentKind::Text { line_index, .. } if text => line_index,
                LayoutFragmentKind::InlineBox { line_index, .. } if !text => line_index,
                _ => continue,
            };
            if line_index < visible_lines {
                self.assign_fragment_paint_metadata(
                    LayoutFragmentId::from_index(fragment_index),
                    clip,
                );
            } else {
                // Keep the geometry and clip chain for CSSOM. Hit testing only
                // considers fragments that participate in paint order.
                self.fragments[fragment_index].clip_chain = clip;
            }
        }
    }

    fn assign_fragment_paint_metadata(
        &mut self,
        fragment_id: LayoutFragmentId,
        clip_chain: Option<LayoutClipChainId>,
    ) {
        match self.fragments[fragment_id.index()].kind {
            LayoutFragmentKind::Box { .. }
            | LayoutFragmentKind::InlineBox { .. }
            | LayoutFragmentKind::Text { .. } => {}
            LayoutFragmentKind::Line { .. } => return,
        }
        let order = self.next_paint_order();
        let fragment = &mut self.fragments[fragment_id.index()];
        fragment.clip_chain = clip_chain;
        fragment.paint_order = Some(order);
    }

    fn next_paint_order(&mut self) -> u32 {
        let order = u32::try_from(self.count)
            .expect("one frozen layout tree exceeded the u32 paint-order limit");
        self.count = self.count.saturating_add(1);
        order
    }
}
