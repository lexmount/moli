use crate::{
    DocumentLayoutServices, LayoutError, LayoutFlushReason, LayoutPassResult, LayoutSource,
    LayoutSourceUpdate, LayoutSourceUpdates, LayoutStyleResolver, LayoutViewport, LayoutWorld,
    PaintCaptureRequest, PaintSnapshot, PaintViewport, build_layout_world,
    builder::{BoxScope, InlineScope},
    form::prepare_form_controls,
    inline::prepare_inline_contexts,
    list::prepare_list_markers,
    overflow::LayoutResults,
    projection::{
        ProjectionPlan, RetainedOutput, ScopedOutput, ScreenLayoutPass, finish_layout_pass,
    },
    taffy_tree::{
        DocumentLayoutMode, compute_full_numeric_layout, prepare_world_layout,
        relayout_scope::{RelayoutRejection, RelayoutScope, ScopeAttempt},
    },
};
use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

#[cfg(test)]
mod relayout_scope_tests;

/// Products needed to place or paint an embedded browsing context. The
/// renderer keeps the child's local geometry with its Document.
pub struct EmbeddedFrameSnapshot<N> {
    pub paint: Option<PaintSnapshot>,
    pub css_image_references: Vec<crate::LayoutCssImageReference<N>>,
    pub(crate) retained_box_count: usize,
}

impl<N> EmbeddedFrameSnapshot<N> {
    #[must_use]
    pub const fn new(
        paint: Option<PaintSnapshot>,
        css_image_references: Vec<crate::LayoutCssImageReference<N>>,
    ) -> Self {
        Self {
            paint,
            css_image_references,
            retained_box_count: 0,
        }
    }
}

/// Paint demand for a child viewport sampled by its parent's capture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmbeddedFramePaintRequest {
    pub include_backgrounds: bool,
    /// The parent capture's bounds in child viewport coordinates.
    pub cull_rect: Option<crate::LayoutRect>,
    // The initial empty document has no color-scheme adjustment.
    pub(crate) owner_is_dark: Option<bool>,
}

impl EmbeddedFramePaintRequest {
    /// The initial empty document keeps a transparent canvas even in a dark frame.
    pub fn for_initial_empty_document(mut self) -> Self {
        self.owner_is_dark = None;
        self
    }

    pub fn capture(self) -> PaintCaptureRequest {
        PaintCaptureRequest {
            include_backgrounds: self.include_backgrounds,
            base_background_color: crate::PaintColor::TRANSPARENT,
            ..PaintCaptureRequest::viewport()
        }
    }
}

/// Renderer-owned bridge for one live embedded browsing context.
///
/// The parent numeric layout has already completed when this callback runs, so
/// `viewport` is the iframe's used content-box size rather than an attribute or
/// computed-style estimate. Implementations must return an owned, source-free
/// snapshot and must not run JavaScript, lifecycle work, or an event-loop turn.
/// A child can recursively lay out its own embedded Documents for the same
/// synchronous demand. Only the resulting geometry and paint cross this boundary.
pub trait EmbeddedFrameRenderer<N>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    /// The page traverses the published placements and schedules child
    /// Documents separately, so unchanged placements need no callbacks.
    fn uses_frame_tree(&self) -> bool {
        false
    }

    fn render_embedded_frame(
        &mut self,
        frame: N,
        viewport: LayoutViewport,
        paint: Option<EmbeddedFramePaintRequest>,
    ) -> Result<Option<EmbeddedFrameSnapshot<N>>, LayoutError>;
}

/// Resolves a subtree in its owning Document without crossing frame boundaries.
pub struct NoEmbeddedFrames;

impl<N> EmbeddedFrameRenderer<N> for NoEmbeddedFrames
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    fn uses_frame_tree(&self) -> bool {
        true
    }

    fn render_embedded_frame(
        &mut self,
        _frame: N,
        _viewport: LayoutViewport,
        _paint: Option<EmbeddedFramePaintRequest>,
    ) -> Result<Option<EmbeddedFrameSnapshot<N>>, LayoutError> {
        Ok(None)
    }
}

/// Which embedded Documents a pass must compute when their frame has a box.
/// Hidden frames without a layout box remain absent in both cases.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LayoutFrameCoverage {
    #[default]
    PositiveViewport,
    /// Includes zero-sized viewports whose descendants still have geometry.
    AllLayoutBoxes,
}

/// Inputs for one complete, synchronous layout demand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutPassRequest {
    pub viewport: LayoutViewport,
    pub reason: LayoutFlushReason,
    environment: crate::LayoutEnvironment,
    paint_capture: Option<PaintCaptureRequest>,
    frame_paint: Option<EmbeddedFramePaintRequest>,
    frame_coverage: LayoutFrameCoverage,
    retain_scroll_projection: bool,
    retain_screen_paint: bool,
    retain_published_paint: bool,
    retain_layout_world: bool,
}

impl LayoutPassRequest {
    pub const fn new(viewport: LayoutViewport, reason: LayoutFlushReason) -> Self {
        Self {
            viewport,
            reason,
            environment: crate::LayoutEnvironment {
                scrollbars_hidden: false,
            },
            paint_capture: None,
            frame_paint: None,
            frame_coverage: LayoutFrameCoverage::PositiveViewport,
            retain_scroll_projection: false,
            retain_screen_paint: false,
            retain_published_paint: false,
            retain_layout_world: false,
        }
    }

    /// Creates a demand that also projects the same world into owned paint input.
    pub const fn with_paint(viewport: LayoutViewport, reason: LayoutFlushReason) -> Self {
        Self::with_capture(viewport, reason, PaintCaptureRequest::viewport())
    }

    /// Creates a demand that projects a separate one-shot capture surface.
    pub const fn with_capture(
        viewport: LayoutViewport,
        reason: LayoutFlushReason,
        paint_capture: PaintCaptureRequest,
    ) -> Self {
        let mut request = Self::new(viewport, reason);
        request.paint_capture = Some(paint_capture);
        request
    }

    /// Sets document-wide runtime policy without changing authored CSS styles.
    pub const fn with_environment(mut self, environment: crate::LayoutEnvironment) -> Self {
        self.environment = environment;
        self
    }

    /// Captures a child viewport in its embedding element's paint context.
    pub fn with_frame_paint(
        viewport: LayoutViewport,
        reason: LayoutFlushReason,
        frame: EmbeddedFramePaintRequest,
    ) -> Self {
        let mut request = Self::with_capture(viewport, reason, frame.capture());
        request.frame_paint = Some(frame);
        request
    }

    /// Selects recursive frame geometry independently of paint demand.
    pub const fn with_frame_coverage(mut self, coverage: LayoutFrameCoverage) -> Self {
        self.frame_coverage = coverage;
        self
    }

    pub const fn frame_coverage(self) -> LayoutFrameCoverage {
        self.frame_coverage
    }

    /// Retains box placement inputs needed to update screen geometry after scrolling.
    pub const fn with_scroll_projection(mut self, retain: bool) -> Self {
        self.retain_scroll_projection = retain;
        self
    }

    pub const fn retains_scroll_projection(self) -> bool {
        self.retain_scroll_projection || self.retain_screen_paint || self.retain_published_paint
    }

    /// Keep the layout inputs needed to paint this screen publication again.
    pub const fn with_screen_paint(mut self, retain: bool) -> Self {
        self.retain_screen_paint = retain;
        self
    }

    pub const fn retains_screen_paint(self) -> bool {
        self.retain_screen_paint
    }

    /// Keep enough accepted layout and paint order to repaint the publication
    /// using live resources and shared browser artwork.
    pub const fn with_published_paint(mut self, retain: bool) -> Self {
        self.retain_published_paint = retain;
        self
    }

    pub const fn retains_published_paint(self) -> bool {
        self.retain_published_paint
    }

    /// Keep the working tree and numeric caches for a subsequent screen pass.
    pub const fn with_retained_layout_world(mut self) -> Self {
        self.retain_layout_world = true;
        self
    }

    pub const fn retains_layout_world(self) -> bool {
        self.retain_layout_world && !self.is_print_layout()
    }

    const fn is_print_layout(self) -> bool {
        matches!(self.reason, LayoutFlushReason::Print) || self.requests_pagination()
    }

    const fn requests_pagination(self) -> bool {
        matches!(
            self.paint_capture,
            Some(PaintCaptureRequest {
                region: crate::PaintCaptureRegion::PrintDocument,
                ..
            })
        )
    }

    /// Whether this demand also needs immutable software-paint input.
    pub const fn requests_paint(self) -> bool {
        self.paint_capture.is_some()
    }

    /// Whether paint snapshots for this demand should include CSS backgrounds.
    /// Layout-only demands return `true` so recursive renderers retain their
    /// normal paint defaults when no capture policy exists.
    pub const fn includes_backgrounds(self) -> bool {
        match self.paint_capture {
            Some(capture) => capture.include_backgrounds,
            None => true,
        }
    }
}

/// Inputs for one on-demand screenshot layout pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenshotLayoutRequest {
    /// Viewport and device scale to lay out and paint.
    pub viewport: PaintViewport,
}

impl ScreenshotLayoutRequest {
    /// Creates a screenshot layout request.
    pub const fn new(viewport: PaintViewport) -> Self {
        Self { viewport }
    }
}

/// Builds, lays out, and paints one synchronous source view into an owned snapshot.
///
/// The working box tree and Taffy caches are dropped before this function
/// returns. This convenience path consumes the frozen tree as well and returns
/// only DOM-neutral paint input.
pub fn build_screenshot_snapshot<S, R>(
    source: &S,
    styles: &mut R,
    services: &mut DocumentLayoutServices,
    request: ScreenshotLayoutRequest,
) -> Result<PaintSnapshot, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    build_layout_pass(
        source,
        styles,
        services,
        LayoutPassRequest::with_paint(request.viewport, LayoutFlushReason::Screenshot),
    )
    .and_then(LayoutPassResult::into_paint_snapshot)
}

/// Builds one complete layout result from a borrowed source view.
///
/// Style borrows and Taffy caches end with the pass. The result owns a frozen
/// tree, metrics, diagnostics and any requested paint products. A screen
/// publication can take the owned inputs for another paint projection.
pub fn build_layout_pass<S, R>(
    source: &S,
    styles: &mut R,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
) -> Result<LayoutPassResult<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    build_layout_pass_with_embedded_frames(source, styles, services, request, &mut NoEmbeddedFrames)
}

/// Builds one complete layout result and resolves embedded frame geometry after
/// the parent numeric layout has established their exact content viewports.
///
/// Child trees and immediate paint are composed into the parent snapshot.
/// The renderer retains each Document's working world separately.
pub fn build_layout_pass_with_embedded_frames<S, R, F>(
    source: &S,
    styles: &mut R,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
    frames: &mut F,
) -> Result<LayoutPassResult<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
    F: EmbeddedFrameRenderer<S::NodeId>,
{
    finish_prepared_layout_pass(
        prepare_layout_pass(source, styles, request)?,
        source,
        services,
        frames,
    )
}

/// Owned box construction and control preparation for one layout demand.
/// The style resolver can be released before shaping, geometry, and child
/// document layout consume this value.
pub struct PreparedLayoutPass<N>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    world: LayoutWorld<N>,
    request: LayoutPassRequest,
    started: Instant,
    measurement: u64,
    deferred: Option<(Instant, Instant)>,
    box_tree_elapsed: Duration,
    list_marker_elapsed: Duration,
    form_control_elapsed: Duration,
    retained_box_count: usize,
    pruned_source_count: usize,
    numeric_plan: NumericLayoutPlan<N>,
    document_output: Option<Box<ScopedOutput>>,
}

enum NumericLayoutPlan<N> {
    Document(DocumentLayoutMode),
    Scoped(Vec<BoxScope<N>>, Option<Box<ScopedOutput>>),
}

/// A complete retained box update includes every changed native and style
/// input since the world was last published. A subtree change requires
/// rechecking its descendants even when the root's primary style is equal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LayoutSourceChange<N> {
    Node(N),
    ElementStyle(N),
    Subtree(N),
    Scroll(N),
}

impl<N: Copy> LayoutSourceChange<N> {
    pub(crate) fn node(self) -> N {
        match self {
            Self::Node(node)
            | Self::ElementStyle(node)
            | Self::Subtree(node)
            | Self::Scroll(node) => node,
        }
    }
}

fn source_update_paths<S: LayoutSource>(
    source: &S,
    changes: &[LayoutSourceChange<S::NodeId>],
) -> Option<HashMap<S::NodeId, LayoutSourceUpdate>> {
    let root = source.root();
    let mut paths = HashMap::<_, LayoutSourceUpdate>::new();
    for &change in changes {
        let mut node = change.node();
        // Synthetic paths (e.g. an embedded SVG) lack the cascade's
        // descendant invalidation. Keep those style edits conservative.
        let mut scope = match change {
            LayoutSourceChange::ElementStyle(_) | LayoutSourceChange::Subtree(_) => {
                LayoutSourceUpdate::Subtree
            }
            LayoutSourceChange::Node(_) | LayoutSourceChange::Scroll(_) => LayoutSourceUpdate::Node,
        };
        for depth in 0.. {
            crate::error::check_layout_depth(depth).ok()?;
            paths
                .entry(node)
                .and_modify(|previous| *previous = (*previous).max(scope))
                .or_insert(scope);
            if node == root {
                break;
            }
            node = source.flat_parent(node)?;
            scope = LayoutSourceUpdate::Descendants;
        }
    }
    Some(paths)
}

/// Document-owned working tree with an optional index of its last publication.
pub struct RetainedLayoutWorld<N>
where
    N: Copy + std::fmt::Debug + Eq + Hash,
{
    pub(crate) world: LayoutWorld<N>,
    pub(crate) viewport: LayoutViewport,
    pub(crate) reusable_layout: bool,
    pub(crate) output: Option<Box<RetainedOutput>>,
    pub(crate) repaint_dependencies: Option<crate::projection::RepaintDependencies>,
}

impl<N: Copy + std::fmt::Debug + Eq + Hash> RetainedLayoutWorld<N> {
    pub(crate) fn from_numeric_layout(
        mut world: LayoutWorld<N>,
        viewport: LayoutViewport,
        reusable_layout: bool,
        overflow: Option<LayoutResults>,
    ) -> Self {
        // The changes belong to the completed pass. Never replay them on reuse.
        world.image_box_changes = ImageBoxChanges::new(false);
        world.changed_paint_order = false;
        world.native_grid_details = HashMap::new();
        // Track bounds and resolved names belong to the accepted numeric
        // result, including when a visual publication has no relayout roots.
        if !reusable_layout || world.numeric_tree.is_none() {
            world.table_structures = HashMap::new();
        }
        if !reusable_layout {
            world.release_numeric_cache_storage();
        } else if world.numeric_tree.is_some() {
            world.layout_results = overflow.map(Box::new);
        }
        Self {
            world,
            viewport,
            reusable_layout,
            output: None,
            repaint_dependencies: None,
        }
    }

    /// Whether the working tree was retained for another numeric layout pass.
    pub const fn can_reuse_layout(&self) -> bool {
        self.reusable_layout
    }

    pub fn has_paint(&self) -> bool {
        self.output
            .as_deref()
            .is_some_and(RetainedOutput::supports_paint)
    }

    pub fn has_full_paint(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|paint| paint.retains_resources())
    }

    fn take_scoped_output(
        &mut self,
        previous_roots: impl Iterator<Item = crate::LayoutBoxId>,
    ) -> Option<Box<ScopedOutput>> {
        if !self.output.as_deref()?.has_index() {
            return None;
        }
        Some(Box::new(ScopedOutput::new(
            self.output.take()?,
            &self.world,
            previous_roots,
        )))
    }

    /// Release the old publication's paint inputs while retaining layout caches.
    pub fn discard_paint(&mut self) {
        if let Some(paint) = self.output.take() {
            self.world.release_paint_storage(false, false);
            if paint.retains_resources() {
                self.world.inline_svg_layouts.get_mut().discard_paint();
            }
        }
    }

    fn into_layout_world(
        mut self,
        keep_index: bool,
    ) -> (LayoutWorld<N>, Option<Box<ScopedOutput>>) {
        if self.has_full_paint() {
            self.world.release_paint_storage(false, false);
            self.world.inline_svg_layouts.get_mut().discard_paint();
        }
        // A document refresh can reuse the publication only with unchanged
        // formatting links and stacking roles. No subtree order edit is
        // needed in that case, but the top layer still has to match.
        let output = if keep_index {
            self.take_scoped_output(std::iter::empty())
        } else {
            None
        };
        // A document refresh re-reads table styles. Only scoped edits
        // outside the table may reuse the accepted border conflicts.
        self.world.collapsed_table_borders.clear();
        (self.world, output)
    }
}

/// HTML image principals created or retired during box construction. A fresh
/// world reports all its images. A retained world omits unchanged bindings,
/// including those outside a scoped relayout. SVG has its own embedded CSS
/// trees, so their bindings survive until the viewport leaves the outer tree.
#[derive(Debug)]
pub struct ImageBoxChanges<N> {
    pub complete: bool,
    pub attached: Vec<N>,
    pub detached: Vec<N>,
    pub removed_svg_viewport: bool,
}

impl<N> ImageBoxChanges<N> {
    pub(crate) fn new(complete: bool) -> Self {
        Self {
            complete,
            attached: Vec::new(),
            detached: Vec::new(),
            removed_svg_viewport: false,
        }
    }
}

/// Pass-local numeric layout, before embedded frames and paint are projected.
pub struct MeasuredLayoutPass<N>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    prepared: PreparedLayoutPass<N>,
    inline_preparation_elapsed: Duration,
    reused_inline_contexts: usize,
    numeric_layout_elapsed: Duration,
    numeric_metrics: NumericLayoutMetrics,
    projection: ProjectionPlan,
    overflow_projection: Option<LayoutResults>,
    print_breaks: Option<Box<crate::PrintBreaks>>,
}

#[derive(Clone, Copy)]
pub(crate) struct InlineSvgViewport {
    pub(crate) owner: crate::LayoutOutputBoxId,
    pub(crate) size: crate::LayoutSize,
    pub(crate) clips_overflow: bool,
    pub(crate) geometry_projected: bool,
}

pub(crate) fn svg_viewport_size<N: Copy>(layout_box: &crate::LayoutBox<N>) -> crate::LayoutSize {
    let layout = layout_box.final_layout;
    let zoom = layout_box.style.effective_zoom();
    crate::LayoutSize::new(
        ((layout.size.width
            - layout.border.left
            - layout.border.right
            - layout.padding.left
            - layout.padding.right)
            / zoom)
            .max(0.0),
        ((layout.size.height
            - layout.border.top
            - layout.border.bottom
            - layout.padding.top
            - layout.padding.bottom)
            / zoom)
            .max(0.0),
    )
}

impl<N> MeasuredLayoutPass<N>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    pub fn box_count(&self) -> usize {
        self.prepared.world.len()
    }

    /// Bound the time between a synchronous numeric query and publication.
    /// The first request may include style work before box construction.
    pub fn defer_publication(&mut self, request: Instant) {
        self.prepared.deferred = Some((request, Instant::now()));
    }

    pub fn deferred_interval(&self) -> Option<(Instant, Instant)> {
        self.prepared.deferred
    }

    pub fn measurement_id(&self) -> u64 {
        self.prepared.measurement
    }

    pub fn may_have_svg_viewports(&self) -> bool {
        let roots = &self.prepared.world.svg_roots;
        roots.published || roots.rebind || !roots.changed.is_empty()
    }

    pub fn image_box_changes(&self) -> &ImageBoxChanges<N> {
        &self.prepared.world.image_box_changes
    }

    /// Numeric layout covers the outer CSS tree, including SVG viewport boxes.
    pub fn has_principal_box(&self, source: N) -> bool {
        self.prepared.world.source_mapping.contains_key(&source)
    }

    /// Commit the constraints against the source whose damage was just handled.
    pub fn accept_layout(&mut self, source: &impl LayoutSource<NodeId = N>) {
        let world = &mut self.prepared.world;
        if let Some(boundaries) = &mut world.relayout_boundaries {
            boundaries.accept(source, &world.boxes);
        }
    }

    /// Retain accepted numeric results when a newer layout demand supersedes this pass.
    pub fn into_retained_layout(self) -> Option<Box<RetainedLayoutWorld<N>>> {
        let Self {
            prepared,
            overflow_projection,
            ..
        } = self;
        let PreparedLayoutPass { world, request, .. } = prepared;
        (request.retains_layout_world() && crate::builder::can_retain_root(&world)).then(|| {
            Box::new(RetainedLayoutWorld::from_numeric_layout(
                world,
                request.viewport,
                true,
                overflow_projection,
            ))
        })
    }

    /// Apply the publication demand to a pass already solved for these inputs.
    pub fn with_publication_request(
        mut self,
        request: LayoutPassRequest,
    ) -> Result<Self, LayoutError> {
        let previous = self.prepared.request;
        if request.viewport != previous.viewport
            || request.environment != previous.environment
            || request.is_print_layout() != previous.is_print_layout()
        {
            return Err(LayoutError::source_contract(
                "layout publication",
                "numeric inputs changed",
            ));
        }
        // Resuming a measurement may change the output demand, but cannot
        // supply paint inputs that a scoped solve did not collect.
        self.prepared.request = request.with_published_paint(
            request.retains_published_paint() && previous.retains_published_paint(),
        );
        Ok(self)
    }

    /// Answer queries from a scoped update before publication. A document
    /// solve proceeds through the normal screen barrier, including embedded
    /// document geometry and post-layout resource work.
    pub fn answer_numeric_query(
        &self,
        query: &crate::LayoutQuery<N>,
    ) -> Option<crate::LayoutQueryAnswer<N>> {
        self.numeric_metrics.relayout_roots.first()?;
        let crate::LayoutQuery::OffsetSize { source } = *query else {
            return None;
        };
        let world = &self.prepared.world;
        let id = world.source_box(source)?;
        let item = &world.boxes[id];
        if id == world.root
            || world.is_viewport_defining_body(id)
            || item.inline_flattened
            || !matches!(
                item.kind,
                crate::LayoutBoxKind::PrincipalBlock
                    | crate::LayoutBoxKind::PrincipalFlowRoot
                    | crate::LayoutBoxKind::PrincipalFlex
                    | crate::LayoutBoxKind::PrincipalGrid
            )
            || matches!(
                item.style.display(),
                crate::LayoutDisplay::None | crate::LayoutDisplay::Contents
            )
            || item.is_replaced()
        {
            return None;
        }
        let size = item.final_layout.size;
        let zoom = item.style.effective_zoom();
        Some(crate::LayoutQueryAnswer::OffsetSize(Some(
            crate::LayoutSize::new(size.width / zoom, size.height / zoom),
        )))
    }

    /// Rebuild after style feedback, keeping the cost of the discarded layout.
    pub fn remeasure(
        self,
        services: &mut DocumentLayoutServices,
        prepare: impl FnOnce() -> Result<PreparedLayoutPass<N>, LayoutError>,
    ) -> Result<Self, LayoutError> {
        let Self {
            prepared,
            inline_preparation_elapsed,
            reused_inline_contexts,
            numeric_layout_elapsed,
            numeric_metrics,
            overflow_projection,
            ..
        } = self;
        let PreparedLayoutPass {
            world,
            started,
            box_tree_elapsed,
            list_marker_elapsed,
            form_control_elapsed,
            ..
        } = prepared;
        drop(world);
        drop(overflow_projection);
        let mut next = measure_prepared_layout_pass(prepare()?, services)?;
        next.prepared.started = started;
        next.prepared.box_tree_elapsed += box_tree_elapsed;
        next.prepared.list_marker_elapsed += list_marker_elapsed;
        next.prepared.form_control_elapsed += form_control_elapsed;
        next.inline_preparation_elapsed += inline_preparation_elapsed;
        next.reused_inline_contexts += reused_inline_contexts;
        next.numeric_layout_elapsed += numeric_layout_elapsed;
        next.numeric_metrics.accumulate(numeric_metrics);
        Ok(next)
    }

    /// A successful scoped relayout preserves outside sizes and excludes
    /// query containers from the scope itself.
    pub fn preserves_query_container_sizes(&self) -> bool {
        !self.numeric_metrics.relayout_roots.is_empty()
    }

    /// Untransformed content-box dimensions on the queryable physical axes.
    pub fn query_container_sizes(&self) -> impl Iterator<Item = (N, [Option<f32>; 2])> + '_ {
        let world = &self.prepared.world;
        world
            .boxes
            .values()
            .enumerate()
            .filter_map(|(index, layout_box)| {
                let source = layout_box.source()?;
                let axes = layout_box.size_query_axes()?;
                let size = crate::overflow::query_content_box_size(world, world.boxes.id_at(index));
                Some((
                    source,
                    [
                        axes.width.then_some(size.width),
                        axes.height.then_some(size.height),
                    ],
                ))
            })
    }
}

pub fn prepare_layout_pass<S, R>(
    source: &S,
    styles: &mut R,
    request: LayoutPassRequest,
) -> Result<PreparedLayoutPass<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    prepare_layout_pass_reusing(source, styles, request, None, None)
}

pub fn prepare_layout_pass_reusing<S, R>(
    source: &S,
    styles: &mut R,
    request: LayoutPassRequest,
    retained: Option<Box<RetainedLayoutWorld<S::NodeId>>>,
    changes: Option<&[LayoutSourceChange<S::NodeId>]>,
) -> Result<PreparedLayoutPass<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    prepare_layout_pass_reusing_with_updates(source, styles, request, retained, changes, None)
}

/// Use explicit changes to select a scoped relayout, or revalidate the
/// retained tree using the update view for its current flat tree.
pub fn prepare_layout_pass_reusing_with_updates<S, R>(
    source: &S,
    styles: &mut R,
    mut request: LayoutPassRequest,
    retained: Option<Box<RetainedLayoutWorld<S::NodeId>>>,
    changes: Option<&[LayoutSourceChange<S::NodeId>]>,
    updates: Option<&LayoutSourceUpdates<'_, S::NodeId>>,
) -> Result<PreparedLayoutPass<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let started = Instant::now();
    let phase_started = Instant::now();
    if request.is_print_layout() {
        request.environment.scrollbars_hidden = true;
    }
    let profile = moli_trace::cpu_profile_enabled();
    let measurement = if profile {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    } else {
        0
    };
    let _span = profile
        .then(|| tracing::info_span!(target: "moli_cpu_profile", "layout", measurement).entered());
    let reusable =
        retained.filter(|retained| request.retains_layout_world() && retained.can_reuse_layout());
    let prior_paint = reusable.as_ref().is_some_and(|prior| prior.has_paint());
    let mut document_output = None;
    let reused = if let Some(mut retained) = reusable {
        let viewport_changed = retained.viewport != request.viewport;
        // DOM damage does not describe media-query or viewport-unit changes.
        let changes = if viewport_changed { None } else { changes };
        retained
            .world
            .invalidate_inline_svg_layouts(source, changes, None);
        // An embedded CSS subtree can contain SVG references into the rest
        // of the Document. The CSS builder only needs damage in its own tree.
        let local_changes = changes
            .filter(|_| !source.root_is_document_element())
            .map(|changes| {
                let root = source.root();
                changes
                    .iter()
                    .copied()
                    .filter(|change| {
                        let node = change.node();
                        retained.world.source_box(node).is_some()
                            || retained.world.display_contents_mapping.contains_key(&node)
                            || std::iter::successors(Some(node), |&node| source.flat_parent(node))
                                .enumerate()
                                .take_while(|(depth, _)| {
                                    crate::error::check_layout_depth(*depth).is_ok()
                                })
                                .any(|(_, ancestor)| ancestor == root)
                    })
                    .collect::<Vec<_>>()
            });
        let changes = local_changes.as_deref().or(changes);
        let selection_started = profile.then(Instant::now);
        let edits = changes
            .filter(|_| !request.requests_paint())
            .and_then(|changes| {
                let world = &mut retained.world;
                crate::builder::select_relayout_scopes(source, styles, world, changes).or_else(
                    || {
                        if request.retains_scroll_projection()
                            && (!request.retains_screen_paint() || prior_paint)
                        {
                            crate::builder::inline_update_scope(source, styles, world, changes)
                                .map(|edit| vec![edit])
                        } else {
                            None
                        }
                    },
                )
            });
        if let Some(edits) = edits {
            retained.world.ordinary_blocks = false;
            let selection_us = selection_started.map(|t| t.elapsed().as_micros());
            let mut output =
                retained.take_scoped_output(edits.iter().filter_map(|edit| edit.previous_root()));
            let mut world = retained.world;
            let refresh_started = profile.then(Instant::now);
            // If construction rejects the edit, the partial world must
            // be discarded and rebuilt with the source still in hand.
            crate::builder::refresh_box_scopes(
                source,
                styles,
                &mut world,
                edits,
                output.as_mut().map(|o| &mut o.prefix),
            )?
            .map(|(scopes, count, pruned)| {
                if let Some(t) = refresh_started {
                    let members: usize = scopes
                        .iter()
                        .map(|scope| match scope {
                            BoxScope::Boundary(s) => s.members.len(),
                            BoxScope::Inline(s) => s.members.len(),
                            BoxScope::RemovedPositioned(_) => 0,
                        })
                        .sum();
                    tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_refresh",
                        root = ?scopes[0].root(), root_count = scopes.len(), member_count = members,
                        selection_us, refresh_us = t.elapsed().as_micros());
                }
                if let Some(output) = &mut output {
                    output
                        .roots
                        .extend(scopes.iter().filter_map(|scope| match scope {
                            BoxScope::RemovedPositioned(_) => None,
                            _ => Some(scope.root()),
                        }));
                }
                let plan = NumericLayoutPlan::Scoped(scopes, output);
                (world, count, pruned, plan)
            })
        } else {
            let keep_index = !request.requests_paint()
                && request.retains_scroll_projection()
                && !viewport_changed
                && retained.world.environment == request.environment;
            let previous_policy = retained.world.viewport_scroll_policy;
            let (mut world, prior) = retained.into_layout_world(keep_index);
            if viewport_changed {
                // Shaped inputs can survive. Recheck sizes and line placement.
                world.inline_numeric_reuse = None;
            }
            // Embedded SVG content has its own layout root and receives
            // explicit changes from the enclosing SVG world.
            let paths = changes
                .filter(|_| updates.is_none())
                .and_then(|changes| source_update_paths(source, changes));
            let query_path = |node| paths.as_ref()?.get(&node).copied();
            let local_updates = paths
                .as_ref()
                .map(|_| &query_path as &LayoutSourceUpdates<'_, S::NodeId>);
            let updates = if viewport_changed {
                None
            } else {
                updates.or(local_updates)
            };
            let refreshed =
                crate::builder::refresh_block_styles(source, styles, &mut world, changes, updates)?;
            let updated = if let Some(stats) = refreshed {
                Some(stats)
            } else {
                world.ordinary_blocks = false;
                crate::builder::update_layout_world(source, styles, &mut world, updates)?
            };
            updated.map(|(count, pruned, mut mode)| {
                if viewport_changed {
                    mode = DocumentLayoutMode::Fresh;
                }
                if world.numeric_tree.is_some()
                    && !world.changed_paint_order
                    && previous_policy == world.viewport_scroll_policy
                {
                    document_output = prior;
                }
                (world, count, pruned, NumericLayoutPlan::Document(mode))
            })
        }
    } else {
        None
    };
    let (mut world, retained_box_count, pruned_source_count, mut numeric_plan) = match reused {
        Some(reused) => reused,
        None => (
            build_layout_world(source, styles)?,
            0,
            0,
            NumericLayoutPlan::Document(DocumentLayoutMode::Fresh),
        ),
    };
    // A local edit does not resample released resources outside its scope.
    if !prior_paint
        && request.retains_published_paint()
        && !matches!(numeric_plan, NumericLayoutPlan::Document(_))
    {
        request = request
            .with_scroll_projection(true)
            .with_published_paint(false);
    }
    world.environment = request.environment;
    let box_tree_elapsed = phase_started.elapsed();
    debug_assert!(
        world
            .viewport_scroll_policy
            .defining_body()
            .is_none_or(|body| world.box_by_id(body).is_some()),
        "viewport policy must retain only a live pass-local body box identity"
    );
    let phase_started = Instant::now();
    let prepare_special =
        !world.ordinary_blocks && matches!(numeric_plan, NumericLayoutPlan::Document(_));
    if prepare_special && prepare_list_markers(&mut world)? {
        numeric_plan = NumericLayoutPlan::Document(DocumentLayoutMode::Fresh);
    }
    let list_marker_elapsed = phase_started.elapsed();
    let phase_started = Instant::now();
    if prepare_special {
        prepare_form_controls(&mut world, styles)?;
    }
    let form_control_elapsed = phase_started.elapsed();
    Ok(PreparedLayoutPass {
        world,
        request,
        started,
        measurement,
        deferred: None,
        box_tree_elapsed,
        list_marker_elapsed,
        form_control_elapsed,
        retained_box_count,
        pruned_source_count,
        numeric_plan,
        document_output,
    })
}

pub fn finish_prepared_layout_pass<S, F>(
    prepared: PreparedLayoutPass<S::NodeId>,
    source: &S,
    services: &mut DocumentLayoutServices,
    frames: &mut F,
) -> Result<LayoutPassResult<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    F: EmbeddedFrameRenderer<S::NodeId>,
{
    finish_measured_layout_pass(
        measure_prepared_layout_pass(prepared, services)?,
        source,
        frames,
        crate::InlineSvgConsumers::default(),
    )
}

pub fn measure_prepared_layout_pass<N>(
    mut prepared: PreparedLayoutPass<N>,
    services: &mut DocumentLayoutServices,
) -> Result<MeasuredLayoutPass<N>, LayoutError>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    let measurement = prepared.measurement;
    let _span = (measurement != 0)
        .then(|| tracing::info_span!(target: "moli_cpu_profile", "layout", measurement).entered());
    let mut plan = std::mem::replace(
        &mut prepared.numeric_plan,
        NumericLayoutPlan::Document(DocumentLayoutMode::Fresh),
    );
    let world = &mut prepared.world;
    let retain_inline = prepared.request.retains_layout_world();
    if retain_inline {
        world
            .relayout_boundaries
            .get_or_insert_with(Default::default);
        let fonts = services.font_inputs();
        if world.retained_inline_fonts.as_deref() != Some(&fonts) {
            for layout_box in world.boxes.values_mut() {
                layout_box.inline_layout = None;
            }
            world.inline_numeric_reuse = None;
            world.retained_inline_fonts = Some(Box::new(fonts));
            if matches!(plan, NumericLayoutPlan::Scoped(..)) {
                RelayoutRejection::ExternalInputsChanged.trace("dispatch", None);
            }
            if world
                .numeric_tree
                .as_ref()
                .is_some_and(|tree| !tree.covers(world.len()))
            {
                world.numeric_tree = None;
                world.compact_reachable();
            }
            plan = NumericLayoutPlan::Document(DocumentLayoutMode::Fresh);
        }
        if let Some(numeric) = &mut world.inline_numeric_reuse {
            numeric.begin_pass();
        } else {
            world.inline_numeric_reuse = Some(Box::new(crate::inline::InlineNumericReuse::new()));
        }
    }
    // A settled block edit cannot change source ownership or any parent
    // link. Both the construction and numeric trees were validated earlier.
    if (matches!(plan, NumericLayoutPlan::Document(_)) && !world.ordinary_blocks)
        || world.numeric_tree.is_none()
    {
        world.validate_invariants()?;
    }
    match plan {
        NumericLayoutPlan::Scoped(scopes, output) => {
            measure_relayout_scopes(prepared, services, scopes, output)
        }
        NumericLayoutPlan::Document(mode) => {
            measure_document_layout(prepared, services, mode, None)
        }
    }
}

#[cold]
#[inline(never)]
fn measure_relayout_scopes<N>(
    mut prepared: PreparedLayoutPass<N>,
    services: &mut DocumentLayoutServices,
    scopes: Vec<BoxScope<N>>,
    mut output: Option<Box<ScopedOutput>>,
) -> Result<MeasuredLayoutPass<N>, LayoutError>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    let world = &mut prepared.world;
    let phase = Instant::now();
    let mut reused_inline_contexts = 0;
    let mut relayout_roots = Vec::with_capacity(scopes.len());
    let mut batch_members = Vec::new();
    for scope in &scopes {
        let root = scope.root();
        relayout_roots.push(root);
        if let BoxScope::Boundary(boundary) = scope {
            if scopes.len() > 1 {
                batch_members.extend(boundary.members.iter().copied());
            }
            let root_inline_owner = world.boxes[root].inline_context_owner;
            reused_inline_contexts +=
                crate::inline::prepare_inline_contexts_for_boxes(world, services, true, Some(root));
            world.boxes[root].inline_context_owner = root_inline_owner;
        }
    }
    let inline_preparation_elapsed = phase.elapsed();
    let phase = Instant::now();
    let mut pending = scopes.into_iter();
    let attempt = loop {
        let attempt = match pending.next().expect("nonempty relayout") {
            BoxScope::Boundary(boundary) => boundary.measure(world)?,
            BoxScope::RemovedPositioned(_) => RelayoutScope::finish_removal(world),
            BoxScope::Inline(scope) => {
                debug_assert_eq!(relayout_roots.len(), 1);
                return measure_document_layout(
                    prepared,
                    services,
                    DocumentLayoutMode::Retained {
                        invalidated: Vec::new(),
                    },
                    Some((scope, output)),
                );
            }
        };
        if pending.len() == 0 || matches!(attempt, ScopeAttempt::RetryDocument(_)) {
            break attempt;
        }
        // A disjoint batch always keeps its accepted numeric topology.
        debug_assert!(matches!(
            attempt,
            ScopeAttempt::Applied {
                graph_rebuilt: false
            }
        ));
    };
    let (numeric_metrics, overflow_projection) = match attempt {
        ScopeAttempt::Applied { graph_rebuilt } => {
            // clear_layout_caches marked every member in LayoutResults.
            // Each trial checked that its numeric writes stayed in those
            // members. Resolve their shared ancestors once, after acceptance.
            let overflow_started = Instant::now();
            let mut overflow = *world
                .layout_results
                .take()
                .expect("validated layout results");
            let affected = overflow.refresh(world, prepared.request.viewport, &[]);
            let overflow_detection_elapsed = overflow_started.elapsed();
            if moli_trace::cpu_profile_enabled() {
                tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_overflow",
                    root_count = relayout_roots.len(), affected_count = affected.len(),
                    overflow_us = overflow_detection_elapsed.as_micros());
            }
            if let Some(output) = &mut output {
                output.affected = affected;
            }
            (
                NumericLayoutMetrics {
                    pass_count: 1,
                    first_pass_elapsed: overflow_started.duration_since(phase),
                    overflow_detection_elapsed,
                    reused_tree: !graph_rebuilt,
                    reused_overflow_projection: true,
                    relayout_roots,
                    ..NumericLayoutMetrics::default()
                },
                Some(overflow),
            )
        }
        ScopeAttempt::RetryDocument(DocumentLayoutMode::Retained { invalidated }) => {
            // A retry must include the other edits, even roots not yet
            // measured when an earlier root changed its outer contribution.
            let invalidated = if batch_members.is_empty() {
                invalidated
            } else {
                batch_members
            };
            // Preparation already updated all inputs inside the closed edit.
            // Reflow from the viewport, invalidating the changed paths and
            // tracking any siblings moved by the new outer contribution.
            if let Some(inline) = &mut world.inline_numeric_reuse {
                for &id in &invalidated {
                    inline.discard_owner(id);
                }
            }
            compute_screen_layout(
                world,
                prepared.request.viewport,
                true,
                &invalidated,
                output.as_deref_mut(),
            )?
        }
        ScopeAttempt::RetryDocument(DocumentLayoutMode::Fresh) => {
            let trial_elapsed = phase.elapsed();
            world.inline_numeric_reuse = Some(Box::new(crate::inline::InlineNumericReuse::new()));
            let mut measured =
                measure_document_layout(prepared, services, DocumentLayoutMode::Fresh, None)?;
            measured.inline_preparation_elapsed += inline_preparation_elapsed;
            measured.numeric_layout_elapsed += trial_elapsed;
            return Ok(measured);
        }
    };
    Ok(MeasuredLayoutPass {
        prepared,
        inline_preparation_elapsed,
        reused_inline_contexts,
        numeric_layout_elapsed: phase.elapsed(),
        projection: ProjectionPlan::Scoped(
            output.filter(|_| numeric_metrics.reused_overflow_projection),
        ),
        numeric_metrics,
        overflow_projection,
        print_breaks: None,
    })
}

fn measure_document_layout<N>(
    mut prepared: PreparedLayoutPass<N>,
    services: &mut DocumentLayoutServices,
    mode: DocumentLayoutMode,
    inline_scope: Option<(InlineScope, Option<Box<ScopedOutput>>)>,
) -> Result<MeasuredLayoutPass<N>, LayoutError>
where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    let world = &mut prepared.world;
    let retain_inline = prepared.request.retains_layout_world();
    let (reuse_numeric_layout, mut invalidated) = match mode {
        DocumentLayoutMode::Fresh => (false, Vec::new()),
        DocumentLayoutMode::Retained { invalidated } => (true, invalidated),
    };
    let phase_started = Instant::now();
    let reused_inline_contexts = if retain_inline {
        crate::inline::prepare_inline_contexts_for_boxes(
            world,
            services,
            true,
            inline_scope.as_ref().map(|(s, _)| s.root),
        )
    } else {
        prepare_inline_contexts(world, services);
        0
    };
    let inline_preparation_elapsed = phase_started.elapsed();
    let phase_started = Instant::now();
    let scoped = inline_scope.is_some();
    let mut scoped_output = prepared.document_output.take();
    let mut stable_order =
        reuse_numeric_layout && (invalidated.is_empty() || world.ordinary_blocks);
    if let Some((scope, output)) = inline_scope {
        crate::taffy_tree::reconnect_scope(world, scope.root, &scope.members)?;
        scoped_output = output;
        // Keep accepted line and table geometry outside the refreshed stream.
        for id in scope.members {
            world.boxes[id].prepare_element_overflow();
            invalidated.push(id);
        }
    } else {
        // Only a validated inline edit may carry local results across a
        // topology change. Other document solves need a matching graph.
        if world.numeric_tree.is_none() {
            world.layout_results = None;
        }
        prepare_numeric_styles(world, reuse_numeric_layout, &mut invalidated);
        // Only simple text still paints in the same order after rewrapping.
        stable_order &= invalidated.iter().all(|&id| {
            let item = &world.boxes[id];
            !crate::table::is_table_root(item.kind) && item.has_stable_inline_order()
        });
        if let Some(output) = &mut scoped_output {
            output.record_limit = world.len() / 2;
        }
    }
    let request = prepared.request;
    let (numeric_metrics, overflow_projection, print_breaks) = if request.is_print_layout() {
        let (metrics, breaks) = compute_print_layout(world, request)?;
        (metrics, None, breaks)
    } else {
        let (metrics, overflow) = compute_screen_layout(
            world,
            request.viewport,
            reuse_numeric_layout,
            &invalidated,
            scoped_output.as_deref_mut(),
        )?;
        (metrics, overflow, None)
    };
    if world.numeric_tree.is_none() {
        world.inline_static_positions.clear();
        world.inline_containing_edges.clear();
    }
    let numeric_layout_elapsed = phase_started.elapsed();
    if moli_trace::cpu_profile_enabled() {
        tracing::info!(
            target: "moli_cpu_profile",
            stage = "layout_numeric_cache",
            box_count = world.len(),
            cache_count = world.box_caches.len(),
            cache_capacity = world.box_caches.capacity(),
            box_index_slots = world.len(),
            // These fields belong to the box allocation, not a separate index.
            embedded_index_field_bytes = world.boxes.capacity()
                * std::mem::size_of::<Option<std::num::NonZeroU32>>(),
            estimated_cache_bytes = world.box_caches.capacity()
                * std::mem::size_of::<taffy::Cache>(),
            retained_inline_layout_hits = world.inline_numeric_reuse.as_deref()
                .map_or(0, crate::inline::InlineNumericReuse::hits),
            retained_inline_measurement_hits = world.inline_numeric_reuse.as_deref()
                .map_or(0, crate::inline::InlineNumericReuse::measurement_hits),
        );
    }
    // Full constraints may move a handful of boxes. Publish their
    // refreshed overflow closure through the same guarded patch path.
    // Dense edits are cheaper to emit sequentially than to sort and map.
    let projection = if scoped
        || (stable_order
            && numeric_metrics.reused_tree
            && numeric_metrics.reused_overflow_projection
            && numeric_metrics.affected_count * 2 < world.len())
    {
        ProjectionPlan::Scoped(scoped_output.filter(|_| numeric_metrics.reused_overflow_projection))
    } else {
        ProjectionPlan::Document(if !stable_order {
            "order_or_inputs"
        } else if !numeric_metrics.reused_tree || !numeric_metrics.reused_overflow_projection {
            "cold"
        } else {
            "density"
        })
    };
    Ok(MeasuredLayoutPass {
        prepared,
        inline_preparation_elapsed,
        reused_inline_contexts,
        numeric_layout_elapsed,
        projection,
        numeric_metrics,
        overflow_projection,
        print_breaks,
    })
}

pub fn finish_measured_layout_pass<S, F>(
    measured: MeasuredLayoutPass<S::NodeId>,
    source: &S,
    frames: &mut F,
    svg: crate::InlineSvgConsumers<'_, S::NodeId>,
) -> Result<LayoutPassResult<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    F: EmbeddedFrameRenderer<S::NodeId>,
{
    finish_measured_screen_layout_pass(measured, source, frames, svg, |_| {})?.into_complete()
}

/// Prepare a screen publication. The previous tree is read only while
/// comparing output. No embedded resource callbacks run under that borrow.
pub fn finish_measured_screen_layout_pass<S, F>(
    measured: MeasuredLayoutPass<S::NodeId>,
    source: &S,
    frames: &mut F,
    svg: crate::InlineSvgConsumers<'_, S::NodeId>,
    with_previous: impl FnOnce(&mut dyn FnMut(&crate::FrozenLayoutTree<S::NodeId>)),
) -> Result<ScreenLayoutPass<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    F: EmbeddedFrameRenderer<S::NodeId>,
{
    let MeasuredLayoutPass {
        prepared:
            PreparedLayoutPass {
                world,
                request,
                started,
                measurement,
                box_tree_elapsed,
                list_marker_elapsed,
                form_control_elapsed,
                retained_box_count,
                pruned_source_count,
                ..
            },
        inline_preparation_elapsed,
        reused_inline_contexts,
        numeric_layout_elapsed,
        numeric_metrics,
        projection,
        overflow_projection,
        print_breaks,
    } = measured;
    let _span = (measurement != 0)
        .then(|| tracing::info_span!(target: "moli_cpu_profile", "layout", measurement).entered());
    let result = finish_layout_pass(
        world,
        source,
        request.viewport,
        request.reason,
        started,
        request.paint_capture,
        request.frame_paint,
        request.retains_scroll_projection(),
        request.retains_screen_paint(),
        request.retains_published_paint(),
        request.retains_layout_world(),
        svg,
        request.frame_coverage,
        frames,
        overflow_projection,
        print_breaks,
        projection,
        with_previous,
        crate::projection::LayoutPassPhaseMetrics {
            measurement,
            affected_count: numeric_metrics.affected_count,
            box_tree_elapsed,
            list_marker_elapsed,
            form_control_elapsed,
            inline_preparation_elapsed,
            reused_inline_contexts,
            numeric_layout_elapsed,
            numeric_first_pass_elapsed: numeric_metrics.first_pass_elapsed,
            numeric_followup_passes_elapsed: numeric_metrics.followup_passes_elapsed,
            overflow_detection_elapsed: numeric_metrics.overflow_detection_elapsed,
            numeric_layout_pass_count: numeric_metrics.pass_count,
            subtree_layout_root_count: numeric_metrics.relayout_roots.len(),
            retained_box_count,
            pruned_source_count,
            retained_numeric_layout_hits: numeric_metrics.retained_layout_hits,
            retained_numeric_tree: numeric_metrics.reused_tree,
            reused_overflow_projection: numeric_metrics.reused_overflow_projection,
        },
    )?;
    if let Some(root) = numeric_metrics.relayout_roots.first()
        && moli_trace::cpu_profile_enabled()
    {
        tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_publish", ?root,
            inline_preparation_us = inline_preparation_elapsed.as_micros(),
            publication_us = result.metrics().projection_elapsed.as_micros());
    }
    Ok(result)
}

#[derive(Default)]
struct NumericLayoutMetrics {
    pass_count: usize,
    first_pass_elapsed: Duration,
    followup_passes_elapsed: Duration,
    overflow_detection_elapsed: Duration,
    retained_layout_hits: usize,
    reused_tree: bool,
    reused_overflow_projection: bool,
    affected_count: usize,
    relayout_roots: Vec<crate::LayoutBoxId>,
}

impl NumericLayoutMetrics {
    fn accumulate(&mut self, previous: Self) {
        self.pass_count += previous.pass_count;
        self.first_pass_elapsed += previous.first_pass_elapsed;
        self.followup_passes_elapsed += previous.followup_passes_elapsed;
        self.overflow_detection_elapsed += previous.overflow_detection_elapsed;
        self.retained_layout_hits += previous.retained_layout_hits;
    }
}

fn prepare_numeric_styles<N>(
    world: &mut LayoutWorld<N>,
    reuse_numeric_layout: bool,
    invalidated: &mut Vec<crate::LayoutBoxId>,
) where
    N: Copy + std::fmt::Debug + Eq + std::hash::Hash,
{
    if reuse_numeric_layout && world.ordinary_blocks {
        // The block refresh already cleared the edited boxes and their
        // numeric paths. Only replacement styles lost the used overflow.
        // Neither the root nor the defining body can be a replacement.
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_numeric_styles",
                boxes_visited = invalidated.len());
        }
        for id in invalidated.drain(..) {
            world.boxes[id].prepare_element_overflow();
        }
        return;
    }
    // Establish eligibility during the existing preparation, after anonymous
    // boxes, controls, and generated content have all been constructed.
    world.ordinary_blocks = world.source_mapping.len() == world.len()
        && world.display_contents_mapping.is_empty()
        && world.css_image_references.is_empty();
    let root_id = world.root;
    let defining_body = world.viewport_scroll_policy.defining_body();
    if moli_trace::cpu_profile_enabled() {
        tracing::info!(target: "moli_cpu_profile", stage = "layout_numeric_styles",
            boxes_visited = world.len());
    }
    if reuse_numeric_layout {
        let same_graph = world.layout_results.is_some()
            && world
                .numeric_tree
                .as_ref()
                .is_some_and(|tree| tree.covers(world.len()));
        for (id, item) in world.boxes.keyed() {
            // Construction and font validation retire changed contexts.
            // A new or probe-only paragraph still needs final placements.
            // Taffy's normal cache key checks changes to outer constraints.
            let paragraph = if item.inline_formatting_context {
                Some(id)
            } else {
                item.inline_context_owner
            };
            let needs_lines = paragraph.is_some_and(|owner| {
                !same_graph
                    || world.boxes[owner]
                        .inline_layout
                        .as_ref()
                        .is_none_or(|context| context.laid_out.is_none())
            });
            // Table used geometry belongs to this numeric pass.
            if needs_lines || crate::table::is_table_root(item.kind) {
                invalidated.push(id);
            }
        }
    }
    for (id, layout_box) in world.boxes.keyed_mut() {
        world.ordinary_blocks = world.ordinary_blocks && crate::builder::ordinary_block(layout_box);
        if id == root_id {
            layout_box.style.prepare_viewport_root_layout();
        } else if defining_body == Some(id) {
            layout_box.style.prepare_viewport_defining_body_layout();
        } else {
            layout_box.prepare_element_overflow();
        }
    }
}

fn compute_print_layout<N>(
    world: &mut LayoutWorld<N>,
    request: LayoutPassRequest,
) -> Result<(NumericLayoutMetrics, Option<Box<crate::PrintBreaks>>), LayoutError>
where
    N: Copy + std::fmt::Debug + Eq + Hash,
{
    use crate::{PrintBreaks, print::PrintMarginTrims, taffy_tree::reset_full_numeric_layout};

    let viewport = request.viewport;
    let started = Instant::now();
    prepare_world_layout(world, viewport, false)?;
    compute_full_numeric_layout(world, viewport);
    let mut metrics = NumericLayoutMetrics {
        pass_count: 1,
        first_pass_elapsed: started.elapsed(),
        ..NumericLayoutMetrics::default()
    };
    if !request.requests_pagination() {
        world.numeric_tree = None;
        return Ok((metrics, None));
    }
    let mut trims = PrintMarginTrims::default();
    let mut breaks = PrintBreaks::collect(world, Some(&mut trims));
    if trims.apply(world) {
        let started = Instant::now();
        reset_full_numeric_layout(world);
        compute_full_numeric_layout(world, viewport);
        metrics.pass_count += 1;
        metrics.followup_passes_elapsed = started.elapsed();
        breaks = PrintBreaks::collect(world, None);
    }
    world.numeric_tree = None;
    Ok((metrics, Some(Box::new(breaks))))
}

fn compute_screen_layout<N>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    reuse_numeric_layout: bool,
    invalidated: &[crate::LayoutBoxId],
    scoped_output: Option<&mut ScopedOutput>,
) -> Result<(NumericLayoutMetrics, Option<LayoutResults>), LayoutError>
where
    N: Copy + std::fmt::Debug + Eq + Hash,
{
    let started = Instant::now();
    let prepared = crate::taffy_tree::prepare_world_layout(world, viewport, reuse_numeric_layout)?;
    if reuse_numeric_layout {
        world.track_retained_cache_reads();
        prepared.invalidate_cached_layout_paths(world, invalidated);
    }

    let mut overflow = world.layout_results.take().map(|results| *results);
    if overflow.is_some() {
        world.begin_numeric_layout_tracking();
    }
    compute_full_numeric_layout(world, viewport);

    let mut metrics = NumericLayoutMetrics {
        pass_count: 1,
        first_pass_elapsed: started.elapsed(),
        reused_tree: prepared.reused_tree,
        reused_overflow_projection: overflow.is_some(),
        ..NumericLayoutMetrics::default()
    };
    if let Some(projection) = &mut overflow {
        let started = Instant::now();
        let mut touched = world.finish_numeric_layout_tracking();
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_retained_numeric",
                numeric_touch_count = touched.len(), invalidated_count = invalidated.len());
        }
        touched.extend_from_slice(invalidated);
        let affected = projection.refresh(world, viewport, &touched);
        metrics.affected_count = affected.len();
        if let Some(output) = scoped_output {
            output.affected = affected;
        }
        metrics.overflow_detection_elapsed = started.elapsed();
    }
    if world.inline_numeric_reuse.is_none() {
        world.numeric_tree = None;
    }
    metrics.retained_layout_hits = world.finish_retained_cache_reads();
    Ok((metrics, overflow))
}
