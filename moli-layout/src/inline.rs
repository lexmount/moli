// SPDX-License-Identifier: MIT OR Apache-2.0
//
// The one-Parley-tree-per-IFC shape follows DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8, especially
// `layout/construct.rs::build_inline_layout_into`. The default pipeline keeps
// the item stream, source mapping, and Parley layout pass-local. An optional
// working set retains owned preparation and validated local numeric results.
// Relative positioning of atomic inline boxes additionally follows Blitz
// commit 4a9be930accc971675d5730e4fde3cfa13c3b57e.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Debug,
    hash::Hash,
    num::NonZeroUsize,
    ops::Range,
};

use anyhow::{bail, ensure};
use parley::{
    BreakReason, InlineBox, InlineBoxBidi, InlineBoxKind, Layout, PositionedLayoutItem, TextStyle,
};
use taffy::{CoreStyle, MaybeResolve as _, Point, ResolveOrZero, Size};

use crate::text_normalization::{TextCharacter, TextTransformState, classify_text_character};

use crate::{
    LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutFragmentBoxModel, LayoutPoint, LayoutWorld,
    PaintColor, PaintRect,
    overflow::{inset_rect, outset_rect},
    style::{
        InlineDirection, InlineTextTransform, InlineUnicodeBidi, InlineVerticalAlign,
        InlineWhiteSpaceCollapse, LayoutInlineAlignment, ResolvedLayoutStyle,
        resolve_stylo_calc_value,
    },
    stylo_to_parley::TextBrush,
    text::{DocumentLayoutServices, InlineFontMetrics},
};

mod coordinates;
mod line_clamp;
mod numeric_reuse;
mod tabs;
pub(crate) use coordinates::InlineCoordinates;
use line_clamp::InlineLineClamp;
pub(crate) use numeric_reuse::{
    ComparisonLengths, InlineMeasurementInputs, InlineNumericInputs, InlineNumericReuse,
};

/// Resolve the relative inset applied after Parley has positioned an atomic
/// inline box. Taffy cannot do this itself because atomic IFC children are
/// represented as Parley inline objects and their final locations are written
/// back after line layout.
pub(crate) fn relative_atomic_inset_offset(
    inset: taffy::Rect<taffy::LengthPercentageAuto>,
    containing_block_size: Size<Option<f32>>,
    container: &ResolvedLayoutStyle,
) -> Point<f32> {
    let inset = taffy::Rect {
        left: inset.left.maybe_resolve(
            containing_block_size.width,
            crate::style::resolve_stylo_calc_value,
        ),
        right: inset.right.maybe_resolve(
            containing_block_size.width,
            crate::style::resolve_stylo_calc_value,
        ),
        top: inset.top.maybe_resolve(
            containing_block_size.height,
            crate::style::resolve_stylo_calc_value,
        ),
        bottom: inset.bottom.maybe_resolve(
            containing_block_size.height,
            crate::style::resolve_stylo_calc_value,
        ),
    };
    let mode = container.writing_mode();
    let direction = container.numeric().direction();
    let offset = |axis, low: Option<f32>, high: Option<f32>| {
        let high = high.map(|value| -value);
        if mode.is_axis_flow_reversed(axis, direction) {
            high.or(low)
        } else {
            low.or(high)
        }
        .unwrap_or_default()
    };
    Point {
        x: offset(taffy::AbsoluteAxis::Horizontal, inset.left, inset.right),
        y: offset(taffy::AbsoluteAxis::Vertical, inset.top, inset.bottom),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineSourceMapEntry {
    pub(crate) output_range: Range<usize>,
    pub(crate) box_id: LayoutBoxId,
    pub(crate) source_byte_range: Range<usize>,
    pub(crate) source_utf16_range: Range<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct InlineTextSpan {
    pub(crate) output_range: Range<usize>,
    pub(crate) style_box: LayoutBoxId,
    pub(crate) ancestors: Vec<LayoutBoxId>,
    kind: InlineTextSpanKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InlineTextSpanKind {
    Text,
    ForcedBreak,
    CollapsibleSpace,
    BidiControl,
    BreakSpacesOpportunity,
}

impl InlineTextSpan {
    fn is_control(&self) -> bool {
        matches!(
            self.kind,
            InlineTextSpanKind::BidiControl | InlineTextSpanKind::BreakSpacesOpportunity
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SourceOrigin {
    pub(crate) box_id: LayoutBoxId,
    pub(crate) byte_range: Range<usize>,
    pub(crate) utf16_range: Range<usize>,
}

impl SourceOrigin {
    fn with_output_range(self, output_range: Range<usize>) -> InlineSourceMapEntry {
        InlineSourceMapEntry {
            output_range,
            box_id: self.box_id,
            source_byte_range: self.byte_range,
            source_utf16_range: self.utf16_range,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineObjectRole {
    Atomic,
    Float,
    OutOfFlow,
    StartEdge,
    EndEdge,
}

impl InlineObjectRole {
    fn parley_bidi(self) -> InlineBoxBidi {
        match self {
            Self::Atomic => InlineBoxBidi::Neutral,
            // Floating and static-position placeholders resolve a neutral
            // U+FFFC in bidi analysis only. An enclosing inline edge's level
            // may otherwise carry them across the following directional run.
            Self::Float | Self::OutOfFlow => InlineBoxBidi::Neutral,
            // CSS tag boundaries do not add bidi characters. Leading edges
            // follow the next participant, closing edges the preceding one.
            Self::StartEdge => InlineBoxBidi::InheritNext,
            Self::EndEdge => InlineBoxBidi::InheritPrevious,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct InlineObject {
    pub(crate) box_id: LayoutBoxId,
    pub(crate) role: InlineObjectRole,
    pub(crate) ancestors: Vec<LayoutBoxId>,
    /// The object's own computed `vertical-align`. Structural ancestor shifts
    /// are applied by the per-line inline box-state tree.
    pub(crate) vertical_align: InlineVerticalAlign,
}

/// Used inline-edge dimensions for one numeric layout probe. Margins can
/// create a line, but only border/padding retain an empty inline's line height
/// in quirks mode.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InlineEdgeContribution {
    pub(crate) creates_line: bool,
    pub(crate) has_border_or_padding: bool,
}

/// Pass-owned metadata for one non-atomic inline box flattened into Parley.
///
/// Parley owns shaping and inline-axis breaking, while this hierarchy restores
/// the box states required by CSS line layout. It mirrors Blink's
/// `InlineBoxState`: every inline keeps its own font strut, parent, and
/// `vertical-align` instead of composing all ancestors onto each glyph run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InlineStructuralBox {
    order: usize,
    pub(crate) parent: LayoutBoxId,
    pub(crate) vertical_align: InlineVerticalAlign,
    pub(crate) strut: Option<InlineStrutMetrics>,
    pub(crate) include_used_font_metrics: bool,
}

#[derive(Debug)]
pub(crate) struct InlineFormattingContext {
    /// The actual whitespace-processed text supplied to the shaper.
    pub(crate) text: String,
    pub(crate) root_style: LayoutBoxId,
    /// The same axes drive shaping, line breaking and physical projection.
    pub(crate) text_mode: taffy::WritingMode,
    /// Sideways-only lines use alphabetic metrics on the same vertical axes.
    pub(crate) central_baseline: bool,
    /// Reusable Parley layout for intrinsic and final-width probes. Line
    /// breaking replaces only Parley's line output while retaining the shaped
    /// runs, clusters, glyphs, and their allocations, so probes must not clone
    /// the complete shaped paragraph.
    pub(crate) measurement_layout: Option<Layout<TextBrush>>,
    /// The accepted `PerformLayout` result consumed by paint and CSSOM. This is
    /// kept separate from the reusable measurement layout so a later intrinsic
    /// probe cannot overwrite the last accepted line layout.
    pub(crate) laid_out: Option<Layout<TextBrush>>,
    pub(crate) line_clamp: Option<Box<InlineLineClamp>>,
    /// Pass-local memo for intrinsic widths of a pure-text paragraph. Numeric
    /// positioning buffers intentionally remain probe-local: retaining their
    /// capacity on every IFC increases the peak footprint of the fresh layout
    /// world more than it saves allocator traffic.
    pub(crate) content_widths: InlineContentWidthsMemo,
    pub(crate) text_spans: Vec<InlineTextSpan>,
    pub(crate) source_map: Vec<InlineSourceMapEntry>,
    pub(crate) selection: Option<InlineSelection>,
    pub(crate) objects: Vec<InlineObject>,
    /// Primary-font metrics indexed by Parley's style index. Glyph runs may
    /// use fallback fonts, but their CSSOM rectangles and text-edge alignment
    /// retain these primary metrics. Only `line-height: normal` additionally
    /// unites the used font's metrics into the enclosing line box.
    pub(crate) style_struts: Vec<Option<InlineStrutMetrics>>,
    /// The IFC owner's primary-font strut used while reconstructing CSS line
    /// baselines. Fallback glyph fonts must not replace its line height or
    /// x-height.
    pub(crate) parent_strut: Option<InlineStrutMetrics>,
    /// Quirks and limited-quirks omit the block's strut and empty, undecorated
    /// inline struts from line height. Keep font metrics for alignment/paint.
    pub(crate) uses_quirks_line_height: bool,
    /// Both the root and every text run around inline boxes disable wrapping.
    pub(crate) suppress_box_wraps: bool,
    pub(crate) root_includes_used_font_metrics: bool,
    /// Whether relative inline insets can use the accepted content height.
    pub(crate) relative_height_is_definite: bool,
    /// Direct structural parent of each shaped style. Including this identity
    /// in style deduplication prevents glyph runs from crossing a box-state
    /// boundary even when their paint/font properties are otherwise equal.
    pub(crate) style_parents: Vec<LayoutBoxId>,
    /// Brush changes made after the current numeric layout was accepted.
    pub(crate) repaint_brushes: Option<Box<[(usize, TextBrush)]>>,
    pub(crate) structural_boxes: HashMap<LayoutBoxId, InlineStructuralBox>,
    pub(crate) line_placements: Vec<InlineLinePlacement>,
    pub(crate) fragments: InlineFragments,
}

#[derive(Debug, Default)]
pub(crate) struct InlineContentWidthsMemo {
    entry: Option<InlineContentWidthsCache>,
    #[cfg(test)]
    hits: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InlineContentWidthsCacheKey {
    indent_bits: u32,
    each_line: bool,
    hanging: bool,
}

impl InlineContentWidthsCacheKey {
    fn new(indent: f32, options: parley::IndentOptions) -> Self {
        Self {
            indent_bits: indent.to_bits(),
            each_line: options.each_line,
            hanging: options.hanging,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct InlineContentWidthsCache {
    key: InlineContentWidthsCacheKey,
    widths: parley::ContentWidths,
}

impl InlineContentWidthsMemo {
    /// Reuses intrinsic widths only when the IFC contains shaped text and no
    /// inline object whose width can change between Taffy probes.
    ///
    /// Parley deliberately recalculates content widths on every call. For a
    /// pure-text IFC, however, the scanned items and cluster advances are
    /// immutable for this fresh layout pass. The key includes text-indent so
    /// this adapter remains correct if Parley starts incorporating indentation
    /// into intrinsic widths in a future release.
    pub(crate) fn content_widths_for_probe(
        &mut self,
        layout: &Layout<TextBrush>,
        indent: f32,
        options: parley::IndentOptions,
    ) -> parley::ContentWidths {
        if layout.inline_boxes().len() != 0 {
            return layout.calculate_content_widths();
        }

        let key = InlineContentWidthsCacheKey::new(indent, options);
        if let Some(cached) = self.entry.filter(|cached| cached.key == key) {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            return cached.widths;
        }

        let widths = layout.calculate_content_widths();
        self.entry = Some(InlineContentWidthsCache { key, widths });
        widths
    }
}

/// Restores the reusable Parley paragraph to its shaped, unbroken state before
/// another inline measurement probe.
///
/// `text-align: justify` mutates whitespace cluster advances. Parley undoes
/// those adjustments when a new line breaker is created, so this reset must
/// happen before intrinsic content widths are read for the next probe. Dropping
/// the breaker immediately also clears the previous line output while retaining
/// its vector capacity and all shaped runs, clusters, and glyphs.
pub(crate) fn reset_inline_layout_for_probe(layout: &mut Layout<TextBrush>) {
    drop(layout.break_lines());
}

/// Place CSS decorations around visual fragments after bidi reordering.
///
/// Edge widths still participate in logical line breaking. Their visual slots
/// follow CSS direction and descendant fragments, independently of the text's
/// resolved bidi levels. Process descendants first so nested decorations are
/// included when placing their parent's physical edges.
pub(crate) fn position_inline_edges<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    context: &InlineFormattingContext,
    layout: &mut Layout<TextBrush>,
) {
    if !context.objects.iter().any(|object| {
        matches!(
            object.role,
            InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
        )
    }) {
        return;
    }
    for line_index in 0..layout.len() {
        let line = layout.get(line_index).expect("known line");
        let mut ancestors = vec![Vec::new(); line.len()];
        for run in line.runs() {
            ancestors[run.index()] =
                overlapping_output_ranges(&context.text_spans, &run.text_range())
                    .iter()
                    .filter(|unit| !unit.is_control())
                    .flat_map(|unit| unit.ancestors.iter().copied())
                    .collect();
        }
        let mut edges = BTreeMap::<usize, Vec<(usize, bool)>>::new();
        for (slot, inline_box) in line.inline_box_indices() {
            let Some(object) = context.object(inline_box.id) else {
                continue;
            };
            ancestors[slot] = object.ancestors.clone();
            if matches!(
                object.role,
                InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
            ) {
                let physical_left = (object.role == InlineObjectRole::StartEdge)
                    == (world.boxes[object.box_id].style.direction() == InlineDirection::Ltr);
                edges
                    .entry(world.boxes.index_of(object.box_id))
                    .or_default()
                    .push((slot, physical_left));
            }
        }
        let mut edges = edges.into_iter().collect::<Vec<_>>();
        edges.sort_by_key(|(_, slots)| std::cmp::Reverse(ancestors[slots[0].0].len()));
        let mut order = (0..line.len()).collect::<Vec<_>>();
        for (box_index, mut slots) in edges {
            let original_position = order
                .iter()
                .position(|slot| slots.iter().any(|(edge, _)| edge == slot))
                .expect("edge on this line");
            order.retain(|slot| !slots.iter().any(|(edge, _)| edge == slot));
            let box_id = world.boxes.id_at(box_index);
            let first = order
                .iter()
                .position(|slot| ancestors[*slot].contains(&box_id));
            let last = order
                .iter()
                .rposition(|slot| ancestors[*slot].contains(&box_id));
            slots.sort_by_key(|(_, left)| !left);
            if let (Some(first), Some(last)) = (first, last) {
                if let Some((slot, _)) = slots.iter().find(|(_, left)| !left) {
                    order.insert(last + 1, *slot);
                }
                if let Some((slot, _)) = slots.iter().find(|(_, left)| *left) {
                    order.insert(first, *slot);
                }
            } else {
                let position = original_position.min(order.len());
                order.splice(position..position, slots.iter().map(|(slot, _)| *slot));
            }
        }
        if order.iter().enumerate().any(|(index, &slot)| index != slot) {
            layout.reorder_line_items(line_index, &order);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct InlineStrutMetrics {
    line_ascent: f32,
    line_descent: f32,
    text_ascent: f32,
    text_descent: f32,
    x_height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InlineSelection {
    Range(Range<usize>),
    Caret { offset: usize, color: PaintColor },
}

/// Glyph-to-source mapping shared by semantic text and selection coverage.
pub(crate) fn glyph_cluster_ranges(run: &parley::Run<'_, TextBrush>) -> Vec<Range<usize>> {
    // Join ligature continuations in logical order first: in RTL their
    // visual order puts the continuation before the glyph-bearing cluster.
    let mut atoms: Vec<(Range<usize>, usize)> = Vec::new();
    for cluster in run.clusters() {
        if cluster.is_ligature_continuation() {
            if let Some((range, _)) = atoms.last_mut() {
                range.end = cluster.text_range().end;
            }
        } else {
            atoms.push((cluster.text_range(), cluster.glyphs().count()));
        }
    }
    if run.is_rtl() {
        atoms.reverse();
    }
    atoms
        .into_iter()
        .flat_map(|(range, count)| std::iter::repeat_n(range, count))
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InlineLinePlacement {
    pub(crate) line_index: usize,
    pub(crate) rect: PaintRect,
    pub(crate) baseline: f32,
    /// Index in Parley's visual items of the first in-flow content in the
    /// line's reading direction, for block static positions.
    pub(crate) first_in_flow_item_index: Option<usize>,
    /// CSS phantom line boxes retain positions for their inline descendants,
    /// but do not contribute height, baselines, or block margin-collapse
    /// barriers.
    pub(crate) phantom: bool,
    content_offset: f32,
    item_offsets: Vec<f32>,
    glyph_offsets: Vec<InlineGlyphOffset>,
    box_block_placements: Vec<InlineBoxBlockPlacement>,
}

/// Numeric line-box result shared by intrinsic measurement and final inline
/// placement. Intrinsic probes need these four values, but do not need the
/// per-item, per-glyph, and per-box vectors stored by [`InlineLinePlacement`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct InlineLineMetrics {
    pub(crate) line_expansion: f32,
    pub(crate) clamped_block_size: Option<f32>,
    pub(crate) first_baseline: Option<f32>,
    pub(crate) last_baseline: Option<f32>,
    pub(crate) has_non_phantom_line: bool,
}

impl InlineLinePlacement {
    pub(crate) fn item_offset(&self, item_index: usize) -> f32 {
        self.item_offsets
            .get(item_index)
            .copied()
            .unwrap_or_default()
    }

    fn glyph_offset(&self, run_index: usize, style_index: usize) -> f32 {
        self.glyph_offsets
            .iter()
            .find(|offset| offset.run_index == run_index && offset.style_index == style_index)
            .map_or(self.content_offset, |offset| offset.offset)
    }

    pub(crate) fn translate_block_axis(&mut self, offset: f32) {
        self.rect.y += offset;
        self.baseline += offset;
        self.content_offset += offset;
        for item_offset in &mut self.item_offsets {
            *item_offset += offset;
        }
        for glyph_offset in &mut self.glyph_offsets {
            glyph_offset.offset += offset;
        }
        for box_placement in &mut self.box_block_placements {
            box_placement.top += offset;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct InlineGlyphOffset {
    run_index: usize,
    style_index: usize,
    offset: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct InlineBoxBlockPlacement {
    box_id: LayoutBoxId,
    top: f32,
    height: f32,
}

pub(crate) struct InlineRepaint {
    brushes: Option<Box<[(usize, TextBrush)]>>,
    bounds_changed: bool,
}

impl InlineFormattingContext {
    /// Distance from the center of the editor's line to the start of this
    /// line when the two share a baseline.
    pub(crate) fn offset_from_editor_center(&self) -> Option<f32> {
        let strut = self.parent_strut?;
        Some(
            (strut.line_ascent - strut.line_descent) * 0.5 - self.line_placements.first()?.baseline,
        )
    }

    pub(crate) fn visible_lines(&self, total: usize) -> usize {
        self.line_clamp
            .as_ref()
            .map_or(total, |clamp| total.min(clamp.limit))
    }

    pub(crate) fn clamp_marker(
        &self,
        layout: &Layout<TextBrush>,
        placements: &[InlineLinePlacement],
    ) -> Option<(&Layout<TextBrush>, crate::PaintPoint)> {
        self.line_clamp.as_ref()?.marker_layout(layout, placements)
    }

    /// Validate all retained construction IDs before transferring an IFC into
    /// a different graph. Parley styles/objects use local indices into these
    /// maps; none may silently name an unrelated fresh construction slot.
    pub(crate) fn references_only(&self, mut contains: impl FnMut(LayoutBoxId) -> bool) -> bool {
        contains(self.root_style)
            && self.text_spans.iter().all(|unit| {
                contains(unit.style_box) && unit.ancestors.iter().copied().all(&mut contains)
            })
            && self.source_map.iter().all(|source| contains(source.box_id))
            && self.objects.iter().all(|object| {
                contains(object.box_id) && object.ancestors.iter().copied().all(&mut contains)
            })
            && self.style_parents.iter().copied().all(&mut contains)
            && self
                .structural_boxes
                .iter()
                .all(|(&box_id, state)| contains(box_id) && contains(state.parent))
            && self
                .fragments
                .boxes
                .iter()
                .all(|fragment| contains(fragment.box_id))
            && self.line_placements.iter().all(|placement| {
                placement
                    .box_block_placements
                    .iter()
                    .all(|state| contains(state.box_id))
            })
    }

    /// Once the boxes have been positioned, paint still reads text, inline
    /// decorations, and selection from the accepted line layout.
    pub(crate) fn needs_line_layout_for_paint(&self) -> bool {
        !self.fragments.boxes.is_empty()
            || (self.laid_out.is_some()
                && (!self.text.is_empty() || self.selection.is_some() || self.line_clamp.is_some()))
    }

    /// Retain the shaped paragraph. Numeric reuse and repaint can each require
    /// the accepted lines, which already hold the same shaped runs.
    pub(crate) fn prepare_for_retention(&mut self, preserve_lines: bool) {
        if preserve_lines && self.laid_out.is_some() {
            // Intrinsic probes clone lazily when required. Do not retain both
            // that scratch paragraph and the accepted final output by default.
            self.measurement_layout = None;
            return;
        }
        // PerformLayout may have moved the only shaped paragraph into the
        // accepted output. Transfer it back before retiring line placement;
        // the next measurement replaces its lines for the new constraints.
        if self.measurement_layout.is_none() {
            self.measurement_layout = self.laid_out.take();
        } else {
            self.laid_out = None;
        }
        self.line_placements = Vec::new();
        self.fragments = InlineFragments::default();
    }

    pub(crate) fn object(&self, id: u64) -> Option<&InlineObject> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.objects.get(index))
    }

    fn repaint_brush(brushes: &[(usize, TextBrush)], slot: usize) -> Option<&TextBrush> {
        let index = brushes
            .binary_search_by_key(&slot, |(index, _)| *index)
            .ok()?;
        Some(&brushes[index].1)
    }

    pub(crate) fn paint_brush<'a>(&'a self, slot: usize, original: &'a TextBrush) -> &'a TextBrush {
        self.repaint_brushes
            .as_deref()
            .and_then(|brushes| Self::repaint_brush(brushes, slot))
            .unwrap_or(original)
    }

    /// Prepare without modifying any part of the accepted layout. An update
    /// elsewhere in the document may still require a new layout pass.
    pub(crate) fn prepare_repaint(
        &self,
        replacements: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
        root: &ResolvedLayoutStyle,
    ) -> anyhow::Result<Option<InlineRepaint>> {
        let Some(shaped) = self.laid_out.as_ref().or(self.measurement_layout.as_ref()) else {
            return Ok(None);
        };
        let mut brushes = None;
        let mut bounds_changed = false;
        for (slot, (shaped, parent)) in shaped.styles().iter().zip(&self.style_parents).enumerate()
        {
            let Some(style) = replacements.get(parent) else {
                continue;
            };
            let original = self.paint_brush(slot, &shaped.brush);
            let mut current = style.parley_text_style().brush;
            current.paint = original.paint;
            if &current == original {
                continue;
            }
            ensure!(self.selection.is_none(), "selection");
            // The run's shaping and resource bindings must stay valid.
            if (current.synthetic_bold, current.svg_brushes)
                != (original.synthetic_bold, original.svg_brushes)
            {
                bail!("glyph_inputs");
            }
            bounds_changed |= TextInk::from_brush(self.fragments.coordinates, original)
                != TextInk::from_brush(self.fragments.coordinates, &current);
            let updates = brushes.get_or_insert_with(|| {
                self.repaint_brushes.as_deref().unwrap_or_default().to_vec()
            });
            match updates.binary_search_by_key(&slot, |(index, _)| *index) {
                Ok(index) => updates[index].1 = current,
                Err(index) => updates.insert(index, (slot, current)),
            }
        }
        // A clamped line's marker paints with the root style, even when
        // all the visible glyph runs belong to descendants.
        if self.line_clamp.is_some()
            && let Some(next) = replacements.get(&self.root_style)
        {
            bounds_changed |=
                TextInk::from_brush(self.fragments.coordinates, &root.parley_text_style().brush)
                    != TextInk::from_brush(
                        self.fragments.coordinates,
                        &next.parley_text_style().brush,
                    );
        }
        if bounds_changed
            && self
                .laid_out
                .as_ref()
                .is_some_and(|layout| layout.len() != self.fragments.lines.len())
        {
            bail!("missing_lines");
        }
        Ok(
            (brushes.is_some() || bounds_changed).then(|| InlineRepaint {
                brushes: brushes.map(Vec::into_boxed_slice),
                bounds_changed,
            }),
        )
    }

    pub(crate) fn apply_repaint(&mut self, update: InlineRepaint, root: &ResolvedLayoutStyle) {
        if let Some(brushes) = update.brushes {
            self.repaint_brushes = Some(brushes);
        }
        if update.bounds_changed {
            let marker = self
                .line_clamp
                .is_some()
                .then(|| root.parley_text_style().brush);
            self.refresh_paint_bounds(marker.as_ref());
        }
    }

    /// Recompute culling bounds from the accepted line breaks and placements.
    /// No shaping, CSSOM fragments or numeric layout are involved.
    fn refresh_paint_bounds(&mut self, root_brush: Option<&TextBrush>) {
        let Some(layout) = &self.laid_out else {
            return;
        };
        let visible = self.visible_lines(layout.len());
        let outsets = layout
            .styles()
            .iter()
            .enumerate()
            .map(|(slot, style)| {
                TextInk::from_brush(
                    self.fragments.coordinates,
                    self.paint_brush(slot, &style.brush),
                )
            })
            .collect::<Vec<_>>();
        for (index, line) in layout.lines().take(visible).enumerate() {
            let mut bounds = InlinePaintBounds::Empty;
            if self.selection.is_some() {
                bounds.include(self.fragments.lines[index].rect);
            }
            let placement = self
                .line_placements
                .get(index)
                .filter(|p| p.line_index == index);
            self.visit_line_clusters(
                &line,
                placement,
                self.fragments.coordinates,
                &outsets,
                &mut bounds,
                |_, _| {},
            );
            self.fragments.lines[index].paint_bounds = bounds;
        }
        finish_line_paint_bounds(
            &mut self.fragments.lines,
            self.fragments.coordinates,
            visible,
            self.line_clamp.as_deref(),
            layout,
            &self.line_placements,
            root_brush,
        );
    }

    fn visit_line_clusters(
        &self,
        line: &parley::Line<'_, TextBrush>,
        placement: Option<&InlineLinePlacement>,
        coordinates: InlineCoordinates,
        style_paint_outsets: &[TextInk],
        bounds: &mut InlinePaintBounds,
        mut visit: impl FnMut(parley::Cluster<'_, TextBrush>, PaintRect),
    ) {
        let metrics = line.metrics();
        for (cluster, cluster_offset) in line.positioned_visual_clusters() {
            let run = cluster.run();
            let run_metrics = run.font_metrics();
            let style_index = cluster.style_index() as usize;
            let vertical_offset = placement.map_or(0.0, |placement| {
                placement.glyph_offset(run.index(), style_index)
            });
            // CSSOM text quads use the typographic font box. CSS
            // `line-height` and its leading enlarge the containing line
            // box, but not LayoutText/Range geometry. This matches
            // Blink's InlineBoxState::text_top/text_height contract.
            let (ascent, descent) = match self.style_strut(style_index) {
                Some(strut) => (strut.text_ascent, strut.text_descent),
                None if self.central_baseline => {
                    let half = (run_metrics.ascent + run_metrics.descent) * 0.5;
                    (half, half)
                }
                None => (run_metrics.ascent, run_metrics.descent),
            };
            let rect = PaintRect::new(
                metrics.inline_min_coord + cluster_offset,
                metrics.baseline - ascent + vertical_offset,
                cluster.advance().max(0.0),
                (ascent + descent).max(0.0),
            );
            if let Some(outsets) = style_paint_outsets.get(style_index) {
                // Typographic boxes need a guard for italic and color glyph overhang.
                let glyph_guard = glyph_paint_guard(run.font_size());
                outsets.include(bounds, coordinates.rect(rect), glyph_guard);
            }
            visit(cluster, rect);
        }
    }

    fn style_strut(&self, index: usize) -> Option<InlineStrutMetrics> {
        // Empty paragraphs can have only a synthetic cursor run.
        self.style_struts.get(index).copied().flatten()
    }

    fn style_parent(&self, index: usize) -> LayoutBoxId {
        self.style_parents
            .get(index)
            .copied()
            .unwrap_or(self.root_style)
    }

    pub(crate) fn style_is_within_box(&self, index: usize, target: LayoutBoxId) -> bool {
        let mut current = Some(self.style_parent(index));
        while let Some(box_id) = current {
            if box_id == target {
                return true;
            }
            current = self.structural_box(box_id).map(|state| state.parent);
        }
        false
    }

    fn box_includes_used_font_metrics(&self, box_id: LayoutBoxId) -> bool {
        if box_id == self.root_style {
            return self.root_includes_used_font_metrics;
        }
        self.structural_box(box_id)
            .is_some_and(|state| state.include_used_font_metrics)
    }

    fn structural_box(&self, id: LayoutBoxId) -> Option<&InlineStructuralBox> {
        self.structural_boxes.get(&id)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InlineFragments {
    pub(crate) coordinates: InlineCoordinates,
    pub(crate) lines: Vec<InlineLineFragment>,
    pub(crate) text: InlineTextFragments,
    pub(crate) boxes: Vec<InlineBoxFragment>,
}

impl InlineFragments {
    pub(crate) fn text_fragments<'a>(
        &'a self,
        source_map: &'a [InlineSourceMapEntry],
    ) -> impl Iterator<Item = InlineSourceFragment> + 'a {
        self.text.iter(source_map, self.coordinates)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineLineFragment {
    pub(crate) line_index: usize,
    pub(crate) rect: PaintRect,
    /// Included in `rect` for CSSOM and painting; excluded from scrolling on demand.
    pub(crate) hanging_advance: f32,
    /// Conservative glyph/decoration/shadow ink used only by capture culling.
    /// CSSOM line geometry continues to use `rect`.
    pub(crate) paint_bounds: InlinePaintBounds,
    pub(crate) baseline: f32,
}

impl InlineLineFragment {
    pub(crate) fn scrollable_rect(&self, rtl: bool, vertical: bool) -> PaintRect {
        let mut rect = self.rect.inline_axes(vertical);
        let hanging = self.hanging_advance.min(rect.width);
        rect.width -= hanging;
        if rtl {
            rect.x += hanging;
        }
        rect.inline_axes(vertical)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum InlinePaintBounds {
    #[default]
    Empty,
    Bounded(PaintRect),
    Unbounded,
}

impl InlinePaintBounds {
    fn include(&mut self, rect: PaintRect) {
        *self = match *self {
            Self::Empty => Self::Bounded(rect),
            Self::Bounded(current) => Self::Bounded(current.union(rect)),
            Self::Unbounded => Self::Unbounded,
        };
    }
}

/// Retained cluster geometry shares source ranges with normalization and
/// the block-axis box with adjacent clusters on the same source and line.
#[derive(Clone, Debug, Default)]
pub(crate) struct InlineTextFragments {
    runs: Vec<InlineGeometryRun>,
    clusters: Vec<InlineClusterGeometry>,
    output_range_overrides: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
struct InlineGeometryRun {
    source: LayoutBoxId,
    line_index: usize,
    first_cluster: usize,
    y: f32,
    height: f32,
    rtl: bool,
}

#[derive(Clone, Debug)]
struct InlineClusterGeometry {
    source_index: usize,
    output_override: Option<NonZeroUsize>,
    x: f32,
    width: f32,
}

impl InlineTextFragments {
    pub(crate) fn len(&self) -> usize {
        self.clusters.len()
    }

    fn push(
        &mut self,
        source_index: usize,
        source: &InlineSourceMapEntry,
        line_index: usize,
        rtl: bool,
        output_range: Range<usize>,
        rect: PaintRect,
    ) {
        if self.runs.last().is_none_or(|run| {
            run.source != source.box_id
                || run.line_index != line_index
                || run.rtl != rtl
                || run.y.to_bits() != rect.y.to_bits()
                || run.height.to_bits() != rect.height.to_bits()
        }) {
            self.runs.push(InlineGeometryRun {
                source: source.box_id,
                line_index,
                first_cluster: self.clusters.len(),
                y: rect.y,
                height: rect.height,
                rtl,
            });
        }
        let output_override = if output_range == source.output_range {
            None
        } else {
            self.output_range_overrides.push(output_range);
            NonZeroUsize::new(self.output_range_overrides.len())
        };
        self.clusters.push(InlineClusterGeometry {
            source_index,
            output_override,
            x: rect.x,
            width: rect.width,
        });
    }

    pub(crate) fn iter<'a>(
        &'a self,
        source_map: &'a [InlineSourceMapEntry],
        coordinates: InlineCoordinates,
    ) -> impl Iterator<Item = InlineSourceFragment> + 'a {
        self.runs.iter().enumerate().flat_map(move |(index, run)| {
            let end = self
                .runs
                .get(index + 1)
                .map_or(self.clusters.len(), |next| next.first_cluster);
            self.clusters[run.first_cluster..end]
                .iter()
                .map(move |cluster| {
                    let source = &source_map[cluster.source_index];
                    let output_range = cluster
                        .output_override
                        .map_or(&source.output_range, |index| {
                            &self.output_range_overrides[index.get() - 1]
                        });
                    InlineSourceFragment {
                        line_index: run.line_index,
                        box_id: run.source,
                        output_range: output_range.clone(),
                        #[cfg(test)]
                        source_byte_range: source.source_byte_range.clone(),
                        source_utf16_range: source.source_utf16_range.clone(),
                        rtl: run.rtl,
                        rect: coordinates.rect(PaintRect::new(
                            cluster.x,
                            run.y,
                            cluster.width,
                            run.height,
                        )),
                    }
                })
        })
    }

    pub(crate) fn translate_block_axis(&mut self, offset: f32) {
        for run in &mut self.runs {
            run.y += offset;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InlineSourceFragment {
    pub(crate) line_index: usize,
    pub(crate) box_id: LayoutBoxId,
    pub(crate) output_range: Range<usize>,
    #[cfg(test)]
    pub(crate) source_byte_range: Range<usize>,
    pub(crate) source_utf16_range: Range<usize>,
    pub(crate) rtl: bool,
    pub(crate) rect: PaintRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineBoxFragment {
    pub(crate) line_index: usize,
    pub(crate) box_id: LayoutBoxId,
    pub(crate) rect: PaintRect,
    pub(crate) has_start_edge: bool,
    pub(crate) has_end_edge: bool,
}

pub(crate) struct InlineBoxGeometry {
    pub(crate) model: LayoutFragmentBoxModel,
    pub(crate) border: crate::PaintEdgeSizes,
    pub(crate) padding: crate::PaintEdgeSizes,
}

impl InlineBoxFragment {
    /// The fragment already includes both inline edges in its advance.
    /// Remove their margins and expand perpendicular to the line for
    /// padding and borders. Paint and DOM geometry must use the same sides.
    pub(crate) fn geometry(
        &self,
        style: &ResolvedLayoutStyle,
        content_origin: LayoutPoint,
        percentage_basis: Option<f32>,
        coordinates: InlineCoordinates,
    ) -> InlineBoxGeometry {
        let numeric = style.numeric();
        let (first, last) = if style.direction() == InlineDirection::Ltr {
            (self.has_start_edge, self.has_end_edge)
        } else {
            (self.has_end_edge, self.has_start_edge)
        };
        let vertical = coordinates.is_vertical();
        let edges = |mut sides: taffy::Rect<f32>| {
            if vertical {
                if !first {
                    sides.top = 0.0;
                }
                if !last {
                    sides.bottom = 0.0;
                }
            } else {
                if !first {
                    sides.left = 0.0;
                }
                if !last {
                    sides.right = 0.0;
                }
            }
            crate::PaintEdgeSizes::new(sides.top, sides.right, sides.bottom, sides.left)
        };
        let padding = edges(
            numeric
                .padding()
                .resolve_or_zero(percentage_basis, resolve_stylo_calc_value),
        );
        let border = edges(
            numeric
                .border()
                .resolve_or_zero(percentage_basis, resolve_stylo_calc_value),
        );
        let mut margin = edges(
            numeric
                .margin()
                .resolve_or_zero(percentage_basis, resolve_stylo_calc_value),
        );
        let rect = crate::overflow::offset_rect(self.rect, content_origin);
        let border_box = if vertical {
            margin.top = margin.top.max(0.0);
            margin.bottom = margin.bottom.max(0.0);
            outset_rect(
                rect,
                -margin.top,
                padding.right + border.right,
                -margin.bottom,
                padding.left + border.left,
            )
        } else {
            margin.left = margin.left.max(0.0);
            margin.right = margin.right.max(0.0);
            outset_rect(
                rect,
                padding.top + border.top,
                -margin.right,
                padding.bottom + border.bottom,
                -margin.left,
            )
        };
        let padding_box = inset_rect(
            border_box,
            border.top,
            border.right,
            border.bottom,
            border.left,
        );
        InlineBoxGeometry {
            model: LayoutFragmentBoxModel {
                content: inset_rect(
                    padding_box,
                    padding.top,
                    padding.right,
                    padding.bottom,
                    padding.left,
                ),
                padding: padding_box,
                border: border_box,
                margin: outset_rect(
                    border_box,
                    margin.top,
                    margin.right,
                    margin.bottom,
                    margin.left,
                ),
            },
            border,
            padding,
        }
    }
}

pub(crate) fn build_inline_fragments(
    context: &InlineFormattingContext,
    layout: &Layout<TextBrush>,
    line_placements: &[InlineLinePlacement],
    coordinates: InlineCoordinates,
) -> InlineFragments {
    // Binary overlap lookup relies on both endpoints being monotonic. Validate
    // each immutable normalization product once, rather than rescanning the
    // complete maps for every visual glyph cluster in debug and test builds.
    debug_assert!(output_ranges_are_monotonic(&context.text_spans));
    debug_assert!(output_ranges_are_monotonic(&context.source_map));
    let mut fragments = InlineFragments {
        coordinates,
        ..InlineFragments::default()
    };
    let mut box_fragments = HashMap::<(LayoutBoxId, usize), FragmentAccumulator>::new();
    let mut source_fragments = HashMap::<SourceFragmentKey, SourceFragmentAccumulator>::new();
    let style_paint_outsets = layout
        .styles()
        .iter()
        .map(|style| TextInk::from_brush(coordinates, &style.brush))
        .collect::<Vec<_>>();

    for (line_index, line) in layout.lines().enumerate() {
        let metrics = line.metrics();
        let placement = line_placements
            .get(line_index)
            .filter(|placement| placement.line_index == line_index);
        let line_rect = placement.map_or_else(
            || {
                PaintRect::new(
                    metrics.inline_min_coord + metrics.offset,
                    metrics.block_min_coord,
                    metrics.advance,
                    (metrics.block_max_coord - metrics.block_min_coord).max(0.0),
                )
            },
            |placement| placement.rect,
        );
        fragments.lines.push(InlineLineFragment {
            line_index,
            rect: line_rect,
            hanging_advance: metrics.hanging_advance,
            paint_bounds: context
                .selection
                .as_ref()
                .map_or(InlinePaintBounds::Empty, |_| {
                    InlinePaintBounds::Bounded(coordinates.rect(line_rect))
                }),
            baseline: placement.map_or(metrics.baseline, |placement| placement.baseline),
        });
        if let Some(placement) = placement {
            for box_placement in &placement.box_block_placements {
                box_fragments
                    .entry((box_placement.box_id, line_index))
                    .or_default()
                    .include_block_axis(box_placement.top, box_placement.height);
            }
        }

        context.visit_line_clusters(
            &line,
            placement,
            coordinates,
            &style_paint_outsets,
            &mut fragments.lines[line_index].paint_bounds,
            |cluster, rect| {
                let range = cluster.text_range();
                for unit in overlapping_output_ranges(&context.text_spans, &range) {
                    for ancestor in &unit.ancestors {
                        box_fragments
                            .entry((*ancestor, line_index))
                            .or_default()
                            .include_inline_axis(rect.x, rect.width);
                    }
                }
                for index in overlapping_output_indices(&context.source_map, &range) {
                    let source = &context.source_map[index];
                    let accumulator = source_fragments
                        .entry(SourceFragmentKey {
                            box_id: source.box_id,
                            source_byte_start: source.source_byte_range.start,
                            source_byte_end: source.source_byte_range.end,
                            source_utf16_start: source.source_utf16_range.start,
                            source_utf16_end: source.source_utf16_range.end,
                            line_index,
                            rtl: cluster.is_rtl(),
                        })
                        .or_insert_with(|| SourceFragmentAccumulator {
                            bounds: FragmentAccumulator::default(),
                            output_range: source.output_range.clone(),
                            first_source_index: index,
                        });
                    accumulator.bounds.include(rect);
                    accumulator.output_range.start = accumulator
                        .output_range
                        .start
                        .min(source.output_range.start);
                    accumulator.output_range.end =
                        accumulator.output_range.end.max(source.output_range.end);
                    accumulator.first_source_index = accumulator.first_source_index.min(index);
                }
            },
        );

        for (item_index, item) in line.items().enumerate() {
            let PositionedLayoutItem::InlineBox(positioned) = item else {
                continue;
            };
            let Some(object) = context.object(positioned.id) else {
                continue;
            };
            let rect = (object.role == InlineObjectRole::Atomic).then(|| {
                PaintRect::new(
                    positioned.x,
                    positioned.y
                        + placement.map_or(0.0, |placement| placement.item_offset(item_index)),
                    positioned.width.max(0.0),
                    positioned.height.max(0.0),
                )
            });
            for ancestor in &object.ancestors {
                let accumulator = box_fragments.entry((*ancestor, line_index)).or_default();
                if let Some(rect) = rect {
                    accumulator.include_inline_axis(rect.x, rect.width);
                } else if matches!(
                    object.role,
                    InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
                ) {
                    accumulator.include_inline_axis(positioned.x, positioned.width);
                }
            }
            match object.role {
                InlineObjectRole::StartEdge | InlineObjectRole::EndEdge => {
                    let accumulator = box_fragments
                        .entry((object.box_id, line_index))
                        .or_default();
                    accumulator.include_inline_axis(positioned.x, positioned.width);
                    accumulator.has_start_edge |= object.role == InlineObjectRole::StartEdge;
                    accumulator.has_end_edge |= object.role == InlineObjectRole::EndEdge;
                }
                InlineObjectRole::Atomic
                | InlineObjectRole::Float
                | InlineObjectRole::OutOfFlow => {}
            }
        }
    }

    finish_line_paint_bounds(
        &mut fragments.lines,
        coordinates,
        context.visible_lines(layout.len()),
        context.line_clamp.as_deref(),
        layout,
        line_placements,
        None,
    );

    let mut box_fragments = box_fragments.into_iter().collect::<Vec<_>>();
    if box_fragments.len() > 1 {
        // Structural boxes were collected in opening-tag order. In
        // particular an outer inline paints its background before its children.
        box_fragments.sort_unstable_by_key(|((box_id, line), _)| {
            (context.structural_boxes[box_id].order, *line)
        });
    }
    fragments.boxes = box_fragments
        .into_iter()
        .filter_map(|((box_id, line_index), accumulator)| {
            let line_rect = fragments.lines.get(line_index)?.rect;
            Some(InlineBoxFragment {
                line_index,
                box_id,
                rect: accumulator.rect(line_rect)?,
                has_start_edge: accumulator.has_start_edge,
                has_end_edge: accumulator.has_end_edge,
            })
        })
        .collect();
    let mut source_fragments = source_fragments.into_iter().collect::<Vec<_>>();
    // A collapsed space can cover several source nodes. Use normalization
    // order to break ties so retained box identities cannot change the hit.
    source_fragments.sort_unstable_by_key(|(key, value)| {
        (
            value.output_range.start,
            value.output_range.end,
            value.first_source_index,
            key.line_index,
            key.rtl,
        )
    });
    if !source_fragments.is_empty() {
        fragments.text.runs.reserve_exact(1);
        fragments
            .text
            .clusters
            .reserve_exact(source_fragments.len());
    }
    for (key, accumulator) in source_fragments {
        let Some(line) = fragments.lines.get(key.line_index) else {
            continue;
        };
        let Some(rect) = accumulator.bounds.rect(line.rect) else {
            continue;
        };
        let source_index = accumulator.first_source_index;
        fragments.text.push(
            source_index,
            &context.source_map[source_index],
            key.line_index,
            key.rtl,
            accumulator.output_range,
            rect,
        );
    }
    if coordinates.is_vertical() {
        for line in &mut fragments.lines {
            line.rect = coordinates.rect(line.rect);
            line.baseline = coordinates.baseline(line.baseline);
        }
        for fragment in &mut fragments.boxes {
            fragment.rect = coordinates.rect(fragment.rect);
        }
    }
    fragments
}

fn finish_line_paint_bounds(
    lines: &mut [InlineLineFragment],
    coordinates: InlineCoordinates,
    visible_lines: usize,
    clamp: Option<&InlineLineClamp>,
    layout: &Layout<TextBrush>,
    line_placements: &[InlineLinePlacement],
    root_brush: Option<&TextBrush>,
) {
    for hidden in &mut lines[visible_lines..] {
        hidden.paint_bounds = InlinePaintBounds::Empty;
    }
    if let Some((marker, origin)) = clamp.and_then(|c| c.marker_layout(layout, line_placements))
        && let Some(line) = lines.get_mut(visible_lines.saturating_sub(1))
        && let Some(style) = marker.styles().first()
    {
        let rect = PaintRect::new(origin.x, origin.y, marker.width(), marker.height());
        if let Some(outsets) =
            text_style_paint_outsets(coordinates, root_brush.unwrap_or(&style.brush))
        {
            let guard = marker
                .get(0)
                .and_then(|line| line.runs().next())
                .map_or(1.0, |run| glyph_paint_guard(run.font_size()));
            line.paint_bounds
                .include(outsets.outset(coordinates.rect(rect), guard));
        } else {
            line.paint_bounds = InlinePaintBounds::Unbounded;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TextInk {
    Hidden,
    Bounded(TextPaintOutsets),
    Unbounded,
}

impl TextInk {
    fn from_brush(coordinates: InlineCoordinates, brush: &TextBrush) -> Self {
        if !brush.paint {
            return Self::Hidden;
        }
        text_style_paint_outsets(coordinates, brush).map_or(Self::Unbounded, Self::Bounded)
    }

    fn include(self, bounds: &mut InlinePaintBounds, rect: PaintRect, guard: f32) {
        match self {
            Self::Hidden => {}
            Self::Bounded(outsets) => bounds.include(outsets.outset(rect, guard)),
            Self::Unbounded => *bounds = InlinePaintBounds::Unbounded,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct TextPaintOutsets {
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
}

impl TextPaintOutsets {
    fn outset(self, rect: PaintRect, guard: f32) -> PaintRect {
        let top = self.top.max(0.0) + guard;
        let right = self.right.max(0.0) + guard;
        let bottom = self.bottom.max(0.0) + guard;
        let left = self.left.max(0.0) + guard;
        PaintRect::new(
            rect.x - left,
            rect.y - top,
            (rect.width + left + right).max(0.0),
            (rect.height + top + bottom).max(0.0),
        )
    }
}

fn glyph_paint_guard(font_size: f32) -> f32 {
    font_size.max(0.0) * 2.0 + 1.0
}

fn decoration_outset(offset: f32, thickness: f32) -> f32 {
    offset.abs() + thickness.max(0.0) * 3.0 + 1.0
}

fn text_style_paint_outsets(
    coordinates: InlineCoordinates,
    brush: &TextBrush,
) -> Option<TextPaintOutsets> {
    let mut outsets = TextPaintOutsets::default();
    if let Some(stroke) = &brush.stroke {
        if !stroke.width().is_finite() {
            return None;
        }
        // Include the outer half of the stroke and its possible miter joins.
        // Transparent strokes still contribute to background-clip:text masks.
        let outset = stroke.outline_outset(0.0);
        if !outset.is_finite() {
            return None;
        }
        outsets = TextPaintOutsets {
            top: outset,
            right: outset,
            bottom: outset,
            left: outset,
        };
    }
    for shadow in brush
        .shadows
        .iter()
        .filter(|shadow| shadow.color.alpha > 0.0)
    {
        if !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.blur_radius.is_finite()
        {
            return None;
        }
        let blur = shadow.blur_radius.max(0.0) * 4.0 + 1.0;
        outsets.left = outsets.left.max(blur - shadow.offset.x);
        outsets.right = outsets.right.max(blur + shadow.offset.x);
        outsets.top = outsets.top.max(blur - shadow.offset.y);
        outsets.bottom = outsets.bottom.max(blur + shadow.offset.y);
    }

    let decoration = brush.decoration;
    if decoration.underline || decoration.overline || decoration.line_through {
        // Normal decoration ink remains inside the guarded typographic box.
        // Authored underline offsets can move it arbitrarily far away.
        let displaced = decoration_outset(
            decoration.underline_offset.unwrap_or_default(),
            decoration.thickness.unwrap_or(1.0),
        );
        if coordinates.is_vertical() {
            outsets.left = outsets.left.max(displaced);
            outsets.right = outsets.right.max(displaced);
        } else {
            outsets.top = outsets.top.max(displaced);
            outsets.bottom = outsets.bottom.max(displaced);
        }
    }
    Some(outsets)
}

/// Breaks the IFC text, allowing for preserved trailing spaces and a clamp
/// marker. Lines beyond a clamp retain range and scroll geometry.
pub(crate) fn break_inline_lines(
    context: &InlineFormattingContext,
    layout: &mut Layout<TextBrush>,
    max_advance: Option<f32>,
) -> bool {
    if context.suppress_box_wraps
        && let Some(width) = max_advance
    {
        // Parley takes the wrap mode from the preceding text. A leading
        // inline box (even a zero-width span edge) has no preceding text
        // and can leave a soft break before the first nowrap run. Allow
        // only mandatory breaks, retaining the CSS width for alignment.
        let mut breaker = layout.break_lines();
        breaker.state_mut().set_layout_max_advance(f32::MAX);
        breaker.state_mut().set_line_max_advance(f32::MAX);
        while let Some(parley::YieldData::LineBreak(_)) = breaker.break_next() {
            breaker.set_prior_line_width(width);
        }
        breaker.state_mut().set_line_max_advance(width);
        breaker.state_mut().set_layout_max_advance(width);
        breaker.finish();
        return false;
    }
    layout.break_all_lines(max_advance);
    let Some(width) = max_advance.filter(|width| width.is_finite() && *width > 0.0) else {
        return false;
    };
    let marker = context
        .line_clamp
        .as_ref()
        .and_then(|clamp| clamp.marker_reservation(layout, width));

    // Parley hangs an overflowing U+0020 on the preceding line. That is
    // correct for normal whitespace but not for `break-spaces`, where every
    // preserved space occupies line width. Identify only the lines where the
    // initial break actually overflowed through trailing whitespace.
    let tolerance = width.abs().max(1.0) * f32::EPSILON * 8.0;
    let adjust_lines = if context
        .text_spans
        .iter()
        .any(|unit| unit.kind == InlineTextSpanKind::BreakSpacesOpportunity)
    {
        layout
            .lines()
            .map(|line| {
                let metrics = line.metrics();
                let line_range = line.text_range();
                metrics.hanging_advance > 0.0
                    && metrics.advance > width + tolerance
                    && overlapping_output_ranges(&context.text_spans, &line_range)
                        .iter()
                        .any(|unit| unit.kind == InlineTextSpanKind::BreakSpacesOpportunity)
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if marker.is_none() && !adjust_lines.iter().any(|adjust| *adjust) {
        return false;
    }

    // Moving the affected line width one representable step inward makes the
    // last fitting preserved space use Parley's normal overflowing-space
    // commit. Restore the real CSS width on every committed line so alignment
    // and fragments still observe the containing block, not the breaker shim.
    let rtl = layout.is_rtl();
    let mut breaker = layout.break_lines();
    breaker.state_mut().set_layout_max_advance(width);
    let mut line_index = 0;
    let mut use_normal_breaking = false;
    while !breaker.is_done() {
        let reserved = marker
            .filter(|&(line, _)| line == line_index)
            .map_or(0.0, |(_, width)| width);
        let available = width - reserved;
        let line_width = if adjust_lines.get(line_index).copied().unwrap_or(false) {
            (available - tolerance).max(0.0)
        } else {
            available
        };
        breaker.state_mut().set_line_max_advance(line_width);
        breaker
            .state_mut()
            .set_line_x(if rtl { reserved } else { 0.0 });
        let next = if reserved > 0.0 {
            breaker.break_next_with_emergency_wrap()
        } else {
            breaker.break_next()
        };
        match next {
            Some(parley::YieldData::LineBreak(_)) => {
                breaker.set_prior_line_width(available);
                line_index += 1;
            }
            Some(
                parley::YieldData::MaxHeightExceeded(_) | parley::YieldData::InlineBoxBreak(_),
            ) => {
                // Neither condition is produced by Moli's rectangular
                // IFC input. Fall back to the already supported normal
                // breaker instead of looping or publishing a partial layout.
                use_normal_breaking = true;
                break;
            }
            None => break,
        }
    }
    breaker.finish();
    if use_normal_breaking {
        layout.break_all_lines(Some(width));
        return false;
    }
    marker.is_some()
}

/// Reads Parley's line items together with their CSS content contribution.
/// Parley retains line-edge spaces for positioning and selection. Collapse
/// their contribution here before resolving vertical metrics, while keeping
/// every item in the same order for painting and fragment geometry.
fn line_items_with_content<'a>(
    context: &'a InlineFormattingContext,
    layout: &'a Layout<TextBrush>,
    line: &parley::Line<'a, TextBrush>,
) -> impl Iterator<Item = (PositionedLayoutItem<'a, TextBrush>, bool)> + 'a {
    let has_content = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(glyph_run) => {
            glyph_run.style().brush.paint && glyph_run.glyphs().next().is_some()
        }
        PositionedLayoutItem::InlineBox(positioned) => context
            .object(positioned.id)
            .is_some_and(|object| object.role == InlineObjectRole::Atomic),
    };
    let only_collapsible_spaces = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(glyph_run) => {
            glyph_run_is_collapsible_whitespace(context, glyph_run)
        }
        PositionedLayoutItem::InlineBox(_) => false,
    };
    // CSS whitespace contribution follows logical input order, before bidi
    // reordering. Parley's visual item order can put an interior space outside
    // the two atomic objects surrounding it in the logical stream.
    let logical_range = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(glyph_run) => glyph_run
            .run()
            .clusters()
            .filter(|cluster| std::ptr::eq(cluster.style(), glyph_run.style()))
            .map(|cluster| cluster.text_range())
            .reduce(|left, right| left.start.min(right.start)..left.end.max(right.end)),
        PositionedLayoutItem::InlineBox(positioned) => usize::try_from(positioned.id)
            .ok()
            .and_then(|index| layout.inline_boxes().nth(index))
            .map(|object| object.index..object.index),
    };
    let mut content_range: Option<Range<usize>> = None;
    if context.uses_quirks_line_height {
        for item in line.items() {
            if has_content(&item)
                && !only_collapsible_spaces(&item)
                && let Some(range) = logical_range(&item)
            {
                content_range = Some(content_range.map_or(range.clone(), |previous| {
                    previous.start.min(range.start)..previous.end.max(range.end)
                }));
            }
        }
    }
    line.items().map(move |item| {
        let interior = || {
            content_range.as_ref().is_some_and(|content| {
                logical_range(&item)
                    .is_some_and(|range| range.start >= content.start && range.end <= content.end)
            })
        };
        let contributes = has_content(&item)
            && (!context.uses_quirks_line_height || !only_collapsible_spaces(&item) || interior());
        (item, contributes)
    })
}

fn glyph_run_is_collapsible_whitespace(
    context: &InlineFormattingContext,
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
) -> bool {
    let mut found = false;
    let only_spaces = glyph_run
        .run()
        .clusters()
        .filter(|cluster| std::ptr::eq(cluster.style(), glyph_run.style()))
        .all(|cluster| {
            found = true;
            let units = overlapping_output_ranges(&context.text_spans, &cluster.text_range());
            !units.is_empty()
                && units
                    .iter()
                    .all(|unit| unit.kind == InlineTextSpanKind::CollapsibleSpace)
        });
    found && only_spaces
}

/// Builds the pass-local vertical placement sidecar that Parley 0.10 does not
/// provide for CSS `vertical-align`. The sidecar leaves Parley's shaped data
/// immutable and applies the same offsets to glyph projection, atomic boxes,
/// out-of-flow static positions, and fragment geometry.
pub(crate) fn measure_inline_lines(
    context: &InlineFormattingContext,
    layout: &Layout<TextBrush>,
    atomic_baseline_ascents: &[Option<f32>],
    structural_edge_contributions: &[InlineEdgeContribution],
    float_line_clearances: &[f32],
) -> InlineLineMetrics {
    resolve_inline_lines(
        context,
        layout,
        atomic_baseline_ascents,
        structural_edge_contributions,
        float_line_clearances,
        None,
    )
}

pub(crate) fn build_inline_line_placements(
    context: &InlineFormattingContext,
    layout: &Layout<TextBrush>,
    atomic_baseline_ascents: &[Option<f32>],
    structural_edge_contributions: &[InlineEdgeContribution],
    float_line_clearances: &[f32],
) -> (Vec<InlineLinePlacement>, InlineLineMetrics) {
    let mut placements = Vec::with_capacity(layout.lines().len());
    let metrics = resolve_inline_lines(
        context,
        layout,
        atomic_baseline_ascents,
        structural_edge_contributions,
        float_line_clearances,
        Some(&mut placements),
    );
    (placements, metrics)
}

fn resolve_inline_lines(
    context: &InlineFormattingContext,
    layout: &Layout<TextBrush>,
    atomic_baseline_ascents: &[Option<f32>],
    structural_edge_contributions: &[InlineEdgeContribution],
    float_line_clearances: &[f32],
    mut placements: Option<&mut Vec<InlineLinePlacement>>,
) -> InlineLineMetrics {
    let mut result = InlineLineMetrics::default();
    let mut preceding_adjustment = 0.0;
    let mut unadjusted_line_top = 0.0;
    let visible_lines = context.visible_lines(layout.len());
    let track_in_flow_start = placements.is_some()
        && context
            .objects
            .iter()
            .any(|object| object.role == InlineObjectRole::OutOfFlow);
    let rtl = layout.is_rtl();

    for (line_index, line) in layout.lines().enumerate() {
        let metrics = line.metrics();
        let raw_top = unadjusted_line_top;
        let raw_bottom = raw_top + metrics.line_height.max(0.0);
        let mut first_in_flow_item_index = None;
        let mut has_out_of_flow = false;
        let mut geometries = line_items_with_content(context, layout, &line)
            .enumerate()
            .map(|(item_index, (item, contributes_to_line))| match item {
                PositionedLayoutItem::GlyphRun(glyph_run) => {
                    if track_in_flow_start
                        && (rtl || first_in_flow_item_index.is_none())
                        && contributes_to_line
                        && !glyph_run_is_collapsible_whitespace(context, &glyph_run)
                    {
                        first_in_flow_item_index = Some(item_index);
                    }
                    let run = glyph_run.run();
                    let run_metrics = run.font_metrics();
                    let paint = glyph_run.style().brush.paint;
                    let style_index = glyph_run
                        .glyphs()
                        .next()
                        .map(|_| glyph_run.style_index() as usize);
                    let structural_parent =
                        style_index.map_or(context.root_style, |index| context.style_parent(index));
                    let primary_strut = style_index.and_then(|i| context.style_strut(i));
                    let bounds = glyph_line_bounds(
                        primary_strut,
                        run_metrics,
                        run.line_height(),
                        context.box_includes_used_font_metrics(structural_parent),
                        context.central_baseline,
                    );
                    InlineItemVerticalGeometry {
                        bounds,
                        initial_top: glyph_run.baseline() + bounds.top,
                        structural_parent,
                        object_index: None,
                        vertical_align: InlineVerticalAlign::default(),
                        // Parley may expose an empty root-style run next to
                        // float/out-of-flow placeholders. It carries the font
                        // style but no glyph geometry and is not in-flow line
                        // content by itself.
                        contributes_to_line,
                        creates_line: contributes_to_line,
                        glyph_key: if paint {
                            style_index.map(|index| (run.index(), index))
                        } else {
                            None
                        },
                        anchor: LineVerticalAnchor::Root,
                        relative_offset: 0.0,
                    }
                }
                PositionedLayoutItem::InlineBox(positioned) => {
                    let object = context.object(positioned.id);
                    let role = object.map(|object| object.role);
                    let object_index = usize::try_from(positioned.id).ok();
                    let internal_baseline_ascent = object
                        .filter(|object| object.role == InlineObjectRole::Atomic)
                        .and(object_index)
                        .and_then(|index| atomic_baseline_ascents.get(index).copied().flatten());
                    let is_atomic = role == Some(InlineObjectRole::Atomic);
                    let edge = match role {
                        Some(InlineObjectRole::StartEdge | InlineObjectRole::EndEdge) => {
                            object_index.and_then(|index| structural_edge_contributions.get(index))
                        }
                        _ => None,
                    };
                    let creates_line = is_atomic || edge.is_some_and(|edge| edge.creates_line);
                    // Border and padding can survive a zero net advance. In
                    // line-height quirks modes, margin alone on a start edge
                    // does not count as content for static positioning.
                    if track_in_flow_start {
                        has_out_of_flow |= role == Some(InlineObjectRole::OutOfFlow);
                        let in_flow = is_atomic
                            || (role == Some(InlineObjectRole::StartEdge)
                                && edge.is_some_and(|edge| {
                                    if context.uses_quirks_line_height {
                                        edge.has_border_or_padding
                                    } else {
                                        edge.creates_line
                                    }
                                }));
                        if in_flow && (rtl || first_in_flow_item_index.is_none()) {
                            first_in_flow_item_index = Some(item_index);
                        }
                    }
                    let baseline_ascent =
                        internal_baseline_ascent.unwrap_or(if context.central_baseline {
                            positioned.height * 0.5
                        } else {
                            positioned.height
                        });
                    InlineItemVerticalGeometry {
                        bounds: if is_atomic {
                            InlineVerticalBounds {
                                top: -baseline_ascent,
                                bottom: positioned.height - baseline_ascent,
                            }
                        } else {
                            InlineVerticalBounds::ZERO
                        },
                        initial_top: positioned.y,
                        structural_parent: object
                            .and_then(|object| object.ancestors.last().copied())
                            .unwrap_or(context.root_style),
                        object_index,
                        vertical_align: if is_atomic {
                            object
                                .map(|object| object.vertical_align)
                                .unwrap_or_default()
                        } else {
                            InlineVerticalAlign::default()
                        },
                        contributes_to_line,
                        creates_line,
                        glyph_key: None,
                        anchor: LineVerticalAnchor::Root,
                        relative_offset: 0.0,
                    }
                }
            })
            .collect::<Vec<_>>();
        // Parley keeps forced breaks as clusters without positioned glyphs.
        // In quirks mode their metrics are a fallback for their own empty box,
        // resolved after that box's content rather than for the whole line.
        let line_break =
            if context.uses_quirks_line_height && line.break_reason() == BreakReason::Explicit {
                line_break_metrics(context, &line)
            } else {
                None
            };
        let mut states = build_line_inline_box_states(
            context,
            layout,
            line.text_range(),
            &geometries,
            line_break.map(|(box_id, _)| box_id),
        );
        let mut state_indices = BTreeMap::new();
        for (index, state) in states.iter().enumerate() {
            state_indices.insert(state.box_id, index);
        }
        let empty_caret = context.text.is_empty()
            && matches!(context.selection, Some(InlineSelection::Caret { .. }));
        let phantom = css_line_is_phantom(
            line.break_reason(),
            geometries.iter().any(|geometry| geometry.creates_line),
        ) && !empty_caret;
        for state in &mut states {
            state.parent = state_indices.get(&state.parent_box).copied();
            state.alignment.anchor = state
                .parent
                .map_or(LineVerticalAnchor::Root, LineVerticalAnchor::State);
        }
        let mut inline_fragments = if has_out_of_flow {
            vec![InlineStaticPositionFragment::default(); states.len()]
        } else {
            Vec::new()
        };
        for (item_index, geometry) in geometries.iter_mut().enumerate() {
            let edge = geometry.edge(context);
            let box_id = edge.map_or(geometry.structural_parent, |object| object.box_id);
            let state_index = state_indices.get(&box_id).copied();
            geometry.anchor =
                state_index.map_or(LineVerticalAnchor::Root, LineVerticalAnchor::State);
            let Some(fragment) = state_index.and_then(|index| inline_fragments.get_mut(index))
            else {
                continue;
            };
            if let Some(edge) = edge {
                // A self-contained empty inline creates a fragment even when
                // its edges have zero advance. A continuation can contribute
                // through its decorated closing edge.
                fragment.can_create_empty_fragment |=
                    edge.role == InlineObjectRole::StartEdge || geometry.creates_line;
                if edge.role == InlineObjectRole::EndEdge {
                    fragment.closing_item_index = Some(item_index);
                }
            } else if geometry.object_index.is_some() || geometry.contributes_to_line {
                // Floats and out-of-flow placeholders also defer creation of
                // their enclosing inline fragments.
                fragment.has_items = true;
            }
        }
        let line_break = line_break.map(|(box_id, bounds)| {
            let anchor = state_indices
                .get(&box_id)
                .copied()
                .map_or(LineVerticalAnchor::Root, LineVerticalAnchor::State);
            (anchor, bounds)
        });

        let fallback_root_bounds = InlineVerticalBounds {
            top: metrics.block_min_coord - metrics.baseline,
            bottom: metrics.block_max_coord - metrics.baseline,
        };
        let mut root_bounds = (!phantom && !context.uses_quirks_line_height).then(|| {
            context
                .parent_strut
                .map_or(fallback_root_bounds, InlineVerticalBounds::from_strut)
        });
        for state in &mut states {
            state.line_contribution =
                (!phantom && !context.uses_quirks_line_height && state.has_strut_content)
                    .then_some(state.strut)
                    .flatten()
                    .map(InlineVerticalBounds::from_strut);
        }

        // One pending list per structural target plus one for the root line
        // box. Top/bottom descendants are resolved only after the target's
        // other aligned descendants have established its subtree metrics.
        let root_pending_index = states.len();
        let mut pending = vec![Vec::<PendingLineAlignment>::new(); states.len() + 1];

        for (item_index, geometry) in geometries.iter_mut().enumerate() {
            // Text supplies its own strut through glyph_line_bounds below.
            // An empty inline only contributes if this fragment has used
            // inline-axis border/padding; margin alone is insufficient.
            if geometry
                .object_index
                .and_then(|index| structural_edge_contributions.get(index))
                .is_some_and(|edge| edge.has_border_or_padding)
                && let LineVerticalAnchor::State(index) = geometry.anchor
                && let Some(strut) = states[index].strut
            {
                include_in_parent(
                    InlineVerticalBounds::from_strut(strut),
                    Some(index),
                    &mut states,
                    &mut root_bounds,
                );
            }
            if !geometry.contributes_to_line {
                continue;
            }
            let parent = match geometry.anchor {
                LineVerticalAnchor::State(index) => Some(index),
                LineVerticalAnchor::Root => None,
            };
            if matches!(
                geometry.vertical_align.kind,
                LayoutInlineAlignment::Top | LayoutInlineAlignment::Bottom
            ) {
                let target =
                    nearest_top_or_bottom_target(&states, parent).unwrap_or(root_pending_index);
                pending[target].push(PendingLineAlignment {
                    member: PendingLineMember::Item(item_index),
                    bounds: geometry.bounds,
                    vertical_align: geometry.vertical_align,
                });
                continue;
            }
            let offset = non_edge_vertical_offset(
                geometry.vertical_align,
                alignment_reference(context, &states, parent),
                geometry.bounds,
            );
            geometry.relative_offset = offset;
            include_in_parent(
                geometry.bounds.shifted(offset),
                parent,
                &mut states,
                &mut root_bounds,
            );
        }

        let mut state_order = (0..states.len()).collect::<Vec<_>>();
        state_order.sort_by_key(|index| std::cmp::Reverse(states[*index].depth));
        for state_index in state_order.iter().copied() {
            let target_pending = std::mem::take(&mut pending[state_index]);
            let mut target_metrics = states[state_index].line_contribution.take();
            resolve_pending_alignments(
                target_pending,
                LineVerticalAnchor::State(state_index),
                &mut target_metrics,
                &mut states,
                &mut geometries,
            );
            states[state_index].line_contribution = target_metrics.or_else(|| {
                line_break
                    .filter(|(anchor, _)| *anchor == LineVerticalAnchor::State(state_index))
                    .map(|(_, bounds)| bounds)
            });

            let parent = states[state_index].parent;
            if let Some(fragment) = inline_fragments.get(state_index).copied() {
                // An empty inline creates a fragment as soon as it closes.
                let empty_fragment = fragment
                    .closing_item_index
                    .filter(|_| fragment.can_create_empty_fragment && !fragment.has_items);
                if let Some(index) = empty_fragment {
                    first_in_flow_item_index =
                        Some(first_in_flow_item_index.map_or(index, |first| {
                            if rtl {
                                first.max(index)
                            } else {
                                first.min(index)
                            }
                        }));
                }
                if let Some(parent) = parent {
                    inline_fragments[parent].has_items |=
                        fragment.has_items || empty_fragment.is_some();
                }
            }
            let vertical_align = states[state_index].vertical_align;
            // Empty boxes still have a position. Text-edge alignments activate
            // a zero-sized participant, as Blink's pending alignment does;
            // length/baseline/middle shifts do not create a height operand.
            if matches!(
                vertical_align.kind,
                LayoutInlineAlignment::TextTop | LayoutInlineAlignment::TextBottom
            ) {
                states[state_index]
                    .line_contribution
                    .get_or_insert(InlineVerticalBounds::ZERO);
            }
            let state_bounds = states[state_index]
                .line_contribution
                .unwrap_or(InlineVerticalBounds::ZERO);
            if matches!(
                vertical_align.kind,
                LayoutInlineAlignment::Top | LayoutInlineAlignment::Bottom
            ) {
                let target =
                    nearest_top_or_bottom_target(&states, parent).unwrap_or(root_pending_index);
                pending[target].push(PendingLineAlignment {
                    member: PendingLineMember::State(state_index),
                    bounds: state_bounds,
                    vertical_align,
                });
                continue;
            }
            let offset = non_edge_vertical_offset(
                vertical_align,
                alignment_reference(context, &states, parent),
                state_bounds,
            );
            states[state_index].alignment.relative_offset = offset;
            if let Some(contribution) = states[state_index].line_contribution {
                include_in_parent(
                    contribution.shifted(offset),
                    parent,
                    &mut states,
                    &mut root_bounds,
                );
            }
        }

        resolve_pending_alignments(
            std::mem::take(&mut pending[root_pending_index]),
            LineVerticalAnchor::Root,
            &mut root_bounds,
            &mut states,
            &mut geometries,
        );
        root_bounds = root_bounds.or_else(|| {
            line_break
                .filter(|(anchor, _)| *anchor == LineVerticalAnchor::Root)
                .map(|(_, bounds)| bounds)
        });

        let bounds = if phantom {
            InlineVerticalBounds::ZERO
        } else if empty_caret {
            // Empty editors still need their font strut for caret geometry.
            fallback_root_bounds
        } else if context.uses_quirks_line_height {
            root_bounds.unwrap_or(InlineVerticalBounds::ZERO)
        } else {
            root_bounds.unwrap_or(fallback_root_bounds)
        };
        let line_height = bounds.height();
        if !phantom {
            // CSS baseline adjustment can remove phantom lines or change line
            // heights. Keep float avoidance as a minimum top, so neither that
            // adjustment nor Parley's height sum discards the clearance.
            let clearance = float_line_clearances
                .get(line_index)
                .copied()
                .unwrap_or(0.0);
            preceding_adjustment += (clearance - raw_top - preceding_adjustment).max(0.0);
        }
        let root_baseline = raw_top + preceding_adjustment - bounds.top;

        if !phantom && line_index < visible_lines {
            result.has_non_phantom_line = true;
            // Report baselines from block-start. In vertical-lr each column
            // starts on its line-under side, even for asymmetric line boxes.
            let baseline = if context.text_mode == taffy::WritingMode::VerticalLr {
                raw_top + preceding_adjustment + bounds.bottom
            } else {
                root_baseline
            };
            result.first_baseline.get_or_insert(baseline);
            result.last_baseline = Some(baseline);
        }
        if line_index + 1 == visible_lines && visible_lines < layout.len() {
            result.clamped_block_size = Some(raw_top + preceding_adjustment + line_height);
        }

        // Intrinsic and flex/grid probes need only the resolved line height
        // and baselines. The following state walk and vectors exist solely to
        // place final glyphs, atomic objects, and structural fragments.
        if let Some(placements) = placements.as_mut() {
            // Place alignment anchors before the states that reference them.
            for state_index in state_order.iter().rev().copied() {
                states[state_index].alignment.global_offset =
                    states[state_index].alignment.relative_offset
                        + anchor_global_offset(states[state_index].alignment.anchor, &states);
            }
            let item_offsets = geometries
                .iter()
                .map(|geometry| {
                    let desired_top = root_baseline
                        + anchor_global_offset(geometry.anchor, &states)
                        + geometry.relative_offset
                        + geometry.bounds.top;
                    desired_top - geometry.initial_top
                })
                .collect::<Vec<_>>();
            let glyph_offsets = geometries
                .iter()
                .zip(&item_offsets)
                .filter_map(|(geometry, offset)| {
                    let (run_index, style_index) = geometry.glyph_key?;
                    Some(InlineGlyphOffset {
                        run_index,
                        style_index,
                        offset: *offset,
                    })
                })
                .collect();
            let box_block_placements = states
                .iter()
                .filter_map(|state| {
                    let strut = state.strut?;
                    let baseline = root_baseline + state.alignment.global_offset;
                    // An empty closing fragment has no font box only when
                    // its whole quirks line has no resolved vertical metrics.
                    // Content with zero height still retains the font box.
                    let is_empty_quirks_line = context.uses_quirks_line_height
                        && !state.has_strut_content
                        && root_bounds.is_none();
                    let (top, height) = if phantom || is_empty_quirks_line {
                        (baseline, 0.0)
                    } else {
                        (
                            baseline - strut.text_ascent,
                            (strut.text_ascent + strut.text_descent).max(0.0),
                        )
                    };
                    Some(InlineBoxBlockPlacement {
                        box_id: state.box_id,
                        top,
                        height,
                    })
                })
                .collect();
            placements.push(InlineLinePlacement {
                line_index,
                rect: PaintRect::new(
                    metrics.inline_min_coord + metrics.offset,
                    raw_top + preceding_adjustment,
                    metrics.advance,
                    line_height,
                ),
                baseline: root_baseline,
                first_in_flow_item_index,
                phantom,
                content_offset: root_baseline - metrics.baseline,
                item_offsets,
                glyph_offsets,
                box_block_placements,
            });
        }
        // Parley already excludes an empty terminal line from layout.height().
        // Do not subtract its inherited metrics again after an oversized atom
        // has forced an emergency break at the end of the paragraph.
        let measured_height = if line_index + 1 == layout.len() && line.is_empty() {
            0.0
        } else {
            raw_bottom - raw_top
        };
        preceding_adjustment += line_height - measured_height;
        unadjusted_line_top += metrics.line_height.max(0.0);
    }

    result.line_expansion = preceding_adjustment;
    result
}

#[derive(Clone, Copy, Debug)]
struct InlineItemVerticalGeometry {
    /// Line-height bounds relative to this item's own alignment baseline.
    bounds: InlineVerticalBounds,
    /// Parley's original block-start coordinate for converting the resolved
    /// baseline back into an item delta.
    initial_top: f32,
    structural_parent: LayoutBoxId,
    /// Source object identity; its role and used edge contributions stay in
    /// their input records rather than being copied into vertical geometry.
    object_index: Option<usize>,
    vertical_align: InlineVerticalAlign,
    /// Whether this item supplies block-axis geometry to the line.
    contributes_to_line: bool,
    /// Whether this item prevents the line from being a CSS phantom line box.
    /// Structural inline edges with non-zero inline-axis decorations create a
    /// line without themselves affecting its block-axis height.
    creates_line: bool,
    glyph_key: Option<(usize, usize)>,
    anchor: LineVerticalAnchor,
    relative_offset: f32,
}

impl InlineItemVerticalGeometry {
    /// Structural edges align to their own box rather than to their parent.
    fn edge<'a>(&self, context: &'a InlineFormattingContext) -> Option<&'a InlineObject> {
        let object = context.objects.get(self.object_index?)?;
        matches!(
            object.role,
            InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
        )
        .then_some(object)
    }
}

#[derive(Clone, Copy, Default)]
struct InlineStaticPositionFragment {
    can_create_empty_fragment: bool,
    closing_item_index: Option<usize>,
    has_items: bool,
}

fn line_break_metrics(
    context: &InlineFormattingContext,
    line: &parley::Line<'_, TextBrush>,
) -> Option<(LayoutBoxId, InlineVerticalBounds)> {
    line.runs().find_map(|run| {
        let cluster = run
            .clusters()
            .find(|cluster| cluster.is_hard_line_break())?;
        let style_index = cluster.style_index() as usize;
        let structural_parent = context.style_parent(style_index);
        let bounds = glyph_line_bounds(
            context.style_strut(style_index),
            run.font_metrics(),
            run.line_height(),
            context.box_includes_used_font_metrics(structural_parent),
            context.central_baseline,
        );
        Some((structural_parent, bounds))
    })
}

#[derive(Clone, Copy, Debug)]
struct LineInlineBoxState {
    box_id: LayoutBoxId,
    parent_box: LayoutBoxId,
    parent: Option<usize>,
    depth: usize,
    vertical_align: InlineVerticalAlign,
    strut: Option<InlineStrutMetrics>,
    /// Content and start edges, plus closing edges in standards mode,
    /// retain this box's strut and the struts of its structural ancestors.
    has_strut_content: bool,
    /// Bounds participating in the line-height union, independent of font
    /// geometry and the alignment of this fragment. None differs from ZERO.
    line_contribution: Option<InlineVerticalBounds>,
    alignment: InlineBoxAlignment,
}

#[derive(Clone, Copy, Debug)]
struct InlineBoxAlignment {
    anchor: LineVerticalAnchor,
    relative_offset: f32,
    global_offset: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineVerticalAnchor {
    Root,
    State(usize),
}

#[derive(Clone, Copy, Debug)]
enum PendingLineMember {
    State(usize),
    Item(usize),
}

#[derive(Clone, Copy, Debug)]
struct PendingLineAlignment {
    member: PendingLineMember,
    bounds: InlineVerticalBounds,
    vertical_align: InlineVerticalAlign,
}

#[derive(Clone, Copy, Debug)]
struct InlineVerticalBounds {
    top: f32,
    bottom: f32,
}

impl InlineVerticalBounds {
    const ZERO: Self = Self {
        top: 0.0,
        bottom: 0.0,
    };

    fn from_strut(strut: InlineStrutMetrics) -> Self {
        Self {
            top: -strut.line_ascent,
            bottom: strut.line_descent,
        }
    }

    fn shifted(self, offset: f32) -> Self {
        Self {
            top: self.top + offset,
            bottom: self.bottom + offset,
        }
    }

    fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    fn include(&mut self, other: Self) {
        self.top = self.top.min(other.top);
        self.bottom = self.bottom.max(other.bottom);
    }
}

fn glyph_line_bounds(
    primary_strut: Option<InlineStrutMetrics>,
    used_font: &parley::FontMetrics,
    used_line_height: f32,
    include_used_font_metrics: bool,
    central: bool,
) -> InlineVerticalBounds {
    let used_strut = inline_strut_metrics(
        InlineFontMetrics {
            ascent: used_font.ascent,
            descent: used_font.descent,
            line_height: used_line_height,
            x_height: used_font.x_height.unwrap_or(used_font.ascent * 0.56),
        },
        true,
        central,
    );
    let used_bounds = InlineVerticalBounds::from_strut(used_strut);
    let mut bounds = primary_strut.map_or(used_bounds, InlineVerticalBounds::from_strut);
    if include_used_font_metrics {
        bounds.include(used_bounds);
    }
    bounds
}

fn build_line_inline_box_states(
    context: &InlineFormattingContext,
    layout: &Layout<TextBrush>,
    line_range: Range<usize>,
    geometries: &[InlineItemVerticalGeometry],
    line_break_box: Option<LayoutBoxId>,
) -> Vec<LineInlineBoxState> {
    let mut present = std::collections::BTreeSet::new();
    let mut strut_boxes = std::collections::BTreeSet::new();
    for unit in overlapping_output_ranges(&context.text_spans, &line_range) {
        for ancestor in &unit.ancestors {
            mark_structural_path(context, *ancestor, &mut present);
            if !unit.is_control() {
                mark_structural_path(context, *ancestor, &mut strut_boxes);
            }
        }
    }
    for geometry in geometries {
        mark_structural_path(context, geometry.structural_parent, &mut present);
        if geometry.contributes_to_line {
            mark_structural_path(context, geometry.structural_parent, &mut strut_boxes);
        }
        if let Some(object) = geometry.edge(context) {
            mark_structural_path(context, object.box_id, &mut present);
            // A zero-size closing edge still retains its standards strut.
            // Parley can carry a close after a collapsed trailing space onto
            // the next line; that close belongs to the preceding fragment.
            let follows_wrapped_space = || {
                geometry
                    .object_index
                    .and_then(|index| layout.inline_boxes().nth(index))
                    .filter(|edge| edge.index <= line_range.start)
                    .is_some_and(|edge| {
                        context
                            .text_spans
                            .partition_point(|unit| unit.output_range.end <= edge.index)
                            .checked_sub(1)
                            .and_then(|index| context.text_spans.get(index))
                            .is_some_and(|unit| {
                                unit.output_range.end == edge.index
                                    && unit.kind == InlineTextSpanKind::CollapsibleSpace
                                    && unit.ancestors.contains(&object.box_id)
                            })
                    })
            };
            if object.role == InlineObjectRole::StartEdge
                || (!context.uses_quirks_line_height
                    && (geometry.creates_line || !follows_wrapped_space()))
            {
                mark_structural_path(context, object.box_id, &mut strut_boxes);
            }
        }
    }
    if let Some(box_id) = line_break_box {
        mark_structural_path(context, box_id, &mut present);
    }

    let mut present = present
        .into_iter()
        .filter_map(|id| Some((id, context.structural_box(id)?)))
        .collect::<Vec<_>>();
    present.sort_unstable_by_key(|(_, state)| state.order);
    present
        .into_iter()
        .map(|(box_id, state)| LineInlineBoxState {
            box_id,
            parent_box: state.parent,
            parent: None,
            depth: structural_box_depth(context, box_id),
            vertical_align: state.vertical_align,
            strut: state.strut,
            has_strut_content: strut_boxes.contains(&box_id),
            line_contribution: None,
            alignment: InlineBoxAlignment {
                anchor: LineVerticalAnchor::Root,
                relative_offset: 0.0,
                global_offset: 0.0,
            },
        })
        .collect()
}

fn mark_structural_path(
    context: &InlineFormattingContext,
    mut box_id: LayoutBoxId,
    present: &mut std::collections::BTreeSet<LayoutBoxId>,
) {
    while box_id != context.root_style {
        let Some(state) = context.structural_box(box_id) else {
            break;
        };
        if !present.insert(box_id) {
            break;
        }
        box_id = state.parent;
    }
}

fn structural_box_depth(context: &InlineFormattingContext, mut box_id: LayoutBoxId) -> usize {
    let mut depth = 0;
    while box_id != context.root_style {
        let Some(state) = context.structural_box(box_id) else {
            break;
        };
        depth += 1;
        box_id = state.parent;
    }
    depth
}

fn alignment_reference(
    context: &InlineFormattingContext,
    states: &[LineInlineBoxState],
    parent: Option<usize>,
) -> Option<InlineStrutMetrics> {
    parent
        .and_then(|index| states.get(index).and_then(|state| state.strut))
        .or_else(|| parent.is_none().then_some(context.parent_strut).flatten())
}

fn include_in_parent(
    bounds: InlineVerticalBounds,
    parent: Option<usize>,
    states: &mut [LineInlineBoxState],
    root_bounds: &mut Option<InlineVerticalBounds>,
) {
    let target = parent
        .and_then(|index| {
            states
                .get_mut(index)
                .map(|state| &mut state.line_contribution)
        })
        .unwrap_or(root_bounds);
    match target {
        Some(metrics) => metrics.include(bounds),
        None => *target = Some(bounds),
    }
}

fn nearest_top_or_bottom_target(
    states: &[LineInlineBoxState],
    mut parent: Option<usize>,
) -> Option<usize> {
    while let Some(index) = parent {
        let state = &states[index];
        if matches!(
            state.vertical_align.kind,
            LayoutInlineAlignment::Top | LayoutInlineAlignment::Bottom
        ) {
            return Some(index);
        }
        parent = state.parent;
    }
    None
}

fn resolve_pending_alignments(
    pending: Vec<PendingLineAlignment>,
    target_anchor: LineVerticalAnchor,
    target_metrics: &mut Option<InlineVerticalBounds>,
    states: &mut [LineInlineBoxState],
    geometries: &mut [InlineItemVerticalGeometry],
) {
    if pending.is_empty() {
        return;
    }
    let aligned = target_metrics.unwrap_or(InlineVerticalBounds::ZERO);
    let mut maximum = aligned;
    for child in &pending {
        let height = child.bounds.height();
        if height <= maximum.height() {
            continue;
        }
        maximum = match child.vertical_align.kind {
            LayoutInlineAlignment::Top => InlineVerticalBounds {
                top: aligned.top,
                bottom: aligned.top + height,
            },
            LayoutInlineAlignment::Bottom => InlineVerticalBounds {
                top: aligned.bottom - height,
                bottom: aligned.bottom,
            },
            _ => maximum,
        };
    }
    for child in pending {
        let offset = match child.vertical_align.kind {
            LayoutInlineAlignment::Top => maximum.top - child.bounds.top,
            LayoutInlineAlignment::Bottom => maximum.bottom - child.bounds.bottom,
            _ => 0.0,
        } - child.vertical_align.baseline_shift;
        match child.member {
            PendingLineMember::State(index) => {
                states[index].alignment.anchor = target_anchor;
                states[index].alignment.relative_offset = offset;
            }
            PendingLineMember::Item(index) => {
                geometries[index].anchor = target_anchor;
                geometries[index].relative_offset = offset;
            }
        }
        let shifted = child.bounds.shifted(offset);
        match target_metrics {
            Some(metrics) => metrics.include(shifted),
            None => *target_metrics = Some(shifted),
        }
    }
}

fn anchor_global_offset(anchor: LineVerticalAnchor, states: &[LineInlineBoxState]) -> f32 {
    match anchor {
        LineVerticalAnchor::Root => 0.0,
        LineVerticalAnchor::State(index) => states
            .get(index)
            .map_or(0.0, |state| state.alignment.global_offset),
    }
}

/// CSS line boxes ending in a preserved newline exist even when they contain
/// no paintable item. Parley's explicit break reason covers both preserved
/// segment breaks and the normalized `<br>` control.
fn css_line_is_phantom(break_reason: BreakReason, has_in_flow_content: bool) -> bool {
    !has_in_flow_content && break_reason != BreakReason::Explicit
}

fn non_edge_vertical_offset(
    vertical_align: InlineVerticalAlign,
    parent: Option<InlineStrutMetrics>,
    item: InlineVerticalBounds,
) -> f32 {
    let baseline_shift = -vertical_align.baseline_shift;
    let (parent_text_top, parent_text_bottom, parent_x_height) = parent
        .map_or((0.0, 0.0, 0.0), |strut| {
            (-strut.text_ascent, strut.text_descent, strut.x_height)
        });
    let alignment_shift = match vertical_align.kind {
        LayoutInlineAlignment::Baseline => 0.0,
        LayoutInlineAlignment::TextTop => parent_text_top - item.top,
        LayoutInlineAlignment::Middle => -parent_x_height * 0.5 - (item.top + item.bottom) * 0.5,
        LayoutInlineAlignment::TextBottom => parent_text_bottom - item.bottom,
        LayoutInlineAlignment::Top | LayoutInlineAlignment::Bottom => 0.0,
    };
    alignment_shift + baseline_shift
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct SourceFragmentKey {
    box_id: LayoutBoxId,
    source_byte_start: usize,
    source_byte_end: usize,
    source_utf16_start: usize,
    source_utf16_end: usize,
    line_index: usize,
    rtl: bool,
}

struct SourceFragmentAccumulator {
    bounds: FragmentAccumulator,
    output_range: Range<usize>,
    first_source_index: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct FragmentAccumulator {
    min_x: Option<f32>,
    min_y: Option<f32>,
    max_x: Option<f32>,
    max_y: Option<f32>,
    has_start_edge: bool,
    has_end_edge: bool,
}

impl FragmentAccumulator {
    fn include(&mut self, rect: PaintRect) {
        self.include_inline_axis(rect.x, rect.width);
        self.min_y = Some(self.min_y.map_or(rect.y, |value| value.min(rect.y)));
        self.max_y = Some(self.max_y.map_or(rect.y + rect.height, |value| {
            value.max(rect.y + rect.height)
        }));
    }

    fn include_inline_axis(&mut self, x: f32, width: f32) {
        self.min_x = Some(self.min_x.map_or(x, |value| value.min(x)));
        self.max_x = Some(self.max_x.map_or(x + width, |value| value.max(x + width)));
    }

    fn include_block_axis(&mut self, y: f32, height: f32) {
        self.min_y = Some(self.min_y.map_or(y, |value| value.min(y)));
        self.max_y = Some(self.max_y.map_or(y + height, |value| value.max(y + height)));
    }

    fn rect(self, fallback_block_rect: PaintRect) -> Option<PaintRect> {
        let min_x = self.min_x?;
        let min_y = self.min_y.unwrap_or(fallback_block_rect.y);
        let max_y = self
            .max_y
            .unwrap_or(fallback_block_rect.y + fallback_block_rect.height);
        Some(PaintRect::new(
            min_x,
            min_y,
            (self.max_x? - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ))
    }
}

fn ranges_overlap(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

trait HasInlineOutputRange {
    fn output_range(&self) -> &Range<usize>;
}

impl HasInlineOutputRange for InlineTextSpan {
    fn output_range(&self) -> &Range<usize> {
        &self.output_range
    }
}

impl HasInlineOutputRange for InlineSourceMapEntry {
    fn output_range(&self) -> &Range<usize> {
        &self.output_range
    }
}

/// Returns the contiguous slice intersecting `target` from an output-ordered
/// inline map. Normalization produces non-overlapping ranges, except that a
/// single output range can have multiple source origins (for example CRLF
/// merged across text nodes). Visual glyph clusters are not ordered under
/// bidi, so two binary searches are used instead of a stateful cursor.
fn overlapping_output_ranges<'a, T>(items: &'a [T], target: &Range<usize>) -> &'a [T]
where
    T: HasInlineOutputRange,
{
    &items[overlapping_output_indices(items, target)]
}

fn overlapping_output_indices<T>(items: &[T], target: &Range<usize>) -> Range<usize>
where
    T: HasInlineOutputRange,
{
    if target.is_empty() {
        return 0..0;
    }
    let start = items.partition_point(|item| item.output_range().end <= target.start);
    let end = start + items[start..].partition_point(|item| item.output_range().start < target.end);
    start..end
}

fn output_ranges_are_monotonic<T>(items: &[T]) -> bool
where
    T: HasInlineOutputRange,
{
    items.windows(2).all(|pair| {
        pair[0].output_range().start <= pair[1].output_range().start
            && pair[0].output_range().end <= pair[1].output_range().end
    })
}

pub(crate) fn prepare_inline_contexts<N>(
    world: &mut LayoutWorld<N>,
    services: &mut DocumentLayoutServices,
) where
    N: Copy + Debug + Eq + Hash,
{
    prepare_inline_contexts_with_retained_inputs(world, services, false);
}

pub(crate) fn prepare_inline_contexts_with_retained_inputs<N>(
    world: &mut LayoutWorld<N>,
    services: &mut DocumentLayoutServices,
    retain_prepared: bool,
) -> usize
where
    N: Copy + Debug + Eq + Hash,
{
    prepare_inline_contexts_for_boxes(world, services, retain_prepared, None, &[])
}

pub(crate) fn prepare_inline_contexts_for_boxes<N>(
    world: &mut LayoutWorld<N>,
    services: &mut DocumentLayoutServices,
    retain_prepared: bool,
    scope: Option<LayoutBoxId>,
    local_lines: &[bool],
) -> usize
where
    N: Copy + Debug + Eq + Hash,
{
    // A settled block-only tree has no inline roles to restore or reset.
    if world.ordinary_blocks {
        return 0;
    }
    let profile_started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
    let mut collection_elapsed = std::time::Duration::ZERO;
    let mut role_update_elapsed = std::time::Duration::ZERO;
    let mut preparation_elapsed = std::time::Duration::ZERO;
    let mut collected_context_count = 0usize;
    let mut prepared_context_count = 0usize;
    let mut text_span_count = 0usize;
    let mut reused_context_count = 0usize;
    let reuse_roles = world
        .numeric_tree
        .as_ref()
        .is_some_and(|tree| tree.covers(world.boxes.len()));
    // A retained numeric cache hit skips inline layout entirely. Keep the
    // final lines and atomic positions it relies on alongside the box layouts.
    let keep_placements = scope.is_none() && reuse_roles && world.layout_results.is_some();
    let scoped_boxes = scope.map(|root| {
        world
            .boxes_in_subtree_order(&root)
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>()
    });
    let reuse = &mut world.inline_numeric_reuse;
    let mut reset = |id, layout_box: &mut LayoutBox<N>, local: bool| {
        if layout_box
            .inline_layout
            .as_ref()
            .is_some_and(|context| context.repaint_brushes.is_some())
        {
            if let Some(numeric) = reuse {
                numeric.discard_owner(id);
            }
            layout_box.inline_layout = None;
        }
        if retain_prepared {
            if let Some(context) = layout_box.inline_layout.as_mut() {
                let preserve_numeric = reuse.as_ref().is_some_and(|reuse| reuse.contains(id));
                context.prepare_for_retention(keep_placements || local || preserve_numeric);
            }
        } else {
            layout_box.inline_layout = None;
        }
        if !reuse_roles {
            layout_box.inline_context_owner = None;
            layout_box.inline_flattened = false;
        }
    };
    if let Some(ids) = &scoped_boxes {
        for &id in ids {
            reset(id, &mut world.boxes[id], false);
        }
    } else {
        for (index, (id, layout_box)) in world.boxes.keyed_mut().enumerate() {
            reset(id, layout_box, local_lines.get(index) == Some(&true));
        }
    }

    let owners = if let Some(mut ids) = scoped_boxes {
        ids.retain(|&id| world.boxes[id].inline_formatting_context);
        ids
    } else {
        world
            .boxes_in_tree_order()
            .filter_map(|(id, layout_box, _)| layout_box.inline_formatting_context.then_some(id))
            .collect()
    };
    let mut initialized = false;
    for owner in owners {
        // A normal inline descendant is already flattened into the ancestor's
        // Parley tree. Atomic inline boxes still establish their own inner IFC.
        if world.boxes[owner].inline_flattened {
            continue;
        }
        if world.boxes[owner].inline_layout.is_some() {
            // Restoration already checked graph/inline inputs and the
            // document font collection. The old collection only rebuilt
            // normalization which was discarded, plus these mutable roles.
            // Preserve the latter for current numeric traversal and objects.
            let role_update_started = profile_started.map(|_| std::time::Instant::now());
            if !reuse_roles {
                restore_inline_roles(world, owner);
            }
            if let Some(started) = role_update_started {
                role_update_elapsed += started.elapsed();
            }
            reused_context_count += 1;
            initialized = true;
            continue;
        }
        let collection_started = profile_started.map(|_| std::time::Instant::now());
        let input = collect_inline_input(world, owner);
        if let Some(started) = collection_started {
            collection_elapsed += started.elapsed();
            collected_context_count += 1;
            text_span_count += input.spans.len();
        }
        if input.spans.is_empty()
            && input.objects.is_empty()
            && world.boxes[owner].text_selection.is_none()
        {
            continue;
        }
        let preparation_started = profile_started.map(|_| std::time::Instant::now());
        let parley = services.parley_mut();
        let context = input.build(world, parley);
        if let Some(started) = preparation_started {
            preparation_elapsed += started.elapsed();
            prepared_context_count += 1;
        }
        world.boxes[owner].inline_layout = Some(Box::new(context));
        initialized = true;
    }
    if initialized {
        services.text_layout_passes = services.text_layout_passes.saturating_add(1);
    }
    if let Some(started) = profile_started {
        tracing::info!(
            target: "moli_cpu_profile",
            stage = "layout_inline_preparation",
            root = ?world.boxes[world.root()].source(),
            total_us = started.elapsed().as_micros(),
            collection_us = collection_elapsed.as_micros(),
            role_update_us = role_update_elapsed.as_micros(),
            preparation_us = preparation_elapsed.as_micros(),
            collected_context_count,
            prepared_context_count,
            reused_context_count,
            text_span_count,
        );
    }
    reused_context_count
}

struct InlineBuildInput {
    text: String,
    spans: Vec<InlineTextSpan>,
    objects: Vec<(usize, InlineObject, InlineBoxKind)>,
    items: Vec<InlineLogicalItem>,
    source_map: Vec<InlineSourceMapEntry>,
    root_style: LayoutBoxId,
}

#[derive(Default)]
struct InlineStyleTable {
    styles: Vec<TextStyle<'static, 'static, TextBrush>>,
    parents: Vec<LayoutBoxId>,
    samples: Vec<Option<char>>,
    slots_by_parent: HashMap<LayoutBoxId, Vec<usize>>,
}

impl InlineStyleTable {
    fn push_runs(
        &self,
        builder: &mut parley::StyleRunBuilder<'_, TextBrush>,
        runs: &[(Range<usize>, usize)],
    ) {
        let indices = self
            .styles
            .iter()
            .map(|style| builder.push_style(style.clone()))
            .collect::<Vec<_>>();
        for (range, slot) in runs {
            builder.push_style_run(indices[*slot], range.clone());
        }
    }

    fn intern(
        &mut self,
        style: TextStyle<'static, 'static, TextBrush>,
        parent: LayoutBoxId,
        sample: Option<char>,
    ) -> usize {
        let slots = self.slots_by_parent.entry(parent).or_default();
        let slot = slots
            .iter()
            .copied()
            .find(|&slot| self.styles[slot] == style)
            .unwrap_or_else(|| {
                let slot = self.styles.len();
                slots.push(slot);
                self.styles.push(style);
                self.parents.push(parent);
                self.samples.push(None);
                slot
            });
        if self.samples[slot].is_none() {
            self.samples[slot] = sample;
        }
        slot
    }
}

fn append_resolved_inline_run(
    runs: &mut Vec<(Range<usize>, usize)>,
    range: Range<usize>,
    style_slot: usize,
) {
    match runs.last_mut() {
        Some((previous_range, previous_slot))
            if *previous_slot == style_slot && previous_range.end == range.start =>
        {
            previous_range.end = range.end;
        }
        _ => runs.push((range, style_slot)),
    }
}

/// Split only at an orientation change. Combining marks and emoji sequences
/// keep the orientation of their grapheme base, even across font fallback.
fn for_each_orientation(
    text: &str,
    range: Range<usize>,
    orientation: style::computed_values::text_orientation::T,
    mut style: TextStyle<'static, 'static, TextBrush>,
    mut emit: impl FnMut(Range<usize>, TextStyle<'static, 'static, TextBrush>),
) {
    use icu_properties::{CodePointMapData, props::VerticalOrientation};
    use style::computed_values::text_orientation::T as Orientation;
    use unicode_segmentation::UnicodeSegmentation;

    let slice = &text[range.clone()];
    if orientation != Orientation::Mixed || slice.is_ascii() {
        style.upright_vertical = orientation == Orientation::Upright;
        emit(range, style);
        return;
    }
    let mut start = range.start;
    let orientations = CodePointMapData::<VerticalOrientation>::new();
    for (offset, cluster) in slice.grapheme_indices(true) {
        let base = cluster.chars().next().expect("nonempty grapheme");
        // CSS treats U, Tu and Tr as upright. In particular brackets (Tr)
        // must reach vertical shaping so the font can substitute their glyphs.
        let next = orientations.get(base) != VerticalOrientation::Rotated;
        if offset != 0 && next != style.upright_vertical {
            let boundary = range.start + offset;
            emit(start..boundary, style.clone());
            start = boundary;
        }
        style.upright_vertical = next;
    }
    emit(start..range.end, style);
}

impl InlineBuildInput {
    /// Normalize DOM order first, then adapt forced-break fragment ownership
    /// to Parley's byte anchors. Synthetic bidi controls are real intervening
    /// items; consecutive close tags and empty text are the only items that
    /// Blink absorbs into the preceding forced-break fragment.
    fn projected_object_anchors(&self) -> Vec<usize> {
        let mut anchors = self
            .objects
            .iter()
            .map(|(index, _, _)| *index)
            .collect::<Vec<_>>();
        let mut forced_break = None;
        for item in &self.items {
            match *item {
                InlineLogicalItem::Text(index) => {
                    let unit = &self.spans[index];
                    forced_break = (unit.kind == InlineTextSpanKind::ForcedBreak)
                        .then_some(unit.output_range.start);
                }
                InlineLogicalItem::Object(index) => {
                    if self.objects[index].1.role == InlineObjectRole::EndEdge {
                        if let Some(anchor) = forced_break {
                            anchors[index] = anchor;
                        }
                    } else {
                        forced_break = None;
                    }
                }
            }
        }
        anchors
    }

    fn build<N>(
        mut self,
        world: &LayoutWorld<N>,
        parley: &mut crate::text::ParleyDocumentServices,
    ) -> InlineFormattingContext
    where
        N: Copy + Debug + Eq + Hash,
    {
        let selection = project_inline_selection(world, &self.source_map).or_else(|| {
            world.boxes[self.root_style]
                .text_selection
                .filter(|selection| selection.is_caret())
                .map(|_| InlineSelection::Caret {
                    offset: 0,
                    color: world.boxes[self.root_style].style.caret_color(),
                })
        });
        // The anonymous editor and its placeholder always use white-space: pre.
        // Apply it to the root and all runs without changing the host style.
        let single_line = world.boxes[self.root_style].is_text_field_content();
        let text_style = |id: LayoutBoxId| {
            let mut style = world.boxes[id].style.parley_text_style();
            if single_line {
                style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
                style.text_wrap_mode = parley::TextWrapMode::NoWrap;
                style.overflow_wrap = parley::OverflowWrap::Normal;
            }
            style
        };
        // The editor sets the baseline even when ::placeholder has its own
        // font. Keep the pseudo's style for the actual glyph runs below.
        let root = &world.boxes[self.root_style];
        let strut =
            if root.anonymous_reason == Some(crate::LayoutAnonymousReason::TextFieldPlaceholder) {
                root.parent.unwrap_or(self.root_style)
            } else {
                self.root_style
            };
        let mut root_text_style = text_style(strut);
        parley.resolve_font_families(&mut root_text_style, None);
        let quantize = true;
        // Editors transform their own contents. Float exclusions and static
        // positions still use horizontal lines. In-flow atomic boxes occupy
        // their margin box along the same inline axis as the text.
        let text_mode = if root.style.uses_horizontal_writing_mode()
            || root.is_form_control_content()
            || root.kind.is_internal_table_box()
            || self.objects.iter().any(|(_, object, _)| {
                matches!(
                    object.role,
                    InlineObjectRole::Float | InlineObjectRole::OutOfFlow
                )
            }) {
            taffy::WritingMode::HorizontalTb
        } else {
            root.style.writing_mode()
        };
        let vertical = !text_mode.is_horizontal();
        let central_baseline = vertical && root.style.uses_central_baseline();
        let mut style_table = InlineStyleTable::default();
        let mut resolved_runs = Vec::<(Range<usize>, usize)>::new();
        // Source mapping and selection still use individual character offsets.
        // Style conversion only needs a contiguous run with the same style,
        // direct structural parent and paint state. Avoid repeating it for
        // every character; unicode-range font selection remains per character.
        for spans in self.spans.chunk_by(|left, right| {
            left.style_box == right.style_box
                && left.ancestors.last() == right.ancestors.last()
                && left.is_control() == right.is_control()
                && left.output_range.end == right.output_range.start
        }) {
            let unit = &spans[0];
            let output_range = unit.output_range.start
                ..spans
                    .last()
                    .expect("style chunks are nonempty")
                    .output_range
                    .end;
            let mut base_style = text_style(unit.style_box);
            // `vertical-align` belongs to the structural inline box, not to
            // each descendant glyph. Keep glyphs baseline-aligned within their
            // direct box state; closing that state moves the complete subtree.
            base_style.brush.paint = !unit.is_control();
            let structural_parent = unit.ancestors.last().copied().unwrap_or(self.root_style);
            let orientation = if vertical {
                world.boxes[unit.style_box].style.text_orientation()
            } else {
                style::computed_values::text_orientation::T::Sideways
            };
            let per_char = parley.requires_character_font_resolution(&base_style);
            if !per_char {
                parley.resolve_font_families(&mut base_style, None);
            }
            for_each_orientation(
                &self.text,
                output_range,
                orientation,
                base_style,
                |range, base_style| {
                    if !per_char {
                        let sample = (!unit.is_control())
                            .then(|| self.text[range.clone()].chars().next())
                            .flatten();
                        let slot = style_table.intern(base_style, structural_parent, sample);
                        append_resolved_inline_run(&mut resolved_runs, range, slot);
                        return;
                    }
                    for (offset, character) in self.text[range.clone()].char_indices() {
                        let start = range.start + offset;
                        let mut style = base_style.clone();
                        parley.resolve_font_families(&mut style, Some(character));
                        let slot = style_table.intern(
                            style,
                            structural_parent,
                            (!unit.is_control()).then_some(character),
                        );
                        append_resolved_inline_run(
                            &mut resolved_runs,
                            start..start + character.len_utf8(),
                            slot,
                        );
                    }
                },
            );
        }
        let root_style = &world.boxes[self.root_style].style;
        if single_line && self.text.contains('\t') {
            tabs::resolve_single_line_tabs(
                &mut self.text,
                root_style,
                &mut style_table,
                &mut resolved_runs,
                parley,
            );
        }
        let mut builder = parley.layout_context.style_run_builder(
            &mut parley.font_context,
            &self.text,
            1.0,
            quantize,
        );
        builder.set_base_direction(match (root_style.unicode_bidi(), root_style.direction()) {
            (InlineUnicodeBidi::Plaintext, _) => parley::BaseDirection::Auto,
            (_, InlineDirection::Ltr) => parley::BaseDirection::Ltr,
            (_, InlineDirection::Rtl) => parley::BaseDirection::Rtl,
        });
        if resolved_runs.is_empty() {
            let style_index = builder.push_style(root_text_style.clone());
            builder.push_style_run(style_index, 0..0);
        } else {
            style_table.push_runs(&mut builder, &resolved_runs);
        }
        drop(style_table.slots_by_parent);
        let object_anchors = self.projected_object_anchors();
        for (object_id, (_, object, kind)) in self.objects.iter().enumerate() {
            builder.push_inline_box_with_bidi(
                InlineBox {
                    id: u64::try_from(object_id).expect("one IFC exceeded the u64 object limit"),
                    kind: *kind,
                    index: object_anchors[object_id],
                    width: 0.0,
                    height: 0.0,
                    baseline: None,
                    vertical_align: parley::VerticalAlign::default(),
                },
                object.role.parley_bidi(),
            );
        }
        let layout = builder.build(&self.text);
        let suppress_box_wraps = !self.objects.is_empty()
            && root_text_style.text_wrap_mode == parley::TextWrapMode::NoWrap
            && style_table
                .styles
                .iter()
                .all(|style| style.text_wrap_mode == parley::TextWrapMode::NoWrap);
        let style_struts = style_table
            .styles
            .iter()
            .zip(style_table.samples)
            .map(|(style, sample)| {
                parley
                    .inline_font_metrics(style, sample)
                    .map(|metrics| inline_strut_metrics(metrics, quantize, central_baseline))
            })
            .collect();
        let parent_strut =
            measure_inline_strut(parley, root_text_style.clone(), quantize, central_baseline);
        let mut structural_boxes = HashMap::new();
        for (_, object, _) in &self.objects {
            if object.role != InlineObjectRole::StartEdge {
                continue;
            }
            let order = structural_boxes.len();
            structural_boxes.entry(object.box_id).or_insert_with(|| {
                let mut style = world.boxes[object.box_id].style.parley_text_style();
                parley.resolve_font_families(&mut style, None);
                InlineStructuralBox {
                    order,
                    parent: object.ancestors.last().copied().unwrap_or(self.root_style),
                    vertical_align: object.vertical_align,
                    strut: measure_inline_strut(parley, style, quantize, central_baseline),
                    include_used_font_metrics: world.boxes[object.box_id]
                        .style
                        .includes_used_font_metrics(),
                }
            });
        }
        let only_text = self.objects.iter().all(|(_, object, _)| {
            matches!(
                object.role,
                InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
            )
        });
        let line_clamp = only_text
            .then(|| InlineLineClamp::new(root_style, parley, vertical))
            .flatten()
            .map(Box::new);
        let objects = self
            .objects
            .drain(..)
            .map(|(_, object, _)| object)
            .collect();
        InlineFormattingContext {
            text: self.text,
            root_style: self.root_style,
            text_mode,
            central_baseline,
            measurement_layout: Some(layout),
            laid_out: None,
            relative_height_is_definite: false,
            line_clamp,
            content_widths: InlineContentWidthsMemo::default(),
            text_spans: self.spans,
            source_map: self.source_map,
            selection,
            objects,
            style_struts,
            parent_strut,
            suppress_box_wraps,
            uses_quirks_line_height: world.quirks_mode != style::context::QuirksMode::NoQuirks,
            root_includes_used_font_metrics: world.boxes[self.root_style]
                .style
                .includes_used_font_metrics(),
            style_parents: style_table.parents,
            repaint_brushes: None,
            structural_boxes,
            line_placements: Vec::new(),
            fragments: InlineFragments::default(),
        }
    }
}

fn measure_inline_strut(
    parley: &mut crate::text::ParleyDocumentServices,
    style: TextStyle<'static, 'static, TextBrush>,
    quantize: bool,
    central: bool,
) -> Option<InlineStrutMetrics> {
    let metrics = parley.inline_font_metrics(&style, None)?;
    Some(inline_strut_metrics(metrics, quantize, central))
}

fn inline_strut_metrics(
    metrics: InlineFontMetrics,
    quantize: bool,
    central: bool,
) -> InlineStrutMetrics {
    let (ascent, descent, leading_above, leading_below) = if quantize {
        let ascent = metrics.ascent.round();
        let descent = metrics.descent.round();
        let leading = metrics.line_height - ascent - descent;
        let leading_above = (leading * 0.5).floor();
        let leading_below = leading.round() - leading_above;
        (ascent, descent, leading_above, leading_below)
    } else {
        let half_leading = (metrics.line_height - metrics.ascent - metrics.descent) * 0.5;
        (metrics.ascent, metrics.descent, half_leading, half_leading)
    };
    let (ascent, descent) = if central {
        // Keep the full font height. With integer metrics the extra pixel
        // belongs above the central baseline, before distributing leading.
        let height = ascent + descent;
        let half = height * 0.5;
        let below = if quantize { half.floor() } else { half };
        (height - below, below)
    } else {
        (ascent, descent)
    };
    InlineStrutMetrics {
        line_ascent: ascent + leading_above,
        line_descent: descent + leading_below,
        text_ascent: ascent,
        text_descent: descent,
        x_height: metrics.x_height,
    }
}

fn project_inline_selection<N>(
    world: &LayoutWorld<N>,
    source_map: &[InlineSourceMapEntry],
) -> Option<InlineSelection>
where
    N: Copy + Debug + Eq + Hash,
{
    let mut selected_start = None::<usize>;
    let mut selected_end = None::<usize>;
    let mut caret = None::<(usize, PaintColor)>;

    for entry in source_map {
        let Some(selection) = world.boxes[entry.box_id].text_selection else {
            continue;
        };
        if selection.is_caret() {
            if caret.is_none() {
                caret = caret_output_offset(source_map, entry.box_id, selection.start)
                    .map(|offset| (offset, world.boxes[entry.box_id].style.caret_color()));
            }
            continue;
        }
        let selected = selection.start.min(selection.end)..selection.start.max(selection.end);
        if !ranges_overlap(&entry.source_utf16_range, &selected) {
            continue;
        }
        selected_start = Some(selected_start.map_or(entry.output_range.start, |start| {
            start.min(entry.output_range.start)
        }));
        selected_end = Some(selected_end.map_or(entry.output_range.end, |end| {
            end.max(entry.output_range.end)
        }));
    }

    match (selected_start, selected_end) {
        (Some(start), Some(end)) if start < end => Some(InlineSelection::Range(start..end)),
        _ => caret.map(|(offset, color)| InlineSelection::Caret { offset, color }),
    }
}

fn caret_output_offset(
    source_map: &[InlineSourceMapEntry],
    box_id: LayoutBoxId,
    utf16_offset: usize,
) -> Option<usize> {
    let entries = source_map
        .iter()
        .filter(|entry| entry.box_id == box_id)
        .collect::<Vec<_>>();
    let first = entries.first()?;
    if utf16_offset <= first.source_utf16_range.start {
        return Some(first.output_range.start);
    }
    for entry in &entries {
        if utf16_offset < entry.source_utf16_range.end {
            return Some(entry.output_range.start);
        }
        if utf16_offset == entry.source_utf16_range.end {
            return Some(entry.output_range.end);
        }
    }
    entries.last().map(|entry| entry.output_range.end)
}

fn collect_inline_input<N>(world: &mut LayoutWorld<N>, owner: LayoutBoxId) -> InlineBuildInput
where
    N: Copy + Debug + Eq + Hash,
{
    let mut normalizer = InlineNormalizer::new(owner);
    let children = world.boxes[owner].children.clone();
    for child in children {
        collect_box(world, owner, child, &mut Vec::new(), &mut normalizer);
    }
    normalizer.finish()
}

enum InlineChildKind {
    OutsideMarker,
    Text,
    Break,
    Object(InlineObjectRole, InlineBoxKind),
    Structural,
}

fn inline_child_kind<N>(layout_box: &crate::LayoutBox<N>) -> InlineChildKind {
    if layout_box.kind == LayoutBoxKind::PseudoMarker && layout_box.outside_list_marker {
        InlineChildKind::OutsideMarker
    } else if layout_box.kind == LayoutBoxKind::Text {
        InlineChildKind::Text
    } else if layout_box.kind == LayoutBoxKind::LineBreak {
        InlineChildKind::Break
    } else if layout_box.style.is_floated() {
        InlineChildKind::Object(InlineObjectRole::Float, InlineBoxKind::CustomOutOfFlow)
    } else if layout_box.style.is_out_of_flow() {
        InlineChildKind::Object(InlineObjectRole::OutOfFlow, InlineBoxKind::OutOfFlow)
    } else if layout_box.style.display().is_inline_flow()
        && !matches!(
            layout_box.kind,
            LayoutBoxKind::Replaced
                | LayoutBoxKind::FormControl
                | LayoutBoxKind::InlineTableWrapper
        )
    {
        InlineChildKind::Structural
    } else {
        InlineChildKind::Object(InlineObjectRole::Atomic, InlineBoxKind::InFlow)
    }
}

/// Only a direct inline block or an absolute with an inset on each axis
/// can carry its placement through reconnection without a static position
/// or a fragment supplied by another formatting context.
fn local_placement_role<N>(item: &LayoutBox<N>, parent: LayoutBoxId) -> Option<InlineObjectRole> {
    use LayoutBoxKind::{PrincipalBlock, PrincipalInlineBlock, PseudoAfter, PseudoBefore};
    if !matches!(
        item.kind,
        PrincipalBlock | PrincipalInlineBlock | PseudoBefore | PseudoAfter
    ) || item.parent != Some(parent)
        || item.structural_parent != Some(parent)
        || item.layout_parent != Some(parent)
        || item.inline_context_owner.is_some_and(|id| id != parent)
        || item.inline_flattened
        || !item.style.uses_horizontal_writing_mode()
    {
        return None;
    }
    match inline_child_kind(item) {
        InlineChildKind::Object(InlineObjectRole::Atomic, _)
            if item.style.display() == crate::LayoutDisplay::InlineBlock =>
        {
            Some(InlineObjectRole::Atomic)
        }
        InlineChildKind::Object(InlineObjectRole::OutOfFlow, _)
            if item.style.is_absolute_positioned()
                && !item.style.has_auto_inset_axis()
                && item.positioned_containing_block == Some(parent) =>
        {
            Some(InlineObjectRole::OutOfFlow)
        }
        _ => None,
    }
}

/// Box construction has already retired changed paragraphs. Match the
/// surviving objects, in order, against both the current source children
/// and the old numeric links. Only text may disappear through flattening.
pub(crate) fn has_local_line_placements<N>(world: &LayoutWorld<N>, owner: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    let item = &world.boxes[owner];
    let (Some(parent), Some(context)) = (item.parent, item.inline_layout.as_deref()) else {
        return false;
    };
    let container = &world.boxes[parent];
    if !item.inline_formatting_context
        || context.laid_out.is_none()
        || !matches!(
            container.kind,
            LayoutBoxKind::PrincipalBlock | LayoutBoxKind::PrincipalInlineBlock
        )
        || container.layout_children.is_empty()
        || !container.style.uses_horizontal_writing_mode()
        || container.style.is_floated()
        || local_placement_role(item, parent).is_none()
        || item.layout_children.len() != context.objects.len()
    {
        return false;
    }
    let children = item
        .children
        .iter()
        .copied()
        .filter(|&id| !world.boxes[id].kind.is_text());
    children.eq(item.layout_children.iter().copied())
        && item
            .layout_children
            .iter()
            .zip(&context.objects)
            .all(|(&id, object)| {
                object.box_id == id
                    && object.ancestors.is_empty()
                    && local_placement_role(&world.boxes[id], owner) == Some(object.role)
            })
}

fn restore_inline_roles<N>(world: &mut LayoutWorld<N>, owner: LayoutBoxId)
where
    N: Copy + Debug + Eq + Hash,
{
    // Visit the current graph, including collapsed-away text which has no
    // retained glyph/source-map entry. Objects establish their own inner IFC;
    // do not overwrite that inner subtree with the outer object's owner.
    let mut pending = world.boxes[owner].children.clone();
    while let Some(id) = pending.pop() {
        let kind = inline_child_kind(&world.boxes[id]);
        if matches!(kind, InlineChildKind::OutsideMarker) {
            continue;
        }
        world.boxes[id].inline_context_owner = Some(owner);
        match kind {
            InlineChildKind::Text | InlineChildKind::Break => {
                world.boxes[id].inline_flattened = true;
            }
            InlineChildKind::Structural => {
                world.boxes[id].inline_flattened = true;
                pending.extend_from_slice(&world.boxes[id].children);
            }
            InlineChildKind::Object(..) | InlineChildKind::OutsideMarker => {}
        }
    }
}

fn collect_box<N>(
    world: &mut LayoutWorld<N>,
    owner: LayoutBoxId,
    id: LayoutBoxId,
    ancestors: &mut Vec<LayoutBoxId>,
    normalizer: &mut InlineNormalizer,
) where
    N: Copy + Debug + Eq + Hash,
{
    let kind = inline_child_kind(&world.boxes[id]);
    if matches!(kind, InlineChildKind::OutsideMarker) {
        return;
    }
    world.boxes[id].inline_context_owner = Some(owner);

    if matches!(kind, InlineChildKind::Text) {
        world.boxes[id].inline_flattened = true;
        let text = world.boxes[id].text.clone().unwrap_or_default();
        normalizer.push_text(
            id,
            &text,
            if world.boxes[owner].is_text_field_content() {
                InlineWhiteSpaceCollapse::Preserve
            } else {
                world.boxes[id].style.white_space_collapse()
            },
            world.boxes[id].style.text_transform(),
            ancestors,
        );
        return;
    }
    if matches!(kind, InlineChildKind::Break) {
        world.boxes[id].inline_flattened = true;
        normalizer.hard_break(id, ancestors);
        return;
    }

    if let InlineChildKind::Object(role, kind) = kind {
        normalizer.push_object(
            id,
            role,
            kind,
            ancestors,
            world.boxes[id].style.vertical_align(),
        );
        return;
    }

    world.boxes[id].inline_flattened = true;
    let vertical_align = world.boxes[id].style.vertical_align();
    normalizer.open_inline(
        id,
        world.boxes[id].style.unicode_bidi(),
        world.boxes[id].style.direction(),
        ancestors,
        vertical_align,
    );
    ancestors.push(id);
    let children = world.boxes[id].children.clone();
    for child in children {
        collect_box(world, owner, child, ancestors, normalizer);
    }
    ancestors.pop();
    normalizer.close_inline(id, ancestors, vertical_align);
}

struct PendingWhitespace {
    output_index: usize,
    span_index: usize,
    source_index: usize,
    object_index: usize,
    item_index: usize,
    style_box: LayoutBoxId,
    ancestors: Vec<LayoutBoxId>,
    sources: Vec<SourceOrigin>,
    contains_segment_break: bool,
}

struct PendingCarriageReturn {
    style_box: LayoutBoxId,
    mode: InlineWhiteSpaceCollapse,
    ancestors: Vec<LayoutBoxId>,
    origin: SourceOrigin,
}

/// Keeps text/control/object order even when several objects share a byte
/// offset. Indices refer to their normalized input records, not Parley IDs.
#[derive(Clone, Copy, Debug)]
enum InlineLogicalItem {
    Text(usize),
    Object(usize),
}

#[derive(Clone, Copy, Debug)]
struct InlineBidiContext {
    owner: LayoutBoxId,
    enter: char,
    exit: char,
}

struct InlineNormalizer {
    root_style: LayoutBoxId,
    text: String,
    spans: Vec<InlineTextSpan>,
    source_map: Vec<InlineSourceMapEntry>,
    objects: Vec<(usize, InlineObject, InlineBoxKind)>,
    items: Vec<InlineLogicalItem>,
    bidi_contexts: Vec<InlineBidiContext>,
    pending: Option<PendingWhitespace>,
    pending_carriage_return: Option<PendingCarriageReturn>,
    line_has_content: bool,
    text_transform: TextTransformState,
}

impl InlineNormalizer {
    fn new(root_style: LayoutBoxId) -> Self {
        Self {
            root_style,
            text: String::new(),
            spans: Vec::new(),
            source_map: Vec::new(),
            objects: Vec::new(),
            items: Vec::new(),
            bidi_contexts: Vec::new(),
            pending: None,
            pending_carriage_return: None,
            line_has_content: false,
            text_transform: TextTransformState::default(),
        }
    }

    fn push_text(
        &mut self,
        box_id: LayoutBoxId,
        text: &str,
        mode: InlineWhiteSpaceCollapse,
        transform: InlineTextTransform,
        ancestors: &[LayoutBoxId],
    ) {
        let mut utf16_offset = 0;
        let mut characters = text.char_indices().peekable();
        if let Some(pending) = self.pending_carriage_return.take() {
            self.text_transform.reset();
            if let Some(&(byte_offset, '\n')) = characters.peek() {
                characters.next();
                let utf16_end = '\n'.len_utf16();
                self.push_character(
                    pending.style_box,
                    '\n',
                    pending.mode,
                    &pending.ancestors,
                    vec![
                        pending.origin,
                        SourceOrigin {
                            box_id,
                            byte_range: byte_offset..byte_offset + '\n'.len_utf8(),
                            utf16_range: 0..utf16_end,
                        },
                    ],
                );
                utf16_offset = utf16_end;
            } else {
                self.push_character(
                    pending.style_box,
                    '\n',
                    pending.mode,
                    &pending.ancestors,
                    vec![pending.origin],
                );
            }
        }
        while let Some((byte_offset, source_char)) = characters.next() {
            let byte_end = byte_offset + source_char.len_utf8();
            let utf16_end = utf16_offset + source_char.len_utf16();
            let origin = SourceOrigin {
                box_id,
                byte_range: byte_offset..byte_end,
                utf16_range: utf16_offset..utf16_end,
            };
            utf16_offset = utf16_end;
            if source_char == '\r' {
                if let Some(&(next_byte, '\n')) = characters.peek() {
                    self.text_transform.reset();
                    characters.next();
                    let lf_utf16_end = utf16_offset + '\n'.len_utf16();
                    self.push_character(
                        box_id,
                        '\n',
                        mode,
                        ancestors,
                        vec![
                            origin,
                            SourceOrigin {
                                box_id,
                                byte_range: next_byte..next_byte + '\n'.len_utf8(),
                                utf16_range: utf16_offset..lf_utf16_end,
                            },
                        ],
                    );
                    utf16_offset = lf_utf16_end;
                    continue;
                }
                if characters.peek().is_none() {
                    self.pending_carriage_return = Some(PendingCarriageReturn {
                        style_box: box_id,
                        mode,
                        ancestors: ancestors.to_vec(),
                        origin,
                    });
                    break;
                }
            }
            let transformed = self.text_transform.transform(source_char, transform);
            for character in transformed {
                self.push_character(box_id, character, mode, ancestors, vec![origin.clone()]);
            }
        }
    }

    fn push_character(
        &mut self,
        style_box: LayoutBoxId,
        character: char,
        mode: InlineWhiteSpaceCollapse,
        ancestors: &[LayoutBoxId],
        sources: Vec<SourceOrigin>,
    ) {
        match classify_text_character(character, mode) {
            TextCharacter::Collapsible { segment_break } => {
                self.queue_whitespace(style_box, ancestors, sources, segment_break);
            }
            TextCharacter::ForcedBreak { preserve_pending } => {
                if preserve_pending {
                    self.flush_pending();
                }
                self.pending = None;
                self.append_forced_break(style_box, ancestors, sources);
            }
            TextCharacter::Preserved {
                character,
                break_after,
            } => {
                self.flush_pending();
                self.append_span(
                    style_box,
                    character,
                    ancestors,
                    sources,
                    InlineTextSpanKind::Text,
                );
                if break_after {
                    // Parley needs a non-source break opportunity after a preserved space.
                    self.append_span(
                        style_box,
                        '\u{200B}',
                        ancestors,
                        Vec::new(),
                        InlineTextSpanKind::BreakSpacesOpportunity,
                    );
                }
                self.line_has_content = true;
            }
        }
    }

    fn queue_whitespace(
        &mut self,
        style_box: LayoutBoxId,
        ancestors: &[LayoutBoxId],
        sources: Vec<SourceOrigin>,
        segment_break: bool,
    ) {
        let pending = self.pending.get_or_insert_with(|| PendingWhitespace {
            output_index: self.text.len(),
            span_index: self.spans.len(),
            source_index: self.source_map.len(),
            object_index: self.objects.len(),
            item_index: self.items.len(),
            style_box,
            ancestors: ancestors.to_vec(),
            sources: Vec::new(),
            contains_segment_break: false,
        });
        pending.sources.extend(sources);
        pending.contains_segment_break |= segment_break;
    }

    fn flush_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if !self.line_has_content {
            return;
        }

        // Inline boundaries and bidi controls can be collected while a
        // collapsible space is still pending. If the space survives, it
        // precedes all of those later items in DOM order. Insert it at the
        // point where the collapsible sequence began instead of appending it
        // after the deferred boundaries.
        self.text.insert(pending.output_index, ' ');
        for unit in &mut self.spans[pending.span_index..] {
            unit.output_range.start += 1;
            unit.output_range.end += 1;
        }
        for (byte_index, _, _) in &mut self.objects[pending.object_index..] {
            *byte_index += 1;
        }
        for item in &mut self.items[pending.item_index..] {
            if let InlineLogicalItem::Text(index) = item {
                *index += 1;
            }
        }
        self.items.insert(
            pending.item_index,
            InlineLogicalItem::Text(pending.span_index),
        );
        let output_range = pending.output_index..pending.output_index + 1;
        for entry in &mut self.source_map[pending.source_index..] {
            entry.output_range.start += 1;
            entry.output_range.end += 1;
        }
        drop(
            self.source_map.splice(
                pending.source_index..pending.source_index,
                pending
                    .sources
                    .into_iter()
                    .map(|source| source.with_output_range(output_range.clone())),
            ),
        );
        self.spans.insert(
            pending.span_index,
            InlineTextSpan {
                output_range,
                style_box: pending.style_box,
                ancestors: pending.ancestors,
                kind: InlineTextSpanKind::CollapsibleSpace,
            },
        );
    }

    fn hard_break(&mut self, box_id: LayoutBoxId, ancestors: &[LayoutBoxId]) {
        self.flush_pending_carriage_return();
        self.pending = None;
        self.append_forced_break(box_id, ancestors, Vec::new());
    }

    fn append_forced_break(
        &mut self,
        box_id: LayoutBoxId,
        ancestors: &[LayoutBoxId],
        sources: Vec<SourceOrigin>,
    ) {
        // CSS bidi contexts end before a paragraph break and resume after it.
        // Associate synthetic controls with the break, without DOM sources.
        for index in (0..self.bidi_contexts.len()).rev() {
            let exit = self.bidi_contexts[index].exit;
            self.append_span(
                box_id,
                exit,
                ancestors,
                Vec::new(),
                InlineTextSpanKind::BidiControl,
            );
        }
        self.append_span(
            box_id,
            '\n',
            ancestors,
            sources,
            InlineTextSpanKind::ForcedBreak,
        );
        for index in 0..self.bidi_contexts.len() {
            let enter = self.bidi_contexts[index].enter;
            self.append_span(
                box_id,
                enter,
                ancestors,
                Vec::new(),
                InlineTextSpanKind::BidiControl,
            );
        }
        self.line_has_content = false;
        self.text_transform.reset();
    }

    fn open_inline(
        &mut self,
        box_id: LayoutBoxId,
        bidi: InlineUnicodeBidi,
        direction: InlineDirection,
        ancestors: &[LayoutBoxId],
        vertical_align: InlineVerticalAlign,
    ) {
        self.flush_pending_carriage_return();
        // CSS Writing Modes injects the opening bidi controls outside the
        // inline box boundary. Keep the opaque item order aligned with
        // Blink's InlineItemsBuilder: enter bidi context, then open the tag.
        for (enter, exit) in bidi_controls(bidi, direction) {
            self.append_span(
                box_id,
                enter,
                ancestors,
                Vec::new(),
                InlineTextSpanKind::BidiControl,
            );
            self.bidi_contexts.push(InlineBidiContext {
                owner: box_id,
                enter,
                exit,
            });
        }
        self.push_object(
            box_id,
            InlineObjectRole::StartEdge,
            InlineBoxKind::InFlow,
            ancestors,
            vertical_align,
        );
    }

    fn close_inline(
        &mut self,
        box_id: LayoutBoxId,
        ancestors: &[LayoutBoxId],
        vertical_align: InlineVerticalAlign,
    ) {
        // Close the inline box before leaving its injected bidi context.
        self.push_object(
            box_id,
            InlineObjectRole::EndEdge,
            InlineBoxKind::InFlow,
            ancestors,
            vertical_align,
        );
        while self
            .bidi_contexts
            .last()
            .is_some_and(|context| context.owner == box_id)
        {
            let context = self
                .bidi_contexts
                .pop()
                .expect("checked active bidi context");
            self.append_span(
                box_id,
                context.exit,
                ancestors,
                Vec::new(),
                InlineTextSpanKind::BidiControl,
            );
        }
    }

    fn push_object(
        &mut self,
        box_id: LayoutBoxId,
        role: InlineObjectRole,
        kind: InlineBoxKind,
        ancestors: &[LayoutBoxId],
        vertical_align: InlineVerticalAlign,
    ) {
        self.flush_pending_carriage_return();
        // Only an atomic inline contributes content to the surrounding line.
        if role == InlineObjectRole::Atomic {
            self.flush_pending();
            self.line_has_content = true;
        }
        self.items
            .push(InlineLogicalItem::Object(self.objects.len()));
        self.objects.push((
            self.text.len(),
            InlineObject {
                box_id,
                role,
                ancestors: ancestors.to_vec(),
                vertical_align,
            },
            kind,
        ));
    }

    fn append_span(
        &mut self,
        style_box: LayoutBoxId,
        character: char,
        ancestors: &[LayoutBoxId],
        sources: Vec<SourceOrigin>,
        kind: InlineTextSpanKind,
    ) {
        let start = self.text.len();
        self.text.push(character);
        let output_range = start..self.text.len();
        self.source_map.extend(
            sources
                .into_iter()
                .map(|source| source.with_output_range(output_range.clone())),
        );
        // Character-level source entries are independent of these spans.
        // Keep boundaries for objects, bidi controls and whitespace because
        // line positioning and pending-space insertion observe their order.
        if kind == InlineTextSpanKind::Text
            && matches!(self.items.last(), Some(InlineLogicalItem::Text(_)))
            && let Some(previous) = self.spans.last_mut()
            && previous.kind == kind
            && previous.style_box == style_box
            && previous.ancestors == ancestors
        {
            previous.output_range.end = output_range.end;
            return;
        }
        self.items.push(InlineLogicalItem::Text(self.spans.len()));
        self.spans.push(InlineTextSpan {
            output_range,
            style_box,
            ancestors: ancestors.to_vec(),
            kind,
        });
    }

    fn finish(mut self) -> InlineBuildInput {
        self.flush_pending_carriage_return();
        // Pending collapsed whitespace at the end of an IFC is discarded.
        self.pending = None;
        InlineBuildInput {
            text: self.text,
            spans: self.spans,
            objects: self.objects,
            items: self.items,
            source_map: self.source_map,
            root_style: self.root_style,
        }
    }

    fn flush_pending_carriage_return(&mut self) {
        let Some(pending) = self.pending_carriage_return.take() else {
            return;
        };
        self.text_transform.reset();
        self.push_character(
            pending.style_box,
            '\n',
            pending.mode,
            &pending.ancestors,
            vec![pending.origin],
        );
    }
}

fn bidi_controls(bidi: InlineUnicodeBidi, direction: InlineDirection) -> Vec<(char, char)> {
    let (embed, override_control, isolate) = match direction {
        InlineDirection::Ltr => ('\u{202A}', '\u{202D}', '\u{2066}'),
        InlineDirection::Rtl => ('\u{202B}', '\u{202E}', '\u{2067}'),
    };
    match bidi {
        InlineUnicodeBidi::Normal => Vec::new(),
        InlineUnicodeBidi::Embed => vec![(embed, '\u{202C}')],
        InlineUnicodeBidi::Isolate => vec![(isolate, '\u{2069}')],
        InlineUnicodeBidi::BidiOverride => vec![(override_control, '\u{202C}')],
        InlineUnicodeBidi::IsolateOverride => {
            vec![(isolate, '\u{2069}'), (override_control, '\u{202C}')]
        }
        InlineUnicodeBidi::Plaintext => vec![('\u{2068}', '\u{2069}')],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_float_does_not_preserve_space_before_the_first_inline_box() {
        let root = LayoutBoxId::from_index(0);
        let mut input = InlineNormalizer::new(root);
        input.push_object(
            LayoutBoxId::from_index(1),
            InlineObjectRole::Float,
            InlineBoxKind::CustomOutOfFlow,
            &[root],
            InlineVerticalAlign::default(),
        );
        input.push_text(
            root,
            "\n  ",
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
            &[root],
        );
        input.push_object(
            LayoutBoxId::from_index(2),
            InlineObjectRole::Atomic,
            InlineBoxKind::InFlow,
            &[root],
            InlineVerticalAlign::default(),
        );
        assert!(input.finish().text.is_empty());
    }

    #[test]
    fn only_atomic_inlines_split_collapsible_whitespace() {
        let root = LayoutBoxId::from_index(0);
        let prefix = LayoutBoxId::from_index(1);
        let object = LayoutBoxId::from_index(2);
        let tail = LayoutBoxId::from_index(3);
        for (role, expected, lf_range) in [
            (InlineObjectRole::Atomic, "a  b", 2..3),
            (InlineObjectRole::Float, "a b", 1..2),
            (InlineObjectRole::OutOfFlow, "a b", 1..2),
            (InlineObjectRole::StartEdge, "a b", 1..2),
            (InlineObjectRole::EndEdge, "a b", 1..2),
        ] {
            let mut normalizer = InlineNormalizer::new(root);
            normalizer.push_text(
                prefix,
                "a\r",
                InlineWhiteSpaceCollapse::Collapse,
                InlineTextTransform::None,
                &[root],
            );
            let kind = match role {
                InlineObjectRole::Float => InlineBoxKind::CustomOutOfFlow,
                InlineObjectRole::OutOfFlow => InlineBoxKind::OutOfFlow,
                _ => InlineBoxKind::InFlow,
            };
            normalizer.push_object(object, role, kind, &[root], InlineVerticalAlign::default());
            normalizer.push_text(
                tail,
                "\nb",
                InlineWhiteSpaceCollapse::Collapse,
                InlineTextTransform::None,
                &[root],
            );
            let input = normalizer.finish();
            assert_eq!(input.text, expected, "{role:?}");
            // The surviving space keeps the CR's style and precedes the object.
            assert_eq!(input.spans[1].style_box, prefix, "{role:?}");
            assert_eq!(input.objects[0].0, 2, "{role:?}");
            assert_eq!(input.source_map[2].box_id, tail, "{role:?}");
            assert_eq!(input.source_map[2].output_range, lf_range, "{role:?}");
        }
    }

    #[test]
    fn capitalize_keeps_boundaries_across_segment_breaks_and_text_runs() {
        for (runs, expected) in [
            (vec!["a\nb"], "A B"),
            (vec!["a\tb"], "A B"),
            (vec!["a\r\nb"], "A B"),
            (vec!["a\r", "\nb"], "A B"),
            (vec!["a", "b"], "Ab"),
            (vec!["a\u{0301}", "b"], "A\u{0301}b"),
        ] {
            let input = runs
                .iter()
                .enumerate()
                .map(|(index, text)| (LayoutBoxId::from_index(index + 1), *text))
                .collect::<Vec<_>>();
            assert_eq!(
                normalize(
                    &input,
                    InlineWhiteSpaceCollapse::Collapse,
                    InlineTextTransform::Capitalize
                )
                .text,
                expected,
                "{runs:?}"
            );
        }
    }

    #[test]
    fn ordered_output_range_lookup_handles_duplicates_gaps_and_bidi_order() {
        let source = |output_range: Range<usize>| InlineSourceMapEntry {
            output_range,
            box_id: LayoutBoxId::from_index(1),
            source_byte_range: 0..1,
            source_utf16_range: 0..1,
        };
        let entries = vec![
            source(0..1),
            source(1..2),
            source(1..2),
            source(2..5),
            source(7..9),
        ];
        assert!(output_ranges_are_monotonic(&entries));
        assert!(!output_ranges_are_monotonic(&[source(1..3), source(0..4),]));
        assert!(!output_ranges_are_monotonic(&[source(0..4), source(1..3),]));
        let ranges = |query: Range<usize>| {
            overlapping_output_ranges(&entries, &query)
                .iter()
                .map(|entry| entry.output_range.clone())
                .collect::<Vec<_>>()
        };

        assert_eq!(ranges(1..3), vec![1..2, 1..2, 2..5]);
        // Visual clusters may query logical text in either direction.
        assert_eq!(ranges(7..8), vec![7..9]);
        assert_eq!(ranges(0..1), vec![0..1]);
        assert!(ranges(5..7).is_empty());
        assert!(ranges(2..2).is_empty());
    }

    #[test]
    fn normal_line_height_unites_metrics_from_the_shaped_fallback_font() {
        let primary = InlineStrutMetrics {
            line_ascent: 8.0,
            line_descent: 2.0,
            text_ascent: 8.0,
            text_descent: 2.0,
            x_height: 4.0,
        };
        let fallback = parley::FontMetrics {
            ascent: 18.0,
            descent: 6.0,
            leading: 6.0,
            ..parley::FontMetrics::fallback(0.0)
        };

        let explicit = glyph_line_bounds(Some(primary), &fallback, 30.0, false, false);
        assert_eq!(explicit.top, -8.0);
        assert_eq!(explicit.bottom, 2.0);

        let normal = glyph_line_bounds(Some(primary), &fallback, 30.0, true, false);
        assert_eq!(normal.top, -21.0);
        assert_eq!(normal.bottom, 9.0);
    }

    #[test]
    fn text_edge_alignment_excludes_line_height_leading() {
        let strut = inline_strut_metrics(
            InlineFontMetrics {
                ascent: 10.0,
                descent: 2.0,
                line_height: 20.0,
                x_height: 5.0,
            },
            false,
            false,
        );
        let baseline = strut.line_ascent;

        assert_eq!(baseline - strut.line_ascent, 0.0);
        assert_eq!(baseline - strut.text_ascent, 4.0);
        assert_eq!(baseline + strut.text_descent, 16.0);
        assert_eq!(baseline + strut.line_descent, 20.0);
        assert_eq!(
            non_edge_vertical_offset(
                InlineVerticalAlign {
                    kind: LayoutInlineAlignment::TextTop,
                    baseline_shift: 0.0,
                },
                Some(strut),
                InlineVerticalBounds {
                    top: -baseline,
                    bottom: 8.0 - baseline,
                },
            ),
            4.0,
        );
    }

    #[test]
    fn explicit_break_prevents_an_otherwise_empty_line_from_being_phantom() {
        assert!(!css_line_is_phantom(BreakReason::Explicit, false));
        assert!(css_line_is_phantom(BreakReason::None, false));
        assert!(!css_line_is_phantom(BreakReason::None, true));
    }

    #[test]
    fn parley_forced_break_and_optional_editor_tail_map_to_css_phantom_lines() {
        let text = "\n";
        let mut font_context = parley::FontContext::new();
        let mut layout_context = parley::LayoutContext::<TextBrush>::new();
        let mut builder = layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let style = builder.push_style(TextStyle::default());
        builder.push_style_run(style, ..);
        let mut layout = builder.build(text);
        layout.break_all_lines(None);

        let mut lines = layout.lines();
        let forced_break_line = lines.next().expect("preserved newline must create a line");
        assert_eq!(forced_break_line.break_reason(), BreakReason::Explicit);
        assert!(!css_line_is_phantom(
            forced_break_line.break_reason(),
            false,
        ));
        for editor_tail in lines {
            let break_reason = editor_tail.break_reason();
            assert!(
                css_line_is_phantom(break_reason, false),
                "Parley editor tail must not become an extra CSS line box: {break_reason:?}"
            );
        }
    }

    #[test]
    fn closing_inline_edges_remain_on_the_forced_break_line() {
        for (bidi, reopen_inline, inner_line, outer_line) in [
            (InlineUnicodeBidi::Normal, false, 0, 0),
            (InlineUnicodeBidi::Embed, false, 1, 1),
            (InlineUnicodeBidi::Normal, true, 0, 1),
        ] {
            let root = LayoutBoxId::from_index(0);
            let outer = LayoutBoxId::from_index(1);
            let inner = LayoutBoxId::from_index(2);
            let atom = LayoutBoxId::from_index(3);
            let reopened = LayoutBoxId::from_index(4);
            let align = InlineVerticalAlign::default();
            let mut normalizer = InlineNormalizer::new(root);
            normalizer.open_inline(
                outer,
                InlineUnicodeBidi::Normal,
                InlineDirection::Ltr,
                &[],
                align,
            );
            normalizer.open_inline(inner, bidi, InlineDirection::Ltr, &[outer], align);
            normalizer.push_object(
                atom,
                InlineObjectRole::Atomic,
                InlineBoxKind::InFlow,
                &[outer, inner],
                align,
            );
            normalizer.hard_break(inner, &[outer, inner]);
            normalizer.close_inline(inner, &[outer], align);
            if reopen_inline {
                normalizer.open_inline(
                    reopened,
                    InlineUnicodeBidi::Normal,
                    InlineDirection::Ltr,
                    &[outer],
                    align,
                );
                normalizer.close_inline(reopened, &[outer], align);
            }
            normalizer.close_inline(outer, &[], align);
            normalizer.hard_break(root, &[]);
            let input = normalizer.finish();

            let mut font_context = parley::FontContext::new();
            let mut layout_context = parley::LayoutContext::<TextBrush>::new();
            let mut builder =
                layout_context.style_run_builder(&mut font_context, &input.text, 1.0, true);
            let style = builder.push_style(TextStyle::default());
            builder.push_style_run(style, ..);
            let anchors = input.projected_object_anchors();
            for (id, (_, object, kind)) in input.objects.iter().enumerate() {
                builder.push_inline_box_with_bidi(
                    InlineBox {
                        id: id as u64,
                        kind: *kind,
                        index: anchors[id],
                        width: 1.0,
                        height: 20.0,
                        baseline: None,
                        vertical_align: parley::VerticalAlign::default(),
                    },
                    object.role.parley_bidi(),
                );
            }
            let mut layout = builder.build(&input.text);
            layout.break_all_lines(None);

            for (box_id, expected_line) in [(inner, inner_line), (outer, outer_line)] {
                let object_id = input
                    .objects
                    .iter()
                    .position(|(_, object, _)| {
                        object.box_id == box_id && object.role == InlineObjectRole::EndEdge
                    })
                    .unwrap() as u64;
                let actual_line = layout.lines().position(|line| {
                    line.items().any(|item| {
                        matches!(item, PositionedLayoutItem::InlineBox(item) if item.id == object_id)
                    })
                });
                assert_eq!(
                    actual_line,
                    Some(expected_line),
                    "{bidi:?}, reopen={reopen_inline}, box={box_id:?}"
                );
            }
        }
    }

    #[test]
    fn preserved_breaks_balance_nested_bidi_contexts_without_synthetic_dom_sources() {
        for mode in [
            InlineWhiteSpaceCollapse::Preserve,
            InlineWhiteSpaceCollapse::PreserveBreaks,
            InlineWhiteSpaceCollapse::BreakSpaces,
        ] {
            let root = LayoutBoxId::from_index(0);
            let outer = LayoutBoxId::from_index(1);
            let inner = LayoutBoxId::from_index(2);
            let text = LayoutBoxId::from_index(3);
            let align = InlineVerticalAlign::default();
            let mut normalizer = InlineNormalizer::new(root);
            normalizer.open_inline(
                outer,
                InlineUnicodeBidi::IsolateOverride,
                InlineDirection::Rtl,
                &[],
                align,
            );
            normalizer.open_inline(
                inner,
                InlineUnicodeBidi::Embed,
                InlineDirection::Ltr,
                &[outer],
                align,
            );
            normalizer.push_text(
                text,
                "a\r\nb",
                mode,
                InlineTextTransform::None,
                &[outer, inner],
            );
            normalizer.close_inline(inner, &[outer], align);
            normalizer.close_inline(outer, &[], align);
            assert!(normalizer.bidi_contexts.is_empty());
            let input = normalizer.finish();
            assert_eq!(
                input.text,
                "\u{2067}\u{202e}\u{202a}a\u{202c}\u{202c}\u{2069}\n\u{2067}\u{202e}\u{202a}b\u{202c}\u{202c}\u{2069}"
            );
            let newline = input.text.find('\n').unwrap();
            assert_eq!(input.source_map.len(), 4);
            assert_eq!(input.source_map[1].output_range, newline..newline + 1);
            assert_eq!(input.source_map[2].output_range, newline..newline + 1);
            for (index, source) in input.source_map.iter().enumerate() {
                assert_eq!(source.box_id, text);
                assert_eq!(source.source_byte_range, index..index + 1);
                assert_eq!(source.source_utf16_range, index..index + 1);
            }
            assert!(
                input
                    .spans
                    .iter()
                    .filter(|unit| unit.is_control())
                    .all(|unit| {
                        input
                            .source_map
                            .iter()
                            .all(|entry| entry.output_range != unit.output_range)
                    })
            );
            assert!(output_ranges_are_monotonic(&input.source_map));
        }
    }

    #[test]
    fn pending_carriage_return_breaks_before_entering_the_next_bidi_context() {
        let root = LayoutBoxId::from_index(0);
        let outer = LayoutBoxId::from_index(1);
        let inner = LayoutBoxId::from_index(2);
        let text = LayoutBoxId::from_index(3);
        let align = InlineVerticalAlign::default();
        let mut normalizer = InlineNormalizer::new(root);
        normalizer.open_inline(
            outer,
            InlineUnicodeBidi::Embed,
            InlineDirection::Ltr,
            &[],
            align,
        );
        normalizer.push_text(
            text,
            "\r",
            InlineWhiteSpaceCollapse::Preserve,
            InlineTextTransform::None,
            &[outer],
        );
        normalizer.open_inline(
            inner,
            InlineUnicodeBidi::Isolate,
            InlineDirection::Rtl,
            &[outer],
            align,
        );
        normalizer.close_inline(inner, &[outer], align);
        normalizer.close_inline(outer, &[], align);
        let input = normalizer.finish();
        assert_eq!(
            input.text,
            "\u{202a}\u{202c}\n\u{202a}\u{2067}\u{2069}\u{202c}"
        );
        assert_eq!(input.source_map.len(), 1);
        assert_eq!(input.source_map[0].source_byte_range, 0..1);
        assert_eq!(input.source_map[0].source_utf16_range, 0..1);
        let anchors = input.projected_object_anchors();
        assert_eq!(anchors[1], "\u{202a}\u{202c}\n\u{202a}\u{2067}".len());
    }

    #[test]
    fn parley_shaped_layout_can_be_rebroken_across_probe_widths() {
        let text = "alpha beta gamma delta epsilon";
        let mut font_context = parley::FontContext::new();
        let mut layout_context = parley::LayoutContext::<TextBrush>::new();
        let mut builder = layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let style = builder.push_style(TextStyle::default());
        builder.push_style_run(style, ..);
        let shaped = builder.build(text);
        let mut reused = shaped.clone();

        let signature = |layout: &Layout<TextBrush>| {
            (
                layout.width(),
                layout.full_width(),
                layout.height(),
                layout
                    .lines()
                    .map(|line| (line.text_range(), line.break_reason(), *line.metrics()))
                    .collect::<Vec<_>>(),
            )
        };

        // Taffy may probe several widths on one shaped paragraph before
        // returning to the final layout width.
        for width in [45.0, 160.0, 65.0, 160.0] {
            reused.break_all_lines(Some(width));
            let mut fresh = shaped.clone();
            fresh.break_all_lines(Some(width));
            assert_eq!(signature(&reused), signature(&fresh));
        }
    }

    #[test]
    fn parley_probe_reset_removes_justification_before_intrinsic_widths() {
        let text = "alpha beta gamma delta epsilon zeta eta theta";
        let mut font_context = parley::FontContext::new();
        let mut layout_context = parley::LayoutContext::<TextBrush>::new();
        let mut builder = layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let style = builder.push_style(TextStyle::default());
        builder.push_style_run(style, ..);
        let shaped = builder.build(text);
        let expected = shaped.calculate_content_widths();
        let mut reused = shaped.clone();

        reused.break_all_lines(Some(120.0));
        reused.align(
            parley::Alignment::Justify,
            parley::AlignmentOptions {
                align_when_overflowing: false,
                last_line_alignment: None,
            },
        );
        let justified = reused.calculate_content_widths();
        assert_eq!(
            justified.max, expected.max,
            "Parley keeps line justification separate from intrinsic shaped advances"
        );

        reset_inline_layout_for_probe(&mut reused);
        let restored = reused.calculate_content_widths();
        assert_eq!(restored.min, expected.min);
        assert_eq!(restored.max, expected.max);
        assert!(
            reused.is_empty(),
            "a fresh probe must not retain the previous line output"
        );
    }

    #[test]
    fn pure_text_content_width_cache_is_keyed_and_object_probes_bypass_it() {
        let text = "alpha beta gamma delta";
        let mut font_context = parley::FontContext::new();
        let mut layout_context = parley::LayoutContext::<TextBrush>::new();
        let mut builder = layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let style = builder.push_style(TextStyle::default());
        builder.push_style_run(style, ..);
        let layout = builder.build(text);
        let options = parley::IndentOptions::default();
        let mut memo = InlineContentWidthsMemo::default();

        let first = memo.content_widths_for_probe(&layout, 0.0, options);
        let second = memo.content_widths_for_probe(&layout, 0.0, options);
        assert_eq!(first.min, second.min);
        assert_eq!(first.max, second.max);
        assert_eq!(memo.hits, 1);

        let changed_options = parley::IndentOptions {
            each_line: true,
            hanging: false,
        };
        memo.content_widths_for_probe(&layout, 12.0, changed_options);
        assert_eq!(memo.hits, 1);
        assert_eq!(
            memo.entry.expect("cache must be populated").key,
            InlineContentWidthsCacheKey::new(12.0, changed_options),
        );

        let cached = memo.entry;
        let mut object_builder =
            layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let object_style = object_builder.push_style(TextStyle::default());
        object_builder.push_style_run(object_style, ..);
        object_builder.push_inline_box(InlineBox {
            id: 0,
            kind: InlineBoxKind::InFlow,
            index: 5,
            width: 20.0,
            height: 10.0,
            baseline: None,
            vertical_align: parley::VerticalAlign::default(),
        });
        let mut object_layout = object_builder.build(text);
        let object_first = memo.content_widths_for_probe(&object_layout, 12.0, changed_options);
        object_layout.inline_boxes_mut().next().unwrap().width = 60.0;
        let object_second = memo.content_widths_for_probe(&object_layout, 12.0, changed_options);
        assert!(object_second.max > object_first.max);
        assert_eq!(memo.hits, 1);
        assert_eq!(
            memo.entry.map(|entry| entry.key),
            cached.map(|entry| entry.key),
            "a dynamic inline-object probe must neither reuse nor replace the pure-text cache",
        );
    }

    #[test]
    fn intrinsic_line_summary_matches_materialized_line_placements() {
        let root = LayoutBoxId::from_index(0);
        let text = "first line\nsecond line";
        let mut font_context = parley::FontContext::new();
        let mut layout_context = parley::LayoutContext::<TextBrush>::new();
        let mut builder = layout_context.style_run_builder(&mut font_context, text, 1.0, true);
        let style = builder.push_style(TextStyle::default());
        builder.push_style_run(style, ..);
        let mut layout = builder.build(text);
        layout.break_all_lines(Some(80.0));

        let context = InlineFormattingContext {
            text: "".into(),
            root_style: root,
            text_mode: taffy::WritingMode::HorizontalTb,
            central_baseline: false,
            measurement_layout: Some(layout.clone()),
            laid_out: None,
            relative_height_is_definite: false,
            line_clamp: None,
            content_widths: InlineContentWidthsMemo::default(),
            text_spans: Vec::new(),
            source_map: Vec::new(),
            selection: None,
            objects: Vec::new(),
            style_struts: vec![None],
            parent_strut: None,
            uses_quirks_line_height: false,
            suppress_box_wraps: false,
            root_includes_used_font_metrics: false,
            style_parents: vec![root],
            repaint_brushes: None,
            structural_boxes: Default::default(),
            line_placements: Vec::new(),
            fragments: InlineFragments::default(),
        };
        let summary = measure_inline_lines(&context, &layout, &[], &[], &[]);
        let (placements, materialized_summary) =
            build_inline_line_placements(&context, &layout, &[], &[], &[]);

        assert_eq!(summary, materialized_summary);
        assert_eq!(placements.len(), layout.lines().len());
        assert_eq!(
            placements
                .iter()
                .find(|line| !line.phantom)
                .map(|line| line.baseline),
            summary.first_baseline
        );
        assert_eq!(
            placements
                .iter()
                .rev()
                .find(|line| !line.phantom)
                .map(|line| line.baseline),
            summary.last_baseline
        );
    }

    #[test]
    fn fragment_positions_match_parley_with_bidi_boxes_spacing_and_alignment() {
        let text = "office a\u{301} אבג alpha beta gamma delta אבג end";
        let split = text.find('א').unwrap();
        let root = LayoutBoxId::from_index(0);
        for direction in [parley::BaseDirection::Ltr, parley::BaseDirection::Rtl] {
            for alignment in [
                parley::Alignment::Start,
                parley::Alignment::End,
                parley::Alignment::Center,
                parley::Alignment::Justify,
            ] {
                let mut font_context = parley::FontContext::new();
                let mut layout_context = parley::LayoutContext::<TextBrush>::new();
                let mut builder =
                    layout_context.style_run_builder(&mut font_context, text, 1.0, true);
                builder.set_base_direction(direction);
                let first = builder.push_style(TextStyle {
                    letter_spacing: 0.75,
                    word_spacing: 2.25,
                    ..TextStyle::default()
                });
                let second = builder.push_style(TextStyle {
                    font_size: 20.0,
                    letter_spacing: -0.25,
                    ..TextStyle::default()
                });
                builder.push_style_run(first, ..split);
                builder.push_style_run(second, split..);
                for (id, (index, width)) in [(0, 8.125), (split, 11.75), (text.len(), 5.5)]
                    .into_iter()
                    .enumerate()
                {
                    builder.push_inline_box(InlineBox {
                        id: id as u64,
                        kind: InlineBoxKind::InFlow,
                        index,
                        width,
                        height: 10.0,
                        baseline: None,
                        vertical_align: parley::VerticalAlign::default(),
                    });
                }
                let mut layout = builder.build(text);
                layout.set_text_indent(9.25, parley::IndentOptions::default());
                layout.break_all_lines(Some(120.0));
                layout.align(alignment, parley::AlignmentOptions::default());
                assert!(layout.lines().len() > 1);
                assert!(
                    layout
                        .lines()
                        .flat_map(|line| line.runs())
                        .any(|run| run.is_rtl())
                );
                assert!(
                    layout
                        .lines()
                        .flat_map(|line| line.runs())
                        .any(|run| !run.is_rtl())
                );
                let mut utf16_offset = 0;
                let source_map = text
                    .char_indices()
                    .map(|(start, ch)| {
                        let utf16_start = utf16_offset;
                        utf16_offset += ch.len_utf16();
                        InlineSourceMapEntry {
                            output_range: start..start + ch.len_utf8(),
                            box_id: root,
                            source_byte_range: start..start + ch.len_utf8(),
                            source_utf16_range: utf16_start..utf16_offset,
                        }
                    })
                    .collect();
                let context = InlineFormattingContext {
                    text: text.to_owned(),
                    root_style: root,
                    text_mode: taffy::WritingMode::HorizontalTb,
                    central_baseline: false,
                    measurement_layout: None,
                    laid_out: None,
                    relative_height_is_definite: false,
                    line_clamp: None,
                    content_widths: InlineContentWidthsMemo::default(),
                    text_spans: Vec::new(),
                    source_map,
                    selection: None,
                    objects: Vec::new(),
                    style_struts: Vec::new(),
                    parent_strut: None,
                    uses_quirks_line_height: false,
                    suppress_box_wraps: false,
                    root_includes_used_font_metrics: false,
                    style_parents: Vec::new(),
                    repaint_brushes: None,
                    structural_boxes: Default::default(),
                    line_placements: Vec::new(),
                    fragments: InlineFragments::default(),
                };
                let fragments = build_inline_fragments(&context, &layout, &[], Default::default());
                assert_ne!(fragments.text.len(), 0);
                for fragment in fragments.text_fragments(&context.source_map) {
                    let line = layout.lines().nth(fragment.line_index).unwrap();
                    // Parley's independent, slower position API is the
                    // reference for CSSOM text geometry, including ligatures
                    // and graphemes spanning multiple source characters.
                    let bounds = line
                        .runs()
                        .flat_map(|run| run.visual_clusters())
                        .filter(|cluster| {
                            let range = cluster.text_range();
                            range.start < fragment.source_byte_range.end
                                && fragment.source_byte_range.start < range.end
                        })
                        .map(|cluster| {
                            let x =
                                line.metrics().inline_min_coord + cluster.visual_offset().unwrap();
                            (x, x + cluster.advance().max(0.0))
                        });
                    let (left, right) = bounds
                        .reduce(|(left, right), (x, end)| (left.min(x), right.max(end)))
                        .unwrap();
                    assert_eq!(fragment.rect.x, left, "{direction:?}, {alignment:?}");
                    assert!((fragment.rect.right() - right).abs() < 0.001);
                }
            }
        }
    }

    fn normalize(
        chunks: &[(LayoutBoxId, &str)],
        mode: InlineWhiteSpaceCollapse,
        transform: InlineTextTransform,
    ) -> InlineBuildInput {
        let root = LayoutBoxId::from_index(0);
        let mut normalizer = InlineNormalizer::new(root);
        for (box_id, text) in chunks {
            normalizer.push_text(*box_id, text, mode, transform, &[root]);
        }
        normalizer.finish()
    }

    #[test]
    fn preserve_merges_crlf_across_adjacent_text_nodes_with_both_origins() {
        let first = LayoutBoxId::from_index(1);
        let second = LayoutBoxId::from_index(2);
        let input = normalize(
            &[(first, "A\r"), (second, "\nB")],
            InlineWhiteSpaceCollapse::Preserve,
            InlineTextTransform::None,
        );

        assert_eq!(input.text, "A\nB");
        assert_eq!(
            input.source_map,
            vec![
                InlineSourceMapEntry {
                    output_range: 0..1,
                    box_id: first,
                    source_byte_range: 0..1,
                    source_utf16_range: 0..1,
                },
                InlineSourceMapEntry {
                    output_range: 1..2,
                    box_id: first,
                    source_byte_range: 1..2,
                    source_utf16_range: 1..2,
                },
                InlineSourceMapEntry {
                    output_range: 1..2,
                    box_id: second,
                    source_byte_range: 0..1,
                    source_utf16_range: 0..1,
                },
                InlineSourceMapEntry {
                    output_range: 2..3,
                    box_id: second,
                    source_byte_range: 1..2,
                    source_utf16_range: 1..2,
                },
            ]
        );
    }

    #[test]
    fn collapse_turns_a_cjk_segment_break_into_space_across_text_nodes() {
        let first = LayoutBoxId::from_index(1);
        let second = LayoutBoxId::from_index(2);
        let input = normalize(
            &[(first, "\u{4e2d}\n"), (second, "\u{6587}")],
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
        );

        assert_eq!(input.text, "\u{4e2d} \u{6587}");
        assert_eq!(input.source_map.len(), 3);
        assert_eq!(input.source_map[0].box_id, first);
        assert_eq!(input.source_map[0].source_byte_range, 0..3);
        assert_eq!(input.source_map[0].source_utf16_range, 0..1);
        assert_eq!(input.source_map[1].output_range, 3..4);
        assert_eq!(input.source_map[1].box_id, first);
        assert_eq!(input.source_map[1].source_byte_range, 3..4);
        assert_eq!(input.source_map[1].source_utf16_range, 1..2);
        assert_eq!(input.source_map[2].box_id, second);
        assert_eq!(input.source_map[2].source_byte_range, 0..3);
        assert_eq!(input.source_map[2].source_utf16_range, 0..1);
    }

    #[test]
    fn break_spaces_inserts_non_source_break_controls_after_preserved_spaces() {
        let text = LayoutBoxId::from_index(1);
        let input = normalize(
            &[(text, "A  B")],
            InlineWhiteSpaceCollapse::BreakSpaces,
            InlineTextTransform::None,
        );

        assert_eq!(input.text, "A \u{200B} \u{200B}B");
        assert_eq!(
            input.spans.iter().filter(|unit| unit.is_control()).count(),
            2
        );
        assert_eq!(
            input
                .spans
                .iter()
                .filter(|unit| unit.kind == InlineTextSpanKind::BreakSpacesOpportunity)
                .count(),
            2
        );
        assert_eq!(input.source_map.len(), 4);
        assert!(
            input
                .source_map
                .iter()
                .all(|entry| { &input.text[entry.output_range.clone()] != "\u{200B}" })
        );
    }

    #[test]
    fn collapsed_spaces_remain_in_dom_order_across_inline_boundaries() {
        let root = LayoutBoxId::from_index(0);
        let first_inline = LayoutBoxId::from_index(1);
        let first_text = LayoutBoxId::from_index(2);
        let outer_space = LayoutBoxId::from_index(3);
        let second_inline = LayoutBoxId::from_index(4);
        let second_text = LayoutBoxId::from_index(5);
        let trailing_text = LayoutBoxId::from_index(6);
        let mut normalizer = InlineNormalizer::new(root);

        normalizer.open_inline(
            first_inline,
            InlineUnicodeBidi::Normal,
            InlineDirection::Ltr,
            &[],
            InlineVerticalAlign::default(),
        );
        normalizer.push_text(
            first_text,
            "A",
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
            &[first_inline],
        );
        normalizer.close_inline(first_inline, &[], InlineVerticalAlign::default());
        normalizer.push_text(
            outer_space,
            " ",
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
            &[],
        );
        normalizer.open_inline(
            second_inline,
            InlineUnicodeBidi::Embed,
            InlineDirection::Ltr,
            &[],
            InlineVerticalAlign::default(),
        );
        normalizer.push_text(
            second_text,
            " B ",
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
            &[second_inline],
        );
        normalizer.close_inline(second_inline, &[], InlineVerticalAlign::default());
        normalizer.push_text(
            trailing_text,
            "C",
            InlineWhiteSpaceCollapse::Collapse,
            InlineTextTransform::None,
            &[],
        );

        let input = normalizer.finish();
        assert_eq!(input.text, "A \u{202a}B \u{202c}C");
        assert_eq!(
            input
                .objects
                .iter()
                .map(|(index, object, _)| (*index, object.box_id, object.role))
                .collect::<Vec<_>>(),
            vec![
                (0, first_inline, InlineObjectRole::StartEdge),
                (1, first_inline, InlineObjectRole::EndEdge),
                (5, second_inline, InlineObjectRole::StartEdge),
                (7, second_inline, InlineObjectRole::EndEdge),
            ]
        );
        assert_eq!(input.spans[1].output_range, 1..2);
        assert!(input.spans[1].ancestors.is_empty());
        assert_eq!(input.spans[4].output_range, 6..7);
        assert_eq!(input.spans[4].ancestors, vec![second_inline]);
        assert_eq!(
            input
                .source_map
                .iter()
                .map(|entry| {
                    (
                        entry.box_id,
                        entry.output_range.clone(),
                        entry.source_utf16_range.clone(),
                    )
                })
                .collect::<Vec<_>>(),
            vec![
                (first_text, 0..1, 0..1),
                (outer_space, 1..2, 0..1),
                (second_text, 1..2, 0..1),
                (second_text, 5..6, 1..2),
                (second_text, 6..7, 2..3),
                (trailing_text, 10..11, 0..1),
            ],
        );
    }

    #[test]
    fn uppercase_expansion_retains_byte_and_utf16_source_ranges() {
        let text = LayoutBoxId::from_index(1);
        let input = normalize(
            &[(text, "\u{df}\u{1f642}")],
            InlineWhiteSpaceCollapse::Preserve,
            InlineTextTransform::Uppercase,
        );

        assert_eq!(input.text, "SS\u{1f642}");
        assert_eq!(input.source_map.len(), 3);
        for entry in &input.source_map[..2] {
            assert_eq!(entry.box_id, text);
            assert_eq!(entry.source_byte_range, 0..2);
            assert_eq!(entry.source_utf16_range, 0..1);
        }
        assert_eq!(input.source_map[0].output_range, 0..1);
        assert_eq!(input.source_map[1].output_range, 1..2);
        assert_eq!(input.source_map[2].output_range, 2..6);
        assert_eq!(input.source_map[2].source_byte_range, 2..6);
        assert_eq!(input.source_map[2].source_utf16_range, 1..3);
    }
}
