use std::{borrow::Cow, fmt::Debug, hash::Hash, ops::Range};

use crate::{
    FrozenLayoutBox, FrozenLayoutTree, InlineSvgImageLookup, LayoutBoxGeometry, LayoutBoxId,
    LayoutClipChainId, LayoutClipNode, LayoutCoordinateSpaceId, LayoutFragment, LayoutFragmentId,
    LayoutImageResource, LayoutReplacedKind, LayoutViewport, LayoutWorld, PaintDiagnostic,
    PaintPixelGrid, SvgLayoutLookup,
    layout_tree::{LayoutScrollbarControls, PublishedSvgLayouts},
    source::{CssImageLookup, LiveReplacedImageLookup},
    stacking::PaintOrderEvent,
    style::ResolvedLayoutTransform,
};

use super::{OutputProjection, PaintSpace, RetainedOutput, ScrollProjection};

#[derive(Clone, Default)]
pub(crate) struct BoxPaintMetadata {
    pub(crate) direct_fragment: Option<LayoutFragmentId>,
    pub(super) inline_fragments: Range<usize>,
    pub(crate) content_clip: Option<LayoutClipChainId>,
}

/// The order and fragment references belong to the layout publication. Scrolling
/// only changes the coordinate spaces and scrollbar positions used to paint it.
#[derive(Default)]
pub(crate) struct PaintMetadata {
    pub(super) index: Option<Box<super::incremental::PaintIndex>>,
    pub(crate) boxes: Vec<BoxPaintMetadata>,
    pub(crate) events: Vec<PaintOrderEvent>,
}

impl PaintMetadata {
    fn groups(&self) -> &[crate::stacking::PaintGroup] {
        self.index.as_ref().map_or(&[], |i| &i.order.groups)
    }

    pub(crate) fn event_count(&self) -> usize {
        self.events.len() + self.groups().iter().map(|g| g.events.len()).sum::<usize>()
    }

    pub(crate) fn ordered_events(&self) -> impl Iterator<Item = PaintOrderEvent> + '_ {
        self.groups()
            .iter()
            .map(|g| (g.slot, g.events.as_ref()))
            .chain(std::iter::once((self.events.len(), &[][..])))
            .scan(0, |start, (end, group)| {
                let from = std::mem::replace(start, end);
                Some(self.events[from..end].iter().chain(group))
            })
            .flatten()
            .copied()
    }
}

enum PaintTransforms<'a, N> {
    LayoutPass(&'a [ResolvedLayoutTransform]),
    Published(&'a ScrollProjection<N>),
}

pub(super) struct InlineSvgPaint<'a, N: Copy + Debug + Eq + Hash> {
    pub(super) root: N,
    pub(super) frozen: Option<&'a PublishedSvgLayouts<N>>,
    pub(super) solve: &'a SvgLayoutLookup<'a, N>,
    pub(super) paint: &'a InlineSvgImageLookup<'a, N>,
    pub(super) retain_world: bool,
}

enum FragmentView<'a> {
    Pass(&'a [LayoutFragment]),
    Published(&'a crate::LayoutFragments),
}

pub(crate) struct PaintProjection<'a, N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) world: &'a LayoutWorld<N>,
    pub(crate) viewport: LayoutViewport,
    pub(crate) paint_spaces: &'a [PaintSpace],
    pub(crate) clip_chain: &'a [LayoutClipNode],
    fragments: FragmentView<'a>,
    pub(crate) diagnostics: &'a [PaintDiagnostic],
    pub(crate) metadata: &'a PaintMetadata,
    pub(crate) css_images: &'a CssImageLookup<'a>,
    live_replaced_images: &'a LiveReplacedImageLookup<'a, N>,
    inline_svg: Option<InlineSvgPaint<'a, N>>,
    boxes: &'a [FrozenLayoutBox<N>],
    scrollbar_controls: &'a [LayoutScrollbarControls],
    transforms: PaintTransforms<'a, N>,
}

impl<'a, N: Copy + Debug + Eq + Hash> PaintProjection<'a, N> {
    pub(super) fn from_layout_pass(
        pass: &'a OutputProjection<'_, N>,
        css_images: &'a CssImageLookup<'a>,
        live_replaced_images: &'a LiveReplacedImageLookup<'a, N>,
        inline_svg: Option<InlineSvgPaint<'a, N>>,
    ) -> Self {
        Self {
            world: pass.world,
            viewport: pass.viewport,
            paint_spaces: &pass.paint_spaces,
            clip_chain: &pass.clip_chain,
            fragments: FragmentView::Pass(&pass.fragments),
            diagnostics: &pass.diagnostics,
            metadata: &pass.paint_metadata,
            css_images,
            live_replaced_images,
            inline_svg,
            boxes: &pass.boxes,
            scrollbar_controls: &pass.scrollbar_controls,
            transforms: PaintTransforms::LayoutPass(&pass.resolved_transforms),
        }
    }

    pub(super) fn from_publication(
        world: &'a LayoutWorld<N>,
        paint: &'a RetainedOutput,
        tree: &'a FrozenLayoutTree<N>,
        scroll: &'a ScrollProjection<N>,
        paint_spaces: &'a [PaintSpace],
        css_images: &'a CssImageLookup<'a>,
        live_replaced_images: &'a LiveReplacedImageLookup<'a, N>,
        inline_svg: InlineSvgPaint<'a, N>,
    ) -> Self {
        Self {
            world,
            viewport: tree.viewport,
            paint_spaces,
            clip_chain: &tree.clip_chain,
            fragments: FragmentView::Published(&tree.fragments),
            diagnostics: &paint.diagnostics,
            metadata: &paint.paint_metadata,
            css_images,
            live_replaced_images,
            inline_svg: Some(inline_svg),
            boxes: &tree.boxes,
            scrollbar_controls: &tree.scrollbar_controls,
            transforms: PaintTransforms::Published(scroll),
        }
    }

    pub(crate) fn replaced_image(&self, id: LayoutBoxId) -> Option<Cow<'a, LayoutImageResource>> {
        let layout_box = &self.world.boxes[id];
        if let Some(Cow::Borrowed(image)) = layout_box.replaced_image {
            return Some(Cow::Borrowed(image));
        }
        if let Some(source) = layout_box.source()
            && let Some(kind) = layout_box
                .element_semantics()
                .and_then(|element| element.replaced)
        {
            if kind == LayoutReplacedKind::Svg {
                let svg = self.inline_svg.as_ref()?;
                let size = crate::pass::svg_viewport_size(layout_box);
                return self
                    .world
                    .inline_svg_layouts
                    .borrow_mut()
                    .update(id, size, |layout| {
                        debug_assert_eq!(layout.size, size);
                        if let Some(image) = &layout.image {
                            return image.clone().map(Cow::Owned);
                        }
                        if layout.input.is_none() {
                            layout.input = svg
                                .frozen
                                .and_then(|frozen| match self.transforms {
                                    PaintTransforms::LayoutPass(_) => frozen.result(source),
                                    PaintTransforms::Published(_) => {
                                        let owner = self.world.output_id(id);
                                        frozen
                                            .at(self.boxes[owner.index()].svg_layout?)
                                            .result
                                            .as_ref()
                                    }
                                })
                                .cloned();
                        }
                        let input = layout.resolve(svg.retain_world, |options| {
                            (svg.solve)(
                                svg.root,
                                self.viewport,
                                source,
                                &layout_box.style,
                                size,
                                options,
                            )
                        });
                        layout
                            .image
                            .get_or_insert_with(|| (svg.paint)(source, input.as_ref()?, size))
                            .clone()
                            .map(Cow::Owned)
                    });
            }
            if kind.is_live_paint_image() {
                return (self.live_replaced_images)(source, kind).map(Cow::Owned);
            }
        }
        layout_box.replaced_image.as_deref().map(Cow::Borrowed)
    }

    pub(crate) fn geometry(&self, index: usize) -> &LayoutBoxGeometry {
        &self.boxes[index].geometry
    }

    pub(crate) fn paint_space(&self, id: LayoutCoordinateSpaceId) -> PaintSpace {
        let space = self.paint_spaces[id.index()];
        if !id.is_scrolled_contents() {
            return space;
        }

        let scroller = &self.boxes[id.index() - 1];
        let grid = PaintPixelGrid::new(self.viewport.device_pixel_ratio);
        space.scrolled(scroller.scroll_extent.applied_offset, grid)
    }

    pub(crate) fn paint_space_of_lines(&self, id: LayoutBoxId) -> PaintSpace {
        let root_box = self.world.output_id(self.world.root);
        let layout_box = &self.boxes[self.world.boxes.index_of(id)];
        self.paint_space(layout_box.space_of_lines(root_box))
    }

    pub(crate) fn scrollbar_controls(&self, index: usize) -> Option<&LayoutScrollbarControls> {
        self.scrollbar_controls
            .get(self.boxes[index].scroll_extent.scrollbar_controls_index()?)
    }

    pub(crate) fn inline_fragments(&self, id: LayoutBoxId) -> &[LayoutFragment] {
        let range = self.metadata.boxes[self.world.boxes.index_of(id)]
            .inline_fragments
            .clone();
        match self.fragments {
            FragmentView::Published(store) => store.slice(range),
            FragmentView::Pass(fragments) => &fragments[range],
        }
    }

    pub(crate) fn fragment_runs(&self) -> impl Iterator<Item = &[LayoutFragment]> {
        let (pass, published) = match self.fragments {
            FragmentView::Published(store) => (None, Some(store)),
            FragmentView::Pass(fragments) => (Some(fragments), None),
        };
        pass.into_iter()
            .chain(published.into_iter().flat_map(crate::LayoutFragments::runs))
    }

    pub(crate) fn fragment(&self, id: LayoutFragmentId) -> &LayoutFragment {
        match self.fragments {
            FragmentView::Published(store) => store.by_id(id).expect("live fragment"),
            FragmentView::Pass(fragments) => &fragments[id.index()],
        }
    }

    pub(crate) fn resolved_transform_has_unsupported_3d(&self, id: LayoutBoxId) -> bool {
        let index = self.world.boxes.index_of(id);
        match self.transforms {
            PaintTransforms::LayoutPass(transforms) => transforms[index],
            PaintTransforms::Published(scroll) => scroll.resolved_transform(index),
        }
        .has_unsupported_3d
    }
}
