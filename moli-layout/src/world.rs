use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    num::NonZeroU32,
    sync::Arc,
};

use style::{Atom, values::computed::Contain};
use taffy::{Cache, DetailedLayoutInfo, Layout, Point, Size, Style};

use crate::{
    LayoutCssImageReference, LayoutElementCategory, LayoutElementSemantics, LayoutError,
    LayoutFormControlKind, LayoutOutputBoxId, LayoutPoint, LayoutPseudo, LayoutScrollbarAxis,
    LayoutScrollbarColors, LayoutScrollbarWidth, ResolvedLayoutStyle, grid::GridLayoutOutput,
    inline::InlineFormattingContext, replaced::ReplacedContext, style::LayoutOverflowMode,
};

/// Multiple solver writes can target the same live box during one trial.
#[derive(Clone, Copy)]
pub(crate) enum NumericWrite {
    Unrounded = 1,
    Final = 2,
    Cache = 4,
    Moved = 8,
}

impl NumericWrite {
    const GEOMETRY: u8 = Self::Unrounded as u8 | Self::Moved as u8;
}

mod storage;
mod svg_references;
mod viewports;
use slotmap::{Key, KeyData};
pub(crate) use storage::LayoutBoxes;
use svg_references::SvgReferenceIndex;

slotmap::new_key_type! {
    /// Opaque generational identity scoped to one LayoutWorld.
    pub struct LayoutBoxId;
}

impl LayoutBoxId {
    pub(crate) fn to_taffy(self) -> taffy::NodeId {
        taffy::NodeId::from(self.data().as_ffi())
    }

    pub(crate) fn from_taffy(node: taffy::NodeId) -> Self {
        let bits = u64::from(node);
        assert!(bits >> 32 != 0, "viewport nodes are not layout box handles");
        KeyData::from_ffi(bits).into()
    }

    // Synthetic handles for standalone cache/geometry fixtures, never for
    // production box allocation or traversal.
    #[cfg(test)]
    pub(crate) fn from_index(index: usize) -> Self {
        let slot = u32::try_from(index + 1).expect("test handle exceeds u32");
        KeyData::from_ffi((1u64 << 32) | u64::from(slot)).into()
    }
}

/// Browser-level box role used by construction, diagnostics, and dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutBoxKind {
    PrincipalBlock,
    PrincipalFlowRoot,
    PrincipalFlex,
    PrincipalInlineFlex,
    PrincipalGrid,
    PrincipalInlineGrid,
    PrincipalInline,
    PrincipalInlineBlock,
    ListItem,
    InlineListItem,
    TableWrapper,
    InlineTableWrapper,
    TableCaption,
    TableRowGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableColumnGroup,
    TableColumn,
    TableRow,
    TableCell,
    FormControl,
    LineBreak,
    Replaced,
    AnonymousBlock,
    AnonymousFlexItem,
    AnonymousGridItem,
    AnonymousTableWrapper,
    AnonymousTableRowGroup,
    AnonymousTableRow,
    AnonymousTableCell,
    InlineContinuation,
    Text,
    PseudoMarker,
    PseudoBefore,
    PseudoAfter,
}

impl LayoutBoxKind {
    pub(crate) const fn is_text(self) -> bool {
        matches!(self, Self::Text)
    }

    pub(crate) const fn is_table_wrapper(self) -> bool {
        matches!(
            self,
            Self::TableWrapper | Self::InlineTableWrapper | Self::AnonymousTableWrapper
        )
    }

    /// Whether this box is one of CSS Display's internal table boxes.
    ///
    /// A table wrapper and its caption are deliberately excluded. Properties
    /// such as `aspect-ratio` apply to those boxes, but not to row groups,
    /// rows, columns, or cells. Anonymous repair boxes obey the same used-value
    /// boundary as their source-backed counterparts.
    pub(crate) const fn is_internal_table_box(self) -> bool {
        matches!(
            self,
            Self::TableRowGroup
                | Self::TableHeaderGroup
                | Self::TableFooterGroup
                | Self::TableColumnGroup
                | Self::TableColumn
                | Self::TableRow
                | Self::TableCell
                | Self::AnonymousTableRowGroup
                | Self::AnonymousTableRow
                | Self::AnonymousTableCell
        )
    }

    pub(crate) const fn debug_name(self) -> &'static str {
        match self {
            Self::PrincipalBlock => "principal-block",
            Self::PrincipalFlowRoot => "principal-flow-root",
            Self::PrincipalFlex => "principal-flex",
            Self::PrincipalInlineFlex => "principal-inline-flex",
            Self::PrincipalGrid => "principal-grid",
            Self::PrincipalInlineGrid => "principal-inline-grid",
            Self::PrincipalInline => "principal-inline",
            Self::PrincipalInlineBlock => "principal-inline-block",
            Self::ListItem => "list-item",
            Self::InlineListItem => "inline-list-item",
            Self::TableWrapper => "table-wrapper",
            Self::InlineTableWrapper => "inline-table-wrapper",
            Self::TableCaption => "table-caption",
            Self::TableRowGroup => "table-row-group",
            Self::TableHeaderGroup => "table-header-group",
            Self::TableFooterGroup => "table-footer-group",
            Self::TableColumnGroup => "table-column-group",
            Self::TableColumn => "table-column",
            Self::TableRow => "table-row",
            Self::TableCell => "table-cell",
            Self::FormControl => "form-control",
            Self::LineBreak => "line-break",
            Self::Replaced => "replaced",
            Self::AnonymousBlock => "anonymous-block",
            Self::AnonymousFlexItem => "anonymous-flex-item",
            Self::AnonymousGridItem => "anonymous-grid-item",
            Self::AnonymousTableWrapper => "anonymous-table-wrapper",
            Self::AnonymousTableRowGroup => "anonymous-table-row-group",
            Self::AnonymousTableRow => "anonymous-table-row",
            Self::AnonymousTableCell => "anonymous-table-cell",
            Self::InlineContinuation => "inline-continuation",
            Self::Text => "text",
            Self::PseudoMarker => "pseudo-marker",
            Self::PseudoBefore => "pseudo-before",
            Self::PseudoAfter => "pseudo-after",
        }
    }
}

/// Why a box with no DOM source was introduced by box construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutAnonymousReason {
    MixedFlowInlineRun,
    InlineSplitContinuation,
    FlexTextRun,
    GridTextRun,
    MissingTableParent,
    MissingTableRowGroup,
    MissingTableRow,
    MissingTableCell,
    FormControlContent,
    TextFieldEditor,
    TextFieldPlaceholder,
    TextAreaPlaceholder,
    ListboxContent,
    OptgroupLabel,
    ImageFallbackContent,
}

impl LayoutAnonymousReason {
    pub(crate) const fn debug_name(self) -> &'static str {
        match self {
            Self::MixedFlowInlineRun => "mixed-flow-inline-run",
            Self::InlineSplitContinuation => "inline-split-continuation",
            Self::FlexTextRun => "flex-text-run",
            Self::GridTextRun => "grid-text-run",
            Self::MissingTableParent => "missing-table-parent",
            Self::MissingTableRowGroup => "missing-table-row-group",
            Self::MissingTableRow => "missing-table-row",
            Self::MissingTableCell => "missing-table-cell",
            Self::FormControlContent
            | Self::TextFieldEditor
            | Self::TextFieldPlaceholder
            | Self::TextAreaPlaceholder => "form-control-content",
            Self::ListboxContent => "listbox-content",
            Self::OptgroupLabel => "optgroup-label",
            Self::ImageFallbackContent => "image-fallback-content",
        }
    }
}

/// Stable indication that construction succeeded but a later numeric/paint phase is deferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutCapabilityDiagnostic {
    ListMarkerStyleFallback,
    TextProjectionDeferred,
    PositionedStaticPositionDeferred,
    IntrinsicSizingKeywordDeferred,
    GridTemplateModeDeferred,
    GeneratedContentUnsupported,
}

/// Hypothetical position contributed by an out-of-flow placeholder in one IFC.
///
/// Coordinates are relative to the formatting-context owner's border box.
/// Retained layout keeps the accepted position independently of paint data so
/// another candidate can use it when the IFC's final layout hits its cache.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineStaticPosition {
    pub(crate) owner: LayoutBoxId,
    pub(crate) point: Point<f32>,
}

impl LayoutCapabilityDiagnostic {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ListMarkerStyleFallback => "list-marker-style-fallback",
            Self::TextProjectionDeferred => "text-projection-deferred",
            Self::PositionedStaticPositionDeferred => "positioned-static-position-deferred",
            Self::IntrinsicSizingKeywordDeferred => "intrinsic-sizing-keyword-deferred",
            Self::GridTemplateModeDeferred => "grid-template-mode-deferred",
            Self::GeneratedContentUnsupported => "generated-content-unsupported",
        }
    }
}

/// One box in the pass-local CSS box tree.
#[derive(Debug)]
pub struct LayoutBox<N> {
    pub(crate) source: Option<N>,
    pub(crate) owner: Option<N>,
    pub(crate) pseudo: Option<LayoutPseudo>,
    pub(crate) source_label: String,
    pub(crate) owner_label: Option<String>,
    pub(crate) element_semantics: Option<LayoutElementSemantics>,
    pub(crate) anonymous_reason: Option<LayoutAnonymousReason>,
    pub(crate) capability_diagnostics: Vec<LayoutCapabilityDiagnostic>,
    pub(crate) kind: LayoutBoxKind,
    /// Parent in the source-backed LayoutObject hierarchy, before anonymous
    /// box normalization and block-in-inline promotion.
    ///
    /// Chromium keeps this ancestry on its LayoutObject tree while fragment
    /// construction handles block-in-inline placement. Moli's normalized
    /// `parent` tree is intentionally different, so containing-block and
    /// CSSOM ancestry retain their own first-class relation here.
    pub(crate) structural_parent: Option<LayoutBoxId>,
    /// Parent in the normalized formatting tree, including anonymous wrappers
    /// and block-in-inline promotion.
    pub(crate) parent: Option<LayoutBoxId>,
    pub(crate) children: Vec<LayoutBoxId>,
    /// Parent used by the numeric layout algorithm.
    ///
    /// This differs from `parent` for absolute/fixed boxes whose containing
    /// block is not their direct box-tree parent.
    pub(crate) layout_parent: Option<LayoutBoxId>,
    pub(crate) layout_children: Vec<LayoutBoxId>,
    /// CSS containing block selected from the construction tree.
    ///
    /// This can differ from `layout_parent` when an absolutely positioned box
    /// is contained by a flattened inline box. `layout_parent` remains a real
    /// numeric-tree node; this field retains the semantic containing block.
    pub(crate) positioned_containing_block: Option<LayoutBoxId>,
    /// Accepted absolute/fixed positioning area in the numeric owner's space.
    /// Taffy's input callback borrows the tree immutably while resolving it.
    pub(crate) positioning_area: Cell<Option<taffy::OofPositioningArea>>,
    pub(crate) style: ResolvedLayoutStyle,
    pub(crate) text: Option<Arc<str>>,
    pub(crate) text_selection: Option<crate::LayoutTextSelection>,
    /// Only formatting-context roots allocate the pass-local inline layout.
    pub(crate) inline_layout: Option<Box<InlineFormattingContext>>,
    /// Outermost IFC that consumes this box as a flattened or atomic item.
    pub(crate) inline_context_owner: Option<LayoutBoxId>,
    /// Text, `<br>`, and non-atomic inline boxes are laid out by their owner IFC
    /// and therefore do not enter Taffy's child traversal independently.
    pub(crate) inline_flattened: bool,
    /// `list-style-position: outside` marker laid out beside, rather than in,
    /// the list item's principal inline formatting context.
    pub(crate) outside_list_marker: bool,
    /// Pass-local natural sizing retained once at box construction.
    pub(crate) replaced_context: Option<ReplacedContext>,
    /// Pass-local images for non-live sources and shared fallback artwork.
    pub(crate) replaced_image: Option<Cow<'static, crate::LayoutImageResource>>,
    /// Suppresses ordinary per-box border paint for parts participating in a
    /// collapsed table. Their authored borders have already entered the table
    /// owner's conflict-resolution grid.
    pub(crate) collapsed_table_border_part: bool,
    pub(crate) inline_formatting_context: bool,
    /// One-based index into the owning world's compact numeric cache storage.
    cache_slot: Option<NonZeroU32>,
    pub(crate) table_measure_cache: Option<Box<crate::taffy_tree::CompleteMeasureCache>>,
    pub(crate) unrounded_layout: Layout,
    pub(crate) final_layout: Layout,
}

/// Layout-only containing block for a viewport.
///
/// Taffy sizes viewport-positioned boxes against these nodes. The root
/// element remains auto-height inside the initial containing block.
#[derive(Debug)]
pub(crate) struct ViewportLayoutState {
    pub(crate) children: Vec<LayoutBoxId>,
    pub(crate) style: Style<Atom>,
    pub(crate) cache: Cache,
    pub(crate) unrounded_layout: Layout,
}

/// CSS box whose overflow supplies the viewport scrolling mechanism.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewportDefiningBox {
    #[default]
    Root,
    Body(LayoutBoxId),
}

/// Independent style for the viewport scrolling mechanism.
///
/// Box construction copies overflow from the selected root/body box, while
/// scrollbar appearance continues to come from the root. The selected body's
/// authored style remains untouched; its exact box identity tells later
/// phases that those overflow properties have already transferred here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportScrollPolicy {
    pub(crate) defining_box: ViewportDefiningBox,
    pub(crate) effective_overflow: [LayoutOverflowMode; 2],
    scrollbar_width: LayoutScrollbarWidth,
    scrollbar_colors: Option<LayoutScrollbarColors>,
    embedder_allows_user_scroll: bool,
}

impl Default for ViewportScrollPolicy {
    fn default() -> Self {
        Self::new(
            ViewportDefiningBox::Root,
            [LayoutOverflowMode::Auto; 2],
            LayoutScrollbarWidth::Auto,
            None,
            false,
        )
    }
}

impl ViewportScrollPolicy {
    pub(crate) const fn disables_user_scrolling(self) -> bool {
        !self.embedder_allows_user_scroll
    }

    pub(crate) const fn new(
        defining_box: ViewportDefiningBox,
        effective_overflow: [LayoutOverflowMode; 2],
        scrollbar_width: LayoutScrollbarWidth,
        scrollbar_colors: Option<LayoutScrollbarColors>,
        user_scrolling_disabled: bool,
    ) -> Self {
        Self {
            defining_box,
            effective_overflow,
            scrollbar_width,
            scrollbar_colors,
            embedder_allows_user_scroll: !user_scrolling_disabled,
        }
    }

    pub(crate) const fn defining_body(self) -> Option<LayoutBoxId> {
        match self.defining_box {
            ViewportDefiningBox::Root => None,
            ViewportDefiningBox::Body(body) => Some(body),
        }
    }

    pub(crate) const fn overflow_mode(self, axis: LayoutScrollbarAxis) -> LayoutOverflowMode {
        match axis {
            LayoutScrollbarAxis::Horizontal => self.effective_overflow[0],
            LayoutScrollbarAxis::Vertical => self.effective_overflow[1],
        }
    }

    pub(crate) fn establishes_scroll_container(self) -> bool {
        self.effective_overflow
            .into_iter()
            .any(LayoutOverflowMode::creates_scroll_container)
    }

    pub(crate) fn allows_user_scroll(self, axis: LayoutScrollbarAxis) -> bool {
        self.embedder_allows_user_scroll && self.overflow_mode(axis).allows_user_scroll()
    }

    pub(crate) fn clips_overflow(self) -> bool {
        self.effective_overflow
            .into_iter()
            .any(|mode| mode != LayoutOverflowMode::Visible)
    }

    pub(crate) fn has_scrollbar(self, axis: LayoutScrollbarAxis, overflowing: bool) -> bool {
        self.scrollbar_control_thickness() > 0.0
            && self.overflow_mode(axis).shows_scrollbar(overflowing)
    }

    pub(crate) const fn scrollbar_control_thickness(self) -> f32 {
        if self.embedder_allows_user_scroll {
            self.scrollbar_width.thickness()
        } else {
            0.0
        }
    }

    pub(crate) const fn scrollbar_colors(self) -> Option<LayoutScrollbarColors> {
        self.scrollbar_colors
    }
}

impl Default for ViewportLayoutState {
    fn default() -> Self {
        Self {
            children: Vec::new(),
            style: Style::default(),
            cache: Cache::new(),
            unrounded_layout: Layout::with_order(0),
        }
    }
}

impl<N> LayoutBox<N> {
    /// Plain text has one fixed set of paint events per paragraph. Mixed
    /// content may instead interleave glyphs with inline or atomic boxes.
    pub(crate) fn has_stable_inline_order(&self) -> bool {
        !self.inline_formatting_context
            || self
                .inline_layout
                .as_ref()
                .is_some_and(|context| context.objects.is_empty())
    }

    pub(crate) fn is_block_in_flow(&self) -> bool {
        !self.style.is_out_of_flow()
            && !self.kind.is_text()
            && !self.style.display().is_inline_level()
    }

    pub(crate) fn size_query_axes(&self) -> Option<Size<bool>> {
        // Explicit containment does not make a box a query container.
        self.size_axes(Contain::NONE)
    }

    pub(crate) fn size_containment_axes(&self) -> Option<Size<bool>> {
        use style::computed_values::content_visibility::T as ContentVisibility;

        let computed = self.style.stylo_computed_values()?;
        let contain = if computed.clone_content_visibility() == ContentVisibility::Hidden {
            Contain::SIZE
        } else {
            computed.clone_contain()
        };
        self.size_axes(contain)
    }

    fn size_axes(&self, contain: Contain) -> Option<Size<bool>> {
        use style::values::specified::box_::ContainerType;

        let computed = self.style.stylo_computed_values()?;
        let container_type = computed.clone_container_type();
        if self.source.is_none()
            || !(container_type.is_size_container_type() || contain.contains(Contain::INLINE_SIZE))
            || self.inline_flattened
            || self.kind.is_internal_table_box()
            || matches!(
                self.kind,
                LayoutBoxKind::TableWrapper | LayoutBoxKind::InlineTableWrapper
            )
        {
            return None;
        }
        let both_axes =
            container_type.contains(ContainerType::SIZE) || contain.contains(Contain::SIZE);
        let horizontal = computed.writing_mode.is_horizontal();
        Some(Size {
            width: both_axes || horizontal,
            height: both_axes || !horizontal,
        })
    }

    pub fn kind(&self) -> LayoutBoxKind {
        self.kind
    }

    pub(crate) fn prepare_element_overflow(&mut self) {
        let overflow = self.style.overflow_modes();
        let used_overflow = if self.element_semantics.as_ref().is_some_and(|element| {
            element.category == LayoutElementCategory::FormControl(LayoutFormControlKind::Select)
                && !element.is_select_listbox()
        }) {
            // A collapsed select clips its label and presents options in a popup.
            [LayoutOverflowMode::Clip; 2]
        } else if crate::table::is_table_structural(self.kind)
            || (self.kind.is_table_wrapper()
                && overflow != [LayoutOverflowMode::Hidden; 2]
                && overflow
                    .into_iter()
                    .any(LayoutOverflowMode::creates_scroll_container))
        {
            // Table tracks ignore overflow. Wrappers convert auto and scroll
            // to visible, including a mixed hidden/visible pair as in Blink.
            [LayoutOverflowMode::Visible; 2]
        } else {
            overflow
        };
        self.style.prepare_element_overflow(used_overflow);
    }

    pub fn source(&self) -> Option<N>
    where
        N: Copy,
    {
        self.source
    }

    pub fn owner(&self) -> Option<N>
    where
        N: Copy,
    {
        self.owner
    }

    pub fn pseudo(&self) -> Option<LayoutPseudo> {
        self.pseudo
    }

    pub fn element_semantics(&self) -> Option<&LayoutElementSemantics> {
        self.element_semantics.as_ref()
    }

    pub fn anonymous_reason(&self) -> Option<LayoutAnonymousReason> {
        self.anonymous_reason
    }

    pub fn capability_diagnostics(&self) -> &[LayoutCapabilityDiagnostic] {
        &self.capability_diagnostics
    }

    pub fn source_label(&self) -> &str {
        &self.source_label
    }

    pub fn children(&self) -> &[LayoutBoxId] {
        &self.children
    }

    /// Returns the parent in the source-backed LayoutObject hierarchy.
    pub fn structural_parent(&self) -> Option<LayoutBoxId> {
        self.structural_parent
    }

    pub fn style(&self) -> &ResolvedLayoutStyle {
        &self.style
    }

    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub fn establishes_inline_formatting_context(&self) -> bool {
        self.inline_formatting_context
    }

    pub fn final_layout(&self) -> Layout {
        self.final_layout
    }

    pub(crate) fn is_replaced(&self) -> bool {
        self.element_semantics
            .as_ref()
            .is_some_and(LayoutElementSemantics::is_replaced)
    }

    pub(crate) fn is_select_listbox(&self) -> bool {
        self.element_semantics
            .as_ref()
            .is_some_and(LayoutElementSemantics::is_select_listbox)
    }

    pub(crate) fn is_text_field_content(&self) -> bool {
        matches!(
            self.anonymous_reason,
            Some(
                LayoutAnonymousReason::TextFieldEditor
                    | LayoutAnonymousReason::TextFieldPlaceholder
            )
        )
    }

    pub(crate) fn is_vertical_text_field_content(&self) -> bool {
        self.is_text_field_content() && !self.style.uses_horizontal_writing_mode()
    }

    pub(crate) fn is_form_control_content(&self) -> bool {
        self.is_text_field_content()
            || matches!(
                self.anonymous_reason,
                Some(
                    LayoutAnonymousReason::FormControlContent
                        | LayoutAnonymousReason::TextAreaPlaceholder
                )
            )
    }

    pub(crate) fn is_text_area(&self) -> bool {
        self.element_semantics
            .as_ref()
            .is_some_and(LayoutElementSemantics::is_text_area)
    }

    /// Resolve the used ratio at the layout-node boundary, after both authored
    /// style and natural replaced-element sizing are available.
    pub(crate) fn resolved_aspect_ratio(&self) -> Option<taffy::ResolvedAspectRatio> {
        if self.kind.is_internal_table_box() {
            return None;
        }
        let natural_ratio = self
            .replaced_context
            .and_then(|context| context.inherent_ratio());
        self.style.resolved_aspect_ratio(natural_ratio)
    }
}

/// Owned working box tree and its layout inputs and results.
#[derive(Debug)]
pub struct LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) boxes: LayoutBoxes<N>,
    /// Numeric caches, created only for boxes with actual stores.
    /// Flattened text boxes need no empty Taffy measurement arrays.
    pub(crate) box_caches: Vec<Cache>,
    vacant_caches: Vec<NonZeroU32>,
    /// Winning collapsed-table edges, computed and consumed in this pass.
    /// Empty slots are not embedded in boxes that do not own a table.
    pub(crate) collapsed_table_borders: HashMap<LayoutBoxId, crate::table::CollapsedTableBorders>,
    /// Row and column structure shares the lifetime of the numeric topology.
    pub(crate) table_structures: HashMap<LayoutBoxId, std::sync::Arc<crate::table::TableStructure>>,
    /// Resolved tracks for CSSOM and physical track bounds for overflow.
    /// Outputs outside a relayout boundary survive a scoped publication.
    pub(crate) grid_layout_outputs: HashMap<LayoutBoxId, GridLayoutOutput>,
    /// Native track positions and names read by Taffy's out-of-flow pass.
    pub(crate) native_grid_details: HashMap<LayoutBoxId, DetailedLayoutInfo<Atom>>,
    pub(crate) source_mapping: HashMap<N, LayoutBoxId>,
    /// Rendered top-layer boxes in opening order, retained for style-only projections.
    pub(crate) top_layer: Vec<LayoutBoxId>,
    /// Numeric links can survive a change to stacking context or z-order.
    pub(crate) changed_paint_order: bool,
    /// All boxes have stable, in-flow source ownership. A style refresh
    /// must still check each edited path. Full and scoped edits reset this.
    pub(crate) can_refresh_block_paths: bool,
    pub(crate) image_box_changes: crate::ImageBoxChanges<N>,
    /// Password shadows share their mask offsets between selection and projection.
    pub(crate) password_offsets: HashMap<N, crate::form::PasswordOffsetMap>,
    /// Ordered contributions used by scrolling and print-link queries.
    pub(crate) display_contents_mapping: HashMap<N, Vec<LayoutBoxId>>,
    pub(crate) root: LayoutBoxId,
    /// The root is the document element only for a complete document source.
    /// Subtree and synthetic sources still use the same internal root slot.
    pub(crate) root_is_document_element: bool,
    pub(crate) unboxed_root_uses_dark_scheme: bool,
    pub(crate) quirks_mode: style::context::QuirksMode,
    pub(crate) environment: crate::LayoutEnvironment,
    pub(crate) viewport_scroll_policy: ViewportScrollPolicy,
    pub(crate) viewport_layout: ViewportLayoutState,
    pub(crate) numeric_tree: Option<crate::taffy_tree::NumericTree>,
    /// Accepted local results can outlive a rebuild of numeric relationships.
    pub(crate) layout_results: Option<Box<crate::overflow::LayoutResults>>,
    /// Accepted geometry produced by IFCs for out-of-flow consumers.
    pub(crate) inline_static_positions: HashMap<LayoutBoxId, InlineStaticPosition>,
    pub(crate) inline_containing_edges:
        HashMap<LayoutBoxId, crate::taffy_tree::InlineContainingEdges>,
    pub(crate) relayout_boundaries:
        Option<Box<crate::taffy_tree::relayout_scope::BoundarySnapshots<N>>>,
    pub(crate) fixed_viewport_layout: Option<Box<ViewportLayoutState>>,
    pub(crate) css_image_references: Vec<LayoutCssImageReference<N>>,
    pub(crate) inline_numeric_reuse: Option<Box<crate::inline::InlineNumericReuse>>,
    pub(crate) retained_inline_fonts: Option<Box<crate::text::LayoutFontInputs>>,
    pub(crate) frame_owners: viewports::FrameOwners,
    pub(crate) svg_roots: viewports::SvgRoots,
    pub(crate) inline_svg_layouts: RefCell<InlineSvgLayouts<N>>,
    /// Full numeric measurement retains baselines without publishing layouts.
    pub(crate) measure_baselines: bool,
    /// Complete results within the current measurement, separate from the
    /// compact size and published layout caches.
    pub(crate) complete_measurements:
        Option<HashMap<LayoutBoxId, crate::taffy_tree::CompleteMeasureCache>>,
    #[cfg(test)]
    pub(crate) uncached_layout_calls: usize,
    #[cfg(test)]
    pub(crate) rounded_boxes: Vec<LayoutBoxId>,
    numeric_layout_tracking: bool,
    numeric_layout_touched: Vec<LayoutBoxId>,
    numeric_layout_touched_marks: Vec<u8>,
    retained_cache_reads: Option<Box<RetainedCacheReads>>,
}

/// A SVG formatting context belongs to the CSS box that measured its viewport.
#[derive(Debug)]
pub(crate) struct InlineSvgLayout<N: Copy + Debug + Eq + Hash> {
    pub(crate) size: crate::LayoutSize,
    pub(crate) input: Option<Arc<crate::SvgLayoutResult<N>>>,
    pub(crate) image: Option<Option<crate::LayoutImageResource>>,
    pub(crate) invalidation: InlineSvgInvalidation<N>,
    embedded: Option<Box<SvgEmbeddedLayoutWorlds<N>>>,
}

pub(crate) struct SvgEmbeddedLayoutWorlds<N: Copy + Debug + Eq + Hash>(
    HashMap<N, (crate::LayoutSize, Box<crate::RetainedLayoutWorld<N>>)>,
);

impl<N: Copy + Debug + Eq + Hash> Debug for SvgEmbeddedLayoutWorlds<N> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_map()
            .entries(self.0.iter().map(|(node, (size, _))| (node, size)))
            .finish()
    }
}

/// Working CSS layouts for the foreignObject nodes of one SVG formatting context.
/// The immutable SVG publication only holds their geometry and paint output.
pub struct SvgEmbeddedLayoutPass<'a, N: Copy + Debug + Eq + Hash> {
    worlds: &'a mut Option<Box<SvgEmbeddedLayoutWorlds<N>>>,
    changes: Option<&'a [crate::LayoutSourceChange<N>]>,
}

impl<'a, N: Copy + Debug + Eq + Hash> SvgEmbeddedLayoutPass<'a, N> {
    pub fn changes(&self) -> Option<&'a [crate::LayoutSourceChange<N>]> {
        self.changes
    }

    pub fn take(
        &mut self,
        node: N,
        size: crate::LayoutSize,
    ) -> Option<Box<crate::RetainedLayoutWorld<N>>> {
        let (previous_size, world) = self.worlds.as_mut()?.0.remove(&node)?;
        (previous_size == size).then_some(world)
    }

    pub fn retain(
        &mut self,
        node: N,
        size: crate::LayoutSize,
        world: Box<crate::RetainedLayoutWorld<N>>,
    ) {
        self.worlds
            .get_or_insert_with(|| Box::new(SvgEmbeddedLayoutWorlds(HashMap::new())))
            .0
            .insert(node, (size, world));
    }
}

impl<N: Copy + Debug + Eq + Hash> InlineSvgLayout<N> {
    pub(crate) fn new(size: crate::LayoutSize) -> Self {
        Self {
            size,
            input: None,
            image: None,
            invalidation: Default::default(),
            embedded: None,
        }
    }

    fn invalidate_nodes(
        &mut self,
        changes: Arc<[crate::LayoutSourceChange<N>]>,
        references: Vec<N>,
    ) {
        self.image = None;
        // An offscreen viewport may receive more than one batch before
        // the next paint or geometry query consumes its pending changes.
        self.invalidation = match &self.invalidation {
            InlineSvgInvalidation::Clean => InlineSvgInvalidation::ChangedNodes {
                changes,
                references,
            },
            InlineSvgInvalidation::ChangedNodes {
                changes: pending,
                references: old_refs,
            } => {
                let mut seen = HashSet::new();
                let changes = pending
                    .iter()
                    .chain(changes.iter())
                    .copied()
                    .filter(|change| seen.insert(*change))
                    .collect();
                let references = old_refs.iter().copied().chain(references).collect();
                InlineSvgInvalidation::ChangedNodes {
                    changes,
                    references,
                }
            }
            InlineSvgInvalidation::Rebuild => InlineSvgInvalidation::Rebuild,
        };
    }

    pub(crate) fn resolve(
        &mut self,
        retain_world: bool,
        solve: impl FnOnce(
            crate::InlineSvgSolveOptions<'_, N>,
        ) -> Option<Arc<crate::SvgLayoutResult<N>>>,
    ) -> Option<Arc<crate::SvgLayoutResult<N>>> {
        let invalidation = std::mem::take(&mut self.invalidation);
        let (reuse, changes) = match &invalidation {
            InlineSvgInvalidation::Clean if self.input.is_some() => return self.input.clone(),
            InlineSvgInvalidation::Clean => (None, None),
            InlineSvgInvalidation::Rebuild => {
                self.embedded = None;
                (None, None)
            }
            InlineSvgInvalidation::ChangedNodes {
                changes,
                references,
            } => {
                let reuse = self.input.as_deref().map(|previous| crate::InlineSvgReuse {
                    previous,
                    changes,
                    reference_changes: references,
                });
                (reuse, Some(changes.as_ref()))
            }
        };
        let embedded = retain_world.then_some(SvgEmbeddedLayoutPass {
            worlds: &mut self.embedded,
            changes,
        });
        self.input = solve(crate::InlineSvgSolveOptions { reuse, embedded });
        if let Some(worlds) = &mut self.embedded {
            let active: HashSet<_> = self
                .input
                .iter()
                .flat_map(|input| {
                    input
                        .embedded
                        .iter()
                        .map(|layout| input.elements[layout.element_index])
                })
                .collect();
            worlds.0.retain(|node, _| active.contains(node));
            if worlds.0.is_empty() {
                self.embedded = None;
            }
        }
        self.image = None;
        self.input.clone()
    }
}

#[derive(Debug, Default)]
pub(crate) enum InlineSvgInvalidation<N> {
    #[default]
    Clean,
    Rebuild,
    ChangedNodes {
        changes: Arc<[crate::LayoutSourceChange<N>]>,
        references: Vec<N>,
    },
}

#[derive(Debug)]
pub(crate) struct InlineSvgLayouts<N: Copy + Debug + Eq + Hash> {
    layouts: HashMap<LayoutBoxId, InlineSvgLayout<N>>,
    // Paint and geometry queries can populate the working cache between
    // publications. Only those entries need checking against the next tree.
    unpaired: HashSet<LayoutBoxId>,
    references: Option<Box<SvgReferenceIndex<N>>>,
}

impl<N: Copy + Debug + Eq + Hash> Default for InlineSvgLayouts<N> {
    fn default() -> Self {
        Self {
            layouts: HashMap::new(),
            unpaired: HashSet::new(),
            references: None,
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> InlineSvgLayouts<N> {
    pub(crate) fn update<R>(
        &mut self,
        id: LayoutBoxId,
        size: crate::LayoutSize,
        update: impl FnOnce(&mut InlineSvgLayout<N>) -> R,
    ) -> R {
        let layout = self.layouts.entry(id).or_insert_with(|| {
            self.unpaired.insert(id);
            InlineSvgLayout::new(size)
        });
        debug_assert_eq!(size, layout.size);
        let before = layout.input.clone();
        let value = update(layout);
        if before.as_deref().map(std::ptr::from_ref)
            != layout.input.as_deref().map(std::ptr::from_ref)
        {
            self.unpaired.insert(id);
            if layout.input.as_ref().is_some_and(|result| {
                !result.reference_dependencies.is_empty() || !result.embedded.is_empty()
            }) {
                self.references.get_or_insert_with(Default::default);
            }
            if let Some(index) = &mut self.references {
                index.replace(id, before.as_deref(), layout.input.as_deref());
            }
        }
        value
    }

    pub(crate) fn contains(&self, id: LayoutBoxId) -> bool {
        self.layouts.contains_key(&id)
    }

    pub(crate) fn mark_published(&mut self, id: LayoutBoxId) {
        self.unpaired.remove(&id);
    }

    pub(crate) fn prune_unpaired(&mut self, mut paired: impl FnMut(LayoutBoxId) -> bool) {
        for id in std::mem::take(&mut self.unpaired) {
            if !paired(id) {
                self.remove(id);
            }
        }
    }

    /// Embedded CSS and references from other viewports require the layout
    /// pass to propagate changes beyond this SVG's own rendering.
    pub(crate) fn can_refresh(&self, id: LayoutBoxId, root: N) -> bool {
        self.layouts
            .get(&id)
            .and_then(|layout| layout.input.as_ref())
            .is_none_or(|input| input.embedded.is_empty())
            && !self.has_consumers(root)
    }

    pub(crate) fn has_consumers(&self, root: N) -> bool {
        self.references
            .as_ref()
            .is_some_and(|index| index.has_consumers(root))
    }

    pub(crate) fn invalidate_nodes(
        &mut self,
        id: LayoutBoxId,
        changes: Arc<[crate::LayoutSourceChange<N>]>,
    ) {
        if let Some(layout) = self.layouts.get_mut(&id) {
            self.unpaired.insert(id);
            layout.invalidate_nodes(changes, Vec::new());
        }
    }

    pub(crate) fn remove(&mut self, id: LayoutBoxId) {
        self.unpaired.remove(&id);
        if let Some(layout) = self.layouts.remove(&id)
            && let Some(index) = &mut self.references
        {
            index.replace(id, layout.input.as_deref(), None);
        }
    }

    pub(crate) fn discard_resized(&mut self, id: LayoutBoxId, size: crate::LayoutSize) {
        if self
            .layouts
            .get(&id)
            .is_some_and(|layout| layout.size != size)
        {
            self.remove(id);
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn discard_paint(&mut self) {
        for layout in self.layouts.values_mut() {
            layout.image = None;
        }
    }
}

#[derive(Debug)]
struct RetainedCacheReads {
    pending_slots: Vec<bool>,
    final_hits: usize,
    #[cfg(test)]
    final_hit_owners: HashSet<LayoutBoxId>,
}

impl<N> LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) fn invalidate_inline_svg_layouts(
        &mut self,
        source: &impl crate::LayoutSource<NodeId = N>,
        changes: Option<&[crate::LayoutSourceChange<N>]>,
        inside: Option<&HashSet<LayoutBoxId>>,
    ) {
        let svg = self.inline_svg_layouts.get_mut();
        if svg.layouts.is_empty() {
            return;
        }
        let Some(changes) = changes else {
            self.svg_roots.rebind = true;
            svg.clear();
            return;
        };
        let changed: HashSet<_> = changes.iter().map(|change| change.node()).collect();
        if changed.is_empty() {
            return;
        }
        let ancestors = |node| {
            std::iter::successors(Some(node), |&node| source.flat_parent(node))
                .enumerate()
                .take_while(|(depth, _)| crate::error::check_layout_depth(*depth).is_ok())
                .map(|(_, node)| node)
        };
        let changed_branches: HashSet<_> = changed.iter().copied().flat_map(ancestors).collect();
        let mut dependents = svg.references.as_ref().map_or_else(HashMap::new, |index| {
            index.dirty_consumers(source, &changed, &changed_branches)
        });
        // A CSS leaf can affect its own scene and explicit consumers, but
        // cannot contain other CSS viewports. Structural edits still have to
        // check former scene membership, including detached descendants.
        let mut candidates = if let Some(inside) = inside {
            // The paired tree supplies both old and new scene owners. Inputs
            // solved by paint alone do not yet have a published owner index.
            let mut ids = inside.clone();
            ids.extend(svg.unpaired.iter().copied());
            Some(ids)
        } else {
            changed
                .iter()
                .map(|node| {
                    let id = *self.source_mapping.get(node)?;
                    self.boxes[id].children.is_empty().then_some(id)
                })
                .collect::<Option<HashSet<_>>>()
        };
        if let Some(ids) = &mut candidates {
            ids.extend(dependents.keys().copied());
        }
        let mut shared_changes = None;
        let mut invalidate = |id, layout: &mut InlineSvgLayout<N>| {
            let Some(root) = self
                .boxes
                .get(id)
                .and_then(|layout_box| layout_box.source())
            else {
                return;
            };
            if ancestors(root).any(|ancestor| changed.contains(&ancestor)) {
                layout.invalidation = InlineSvgInvalidation::Rebuild;
                layout.image = None;
            } else if dependents.contains_key(&id)
                || changed_branches.contains(&root)
                || layout
                    .input
                    .as_ref()
                    .is_some_and(|result| result.elements.iter().any(|node| changed.contains(node)))
            {
                layout.invalidate_nodes(
                    Arc::clone(shared_changes.get_or_insert_with(|| Arc::from(changes))),
                    dependents.remove(&id).unwrap_or_default(),
                );
            } else {
                return;
            }
            svg.unpaired.insert(id);
            self.svg_roots.changed.insert(id);
        };
        if let Some(ids) = candidates {
            for id in ids {
                if let Some(layout) = svg.layouts.get_mut(&id) {
                    invalidate(id, layout);
                }
            }
        } else {
            for (&id, layout) in &mut svg.layouts {
                invalidate(id, layout);
            }
        }
    }

    pub(crate) fn new(root: LayoutBox<N>, root_is_document_element: bool) -> Self {
        let mut boxes = LayoutBoxes::default();
        let root = boxes.insert(root);
        let mut world = Self {
            boxes,
            box_caches: Vec::new(),
            vacant_caches: Vec::new(),
            collapsed_table_borders: HashMap::new(),
            table_structures: HashMap::new(),
            grid_layout_outputs: HashMap::new(),
            native_grid_details: HashMap::new(),
            source_mapping: HashMap::new(),
            top_layer: Vec::new(),
            changed_paint_order: false,
            can_refresh_block_paths: false,
            image_box_changes: crate::ImageBoxChanges::new(true),
            password_offsets: HashMap::new(),
            display_contents_mapping: HashMap::new(),
            root,
            root_is_document_element,
            unboxed_root_uses_dark_scheme: false,
            quirks_mode: style::context::QuirksMode::NoQuirks,
            environment: crate::LayoutEnvironment::default(),
            viewport_scroll_policy: ViewportScrollPolicy::default(),
            viewport_layout: ViewportLayoutState::default(),
            numeric_tree: None,
            layout_results: None,
            inline_static_positions: HashMap::new(),
            inline_containing_edges: HashMap::new(),
            relayout_boundaries: None,
            fixed_viewport_layout: None,
            css_image_references: Vec::new(),
            inline_numeric_reuse: None,
            retained_inline_fonts: None,
            frame_owners: Default::default(),
            svg_roots: Default::default(),
            inline_svg_layouts: RefCell::default(),
            measure_baselines: false,
            complete_measurements: None,
            #[cfg(test)]
            uncached_layout_calls: 0,
            #[cfg(test)]
            rounded_boxes: Vec::new(),
            numeric_layout_tracking: false,
            numeric_layout_touched: Vec::new(),
            numeric_layout_touched_marks: vec![0],
            retained_cache_reads: None,
        };
        world.register_frame(root);
        world
    }

    pub(crate) fn clear_layout_caches(&mut self, id: LayoutBoxId) {
        if let Some(results) = &mut self.layout_results {
            results.invalidate(id);
        }
        self.invalidate_layout_output(id);
    }

    pub(crate) fn invalidate_layout_output(&mut self, id: LayoutBoxId) {
        if let Some(boundaries) = &mut self.relayout_boundaries {
            boundaries.remove(id);
        }
        self.clear_measurement_caches(id);
    }

    pub(crate) fn clear_measurement_caches(&mut self, id: LayoutBoxId) {
        self.note_retained_cache_access(id, false);
        let layout_box = &mut self.boxes[id];
        if let Some(slot) = layout_box.cache_slot {
            self.box_caches[(slot.get() - 1) as usize].clear();
        }
        if let Some(cache) = &mut layout_box.table_measure_cache {
            cache.clear();
        }
    }

    pub(crate) fn clear_all_layout_caches(&mut self) {
        if let Some(boundaries) = &mut self.relayout_boundaries {
            boundaries.clear();
        }
        self.retained_cache_reads = None;
        for cache in &mut self.box_caches {
            cache.clear();
        }
        for layout_box in self.boxes.values_mut() {
            if let Some(cache) = &mut layout_box.table_measure_cache {
                cache.clear();
            }
        }
        self.layout_results = None;
    }

    pub(crate) fn track_retained_cache_reads(&mut self) {
        self.retained_cache_reads = Some(Box::new(RetainedCacheReads {
            pending_slots: vec![true; self.box_caches.len()],
            final_hits: 0,
            #[cfg(test)]
            final_hit_owners: HashSet::new(),
        }));
    }

    pub(crate) fn note_retained_cache_access(&mut self, id: LayoutBoxId, hit: bool) {
        if let Some(reads) = &mut self.retained_cache_reads
            && let Some(slot) = self
                .boxes
                .get(id)
                .and_then(|layout_box| layout_box.cache_slot)
            && let Some(pending) = reads.pending_slots.get_mut((slot.get() - 1) as usize)
            && std::mem::take(pending)
        {
            reads.final_hits += usize::from(hit);
            #[cfg(test)]
            if hit {
                reads.final_hit_owners.insert(id);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn retained_final_layout_hit(&self, id: LayoutBoxId) -> bool {
        self.retained_cache_reads
            .as_ref()
            .is_some_and(|reads| reads.final_hit_owners.contains(&id))
    }

    pub(crate) fn finish_retained_cache_reads(&mut self) -> usize {
        self.retained_cache_reads
            .take()
            .map_or(0, |reads| reads.final_hits)
    }

    pub(crate) fn release_numeric_cache_storage(&mut self) {
        self.inline_numeric_reuse = None;
        self.numeric_tree = None;
        self.layout_results = None;
        self.inline_static_positions = HashMap::new();
        self.inline_containing_edges = HashMap::new();
        self.relayout_boundaries = None;
        self.retained_inline_fonts = None;
        self.box_caches = Vec::new();
        self.vacant_caches = Vec::new();
        for layout_box in self.boxes.values_mut() {
            layout_box.cache_slot = None;
        }
    }

    /// Release pass-local paint resources. A lightweight publication keeps the
    /// accepted lines it needs for repaint independently of the numeric cache.
    pub(crate) fn release_paint_storage(
        &mut self,
        retain_published_paint: bool,
        indexed: bool,
    ) -> bool {
        // A winning collapsed edge supplies both numeric half-widths and
        // painted segments. It belongs to the accepted table layout, even
        // when there is no screen paint consumer.
        let mut paint_inputs_survive = true;
        if self.layout_results.is_none() {
            paint_inputs_survive = self.collapsed_table_borders.is_empty();
            self.collapsed_table_borders = HashMap::new();
        }
        if let Some(numeric) = &mut self.inline_numeric_reuse {
            numeric.retain_owners(|id| {
                self.boxes[id]
                    .inline_layout
                    .as_ref()
                    .is_some_and(|context| context.laid_out.is_some())
            });
        }
        // Scoped layout depends on the accepted line and atomic placements,
        // both to reuse siblings and to compare the edited owner's old order.
        // The output index needs those placements even for geometry alone.
        let preserve_accepted_geometry = indexed
            || self
                .relayout_boundaries
                .as_ref()
                .is_some_and(|layouts| !layouts.is_empty());
        let retain_published_paint = retain_published_paint && paint_inputs_survive;
        if self.can_refresh_block_paths {
            // No inline contexts, table caches or pass-local images.
            return paint_inputs_survive;
        }
        for (id, layout_box) in self.boxes.keyed_mut() {
            let preserve_paint_lines = retain_published_paint
                && layout_box
                    .inline_layout
                    .as_deref()
                    .is_some_and(InlineFormattingContext::needs_line_layout_for_paint);
            if self.retained_inline_fonts.is_none() && !preserve_paint_lines {
                layout_box.inline_layout = None;
            } else if let Some(context) = &mut layout_box.inline_layout {
                let preserve_lines = preserve_paint_lines
                    || preserve_accepted_geometry
                    || self
                        .inline_numeric_reuse
                        .as_ref()
                        .is_some_and(|numeric| numeric.contains(id));
                context.prepare_for_retention(preserve_lines);
            }
            layout_box.table_measure_cache = None;
            if layout_box
                .replaced_image
                .take_if(|image| matches!(image, Cow::Owned(_)))
                .is_some()
            {
                paint_inputs_survive = false;
            }
        }
        paint_inputs_survive
    }

    pub(crate) fn replace_retained_leaf(&mut self, id: LayoutBoxId, source: N) {
        let last = self.boxes.id_at(self.boxes.len() - 1);
        // The builder's temporary leaf has never owned a published SVG.
        self.frame_owners.owners.remove(&last);
        let replacement = self.boxes.pop().expect("the new leaf was appended");
        self.numeric_layout_touched_marks.pop();
        self.replace_retained_box(id, replacement);
        self.source_mapping.insert(source, id);
    }

    pub(crate) fn replace_retained_box(&mut self, id: LayoutBoxId, mut replacement: LayoutBox<N>) {
        let previous_role = crate::stacking::role(self, id);
        let previous = &mut self.boxes[id];
        if previous.kind == replacement.kind
            && let Some(mut context) = previous.inline_layout.take()
            && previous.style.same_inline_preparation(&replacement.style)
        {
            // New sizing inputs invalidate measurements and line placement.
            // The shaped runs remain valid when the inline inputs match and
            // construction retains the children.
            context.prepare_for_retention(false);
            replacement.inline_layout = Some(context);
        }
        self.invalidate_retained_inline(id);
        self.clear_layout_caches(id);
        let is_document_element = self.is_document_element(id);
        let old = self.boxes.for_restyle(id, &replacement.style);
        replacement.structural_parent = old.structural_parent;
        replacement.parent = old.parent;
        replacement.cache_slot = old.cache_slot;
        replacement.children = std::mem::take(&mut old.children);
        replacement.inline_formatting_context = old.inline_formatting_context;
        if self.numeric_tree.is_some() {
            replacement.inline_context_owner = old.inline_context_owner;
            replacement.inline_flattened = old.inline_flattened;
            if crate::taffy_tree::same_numeric_box_role(old, &replacement, is_document_element) {
                // A restyle clears the solver cache, but the previous pair is
                // still the baseline for rounding. In particular a box can
                // move *to* (0, 0) while its children keep their cache hits.
                if self.layout_results.is_some() {
                    replacement.unrounded_layout = old.unrounded_layout;
                    replacement.final_layout = old.final_layout;
                }
                replacement.layout_parent = old.layout_parent;
                replacement.layout_children = std::mem::take(&mut old.layout_children);
                replacement.positioned_containing_block = old.positioned_containing_block;
            } else {
                crate::taffy_tree::NumericTree::invalidate(&mut self.numeric_tree);
            }
        }
        let kind = old.element_semantics().and_then(|s| s.replaced);
        if kind != replacement.element_semantics().and_then(|s| s.replaced)
            || old.source() != replacement.source()
        {
            self.retire_viewport(id);
        } else if kind == Some(crate::LayoutReplacedKind::Svg) {
            self.svg_viewport_changed(id);
        }
        self.boxes[id] = replacement;
        self.changed_paint_order |= previous_role != crate::stacking::role(self, id);
        self.register_frame(id);
    }

    /// Retained paragraphs borrow their identity from the current box graph.
    /// Retire their numeric keys before replacing styles with borrowed lengths.
    pub(crate) fn invalidate_retained_inline(&mut self, id: LayoutBoxId) {
        if let Some(numeric) = &mut self.inline_numeric_reuse {
            numeric.discard_owner(id);
        }
        self.boxes[id].inline_layout = None;
    }

    pub(crate) fn numeric_cache_index(&self, id: LayoutBoxId) -> Option<usize> {
        let slot = self.boxes.get(id)?.cache_slot?;
        Some((slot.get() - 1) as usize)
    }

    pub(crate) fn numeric_cache_mut(&mut self, id: LayoutBoxId) -> &mut Cache {
        let slot = if let Some(slot) = self.boxes[id].cache_slot {
            slot
        } else if let Some(slot) = self.vacant_caches.pop() {
            self.boxes[id].cache_slot = Some(slot);
            slot
        } else {
            if self.box_caches.is_empty() {
                // Bound the first allocation without scanning construction
                // boxes or reserving caches for boxes that may never store.
                self.box_caches.reserve_exact(self.boxes.len().min(4));
            }
            let slot = u32::try_from(self.box_caches.len())
                .ok()
                .and_then(|index| index.checked_add(1))
                .and_then(NonZeroU32::new)
                .expect("one layout pass exceeded the u32 cache limit");
            self.box_caches.push(Cache::new());
            self.boxes[id].cache_slot = Some(slot);
            slot
        };
        &mut self.box_caches[(slot.get() - 1) as usize]
    }

    pub fn root(&self) -> LayoutBoxId {
        self.root
    }

    pub(crate) fn is_viewport_defining_body(&self, id: LayoutBoxId) -> bool {
        self.viewport_scroll_policy.defining_body() == Some(id)
    }

    pub(crate) fn establishes_scroll_container(&self, id: LayoutBoxId) -> bool {
        if id == self.root {
            return self.viewport_scroll_policy.establishes_scroll_container();
        }
        let layout_box = &self.boxes[id];
        // Non-atomic inlines, replaced content, and table structure have no
        // independent scrollport. Image inputs retain their form-control box role.
        !self.is_viewport_defining_body(id)
            && layout_box.is_css_box()
            && layout_box.kind != LayoutBoxKind::Replaced
            && !crate::table::is_table_structural(layout_box.kind)
            && !layout_box
                .element_semantics()
                .is_some_and(LayoutElementSemantics::is_image_input)
            && layout_box
                .style
                .overflow_modes()
                .into_iter()
                .any(LayoutOverflowMode::creates_scroll_container)
    }

    pub(crate) fn inline_content_origin(&self, id: LayoutBoxId) -> LayoutPoint {
        let layout_box = &self.boxes[id];
        let layout = layout_box.final_layout;
        LayoutPoint::new(
            layout.border.left + layout.padding.left,
            layout.border.top + layout.padding.top,
        )
    }

    pub(crate) fn output_id(&self, id: LayoutBoxId) -> crate::LayoutOutputBoxId {
        crate::LayoutOutputBoxId::from_index(self.boxes.index_of(id))
    }

    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    pub fn box_by_id(&self, id: LayoutBoxId) -> Option<&LayoutBox<N>> {
        self.boxes.get(id)
    }

    pub fn source_box(&self, source: N) -> Option<LayoutBoxId> {
        self.source_mapping.get(&source).copied()
    }

    /// A transparent source contributes the boxes of its children directly.
    pub(crate) fn source_boxes(&self, source: N) -> &[LayoutBoxId] {
        match self.source_mapping.get(&source) {
            Some(id) => std::slice::from_ref(id),
            None => self
                .display_contents_mapping
                .get(&source)
                .map_or(&[], Vec::as_slice),
        }
    }

    pub(crate) fn box_by_id_mut(&mut self, id: LayoutBoxId) -> Option<&mut LayoutBox<N>> {
        self.boxes.get_mut(id)
    }

    pub(crate) fn viewport_taffy_node(&self) -> taffy::NodeId {
        taffy::NodeId::from(0u64)
    }

    pub(crate) fn fixed_viewport_taffy_node(&self) -> taffy::NodeId {
        taffy::NodeId::from(1u64)
    }

    pub(crate) fn viewport_layout_for_node(
        &self,
        node: taffy::NodeId,
    ) -> Option<&ViewportLayoutState> {
        match u64::from(node) {
            0 => Some(&self.viewport_layout),
            1 => self.fixed_viewport_layout.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn viewport_layout_for_node_mut(
        &mut self,
        node: taffy::NodeId,
    ) -> Option<&mut ViewportLayoutState> {
        match u64::from(node) {
            0 => Some(&mut self.viewport_layout),
            1 => self.fixed_viewport_layout.as_deref_mut(),
            _ => None,
        }
    }

    pub(crate) fn is_viewport_taffy_node(&self, node: taffy::NodeId) -> bool {
        self.viewport_layout_for_node(node).is_some()
    }

    /// Resolves every numeric layout origin in one preorder forest traversal.
    ///
    /// Calling the former single-box helper for every output box repeatedly
    /// walked shared ancestor chains and became quadratic for a deep document.
    /// The intrusive child links below avoid one allocation per parent in a
    /// deeply nested tree while still covering detached numeric roots.
    pub(crate) fn global_layout_origins(&self) -> Vec<LayoutPoint> {
        let count = self.boxes.len();
        let mut first_child = vec![None; count];
        let mut next_sibling = vec![None; count];
        let mut stack = Vec::new();
        for (index, layout_box) in self.boxes.values().enumerate().rev() {
            let id = LayoutOutputBoxId::from_index(index);
            if let Some(parent) = layout_box.layout_parent {
                let parent_index = self.boxes.index_of(parent);
                assert!(
                    parent_index < count,
                    "numeric layout parent must belong to this world"
                );
                next_sibling[index] = first_child[parent_index];
                first_child[parent_index] = Some(id);
            } else {
                stack.push((id, LayoutPoint::ZERO));
            }
        }

        let mut origins = vec![LayoutPoint::ZERO; count];
        let mut visited = vec![false; count];
        let mut resolved = 0usize;
        while let Some((id, parent_origin)) = stack.pop() {
            let index = id.index();
            assert!(
                !visited[index],
                "numeric layout parents must form an acyclic forest"
            );
            visited[index] = true;
            resolved = resolved.saturating_add(1);
            let location = self.boxes[index].final_layout.location;
            let origin =
                LayoutPoint::new(parent_origin.x + location.x, parent_origin.y + location.y);
            origins[index] = origin;

            let mut child = first_child[index];
            while let Some(child_id) = child {
                stack.push((child_id, origin));
                child = next_sibling[child_id.index()];
            }
        }
        assert_eq!(
            resolved, count,
            "numeric layout parents must form an acyclic forest"
        );
        origins
    }

    pub(crate) fn begin_numeric_layout_tracking(&mut self) {
        assert!(
            !self.numeric_layout_tracking,
            "numeric layout tracking cannot be nested"
        );
        assert!(self.numeric_layout_touched.is_empty());
        self.numeric_layout_touched_marks
            .resize(self.boxes.len(), 0);
        self.numeric_layout_tracking = true;
    }

    pub(crate) fn record_numeric_layout_touch(&mut self, id: LayoutBoxId, reason: NumericWrite) {
        if !self.numeric_layout_tracking {
            return;
        }
        // Membership cannot change inside a solver trial. Keep the complete
        // generational key in the queue and reuse the dense byte for reasons.
        let mark = &mut self.numeric_layout_touched_marks[self.boxes.index_of(id)];
        if *mark == 0 {
            self.numeric_layout_touched.push(id);
        }
        *mark |= reason as u8;
    }

    pub(crate) fn rounding_candidates(&self) -> Option<impl Iterator<Item = LayoutBoxId> + '_> {
        let touched = &self.numeric_layout_touched;
        // Dense writes are cheaper to walk directly in tree order.
        (self.numeric_layout_tracking && touched.len() * 2 < self.len()).then(|| {
            touched.iter().copied().filter(|&id| {
                self.numeric_layout_touched_marks[self.boxes.index_of(id)] & NumericWrite::GEOMETRY
                    != 0
            })
        })
    }

    pub(crate) fn numeric_origin_changed(&self, id: LayoutBoxId) -> bool {
        self.numeric_layout_touched_marks[self.boxes.index_of(id)] & NumericWrite::Moved as u8 != 0
    }

    pub(crate) fn finish_numeric_layout_tracking(&mut self) -> Vec<LayoutBoxId> {
        assert!(
            self.numeric_layout_tracking,
            "numeric layout tracking must be active"
        );
        self.numeric_layout_tracking = false;
        let touched = std::mem::take(&mut self.numeric_layout_touched);
        let profile = moli_trace::cpu_profile_enabled();
        let (mut unrounded, mut final_writes, mut cache_only) = (0usize, 0usize, 0usize);
        for &id in &touched {
            let flags =
                std::mem::take(&mut self.numeric_layout_touched_marks[self.boxes.index_of(id)]);
            if profile {
                unrounded += usize::from(flags & NumericWrite::GEOMETRY != 0);
                final_writes += usize::from(flags & NumericWrite::Final as u8 != 0);
                cache_only += usize::from(flags == NumericWrite::Cache as u8);
            }
        }
        if profile {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_numeric_writes",
                candidates = touched.len(), unrounded, final_writes, cache_only);
        }
        touched
    }

    pub(crate) fn allocate(&mut self, layout_box: LayoutBox<N>) -> LayoutBoxId {
        let id = self.boxes.insert(layout_box);
        self.register_frame(id);
        self.numeric_layout_touched_marks.push(0);
        id
    }

    pub(crate) fn map_source(&mut self, source: N, id: LayoutBoxId) {
        self.source_mapping.entry(source).or_insert(id);
    }

    pub(crate) fn boxes_in_tree_order(
        &self,
    ) -> impl Iterator<Item = (LayoutBoxId, &LayoutBox<N>, usize)> + '_ {
        self.boxes_in_subtree_order(&self.root)
    }

    pub(crate) fn boxes_in_subtree_order<'a>(
        &'a self,
        root: &'a LayoutBoxId,
    ) -> impl Iterator<Item = (LayoutBoxId, &'a LayoutBox<N>, usize)> + 'a {
        // Keep one iterator per level so a wide container doesn't copy all
        // of its children into a temporary stack.
        let mut levels = vec![std::slice::from_ref(root).iter()];
        std::iter::from_fn(move || {
            loop {
                let depth = levels.len();
                let Some(&id) = levels.last_mut()?.next() else {
                    levels.pop();
                    continue;
                };
                let layout_box = &self.boxes[id];
                if !layout_box.children.is_empty() {
                    levels.push(layout_box.children.iter());
                }
                return Some((id, layout_box, depth));
            }
        })
    }

    /// A closed construction edit already knows every retired owner.
    pub(crate) fn retire_scoped_box(&mut self, id: LayoutBoxId) {
        if let Some(results) = &mut self.layout_results {
            results.retire(id);
        }
        if let Some(boundaries) = &mut self.relayout_boundaries {
            boundaries.remove(id);
        }
        if let Some(numeric) = &mut self.inline_numeric_reuse {
            numeric.discard_owner(id);
        }
        self.inline_static_positions.remove(&id);
        self.inline_containing_edges.remove(&id);
        self.grid_layout_outputs.remove(&id);
        self.retire_viewport(id);
        let item = self.boxes.remove(id);
        // Normalization can discard a freshly mapped box, e.g. whitespace
        // between flex items. Keep any replacement for the same source.
        if let Some(source) = item.source
            && self.source_mapping.get(&source) == Some(&id)
        {
            self.source_mapping.remove(&source);
        }
        if let Some(slot) = item.cache_slot {
            self.box_caches[(slot.get() - 1) as usize].clear();
            self.vacant_caches.push(slot);
        }
        self.numeric_layout_touched_marks.pop();
    }

    /// Retires unreachable boxes and keeps the stable handles of survivors.
    /// Dense positions may change. Local results retire with their owners.
    pub(crate) fn retain_reachable(&mut self, live: &slotmap::SecondaryMap<LayoutBoxId, ()>) {
        let previous_len = self.boxes.len();
        if live.len() == previous_len {
            return;
        }
        let started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
        self.numeric_tree = None;
        self.source_mapping.retain(|_, id| live.contains_key(*id));
        self.frame_owners.owners.retain(|&id| live.contains_key(id));
        self.frame_owners.published = None;
        self.svg_roots.changed.retain(|&id| live.contains_key(id));
        self.boxes.retain(|id, item| {
            if live.contains_key(id) {
                return true;
            }
            if let Some(results) = &mut self.layout_results {
                results.retire(id);
            }
            if item.element_semantics().and_then(|s| s.replaced)
                == Some(crate::LayoutReplacedKind::Svg)
            {
                self.svg_roots.rebind = true;
                self.inline_svg_layouts.get_mut().remove(id);
            }
            // A rebuilt principal can already have a different live ID.
            if let Some(node) = item.source
                && let Some(element) = item.element_semantics()
                && !self.source_mapping.contains_key(&node)
            {
                if element.is_html_element("img") {
                    self.image_box_changes.detached.push(node);
                } else if element.replaced == Some(crate::LayoutReplacedKind::Svg) {
                    self.image_box_changes.removed_svg_viewport = true;
                }
            }
            false
        });
        self.inline_static_positions
            .retain(|id, position| live.contains_key(*id) && live.contains_key(position.owner));
        self.inline_containing_edges
            .retain(|id, _| live.contains_key(*id));
        assert_eq!(self.boxes.len(), live.len());
        if let Some(layouts) = self.relayout_boundaries.as_mut() {
            layouts.retain(|id| live.contains_key(id));
        }
        for layout_box in self.boxes.values_mut() {
            layout_box.structural_parent = layout_box
                .structural_parent
                .filter(|id| live.contains_key(*id));
            layout_box.parent = layout_box.parent.filter(|id| live.contains_key(*id));
            layout_box.children.retain(|id| live.contains_key(*id));
            if layout_box
                .inline_layout
                .as_ref()
                .is_some_and(|context| !context.references_only(|id| live.contains_key(id)))
            {
                layout_box.inline_layout = None;
            }
        }
        if let Some(numeric) = &mut self.inline_numeric_reuse {
            numeric.retain_owners(|id| {
                self.boxes
                    .get(id)
                    .is_some_and(|b| b.inline_layout.is_some())
            });
        }
        self.display_contents_mapping.retain(|_, ids| {
            ids.retain(|id| live.contains_key(*id));
            !ids.is_empty()
        });
        self.compact_cache_slots();
        self.numeric_layout_touched_marks.clear();
        self.numeric_layout_touched_marks
            .resize(self.boxes.len(), 0);
        if let Some(started) = started {
            tracing::info!(target: "moli_cpu_profile", stage="layout_box_retention",
                total_us=started.elapsed().as_micros(), previous_len, live_count=self.boxes.len());
        }
    }

    fn compact_cache_slots(&mut self) {
        self.vacant_caches.clear();
        let mut owners = vec![None; self.box_caches.len()];
        for (id, layout_box) in self.boxes.keyed() {
            if let Some(slot) = layout_box.cache_slot {
                owners[(slot.get() - 1) as usize] = Some(id);
            }
        }
        let mut next = 0;
        for (old, owner) in owners.into_iter().enumerate() {
            if let Some(owner) = owner {
                if old != next {
                    self.box_caches.swap(old, next);
                    self.boxes[owner].cache_slot = NonZeroU32::new((next + 1) as u32);
                }
                next += 1;
            }
        }
        self.box_caches.truncate(next);
    }

    pub(crate) fn map_display_contents_source(&mut self, source: N, child_boxes: &[LayoutBoxId]) {
        if child_boxes.is_empty() {
            self.display_contents_mapping.remove(&source);
        } else {
            self.display_contents_mapping
                .insert(source, child_boxes.to_vec());
        }
    }

    pub(crate) fn is_document_element(&self, id: LayoutBoxId) -> bool {
        self.root_is_document_element && id == self.root
    }

    /// Self-painting layers provide origins for event layer coordinates.
    /// Event layer lookup skips overflow-only clips.
    pub(crate) fn has_event_layer(&self, id: LayoutBoxId) -> bool {
        let layout_box = &self.boxes[id];
        !matches!(
            layout_box.kind,
            LayoutBoxKind::Text | LayoutBoxKind::LineBreak
        ) && (layout_box.style.position() != crate::LayoutPosition::Static
            || layout_box.creates_stacking_context(
                self.is_document_element(id),
                crate::stacking::is_flex_or_grid_item(self, id),
            )
            || (layout_box.is_css_box() && layout_box.style.has_hidden_backface()))
    }

    pub(crate) fn replace_children(
        &mut self,
        parent: LayoutBoxId,
        children: Vec<LayoutBoxId>,
    ) -> Result<(), LayoutError> {
        if self.box_by_id(parent).is_none() {
            return Err(LayoutError::InvalidBoxHandle { id: parent });
        }
        for &child in &children {
            let Some(child_box) = self.box_by_id_mut(child) else {
                return Err(LayoutError::InvalidBoxHandle { id: child });
            };
            // Raw source ownership is recorded before normalization. Boxes
            // synthesized by normalization have no earlier owner, so their
            // first formatting attachment is also their structural parent.
            child_box.structural_parent.get_or_insert(parent);
            child_box.parent = Some(parent);
        }
        self.boxes[parent].children = children;
        Ok(())
    }

    /// Attaches one newly synthesized box through the same ownership seam as
    /// construction-time children.
    pub(crate) fn append_synthesized_child(
        &mut self,
        parent: LayoutBoxId,
        child: LayoutBoxId,
    ) -> Result<(), LayoutError> {
        let Some(parent_box) = self.box_by_id(parent) else {
            return Err(LayoutError::InvalidBoxHandle { id: parent });
        };
        let mut children = parent_box.children.clone();
        children.push(child);
        self.replace_children(parent, children)
    }

    /// Records source/LayoutObject ownership before formatting normalization
    /// is allowed to wrap or promote any child.
    ///
    /// The first owner deliberately wins. A split inline returns its promoted
    /// block in an ancestor's child stream later, but that reattachment must
    /// not erase the inline LayoutObject that originally owned the block.
    pub(crate) fn record_structural_children(
        &mut self,
        parent: LayoutBoxId,
        children: &[LayoutBoxId],
    ) -> Result<(), LayoutError> {
        if self.box_by_id(parent).is_none() {
            return Err(LayoutError::InvalidBoxHandle { id: parent });
        }
        for child in children {
            let Some(child_box) = self.box_by_id_mut(*child) else {
                return Err(LayoutError::InvalidBoxHandle { id: *child });
            };
            child_box.structural_parent.get_or_insert(parent);
        }
        Ok(())
    }

    pub(crate) fn compact_reachable(&mut self) {
        let mut reachable = slotmap::SecondaryMap::new();
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if reachable.insert(id, ()).is_some() {
                continue;
            }
            stack.extend(self.boxes[id].children.iter().copied());
        }
        self.display_contents_mapping
            .retain(|_, ids| !ids.is_empty());
        self.retain_reachable(&reachable);
    }

    /// Validates graph ownership invariants without relying on allocator IDs.
    pub fn validate_invariants(&self) -> Result<(), LayoutError> {
        let mut reachable = vec![false; self.boxes.len()];
        let mut stack = vec![(self.root, 1)];
        while let Some((id, depth)) = stack.pop() {
            crate::error::check_layout_depth(depth)?;
            let Some(layout_box) = self.box_by_id(id) else {
                return Err(LayoutError::InvalidBoxHandle { id });
            };
            if std::mem::replace(&mut reachable[self.boxes.index_of(id)], true) {
                return Err(LayoutError::SourceCycle {
                    source_label: layout_box.source_label.clone(),
                });
            }
            self.validate_box_provenance(id, layout_box)?;
            self.validate_table_parentage(id, layout_box)?;
            for child in layout_box.children.iter().rev().copied() {
                let Some(child_box) = self.box_by_id(child) else {
                    return Err(LayoutError::InvalidBoxHandle { id: child });
                };
                if child_box.parent != Some(id) {
                    return Err(LayoutError::InvalidBoxHandle { id: child });
                }
                stack.push((child, depth + 1));
            }
        }
        // A retained numeric tree can own probes without construction parents.
        if let Some(tree) = &self.numeric_tree {
            for id in tree.positioned_static_placeholders() {
                self.box_by_id(id)
                    .ok_or(LayoutError::InvalidBoxHandle { id })?;
                reachable[self.boxes.index_of(id)] = true;
            }
        }
        if let Some(index) = reachable.iter().position(|reachable| !reachable) {
            return Err(LayoutError::InvalidBoxReference { index });
        }
        if let Some(body) = self.viewport_scroll_policy.defining_body() {
            let Some(body_box) = self.box_by_id(body) else {
                return Err(LayoutError::InvalidBoxHandle { id: body });
            };
            if body == self.root
                || !body_box
                    .element_semantics()
                    .is_some_and(|element| element.is_html_element("body"))
            {
                return Err(LayoutError::source_contract(
                    &body_box.source_label,
                    "viewport-defining body identity must name a principal HTML body box",
                ));
            }
        }
        Ok(())
    }

    /// Recheck the edited branch with its actual document depth. Outside
    /// parentage and source registrations were checked on the accepted tree.
    pub(crate) fn validate_scope(
        &self,
        root: LayoutBoxId,
        members: &HashSet<LayoutBoxId>,
    ) -> Result<(), LayoutError> {
        let outer =
            std::iter::successors(self.boxes[root].parent, |&id| self.boxes[id].parent).count();
        let mut count = 0;
        for (id, item, depth) in self.boxes_in_subtree_order(&root) {
            crate::error::check_layout_depth(outer + depth)?;
            count += 1;
            if count > members.len()
                || !members.contains(&id)
                || item
                    .children
                    .iter()
                    .any(|&child| self.boxes[child].parent != Some(id))
            {
                return Err(LayoutError::InvalidBoxHandle { id });
            }
            self.validate_box_provenance(id, item)?;
            self.validate_table_parentage(id, item)?;
        }
        Ok(())
    }

    fn validate_box_provenance(
        &self,
        id: LayoutBoxId,
        layout_box: &LayoutBox<N>,
    ) -> Result<(), LayoutError> {
        if id == self.root {
            if layout_box.structural_parent.is_some() {
                return Err(LayoutError::InvalidBoxHandle { id });
            }
        } else if layout_box.structural_parent.is_none() {
            return Err(LayoutError::InvalidBoxHandle { id });
        }
        if let Some(parent) = layout_box.structural_parent
            && (parent == id || self.box_by_id(parent).is_none())
        {
            return Err(LayoutError::InvalidBoxHandle { id: parent });
        }
        if let Some(source) = layout_box.source {
            if layout_box.owner.is_some()
                || layout_box.pseudo.is_some()
                || layout_box.anonymous_reason.is_some()
            {
                return Err(LayoutError::source_contract(
                    &layout_box.source_label,
                    "a source-backed box cannot also be pseudo/anonymous-owned",
                ));
            }
            if self.source_mapping.get(&source) != Some(&id) {
                return Err(LayoutError::source_contract(
                    &layout_box.source_label,
                    "source mapping does not point to its source-backed box",
                ));
            }
        }
        if layout_box.pseudo.is_some()
            && (layout_box.source.is_some() || layout_box.owner.is_none())
        {
            return Err(LayoutError::source_contract(
                &layout_box.source_label,
                "a pseudo box must have an owner and no DOM source",
            ));
        }
        if layout_box.anonymous_reason.is_some()
            && (layout_box.source.is_some() || layout_box.owner.is_none())
        {
            return Err(LayoutError::source_contract(
                &layout_box.source_label,
                "an anonymous box must have an owner and no DOM source",
            ));
        }
        Ok(())
    }

    fn validate_table_parentage(
        &self,
        id: LayoutBoxId,
        layout_box: &LayoutBox<N>,
    ) -> Result<(), LayoutError> {
        let role = table_role(layout_box.style.display());
        if id != self.root
            && let Some(role) = role
        {
            let parent = layout_box
                .parent
                .and_then(|parent| self.box_by_id(parent))
                .and_then(|parent| table_role(parent.style.display()));
            let valid = match role {
                TableInvariantRole::Root => true,
                TableInvariantRole::Caption
                | TableInvariantRole::RowGroup
                | TableInvariantRole::ColumnGroup => parent == Some(TableInvariantRole::Root),
                TableInvariantRole::Column => matches!(
                    parent,
                    Some(TableInvariantRole::Root | TableInvariantRole::ColumnGroup)
                ),
                TableInvariantRole::Row => parent == Some(TableInvariantRole::RowGroup),
                TableInvariantRole::Cell => parent == Some(TableInvariantRole::Row),
            };
            if !valid {
                return Err(LayoutError::source_contract(
                    &layout_box.source_label,
                    format!(
                        "table role {} has invalid parent role {}",
                        role.debug_name(),
                        parent.map_or("non-table", TableInvariantRole::debug_name)
                    ),
                ));
            }
        }

        let children_are_valid = match role {
            Some(TableInvariantRole::Root) => layout_box.children.iter().all(|child| {
                self.box_by_id(*child)
                    .and_then(|child| table_role(child.style.display()))
                    .is_some_and(TableInvariantRole::is_direct_table_child)
            }),
            Some(TableInvariantRole::RowGroup) => layout_box.children.iter().all(|child| {
                self.box_by_id(*child).is_some_and(|child| {
                    table_role(child.style.display()) == Some(TableInvariantRole::Row)
                })
            }),
            Some(TableInvariantRole::Row) => layout_box.children.iter().all(|child| {
                self.box_by_id(*child).is_some_and(|child| {
                    table_role(child.style.display()) == Some(TableInvariantRole::Cell)
                })
            }),
            Some(TableInvariantRole::ColumnGroup) => layout_box.children.iter().all(|child| {
                self.box_by_id(*child).is_some_and(|child| {
                    table_role(child.style.display()) == Some(TableInvariantRole::Column)
                })
            }),
            Some(TableInvariantRole::Column) => layout_box.children.is_empty(),
            Some(TableInvariantRole::Caption | TableInvariantRole::Cell) | None => true,
        };
        if !children_are_valid {
            return Err(LayoutError::source_contract(
                &layout_box.source_label,
                format!(
                    "table role {} has an invalid direct child",
                    role.expect("only table roles validate table children")
                        .debug_name()
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn new_box(
        source: Option<N>,
        owner: Option<N>,
        pseudo: Option<LayoutPseudo>,
        source_label: String,
        owner_label: Option<String>,
        element_semantics: Option<LayoutElementSemantics>,
        anonymous_reason: Option<LayoutAnonymousReason>,
        kind: LayoutBoxKind,
        mut style: ResolvedLayoutStyle,
        text: Option<Arc<str>>,
    ) -> LayoutBox<N> {
        if kind.is_internal_table_box() {
            // Keep the authored/computed value in `preferred_aspect_ratio`.
            // Only the numeric backend projection is suppressed: CSS Sizing
            // excludes internal table boxes from `aspect-ratio`, and the table
            // formatter supplies their used track and cell sizes. Chromium
            // represents the same boundary with its table-cell constraint
            // space before generic block-size resolution.
            style.numeric.suppress_aspect_ratio();
        }
        let capability_diagnostics =
            default_capability_diagnostics(kind, element_semantics.as_ref(), &style);
        LayoutBox {
            source,
            owner,
            pseudo,
            source_label,
            owner_label,
            element_semantics,
            anonymous_reason,
            capability_diagnostics,
            kind,
            structural_parent: None,
            parent: None,
            children: Vec::new(),
            layout_parent: None,
            layout_children: Vec::new(),
            positioned_containing_block: None,
            positioning_area: Cell::new(None),
            style,
            text,
            text_selection: None,
            inline_layout: None,
            inline_context_owner: None,
            inline_flattened: false,
            outside_list_marker: false,
            replaced_context: None,
            replaced_image: None,
            collapsed_table_border_part: false,
            inline_formatting_context: false,
            cache_slot: None,
            table_measure_cache: None,
            unrounded_layout: Layout::with_order(0),
            final_layout: Layout::with_order(0),
        }
    }
}

use crate::table_role::TableRole as TableInvariantRole;

const fn table_role(display: crate::LayoutDisplay) -> Option<TableInvariantRole> {
    TableInvariantRole::from_display(display)
}

fn default_capability_diagnostics(
    kind: LayoutBoxKind,
    _semantics: Option<&LayoutElementSemantics>,
    style: &ResolvedLayoutStyle,
) -> Vec<LayoutCapabilityDiagnostic> {
    use LayoutBoxKind as Kind;
    let mut diagnostics = Vec::new();
    let kind_diagnostic = match kind {
        Kind::TableWrapper
        | Kind::InlineTableWrapper
        | Kind::TableCaption
        | Kind::TableRowGroup
        | Kind::TableHeaderGroup
        | Kind::TableFooterGroup
        | Kind::TableColumnGroup
        | Kind::TableColumn
        | Kind::TableRow
        | Kind::TableCell
        | Kind::AnonymousTableWrapper
        | Kind::AnonymousTableRowGroup
        | Kind::AnonymousTableRow
        | Kind::AnonymousTableCell
        | Kind::ListItem
        | Kind::InlineListItem
        | Kind::PseudoMarker
        | Kind::FormControl => None,
        Kind::LineBreak => None,
        Kind::Replaced => None,
        Kind::PrincipalBlock
        | Kind::PrincipalFlowRoot
        | Kind::PrincipalFlex
        | Kind::PrincipalInlineFlex
        | Kind::PrincipalGrid
        | Kind::PrincipalInlineGrid
        | Kind::PrincipalInline
        | Kind::PrincipalInlineBlock
        | Kind::AnonymousBlock
        | Kind::AnonymousFlexItem
        | Kind::AnonymousGridItem
        | Kind::InlineContinuation
        | Kind::Text
        | Kind::PseudoBefore
        | Kind::PseudoAfter => None,
    };
    if let Some(diagnostic) = kind_diagnostic {
        push_diagnostic(&mut diagnostics, diagnostic);
    }
    if style.has_deferred_text_projection() {
        push_diagnostic(
            &mut diagnostics,
            LayoutCapabilityDiagnostic::TextProjectionDeferred,
        );
    }
    if style.has_deferred_intrinsic_sizing() {
        push_diagnostic(
            &mut diagnostics,
            LayoutCapabilityDiagnostic::IntrinsicSizingKeywordDeferred,
        );
    }
    if style.has_deferred_grid_template_mode() {
        push_diagnostic(
            &mut diagnostics,
            LayoutCapabilityDiagnostic::GridTemplateModeDeferred,
        );
    }
    diagnostics
}

fn push_diagnostic(
    diagnostics: &mut Vec<LayoutCapabilityDiagnostic>,
    diagnostic: LayoutCapabilityDiagnostic,
) {
    if !diagnostics.contains(&diagnostic) {
        diagnostics.push(diagnostic);
    }
}
