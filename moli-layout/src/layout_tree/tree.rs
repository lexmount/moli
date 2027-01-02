//! The retained layout tree and its memory-retention boundary.

use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    num::NonZeroU32,
    ops::Deref,
    sync::Arc,
};

use crate::{LayoutDisplay, LayoutError, LayoutListMarkerPosition, pass::InlineSvgViewport};

use super::PrincipalBoxIndex;
use super::model::{
    FramePlacement, FrozenCoordinateSpace, LayoutBoxGeometry, LayoutClipNode,
    LayoutCoordinateSpaceId, LayoutFragment, LayoutFragmentBoxModel, LayoutFragmentId,
    LayoutFragmentKind, LayoutOutputBoxId, LayoutPoint, LayoutQuad, LayoutScrollExtent,
    LayoutScrollbarControls, LayoutSize, LayoutTransform2D, LayoutUsedInsets, LayoutViewport,
};

fn allocation<T>(capacity: usize) -> usize {
    capacity.saturating_mul(size_of::<T>())
}

/// A source object without a CSS box, expressed in its owner's local space.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutObjectGeometry<N> {
    pub source: N,
    pub owner: LayoutOutputBoxId,
    pub quad: LayoutQuad,
}

impl<N> LayoutObjectGeometry<N> {
    pub(crate) fn place_in_box(&mut self, geometry: &LayoutBoxGeometry) {
        let content = geometry.content_box;
        let zoom = geometry.effective_zoom;
        self.quad.points = self
            .quad
            .points
            .map(|point| LayoutPoint::new(content.x + point.x * zoom, content.y + point.y * zoom));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CssSizingBox {
    Content,
    Border,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CssSizing {
    pub box_kind: CssSizingBox,
    pub horizontal: bool,
}

/// One node retained after a full layout pass. Scrolling can refresh its
/// viewport coordinates and scroll extent without rebuilding the box.
///
/// `geometry_source` associates ordinary CSSOM geometry with its source. A
/// split inline continuation can therefore share its originating source while
/// remaining a distinct box-tree node. `hit_source` is separate because a
/// generated pseudo box participates in hit testing as its originating DOM
/// element without manufacturing CSSOM rects for that element.
#[derive(Clone, Debug, PartialEq)]
pub struct FrozenLayoutBox<N> {
    /// Computed display used to construct this box.
    pub display: LayoutDisplay,
    /// Marker placement used when constructing the layout box.
    pub list_marker_position: LayoutListMarkerPosition,
    pub geometry: LayoutBoxGeometry,
    pub scroll_extent: LayoutScrollExtent,
    /// Base mapping at the last geometry publication. Use the tree's
    /// coordinate query to include subsequent scrolling.
    pub(crate) coordinate_space: FrozenCoordinateSpace,
    pub geometry_source: Option<N>,
    pub principal_source: Option<N>,
    pub hit_source: Option<N>,
    pub(crate) pseudo: Option<crate::LayoutPseudo>,
    /// Box selection and logical-axis orientation for CSSOM sizes, sampled
    /// with the geometry. `None` means no used size (for example, a non-replaced
    /// inline). Retaining this discriminator avoids consulting live display
    /// or box-sizing/writing-mode when an ordinary read reuses an older layout
    /// snapshot. This is interpretation metadata, not another copy of sizes.
    pub(crate) css_sizing: Option<CssSizing>,
    /// Physical insets for out-of-flow boxes in this layout, before transforms.
    pub(crate) positioned_insets: Option<LayoutUsedInsets>,
    /// A box that can own a self-painting layer for MouseEvent coordinates.
    pub(crate) is_event_layer: bool,
    /// Index into this tree's SVG layout publication.
    pub(crate) svg_layout: Option<InlineSvgLayoutId>,
    /// Shared with the numeric result. A placement update keeps these tracks.
    pub resolved_grid_tracks: Option<Arc<super::model::LayoutResolvedGridTracks>>,
}

/// Placement of a child browsing context in this Document's layout.
#[derive(Clone, Copy)]
pub struct FrozenEmbeddedFrame<N> {
    pub source: N,
    pub viewport: LayoutViewport,
    pub(crate) parent_box: LayoutOutputBoxId,
}

impl<N> FrozenEmbeddedFrame<N> {
    pub const fn parent_box(&self) -> LayoutOutputBoxId {
        self.parent_box
    }
}

impl<N> FrozenLayoutBox<N> {
    /// The space of the lines in this box, which move when it scrolls. The
    /// scrolling of the viewport moves the root box itself.
    pub(crate) fn space_of_lines(&self, root_box: LayoutOutputBoxId) -> LayoutCoordinateSpaceId {
        let space = self.geometry.coordinate_space;
        if self.scroll_extent.is_scroll_container && self.geometry.id != root_box {
            space.scrolled_contents()
        } else {
            space
        }
    }

    fn scroll_translation(&self) -> LayoutTransform2D {
        let offset = self.scroll_extent.applied_offset;
        LayoutTransform2D::translation(-offset.x, -offset.y)
    }
}

impl<N> Deref for FrozenLayoutBox<N> {
    type Target = LayoutBoxGeometry;

    fn deref(&self) -> &Self::Target {
        &self.geometry
    }
}

/// Retained footprint for one frozen layout tree.
///
/// The byte count is an allocation-capacity estimate for the tree's box,
/// fragment, source-provenance, scroll, transform, and clip storage. It
/// excludes allocator metadata and every pass-only diagnostic or paint value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutTreeRetentionMetrics {
    pub box_count: usize,
    pub fragment_count: usize,
    pub estimated_geometry_bytes: usize,
}

impl LayoutTreeRetentionMetrics {
    pub fn combined(self, other: Self) -> Self {
        Self {
            box_count: self.box_count.saturating_add(other.box_count),
            fragment_count: self.fragment_count.saturating_add(other.fragment_count),
            estimated_geometry_bytes: self
                .estimated_geometry_bytes
                .saturating_add(other.estimated_geometry_bytes),
        }
    }

    pub fn validate(self) -> Result<(), LayoutError> {
        validate_retention_metrics(self)
    }
}

/// Maximum geometry boxes retained in the single latest-layout snapshot.
pub const MAX_RETAINED_LAYOUT_BOXES: usize = 1_000_000;
/// Maximum fragments retained in the single latest-layout snapshot.
pub const MAX_RETAINED_LAYOUT_FRAGMENTS: usize = 4_000_000;
/// Maximum estimated allocation capacity retained by one frozen layout tree.
pub const MAX_RETAINED_LAYOUT_TREE_BYTES: usize = 256 * 1024 * 1024;

/// The outcome of reprojecting a published layout after scrolling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollProjectionRefresh {
    /// No matching snapshot with complete scroll inputs. Nothing was changed.
    Unavailable,
    /// The snapshot already reflects the current scroll offsets.
    Unchanged,
    /// The snapshot's scroll geometry was updated.
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InlineSvgLayoutId(NonZeroU32);

impl InlineSvgLayoutId {
    fn from_index(index: usize) -> Self {
        Self(NonZeroU32::new(u32::try_from(index + 1).expect("too many SVG layouts")).unwrap())
    }

    fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

#[derive(Clone)]
pub(crate) struct PublishedSvgLayout<N> {
    pub(crate) root: N,
    pub(crate) viewport: InlineSvgViewport,
    pub(crate) result: Option<Arc<crate::SvgLayoutResult<N>>>,
}

/// Measured viewports and solved layouts in one publication. Boxes address
/// their slot directly. Source lookups also serve DOM geometry queries.
#[derive(Clone)]
pub(crate) struct PublishedSvgLayouts<N> {
    pub(crate) layouts: Vec<PublishedSvgLayout<N>>,
    roots: HashMap<N, InlineSvgLayoutId>,
    owners: HashMap<N, (InlineSvgLayoutId, usize)>,
    payload: LayoutTreeRetentionMetrics,
}

impl<N: Copy + Debug + Eq + Hash> PublishedSvgLayouts<N> {
    pub(crate) fn new() -> Self {
        Self {
            layouts: Vec::new(),
            roots: HashMap::new(),
            owners: HashMap::new(),
            payload: LayoutTreeRetentionMetrics::default(),
        }
    }

    pub(crate) fn measure(
        &mut self,
        root: N,
        viewport: InlineSvgViewport,
    ) -> Option<InlineSvgLayoutId> {
        let std::collections::hash_map::Entry::Vacant(entry) = self.roots.entry(root) else {
            return None;
        };
        let id = InlineSvgLayoutId::from_index(self.layouts.len());
        entry.insert(id);
        self.layouts.push(PublishedSvgLayout {
            root,
            viewport,
            result: None,
        });
        Some(id)
    }

    pub(crate) fn insert(&mut self, id: InlineSvgLayoutId, result: Arc<crate::SvgLayoutResult<N>>) {
        let layout = &mut self.layouts[id.index()];
        debug_assert!(layout.result.is_none(), "each measured SVG has one result");
        for (index, element) in result.elements.iter().copied().enumerate().skip(1) {
            self.owners.insert(element, (id, index));
        }
        self.payload = self.payload.combined(result.retention_metrics());
        layout.result = Some(result);
    }

    pub(crate) fn at(&self, id: InlineSvgLayoutId) -> &PublishedSvgLayout<N> {
        &self.layouts[id.index()]
    }

    pub(crate) fn result(&self, root: N) -> Option<&Arc<crate::SvgLayoutResult<N>>> {
        self.at(*self.roots.get(&root)?).result.as_ref()
    }

    fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        let layouts = self
            .layouts
            .capacity()
            .saturating_mul(size_of::<PublishedSvgLayout<N>>());
        let roots = self
            .roots
            .capacity()
            .saturating_mul(size_of::<(N, InlineSvgLayoutId)>());
        self.payload.combined(LayoutTreeRetentionMetrics {
            estimated_geometry_bytes: size_of::<Self>()
                .saturating_add(layouts)
                .saturating_add(roots)
                .saturating_add(Self::owner_index_bytes(self.owners.capacity())),
            ..Default::default()
        })
    }

    fn owner_index_bytes(capacity: usize) -> usize {
        capacity.saturating_mul(size_of::<(N, (InlineSvgLayoutId, usize))>())
    }
}

/// DOM-independent layout tree produced by one complete pass.
///
/// The box tree is stored densely through parent IDs. Text/inline fragments,
/// coordinate spaces, clips, and scroll extents are canonical layout data:
/// they preserve results that cannot be reconstructed after the working tree,
/// Taffy caches, Parley state, and computed styles are dropped. Source and
/// hit-test indexes are derived from the box provenance and fragments.
/// Scrolling and compatible visual changes can refresh placement and scroll
/// extents in place. Box identities, local sizes and fragments survive.
pub struct FrozenLayoutTree<N> {
    source_root: N,
    pub viewport: LayoutViewport,
    pub viewport_scroll: LayoutPoint,
    pub content_size: LayoutSize,
    pub root_box: LayoutOutputBoxId,
    /// Dense box storage for this publication. Geometry and paint metadata
    /// use these indices, while tree relationships and fragment order are explicit.
    pub boxes: Vec<FrozenLayoutBox<N>>,
    pub(crate) principal_boxes: PrincipalBoxIndex,
    pub fragments: super::LayoutFragments,
    pub(crate) inline_box_models: Vec<LayoutFragmentBoxModel>,
    /// Control records are in box order and only present for boxes with geometry.
    pub(crate) scrollbar_controls: Vec<LayoutScrollbarControls>,
    /// Geometry for a split inline can span more than one physical box.
    /// Only those sources need an explicit order for their CSSOM fragments.
    pub(crate) split_inline_boxes: HashMap<N, Vec<LayoutOutputBoxId>>,
    pub(crate) image_sources: Vec<N>,
    /// Source/box relationships for `display: contents` nodes, which own no
    /// principal box but can still nominate rendered descendants for scroll.
    pub scroll_proxy_links: Vec<(N, LayoutOutputBoxId)>,
    pub object_geometry: Vec<LayoutObjectGeometry<N>>,
    pub(crate) published_svg_layouts: Option<Box<PublishedSvgLayouts<N>>>,
    viewport_coordinate_space: FrozenCoordinateSpace,
    pub clip_chain: Vec<LayoutClipNode>,
    embedded_frames: Vec<FrozenEmbeddedFrame<N>>,
    pub(crate) scroll_projection: Option<Box<crate::projection::ScrollProjection<N>>>,
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) fn install_svg_layouts(&mut self, published: Option<Box<PublishedSvgLayouts<N>>>) {
        debug_assert!(self.published_svg_layouts.is_none());
        if let Some(svg) = &published {
            for (index, layout) in svg.layouts.iter().enumerate() {
                self.boxes[layout.viewport.owner.index()].svg_layout =
                    Some(InlineSvgLayoutId::from_index(index));
            }
        }
        self.published_svg_layouts = published;
    }

    pub(crate) fn frame_slot(
        &self,
        owner: LayoutOutputBoxId,
    ) -> Option<(usize, &FrozenEmbeddedFrame<N>)> {
        let slot = self
            .embedded_frames
            .binary_search_by_key(&owner, |frame| frame.parent_box)
            .ok()?;
        Some((slot, &self.embedded_frames[slot]))
    }

    pub(crate) fn adopt_viewports(
        &mut self,
        previous: &mut Self,
        changed: Vec<InlineSvgViewport>,
        frames: HashMap<LayoutOutputBoxId, (usize, LayoutViewport)>,
    ) {
        self.embedded_frames = std::mem::take(&mut previous.embedded_frames);
        for (slot, viewport) in frames.into_values() {
            self.embedded_frames[slot].viewport = viewport;
        }
        self.object_geometry = std::mem::take(&mut previous.object_geometry);
        self.published_svg_layouts = previous.published_svg_layouts.take();
        if let Some(svg) = &mut self.published_svg_layouts {
            for viewport in changed {
                let slot = self.boxes[viewport.owner.index()]
                    .svg_layout
                    .expect("validated SVG owner");
                svg.layouts[slot.index()].viewport = viewport;
            }
        }
    }

    pub(crate) fn svg_owner(&self, element: N) -> Option<LayoutOutputBoxId> {
        let svg = self.published_svg_layouts.as_ref()?;
        let &(id, _) = svg.owners.get(&element)?;
        Some(svg.at(id).viewport.owner)
    }

    pub(crate) fn svg_viewport(&self, source: N) -> Option<&InlineSvgViewport> {
        let svg = self.published_svg_layouts.as_ref()?;
        Some(&svg.at(*svg.roots.get(&source)?).viewport)
    }

    pub(crate) fn svg_viewports(&self) -> impl Iterator<Item = (N, &InlineSvgViewport)> + '_ {
        self.published_svg_layouts.iter().flat_map(|svg| {
            svg.layouts
                .iter()
                .map(|layout| (layout.root, &layout.viewport))
        })
    }

    /// The measured viewport of an inline SVG whose object quads are needed
    /// for the first time in this publication.
    pub fn pending_svg_viewport(&self, source: N) -> Option<LayoutSize> {
        self.svg_viewport(source)
            .filter(|svg| !svg.geometry_projected)
            .map(|svg| svg.size)
    }

    pub fn pending_svg_viewports(&self) -> impl Iterator<Item = (N, LayoutSize)> + '_ {
        self.svg_viewports()
            .filter_map(|(source, svg)| (!svg.geometry_projected).then_some((source, svg.size)))
    }

    pub fn has_svg_viewports(&self) -> bool {
        self.published_svg_layouts.is_some()
    }

    /// Return changed SVGs to the measured, unsolved state. Keep the viewport
    /// slots so the next paint or geometry query can solve them on demand.
    /// Return whether the publication held any of the discarded results.
    pub(crate) fn invalidate_svg_layouts(
        &mut self,
        owners: impl Iterator<Item = LayoutOutputBoxId>,
    ) -> bool {
        let Some(svg) = &mut self.published_svg_layouts else {
            return false;
        };
        let mut projected = false;
        let mut solved = false;
        for owner in owners {
            let Some(id) = self.boxes[owner.index()].svg_layout else {
                continue;
            };
            let layout = &mut svg.layouts[id.index()];
            projected |= std::mem::take(&mut layout.viewport.geometry_projected);
            if let Some(result) = layout.result.take() {
                solved = true;
                for element in result.elements.iter().skip(1) {
                    svg.owners.remove(element);
                }
                let metrics = result.retention_metrics();
                svg.payload.box_count -= metrics.box_count;
                svg.payload.fragment_count -= metrics.fragment_count;
                svg.payload.estimated_geometry_bytes -= metrics.estimated_geometry_bytes;
            }
        }
        if projected {
            self.object_geometry.retain(|object| {
                self.boxes[object.owner.index()]
                    .svg_layout
                    .is_none_or(|id| svg.at(id).viewport.geometry_projected)
            });
        }
        projected || solved
    }

    /// Release embedded paint from the geometry publication after its working
    /// set is retired. A future paint must be projected from fresh inputs.
    pub fn discard_embedded_svg_paint(&mut self) {
        let Some(svg) = &mut self.published_svg_layouts else {
            return;
        };
        for layout in &mut svg.layouts {
            let Some(input) = layout.result.as_mut().and_then(Arc::get_mut) else {
                continue;
            };
            input.scene.discard_embedded_paint();
            for embedded in &mut input.embedded {
                if let Some(tree) = Arc::get_mut(&mut embedded.tree) {
                    tree.discard_embedded_svg_paint();
                }
            }
        }
    }

    pub fn svg_layout_result(&self, root: N) -> Option<&Arc<crate::SvgLayoutResult<N>>> {
        self.published_svg_layouts.as_ref()?.result(root)
    }

    pub fn svg_dom_metrics(&self, source: N) -> Option<crate::SvgDomMetrics> {
        let view = self.source_view(source);
        let frozen = view.tree.published_svg_layouts.as_ref()?;
        if let Some(input) = frozen.result(source) {
            return input.dom_metrics(0);
        }
        let &(id, index) = frozen.owners.get(&source)?;
        frozen.at(id).result.as_ref()?.dom_metrics(index)
    }

    /// The used CSS viewport of an outer SVG and its placement in this
    /// publication. Embedded CSS layouts contribute their local transforms.
    pub fn svg_viewport_coordinates(&self, source: N) -> Option<(LayoutSize, LayoutTransform2D)> {
        let view = self.source_view(source);
        let (size, local) = view.tree.local_svg_viewport_space(source)?;
        let to_viewport = view.viewport_space()?.local_to_viewport;
        Some((size, to_viewport.concatenate(local.local_to_viewport)))
    }

    /// The measured SVG viewports in this Document, including embedded CSS.
    pub fn svg_viewports_in_document(
        &self,
    ) -> impl Iterator<Item = (N, (LayoutSize, LayoutTransform2D))> + '_ {
        self.css_layout_trees()
            .flat_map(|(tree, _)| tree.svg_viewports())
            .filter_map(|(root, _)| Some((root, self.svg_viewport_coordinates(root)?)))
    }

    /// Whether a published CSS subtree inside SVG owns this source.
    pub fn contains_embedded_svg_css_source(&self, source: N) -> bool {
        self.embedded_svg_css_layout(source).is_some()
    }

    pub(super) fn may_have_object_geometry(&self, source: N) -> bool {
        // SvgLayoutResult::project emits only non-root elements. They are
        // already indexed for SVG DOM queries. Standalone trees can also
        // supply object geometry directly, without published SVG layouts.
        !self.object_geometry.is_empty()
            && self
                .published_svg_layouts
                .as_ref()
                .is_none_or(|svg| svg.owners.contains_key(&source))
    }

    pub(super) fn embedded_svg_css_layout(
        &self,
        source: N,
    ) -> Option<(N, &crate::InlineSvgEmbeddedLayout<N>)> {
        let frozen = self.published_svg_layouts.as_ref()?;
        let &(id, index) = frozen.owners.get(&source)?;
        let layout = frozen.at(id);
        Some((
            layout.root,
            layout.result.as_ref()?.embedded_layout_for_slot(index)?,
        ))
    }

    pub(super) fn css_layout_trees(&self) -> impl Iterator<Item = (&Self, Option<N>)> {
        let mut first = Some((self, None));
        let mut pending = Vec::new();
        std::iter::from_fn(move || {
            let (tree, owner) = first.take().or_else(|| pending.pop())?;
            if let Some(svg) = &tree.published_svg_layouts {
                for layout in &svg.layouts {
                    if let Some(input) = &layout.result {
                        // Only the outermost SVG has a box in the Document's
                        // numeric pass, even across nested foreignObjects.
                        let root = owner.or(Some(layout.root));
                        pending.extend(
                            input
                                .embedded
                                .iter()
                                .map(|embedded| (embedded.tree.as_ref(), root)),
                        );
                    }
                }
            }
            Some((tree, owner))
        })
    }

    pub(super) fn local_svg_viewport_space(
        &self,
        source: N,
    ) -> Option<(LayoutSize, FrozenCoordinateSpace)> {
        let viewport = self.svg_viewport(source)?;
        let geometry = self.box_geometry(viewport.owner)?;
        let mut space = self.coordinate_space(geometry.coordinate_space)?;
        let content = geometry.content_box;
        let zoom = f64::from(geometry.effective_zoom);
        let placement = LayoutTransform2D::translation(content.x, content.y)
            .concatenate(LayoutTransform2D::scale(zoom, zoom));
        space.local_to_viewport = space.local_to_viewport.concatenate(placement);
        space.local_to_viewport_ignoring_css_transforms = space
            .local_to_viewport_ignoring_css_transforms
            .concatenate(placement);
        Some((viewport.size, space))
    }

    /// Locate a published SVG by a descendant whose viewport quads are pending.
    pub fn pending_published_svg_layout(
        &self,
        element: N,
    ) -> Option<(N, &Arc<crate::SvgLayoutResult<N>>)> {
        let frozen = self.published_svg_layouts.as_ref()?;
        let &(id, _) = frozen.owners.get(&element)?;
        let layout = frozen.at(id);
        (!layout.viewport.geometry_projected).then_some((layout.root, layout.result.as_ref()?))
    }

    pub fn append_inline_svg_geometry(
        &mut self,
        root: N,
        layouts: Vec<crate::SvgLayoutUpdate<N>>,
    ) -> Result<(), LayoutError> {
        if layouts.is_empty() {
            return Ok(());
        }
        let mut metrics = self.retention_metrics();
        self.append_inline_svg_geometry_with_metrics(root, layouts, &mut metrics)
    }

    /// Admit solved SVG layouts and their viewport-relative quads together.
    /// The caller's metrics may already include other members of the page.
    /// On budget failure the published layouts and their projections are intact.
    pub fn append_inline_svg_geometry_with_metrics(
        &mut self,
        root: N,
        mut layouts: Vec<crate::SvgLayoutUpdate<N>>,
        metrics: &mut LayoutTreeRetentionMetrics,
    ) -> Result<(), LayoutError> {
        if self.source_root != root {
            return Err(LayoutError::NoLayoutSnapshot);
        }
        let multiple = layouts.len() > 1;
        let mut seen = HashSet::new();
        layouts.retain(|layout| {
            self.pending_svg_viewport(layout.root).is_some()
                && (!multiple || seen.insert(layout.root))
        });
        if layouts.is_empty() {
            return Ok(());
        }

        let svg = self
            .published_svg_layouts
            .as_mut()
            .expect("pending SVG layouts");
        let mut additional = 0usize;
        let mut owner_count = 0usize;
        let mut payload = LayoutTreeRetentionMetrics::default();
        for layout in &layouts {
            additional = additional.saturating_add(layout.objects.len());
            match (svg.result(layout.root), &layout.result) {
                (None, Some(result)) => {
                    owner_count =
                        owner_count.saturating_add(result.elements.len().saturating_sub(1));
                    payload = payload.combined(result.retention_metrics());
                }
                (Some(published), Some(result)) if !Arc::ptr_eq(published, result) => {
                    return Err(LayoutError::source_contract(
                        "SVG layout publication",
                        "quad projection uses a different SVG result",
                    ));
                }
                (None, None) if !layout.objects.is_empty() => {
                    return Err(LayoutError::source_contract(
                        "SVG layout publication",
                        "quad projection has no SVG result",
                    ));
                }
                _ => {}
            }
        }
        let capacity = self.object_geometry.capacity();
        let geometry_cost = |growth: usize| LayoutTreeRetentionMetrics {
            fragment_count: additional,
            estimated_geometry_bytes: growth.saturating_mul(size_of::<LayoutObjectGeometry<N>>()),
            ..Default::default()
        };
        let needed = self.object_geometry.len().saturating_add(additional);
        let estimated_growth = needed.saturating_sub(capacity);
        let mut updated = metrics.combined(payload);
        updated
            .combined(geometry_cost(estimated_growth))
            .validate()?;

        // Measured viewports already own slots. Only the descendant lookup
        // may need to grow when a result becomes available.
        let owner_capacity = svg.owners.capacity();
        let staged = if owner_count > owner_capacity - svg.owners.len() {
            let mut staged = svg.owners.clone();
            staged.reserve(owner_count);
            updated.estimated_geometry_bytes = updated.estimated_geometry_bytes.saturating_add(
                PublishedSvgLayouts::<N>::owner_index_bytes(staged.capacity() - owner_capacity),
            );
            updated
                .combined(geometry_cost(estimated_growth))
                .validate()?;
            Some(staged)
        } else {
            None
        };
        if estimated_growth != 0 {
            let mut geometry = Vec::with_capacity(needed);
            updated = updated.combined(geometry_cost(geometry.capacity() - capacity));
            updated.validate()?;
            geometry.append(&mut self.object_geometry);
            self.object_geometry = geometry;
        } else {
            updated = updated.combined(geometry_cost(0));
        }

        if let Some(staged) = staged {
            svg.owners = staged;
        }
        for layout in layouts {
            let id = svg.roots[&layout.root];
            if let Some(result) = layout.result
                && svg.at(id).result.is_none()
            {
                svg.insert(id, result);
            }

            let viewport = &mut svg.layouts[id.index()].viewport;
            viewport.geometry_projected = true;
            let owner = viewport.owner;
            let geometry = &self.boxes[owner.index()].geometry;
            self.object_geometry
                .extend(layout.objects.into_iter().map(|(source, quad)| {
                    let mut object = LayoutObjectGeometry {
                        source,
                        owner,
                        quad,
                    };
                    object.place_in_box(geometry);
                    object
                }));
        }
        *metrics = updated;
        Ok(())
    }

    /// Project admitted SVG results even when paint culled their CSS boxes.
    pub fn project_published_svg_geometry(
        &mut self,
        mut project: impl FnMut(&crate::SvgLayoutResult<N>) -> Vec<(N, LayoutQuad)>,
    ) -> Result<(), LayoutError> {
        let Some(published) = self.published_svg_layouts.as_ref() else {
            return Ok(());
        };
        let updates = published
            .layouts
            .iter()
            .filter_map(|layout| {
                if layout.viewport.geometry_projected {
                    return None;
                }
                Some(crate::SvgLayoutUpdate {
                    root: layout.root,
                    objects: project(layout.result.as_ref()?),
                    result: None,
                })
            })
            .collect();
        self.append_inline_svg_geometry(self.source_root(), updates)
    }

    /// Source root whose complete layout projection this member tree owns.
    pub const fn source_root(&self) -> N {
        self.source_root
    }

    pub(crate) fn box_bytes(layout_box: &FrozenLayoutBox<N>) -> usize {
        let fragment_bytes = allocation::<LayoutFragmentId>(layout_box.fragments.capacity());
        let grid_bytes = layout_box.resolved_grid_tracks.as_ref().map_or(0, |grid| {
            let numeric_bytes = [
                grid.rows.used_track_sizes.capacity(),
                grid.columns.used_track_sizes.capacity(),
            ]
            .into_iter()
            .fold(0usize, |bytes, capacity| {
                bytes.saturating_add(allocation::<f32>(capacity))
            });
            let line_name_bytes =
                [&grid.rows, &grid.columns]
                    .into_iter()
                    .fold(0usize, |bytes, tracks| {
                        let outer =
                            allocation::<Vec<String>>(tracks.explicit_line_names.capacity());
                        tracks.explicit_line_names.iter().fold(
                            bytes.saturating_add(outer),
                            |bytes, names| {
                                let atoms = allocation::<style::Atom>(names.capacity());
                                let retained_text = names
                                    .iter()
                                    .fold(0usize, |bytes, name| bytes.saturating_add(name.len()));
                                bytes.saturating_add(atoms).saturating_add(retained_text)
                            },
                        )
                    });
            // The Arc allocation includes its strong and weak reference counts.
            size_of::<super::model::LayoutResolvedGridTracks>()
                .saturating_add(2 * size_of::<usize>())
                .saturating_add(numeric_bytes)
                .saturating_add(line_name_bytes)
        });
        fragment_bytes.saturating_add(grid_bytes)
    }

    pub(crate) fn box_allocations(&self) -> usize {
        let count = || self.boxes.iter().map(Self::box_bytes).sum();
        match self.scroll_projection.as_deref() {
            Some(scroll) if scroll.publication.is_some() => {
                *scroll.allocation_bytes.get_or_init(count)
            }
            _ => count(),
        }
    }

    pub(crate) fn split_inline_allocations(&self) -> usize {
        self.split_inline_boxes.values().fold(
            allocation::<(N, Vec<LayoutOutputBoxId>)>(self.split_inline_boxes.capacity()),
            |bytes, boxes| bytes.saturating_add(allocation::<LayoutOutputBoxId>(boxes.capacity())),
        )
    }

    pub fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        let box_allocations = self.box_allocations();
        let own_estimated_geometry_bytes = std::mem::size_of::<Self>()
            .saturating_add(allocation::<FrozenLayoutBox<N>>(self.boxes.capacity()))
            .saturating_add(self.principal_boxes.allocation_size())
            .saturating_add(allocation::<N>(self.image_sources.capacity()))
            .saturating_add(self.fragments.estimated_bytes())
            .saturating_add(allocation::<LayoutScrollbarControls>(
                self.scrollbar_controls.capacity(),
            ))
            .saturating_add(self.split_inline_allocations())
            .saturating_add(allocation::<LayoutFragmentBoxModel>(
                self.inline_box_models.capacity(),
            ))
            .saturating_add(allocation::<(N, LayoutOutputBoxId)>(
                self.scroll_proxy_links.capacity(),
            ))
            .saturating_add(allocation::<LayoutClipNode>(self.clip_chain.capacity()))
            .saturating_add(box_allocations)
            .saturating_add(
                self.scroll_projection
                    .as_ref()
                    .map_or(0, |projection| projection.estimated_bytes()),
            );
        let own = LayoutTreeRetentionMetrics {
            box_count: self.boxes.len(),
            fragment_count: self.fragments.len(),
            estimated_geometry_bytes: own_estimated_geometry_bytes,
        };
        own.combined(self.embedded_retention())
    }

    pub(crate) fn embedded_retention(&self) -> LayoutTreeRetentionMetrics {
        let own = LayoutTreeRetentionMetrics {
            box_count: 0,
            fragment_count: self.object_geometry.len(),
            estimated_geometry_bytes: allocation::<LayoutObjectGeometry<N>>(
                self.object_geometry.capacity(),
            )
            .saturating_add(allocation::<FrozenEmbeddedFrame<N>>(
                self.embedded_frames.capacity(),
            )),
        };
        self.published_svg_layouts
            .as_ref()
            .map_or(own, |svg| own.combined(svg.retention_metrics()))
    }

    /// Rejects a tree that would make the single latest-layout slot an
    /// unbounded retained allocation.
    pub fn validate_retention_budget(&self) -> Result<(), LayoutError> {
        validate_retention_metrics(self.retention_metrics())
    }

    pub fn box_geometry(&self, id: LayoutOutputBoxId) -> Option<&LayoutBoxGeometry> {
        self.boxes
            .get(id.index())
            .map(|layout_box| &layout_box.geometry)
    }

    /// Resolve a frame's content origin using this Document's scroll projection.
    pub fn frame_placement(&self, id: LayoutOutputBoxId) -> Option<FramePlacement> {
        let geometry = self.box_geometry(id)?;
        let content = geometry.content_box;
        FramePlacement::from_content_origin(
            LayoutPoint::new(content.x, content.y),
            self.local_to_viewport(geometry.coordinate_space)?,
        )
    }

    pub fn fragment(&self, id: LayoutFragmentId) -> Option<&LayoutFragment> {
        self.fragments.by_id(id)
    }

    /// Local physical boxes for a box or inline fragment in this snapshot.
    pub fn fragment_box_model(&self, fragment: &LayoutFragment) -> Option<LayoutFragmentBoxModel> {
        match fragment.kind {
            LayoutFragmentKind::Box { box_id } => self.box_geometry(box_id).map(Into::into),
            LayoutFragmentKind::InlineBox { .. } => {
                let index = (fragment.inline_box_model?.get() - 1) as usize;
                self.inline_box_models.get(index).copied()
            }
            LayoutFragmentKind::Line { .. } | LayoutFragmentKind::Text { .. } => None,
        }
    }

    pub fn coordinate_space(&self, id: LayoutCoordinateSpaceId) -> Option<FrozenCoordinateSpace> {
        let Some(index) = id.index().checked_sub(1) else {
            return Some(self.viewport_coordinate_space);
        };
        let layout_box = self.boxes.get(index)?;
        let mut space = layout_box.coordinate_space;
        if id.is_scrolled_contents() {
            let scroll = layout_box.scroll_translation();
            space.local_to_viewport = space.local_to_viewport.concatenate(scroll);
            space.local_to_viewport_ignoring_css_transforms = space
                .local_to_viewport_ignoring_css_transforms
                .concatenate(scroll);
        }
        if let Some(offset) = self.local_scroll_translation(index) {
            space.local_to_viewport = space
                .local_to_viewport
                .translated_in_viewport(offset.visual);
            space.local_to_viewport_ignoring_css_transforms = space
                .local_to_viewport_ignoring_css_transforms
                .translated_in_viewport(offset.untransformed);
        }
        Some(space)
    }

    #[inline]
    fn local_scroll_translation(
        &self,
        index: usize,
    ) -> Option<&crate::projection::ScrollTranslation> {
        self.scroll_projection.as_ref()?.local_translation(index)
    }

    #[inline]
    pub(super) fn local_to_viewport(
        &self,
        id: LayoutCoordinateSpaceId,
    ) -> Option<LayoutTransform2D> {
        let Some(index) = id.index().checked_sub(1) else {
            return Some(self.viewport_coordinate_space.local_to_viewport);
        };
        let layout_box = self.boxes.get(index)?;
        let mut base = layout_box.coordinate_space.local_to_viewport;
        if id.is_scrolled_contents() {
            base = base.concatenate(layout_box.scroll_translation());
        }
        Some(
            self.local_scroll_translation(index)
                .map_or(base, |offset| base.translated_in_viewport(offset.visual)),
        )
    }

    pub fn scroll_extent(&self, id: LayoutOutputBoxId) -> Option<&LayoutScrollExtent> {
        self.boxes
            .get(id.index())
            .map(|layout_box| &layout_box.scroll_extent)
    }

    /// Returns the published control geometry and colors for a box with overlay scrollbars.
    pub fn scrollbar_controls(&self, id: LayoutOutputBoxId) -> Option<&LayoutScrollbarControls> {
        let index = self.scroll_extent(id)?.scrollbar_controls_index()?;
        self.scrollbar_controls.get(index)
    }

    pub fn embedded_frames(
        &self,
    ) -> impl ExactSizeIterator<Item = &FrozenEmbeddedFrame<N>> + DoubleEndedIterator {
        self.embedded_frames.iter()
    }

    /// Whether this Document has placement inputs for reprojecting scroll.
    pub fn has_scroll_projection(&self) -> bool {
        self.scroll_projection.is_some()
    }

    /// Refreshes viewport geometry, scrollbars, and sticky positions in place.
    /// The offsets are in the same CSS pixels consumed by LayoutSource.
    pub fn refresh_scroll_projection(
        &mut self,
        offset: impl Fn(N) -> LayoutPoint,
    ) -> Result<ScrollProjectionRefresh, LayoutError> {
        let Some(projection) = &mut self.scroll_projection else {
            return Ok(ScrollProjectionRefresh::Unavailable);
        };
        if projection.refresh(
            &mut self.boxes,
            &mut self.scrollbar_controls,
            &mut self.viewport_scroll,
            &offset,
        )? {
            Ok(ScrollProjectionRefresh::Changed)
        } else {
            Ok(ScrollProjectionRefresh::Unchanged)
        }
    }
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) fn new(
        source_root: N,
        viewport: LayoutViewport,
        viewport_scroll: LayoutPoint,
        content_size: LayoutSize,
        root_box: LayoutOutputBoxId,
        boxes: Vec<FrozenLayoutBox<N>>,
        fragments: Vec<LayoutFragment>,
        inline_box_models: Vec<LayoutFragmentBoxModel>,
        scroll_proxy_links: Vec<(N, LayoutOutputBoxId)>,
        viewport_coordinate_space: FrozenCoordinateSpace,
        clip_chain: Vec<LayoutClipNode>,
        embedded_frames: Vec<FrozenEmbeddedFrame<N>>,
    ) -> Self {
        Self {
            source_root,
            viewport,
            viewport_scroll,
            content_size,
            root_box,
            boxes,
            principal_boxes: PrincipalBoxIndex::default(),
            fragments: super::LayoutFragments::new(fragments),
            inline_box_models,
            scrollbar_controls: Vec::new(),
            split_inline_boxes: HashMap::new(),
            image_sources: Vec::new(),
            scroll_proxy_links,
            object_geometry: Vec::new(),
            published_svg_layouts: None,
            viewport_coordinate_space,
            clip_chain,
            embedded_frames,
            scroll_projection: None,
        }
    }
}

fn validate_retention_metrics(metrics: LayoutTreeRetentionMetrics) -> Result<(), LayoutError> {
    if metrics.box_count > MAX_RETAINED_LAYOUT_BOXES
        || metrics.fragment_count > MAX_RETAINED_LAYOUT_FRAGMENTS
        || metrics.estimated_geometry_bytes > MAX_RETAINED_LAYOUT_TREE_BYTES
    {
        return Err(LayoutError::TreeRetentionBudgetExceeded {
            boxes: metrics.box_count,
            fragments: metrics.fragment_count,
            estimated_bytes: metrics.estimated_geometry_bytes,
            max_boxes: MAX_RETAINED_LAYOUT_BOXES,
            max_fragments: MAX_RETAINED_LAYOUT_FRAGMENTS,
            max_bytes: MAX_RETAINED_LAYOUT_TREE_BYTES,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_tree_budget_reports_each_bounded_dimension() {
        for metrics in [
            LayoutTreeRetentionMetrics {
                box_count: MAX_RETAINED_LAYOUT_BOXES + 1,
                ..Default::default()
            },
            LayoutTreeRetentionMetrics {
                fragment_count: MAX_RETAINED_LAYOUT_FRAGMENTS + 1,
                ..Default::default()
            },
            LayoutTreeRetentionMetrics {
                estimated_geometry_bytes: MAX_RETAINED_LAYOUT_TREE_BYTES + 1,
                ..Default::default()
            },
        ] {
            assert!(matches!(
                validate_retention_metrics(metrics),
                Err(LayoutError::TreeRetentionBudgetExceeded { .. })
            ));
        }
        validate_retention_metrics(LayoutTreeRetentionMetrics {
            box_count: MAX_RETAINED_LAYOUT_BOXES,
            fragment_count: MAX_RETAINED_LAYOUT_FRAGMENTS,
            estimated_geometry_bytes: MAX_RETAINED_LAYOUT_TREE_BYTES,
        })
        .expect("each exact retention limit should be accepted");
    }
}
