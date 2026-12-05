//! The retained layout tree and its memory-retention boundary.

use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    ops::Deref,
    sync::Arc,
};

use crate::{LayoutDisplay, LayoutError, LayoutListMarkerPosition};

use super::model::{
    FramePlacement, FrozenCoordinateSpace, LayoutBoxGeometry, LayoutClipNode,
    LayoutCoordinateSpaceId, LayoutFragment, LayoutFragmentBoxModel, LayoutFragmentId,
    LayoutFragmentKind, LayoutOutputBoxId, LayoutPoint, LayoutQuad, LayoutScrollExtent,
    LayoutScrollbarControls, LayoutSize, LayoutTransform2D, LayoutViewport,
};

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
    #[cfg(feature = "molio")]
    pub(crate) pseudo: Option<crate::LayoutPseudo>,
    /// Box selection and logical-axis orientation for CSSOM sizes, sampled
    /// with the geometry. `None` means no used size (for example, a non-replaced
    /// inline). Retaining this discriminator avoids consulting live display
    /// or box-sizing/writing-mode when an ordinary read reuses an older layout
    /// snapshot. This is interpretation metadata, not another copy of sizes.
    pub(crate) css_sizing: Option<CssSizing>,
    pub resolved_grid_tracks: Option<super::model::LayoutResolvedGridTracks>,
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

    fn without(self, other: Self) -> Self {
        Self {
            box_count: self.box_count.saturating_sub(other.box_count),
            fragment_count: self.fragment_count.saturating_sub(other.fragment_count),
            estimated_geometry_bytes: self
                .estimated_geometry_bytes
                .saturating_sub(other.estimated_geometry_bytes),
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

/// Inputs retained by a frozen snapshot until a descendant requests geometry.
#[derive(Clone)]
pub(crate) struct FrozenInlineSvgInputs<N> {
    inputs: HashMap<N, Arc<crate::InlineSvgInput<N>>>,
    owners: HashMap<N, (N, usize)>,
    payload: LayoutTreeRetentionMetrics,
}

impl<N: Copy + Debug + Eq + Hash> FrozenInlineSvgInputs<N> {
    pub(crate) fn new() -> Self {
        Self {
            inputs: HashMap::new(),
            owners: HashMap::new(),
            payload: LayoutTreeRetentionMetrics::default(),
        }
    }

    pub(crate) fn insert(&mut self, root: N, input: Arc<crate::InlineSvgInput<N>>) {
        for (index, element) in input.elements.iter().copied().enumerate().skip(1) {
            self.owners.insert(element, (root, index));
        }
        self.payload = self.payload.combined(input.retention_metrics());
        let previous = self.inputs.insert(root, input);
        debug_assert!(
            previous.is_none(),
            "each frozen scene has one measured owner"
        );
    }

    pub(crate) fn input(&self, root: N) -> Option<&Arc<crate::InlineSvgInput<N>>> {
        self.inputs.get(&root)
    }

    fn remove(&mut self, root: N) {
        if let Some(input) = self.inputs.remove(&root) {
            self.payload = self.payload.without(input.retention_metrics());
            for element in input.elements.iter().copied().skip(1) {
                if self
                    .owners
                    .get(&element)
                    .is_some_and(|&(owner, _)| owner == root)
                {
                    self.owners.remove(&element);
                }
            }
        }
    }

    fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        let keys = self
            .inputs
            .capacity()
            .saturating_mul(std::mem::size_of::<(N, Arc<crate::InlineSvgInput<N>>)>());
        let owners = self
            .owners
            .capacity()
            .saturating_mul(std::mem::size_of::<(N, (N, usize))>());
        self.payload.combined(LayoutTreeRetentionMetrics {
            estimated_geometry_bytes: size_of::<Self>()
                .saturating_add(keys)
                .saturating_add(owners),
            ..Default::default()
        })
    }
}

/// DOM-independent layout tree produced by one complete pass.
///
/// The box tree is stored densely through parent IDs. Text/inline fragments,
/// coordinate spaces, clips, and scroll extents are canonical layout data:
/// they preserve results that cannot be reconstructed after the working tree,
/// Taffy caches, Parley state, and computed styles are dropped. Source and
/// hit-test indexes are derived from the box provenance and fragments.
/// A scroll refresh updates the coordinate mappings and scroll extents for
/// the existing box structure, local sizes, and fragments.
pub struct FrozenLayoutTree<N> {
    source_root: N,
    pub viewport: LayoutViewport,
    pub viewport_scroll: LayoutPoint,
    pub content_size: LayoutSize,
    pub root_box: LayoutOutputBoxId,
    /// Dense box storage for this publication. Geometry and paint metadata
    /// use these indices, while tree relationships and fragment order are explicit.
    pub boxes: Vec<FrozenLayoutBox<N>>,
    pub fragments: Vec<LayoutFragment>,
    inline_box_models: Vec<LayoutFragmentBoxModel>,
    /// Control records are in box order and only present for boxes with geometry.
    pub(crate) scrollbar_controls: Vec<LayoutScrollbarControls>,
    /// Geometry for a split inline can span more than one physical box.
    /// Only those sources need an explicit order for their CSSOM fragments.
    pub(crate) split_inline_boxes: HashMap<N, Vec<LayoutOutputBoxId>>,
    /// Source/box relationships for `display: contents` nodes, which own no
    /// principal box but can still nominate rendered descendants for scroll.
    pub scroll_proxy_links: Vec<(N, LayoutOutputBoxId)>,
    pub object_geometry: Vec<LayoutObjectGeometry<N>>,
    pub(crate) svg_viewports: HashMap<N, crate::pass::InlineSvgViewport>,
    pub(crate) frozen_inline_svg: Option<Box<FrozenInlineSvgInputs<N>>>,
    viewport_coordinate_space: FrozenCoordinateSpace,
    pub clip_chain: Vec<LayoutClipNode>,
    embedded_frames: Vec<FrozenEmbeddedFrame<N>>,
    pub(crate) scroll_projection: Option<Box<crate::projection::ScrollProjection<N>>>,
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    /// The measured viewport of an inline SVG whose object quads are needed
    /// for the first time in this publication.
    pub fn pending_svg_viewport(&self, source: N) -> Option<LayoutSize> {
        self.svg_viewports
            .get(&source)
            .filter(|svg| !svg.prepared)
            .map(|svg| svg.size)
    }

    pub fn pending_svg_viewports(&self) -> impl Iterator<Item = (N, LayoutSize)> + '_ {
        self.svg_viewports
            .iter()
            .filter_map(|(&source, svg)| (!svg.prepared).then_some((source, svg.size)))
    }

    pub fn has_svg_viewports(&self) -> bool {
        !self.svg_viewports.is_empty()
    }

    pub fn inline_svg_input(&self, root: N) -> Option<&Arc<crate::InlineSvgInput<N>>> {
        self.frozen_inline_svg.as_ref()?.input(root)
    }

    pub fn svg_dom_metrics(&self, source: N) -> Option<crate::SvgDomMetrics> {
        let frozen = self.frozen_inline_svg.as_ref()?;
        if let Some(input) = frozen.input(source) {
            return input.dom_metrics(0);
        }
        let &(root, index) = frozen.owners.get(&source)?;
        let input = frozen.input(root)?;
        input.dom_metrics(index).or_else(|| {
            input
                .embedded_layout_for_slot(index)?
                .tree
                .svg_dom_metrics(source)
        })
    }

    /// The used CSS viewport of an outer SVG and its placement in this
    /// publication. Embedded CSS layouts contribute their local transforms.
    pub fn svg_viewport_coordinates(&self, source: N) -> Option<(LayoutSize, LayoutTransform2D)> {
        if let Some((size, space)) = self.local_svg_viewport_space(source) {
            return Some((size, space.local_to_viewport));
        }
        let (root, subtree) = self.embedded_svg_css_layout(source)?;
        let (size, local) = subtree.tree.svg_viewport_coordinates(source)?;
        let outer = self
            .embedded_svg_css_space(root, subtree)?
            .local_to_viewport;
        Some((size, outer.concatenate(local)))
    }

    /// Whether a published CSS subtree inside SVG owns this source.
    pub fn contains_embedded_svg_css_source(&self, source: N) -> bool {
        self.embedded_svg_css_layout(source).is_some()
    }

    pub(super) fn embedded_svg_css_layout(
        &self,
        source: N,
    ) -> Option<(N, &crate::InlineSvgEmbeddedLayout<N>)> {
        let frozen = self.frozen_inline_svg.as_ref()?;
        let &(root, index) = frozen.owners.get(&source)?;
        Some((root, frozen.input(root)?.embedded_layout_for_slot(index)?))
    }

    /// Outer-to-inner embeddings on the way to a source's owning CSS tree.
    pub(super) fn embedded_svg_css_ancestry<'tree>(
        &'tree self,
        source: N,
    ) -> impl Iterator<Item = (&'tree Self, N, &'tree crate::InlineSvgEmbeddedLayout<N>)> {
        let embedding = move |tree: &'tree Self| {
            let (root, subtree) = tree.embedded_svg_css_layout(source)?;
            Some((tree, root, subtree))
        };
        std::iter::successors(embedding(self), move |&(_, _, subtree)| {
            embedding(&subtree.tree)
        })
    }

    pub(super) fn embedded_svg_css_space(
        &self,
        root: N,
        subtree: &crate::InlineSvgEmbeddedLayout<N>,
    ) -> Option<FrozenCoordinateSpace> {
        let (_, mut space) = self.local_svg_viewport_space(root)?;
        space.local_to_viewport = space.local_to_viewport.concatenate(subtree.to_svg_viewport);
        space.local_to_viewport_ignoring_css_transforms = space
            .local_to_viewport_ignoring_css_transforms
            .concatenate(subtree.to_svg_viewport);
        Some(space)
    }

    pub(super) fn local_svg_viewport_space(
        &self,
        source: N,
    ) -> Option<(LayoutSize, FrozenCoordinateSpace)> {
        let viewport = self.svg_viewports.get(&source)?;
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

    /// Locate a scene by the descendant identity from the sampled DOM.
    pub fn pending_frozen_svg_input(
        &self,
        element: N,
    ) -> Option<(N, &Arc<crate::InlineSvgInput<N>>)> {
        let frozen = self.frozen_inline_svg.as_ref()?;
        let &(root, _) = frozen.owners.get(&element)?;
        self.pending_svg_viewport(root)?;
        Some((root, frozen.input(root)?))
    }

    /// Publish object quads in the exact layout member that measured the SVG.
    /// Each input quad is local to its SVG viewport in unzoomed CSS pixels.
    pub fn append_svg_geometry(
        &mut self,
        root: N,
        scenes: Vec<(N, Vec<(N, LayoutQuad)>)>,
    ) -> Result<(), LayoutError> {
        let mut metrics = self.retention_metrics();
        self.append_svg_geometry_with_metrics(root, scenes, &mut metrics)
    }

    pub fn append_inline_svg_geometry(
        &mut self,
        root: N,
        layouts: Vec<crate::InlineSvgGeometry<N>>,
    ) -> Result<(), LayoutError> {
        if layouts.is_empty() {
            return Ok(());
        }
        let mut metrics = self.retention_metrics();
        self.append_inline_svg_geometry_with_metrics(root, layouts, &mut metrics)
    }

    pub fn append_inline_svg_geometry_with_metrics(
        &mut self,
        root: N,
        layouts: Vec<crate::InlineSvgGeometry<N>>,
        metrics: &mut LayoutTreeRetentionMetrics,
    ) -> Result<(), LayoutError> {
        let mut inputs = Vec::new();
        let scenes = layouts
            .into_iter()
            .map(|layout| {
                if let Some(input) = layout.input {
                    inputs.push((layout.root, input));
                }
                (layout.root, layout.objects)
            })
            .collect();
        self.append_svg_geometry_with_metrics(root, scenes, metrics)?;
        self.keep_inline_svg_inputs(inputs, metrics);
        Ok(())
    }

    fn keep_inline_svg_inputs(
        &mut self,
        inputs: Vec<(N, Arc<crate::InlineSvgInput<N>>)>,
        metrics: &mut LayoutTreeRetentionMetrics,
    ) {
        for (root, input) in inputs {
            if input.hit_targets.is_empty() || !self.svg_viewports.contains_key(&root) {
                continue;
            }
            if metrics
                .combined(input.retention_metrics())
                .validate()
                .is_err()
            {
                continue;
            }
            let before = self
                .frozen_inline_svg
                .as_ref()
                .map_or_else(LayoutTreeRetentionMetrics::default, |frozen| {
                    frozen.retention_metrics()
                });
            let frozen = self
                .frozen_inline_svg
                .get_or_insert_with(|| Box::new(FrozenInlineSvgInputs::new()));
            if frozen.input(root).is_some() {
                continue;
            }
            let capacity = frozen.inputs.capacity();
            let owner_capacity = frozen.owners.capacity();
            frozen.insert(root, input);
            let updated = metrics.without(before).combined(frozen.retention_metrics());
            if updated.validate().is_err() {
                frozen.remove(root);
                if frozen.inputs.is_empty() {
                    self.frozen_inline_svg = None;
                } else {
                    frozen.inputs.shrink_to(capacity);
                    frozen.owners.shrink_to(owner_capacity);
                    *metrics = metrics.without(before).combined(frozen.retention_metrics());
                }
            } else {
                *metrics = updated;
            }
        }
    }

    /// Resolve embedded SVG geometry even when paint culled its box. The SVG
    /// inputs remain available to point queries in this embedded CSS subtree.
    pub fn publish_frozen_svg_geometry(
        &mut self,
        mut project: impl FnMut(&crate::InlineSvgInput<N>) -> Vec<(N, LayoutQuad)>,
    ) -> Result<(), LayoutError> {
        let Some(frozen) = self.frozen_inline_svg.as_ref() else {
            return Ok(());
        };
        let scenes = frozen
            .inputs
            .iter()
            .filter_map(|(&root, input)| {
                self.pending_svg_viewport(root)?;
                Some(crate::InlineSvgGeometry {
                    root,
                    objects: project(input),
                    input: Some(input.clone()),
                })
            })
            .collect();
        self.append_inline_svg_geometry(self.source_root(), scenes)
    }

    /// Updates the caller's retained metrics for this exact tree on success.
    /// The metrics must include outstanding inputs and may include other
    /// Documents when the viewport budget covers the whole page.
    pub fn append_svg_geometry_with_metrics(
        &mut self,
        root: N,
        mut scenes: Vec<(N, Vec<(N, LayoutQuad)>)>,
        metrics: &mut LayoutTreeRetentionMetrics,
    ) -> Result<(), LayoutError> {
        if self.source_root != root {
            return Err(LayoutError::NoLayoutSnapshot);
        }
        let member = self;
        member.retain_pending_svg_scenes(&mut scenes);
        if scenes.is_empty() {
            return Ok(());
        }

        let additional = scenes
            .iter()
            .map(|(_, objects)| objects.len())
            .sum::<usize>();
        let capacity = member.object_geometry.capacity();
        let growth = member
            .object_geometry
            .len()
            .saturating_add(additional)
            .saturating_sub(capacity);
        let frozen_before = member
            .frozen_inline_svg
            .as_ref()
            .map_or_else(LayoutTreeRetentionMetrics::default, |frozen| {
                frozen.retention_metrics()
            });
        let released = member.frozen_inline_svg.as_ref().map_or_else(
            LayoutTreeRetentionMetrics::default,
            |frozen| {
                let mut count = 0;
                let mut released = LayoutTreeRetentionMetrics::default();
                for (source, _) in &scenes {
                    if let Some(input) = frozen.input(*source) {
                        count += 1;
                        released = released.combined(input.retention_metrics());
                    }
                }
                if count == frozen.inputs.len() {
                    frozen_before
                } else {
                    released
                }
            },
        );
        let geometry_size = std::mem::size_of::<LayoutObjectGeometry<N>>();
        let quads = |growth: usize| LayoutTreeRetentionMetrics {
            fragment_count: additional,
            estimated_geometry_bytes: growth.saturating_mul(geometry_size),
            ..Default::default()
        };
        metrics
            .without(released)
            .combined(quads(growth))
            .validate()?;

        member.apply_svg_geometry(scenes, additional);
        let frozen_after = member
            .frozen_inline_svg
            .as_ref()
            .map_or_else(LayoutTreeRetentionMetrics::default, |frozen| {
                frozen.retention_metrics()
            });
        let growth = member.object_geometry.capacity() - capacity;
        *metrics = metrics
            .without(frozen_before)
            .combined(frozen_after)
            .combined(quads(growth));
        Ok(())
    }

    fn retain_pending_svg_scenes(&self, scenes: &mut Vec<(N, Vec<(N, LayoutQuad)>)>) {
        let multiple = scenes.len() > 1;
        let mut seen = HashSet::new();
        scenes.retain(|(root, _)| {
            self.pending_svg_viewport(*root).is_some() && (!multiple || seen.insert(*root))
        });
    }

    /// Pass-local geometry is validated once after all frame members are built.
    pub(crate) fn record_painted_svg_geometry(
        &mut self,
        mut scenes: Vec<(N, Vec<(N, LayoutQuad)>)>,
    ) {
        self.retain_pending_svg_scenes(&mut scenes);
        let additional = scenes.iter().map(|(_, objects)| objects.len()).sum();
        self.apply_svg_geometry(scenes, additional);
    }

    fn apply_svg_geometry(&mut self, scenes: Vec<(N, Vec<(N, LayoutQuad)>)>, additional: usize) {
        self.object_geometry.reserve_exact(additional);
        for (source, objects) in scenes {
            let svg = self
                .svg_viewports
                .get_mut(&source)
                .expect("pending measured scene");
            svg.prepared = true;
            if let Some(frozen) = &mut self.frozen_inline_svg {
                frozen.remove(source);
                if frozen.inputs.is_empty() {
                    self.frozen_inline_svg = None;
                }
            }
            let owner = svg.owner;
            let geometry = &self.boxes[owner.index()].geometry;
            self.object_geometry
                .extend(objects.into_iter().map(|(source, quad)| {
                    let mut object = LayoutObjectGeometry {
                        source,
                        owner,
                        quad,
                    };
                    object.place_in_box(geometry);
                    object
                }));
        }
    }

    /// Source root whose complete layout projection this member tree owns.
    pub const fn source_root(&self) -> N {
        self.source_root
    }

    pub fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        fn allocation<T>(capacity: usize) -> usize {
            capacity.saturating_mul(std::mem::size_of::<T>())
        }

        let box_allocations = self.boxes.iter().fold(0usize, |bytes, layout_box| {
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
                                    let retained_text = names.iter().fold(0usize, |bytes, name| {
                                        bytes.saturating_add(name.len())
                                    });
                                    bytes.saturating_add(atoms).saturating_add(retained_text)
                                },
                            )
                        });
                numeric_bytes.saturating_add(line_name_bytes)
            });
            bytes
                .saturating_add(fragment_bytes)
                .saturating_add(grid_bytes)
        });
        let own_estimated_geometry_bytes = std::mem::size_of::<Self>()
            .saturating_add(allocation::<FrozenLayoutBox<N>>(self.boxes.capacity()))
            .saturating_add(allocation::<LayoutFragment>(self.fragments.capacity()))
            .saturating_add(allocation::<LayoutScrollbarControls>(
                self.scrollbar_controls.capacity(),
            ))
            .saturating_add(self.split_inline_boxes.values().fold(
                allocation::<(N, Vec<LayoutOutputBoxId>)>(self.split_inline_boxes.capacity()),
                |bytes, boxes| {
                    bytes.saturating_add(allocation::<LayoutOutputBoxId>(boxes.capacity()))
                },
            ))
            .saturating_add(allocation::<LayoutFragmentBoxModel>(
                self.inline_box_models.capacity(),
            ))
            .saturating_add(allocation::<LayoutObjectGeometry<N>>(
                self.object_geometry.capacity(),
            ))
            .saturating_add(allocation::<(N, crate::pass::InlineSvgViewport)>(
                self.svg_viewports.capacity(),
            ))
            .saturating_add(allocation::<(N, LayoutOutputBoxId)>(
                self.scroll_proxy_links.capacity(),
            ))
            .saturating_add(allocation::<LayoutClipNode>(self.clip_chain.capacity()))
            .saturating_add(allocation::<FrozenEmbeddedFrame<N>>(
                self.embedded_frames.capacity(),
            ))
            .saturating_add(box_allocations)
            .saturating_add(
                self.scroll_projection
                    .as_ref()
                    .map_or(0, |projection| projection.estimated_bytes()),
            );
        let own = LayoutTreeRetentionMetrics {
            box_count: self.boxes.len(),
            fragment_count: self
                .fragments
                .len()
                .saturating_add(self.object_geometry.len()),
            estimated_geometry_bytes: own_estimated_geometry_bytes,
        };
        self.frozen_inline_svg
            .as_ref()
            .map_or(own, |frozen| own.combined(frozen.retention_metrics()))
    }

    /// Rejects a tree that would make the single latest-layout slot an
    /// unbounded retained allocation.
    pub fn validate_retention_budget(&self) -> Result<(), LayoutError> {
        validate_retention_metrics(self.retention_metrics())
    }

    /// Prefer lazy inputs. If they would exceed the existing snapshot byte
    /// budget, materialize their quads before admitting the publication.
    pub fn validate_retention_budget_with_svg_fallback(
        &mut self,
        mut project: impl FnMut(&crate::InlineSvgInput<N>) -> Vec<(N, LayoutQuad)>,
    ) -> Result<(), LayoutError> {
        let mut metrics = self.retention_metrics();
        if metrics.estimated_geometry_bytes > MAX_RETAINED_LAYOUT_TREE_BYTES
            && metrics.box_count <= MAX_RETAINED_LAYOUT_BOXES
            && metrics.fragment_count <= MAX_RETAINED_LAYOUT_FRAGMENTS
            && self.materialize_frozen_svg_geometry(&mut project)
        {
            metrics = self.retention_metrics();
        }
        validate_retention_metrics(metrics)
    }

    pub fn materialize_frozen_svg_geometry(
        &mut self,
        project: &mut impl FnMut(&crate::InlineSvgInput<N>) -> Vec<(N, LayoutQuad)>,
    ) -> bool {
        let mut materialized = false;
        if let Some(frozen) = self.frozen_inline_svg.take() {
            let scenes = frozen
                .inputs
                .into_iter()
                .filter_map(|(root, input)| {
                    self.pending_svg_viewport(root)?;
                    Some((root, project(&input)))
                })
                .collect();
            self.record_painted_svg_geometry(scenes);
            materialized = true;
        }
        materialized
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
        self.fragments.get(id.index())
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
        let mut space = self.boxes.get(index)?.coordinate_space;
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
        let base = self.boxes.get(index)?.coordinate_space.local_to_viewport;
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
            fragments,
            inline_box_models,
            scrollbar_controls: Vec::new(),
            split_inline_boxes: HashMap::new(),
            scroll_proxy_links,
            object_geometry: Vec::new(),
            svg_viewports: HashMap::new(),
            frozen_inline_svg: None,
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
