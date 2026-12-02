//! Pass-only diagnostics, metrics, and paint surrounding one frozen tree.

use std::{fmt::Debug, hash::Hash, ops::Deref, time::Duration};

use crate::{LayoutError, PaintDiagnostic, PaintSnapshot, PrintBreaks};

use super::{
    query::{LayoutAnswers, LayoutQueryBatch},
    tree::{FrozenLayoutTree, LayoutTreeRetentionMetrics},
};

/// The output use of one computed CSS image. Capture consumers decide
/// whether that use participates in the requested output before preparing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutCssImagePurpose {
    Background,
    Border,
    Mask,
}

/// One direct computed CSS image URL observed while constructing a box.
///
/// The source node keeps the owning `Document` recoverable at the renderer
/// boundary without teaching this crate about browsing contexts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutCssImageReference<N> {
    pub purpose: LayoutCssImagePurpose,
    pub source: N,
    pub resolved_url: String,
}

/// Why a full, synchronous layout pass was forced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutFlushReason {
    Screenshot,
    Screencast,
    Print,
    Explicit,
    SynchronousGeometry,
    RenderingOpportunity,
    Test,
}

/// Diagnostics and cost counters for exactly one full pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutPassMetrics {
    pub reason: LayoutFlushReason,
    pub elapsed: Duration,
    pub box_tree_elapsed: Duration,
    pub list_marker_elapsed: Duration,
    pub form_control_elapsed: Duration,
    pub inline_preparation_elapsed: Duration,
    pub numeric_layout_elapsed: Duration,
    pub numeric_first_pass_elapsed: Duration,
    pub numeric_followup_passes_elapsed: Duration,
    pub overflow_detection_elapsed: Duration,
    pub scrollbar_feedback_elapsed: Duration,
    pub embedded_frame_elapsed: Duration,
    pub projection_elapsed: Duration,
    pub numeric_layout_pass_count: usize,
    /// Number of box-cache entries explicitly invalidated across automatic
    /// scrollbar feedback iterations. Unchanged subtrees stay cacheable.
    pub numeric_feedback_invalidated_node_count: usize,
    /// Boxes whose local or descendant overflow was recomputed after the
    /// initial linear overflow projection. Unaffected branches are excluded.
    pub numeric_feedback_overflow_recomputed_node_count: usize,
    pub box_count: usize,
    /// Construction boxes kept from the previous screen layout.
    pub retained_box_count: usize,
    /// Sources whose retained boxes skipped DOM and style revalidation.
    pub pruned_source_count: usize,
    pub retained_embedded_box_count: usize,
    /// Final numeric cache hits populated by the previous screen pass.
    pub retained_numeric_layout_hits: usize,
    pub retained_numeric_tree: bool,
    pub reused_inline_contexts: usize,
    pub reused_overflow_projection: bool,
    pub fragment_count: usize,
    /// Paint-order events considered for this capture before viewport culling.
    pub paint_event_count: usize,
    /// Paint-order events skipped because their conservative ink bounds did
    /// not intersect the capture cull rect.
    pub paint_culled_event_count: usize,
    /// Final inline lines considered across foreground and text-mask paint.
    pub paint_text_line_count: usize,
    /// Inline lines whose conservative ink bounds missed the capture.
    pub paint_culled_text_line_count: usize,
    pub paint_operation_count: usize,
    pub fallback_count: usize,
}

/// Transient products of exactly one complete layout demand.
///
/// Consumers may inspect the tree and take an optional paint snapshot while
/// handling the demand. Diagnostics, metrics, and the projected paint snapshot
/// are pass-owned. A screen publication can take the retained working tree.
pub struct LayoutPassResult<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub tree: FrozenLayoutTree<N>,
    pub diagnostics: Vec<PaintDiagnostic>,
    pub metrics: LayoutPassMetrics,
    paint_snapshot: Option<PaintSnapshot>,
    pub print_breaks: Option<Box<PrintBreaks>>,
    css_image_references: Vec<LayoutCssImageReference<N>>,
    retained_layout: Option<Box<crate::RetainedLayoutWorld<N>>>,
}

impl<N> Deref for LayoutPassResult<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type Target = FrozenLayoutTree<N>;

    fn deref(&self) -> &Self::Target {
        &self.tree
    }
}

impl<N> LayoutPassResult<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub fn paint_snapshot(&self) -> Option<&PaintSnapshot> {
        self.paint_snapshot.as_ref()
    }

    pub fn css_image_references(&self) -> &[LayoutCssImageReference<N>] {
        &self.css_image_references
    }

    pub fn take_css_image_references(&mut self) -> Vec<LayoutCssImageReference<N>> {
        std::mem::take(&mut self.css_image_references)
    }

    pub fn take_paint_snapshot(&mut self) -> Result<PaintSnapshot, LayoutError> {
        self.paint_snapshot
            .take()
            .ok_or(LayoutError::PaintProjectionNotRequested)
    }

    pub fn into_paint_snapshot(self) -> Result<PaintSnapshot, LayoutError> {
        self.paint_snapshot
            .ok_or(LayoutError::PaintProjectionNotRequested)
    }

    /// Consumes every other pass product and returns the frozen geometry.
    pub fn into_tree(self) -> FrozenLayoutTree<N> {
        self.tree
    }

    /// Splits the products composed into the parent from the work retained by
    /// this Document's owner.
    pub fn into_embedded_snapshot(
        self,
    ) -> (
        crate::EmbeddedFrameSnapshot<N>,
        Option<Box<crate::RetainedLayoutWorld<N>>>,
    ) {
        let snapshot = crate::EmbeddedFrameSnapshot {
            tree: self.tree,
            paint: self.paint_snapshot,
            css_image_references: self.css_image_references,
            retained_paint_available: self
                .retained_layout
                .as_deref()
                .is_some_and(crate::RetainedLayoutWorld::has_paint),
            retained_box_count: self.metrics.retained_box_count
                + self.metrics.retained_embedded_box_count,
        };
        (snapshot, self.retained_layout)
    }

    pub fn has_reusable_layout_work(&self) -> bool {
        self.retained_layout
            .as_deref()
            .is_some_and(crate::RetainedLayoutWorld::can_reuse_layout)
    }

    pub fn take_retained_layout(&mut self) -> Option<Box<crate::RetainedLayoutWorld<N>>> {
        self.retained_layout.take()
    }

    pub fn retention_metrics(&self) -> LayoutTreeRetentionMetrics {
        self.tree.retention_metrics()
    }

    /// Records quads parsed by paint while the pass is still being assembled.
    pub fn record_painted_svg_geometry(&mut self, scenes: Vec<(N, Vec<(N, crate::LayoutQuad)>)>) {
        self.tree.record_painted_svg_geometry(scenes);
    }

    pub fn validate_retention_budget(&self) -> Result<(), LayoutError> {
        self.tree.validate_retention_budget()
    }

    /// Final inline computations reused from a previous pass by the retained world.
    pub fn retained_inline_layout_hits(&self) -> usize {
        self.retained_layout
            .as_deref()
            .and_then(|retained| retained.world.inline_numeric_reuse.as_deref())
            .map_or(0, crate::inline::InlineNumericReuse::hits)
    }

    pub fn answer_queries(&self, batch: &LayoutQueryBatch<N>) -> LayoutAnswers<N> {
        self.tree.answer_queries(batch, self.metrics)
    }
}

impl<N> LayoutPassResult<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) fn new(
        tree: FrozenLayoutTree<N>,
        diagnostics: Vec<PaintDiagnostic>,
        metrics: LayoutPassMetrics,
        paint_snapshot: Option<PaintSnapshot>,
        print_breaks: Option<Box<PrintBreaks>>,
        css_image_references: Vec<LayoutCssImageReference<N>>,
        retained_layout: Option<Box<crate::RetainedLayoutWorld<N>>>,
    ) -> Self {
        Self {
            tree,
            diagnostics,
            metrics,
            paint_snapshot,
            print_breaks,
            css_image_references,
            retained_layout,
        }
    }
}
