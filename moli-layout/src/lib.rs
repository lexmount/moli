//! CSS box construction, numeric layout, and owned paint projection.
//!
//! The crate knows Stylo and Taffy but never knows Moli's live DOM or V8
//! runtime. Renderer-owned adapters lend a canonical source view and resolve
//! styles. A renderer may keep an owned screen working tree between passes.
//! Geometry queries and paint snapshots use separate published output.

/// Number of fixed layout subpixels in one CSS pixel, matching Blink's
/// `LayoutUnit` precision.
pub(crate) const LAYOUT_SUBPIXELS_PER_CSS_PIXEL: f32 = 64.0;

mod anonymous_style;
mod builder;
mod capture;
mod containment;
mod environment;
mod error;
mod form;
mod gradient;
mod grid;
mod inline;
mod intrinsic;
mod layout_tree;
mod list;
mod normalize;
mod normalize_source;
mod overflow;
mod paint;
mod pass;
mod positioned;
mod print;
mod projection;
mod replaced;
mod scrollbar;
mod snapshot;
mod source;
mod stacking;
mod style;
mod stylo_to_parley;
pub mod svg;
mod table;
mod table_role;
mod taffy_tree;
mod text;
mod text_normalization;
mod world;

pub use anonymous_style::LayoutAnonymousStyleContext;
pub use builder::build_layout_world;
pub use capture::{
    FULL_DOCUMENT_CAPTURE_CSS_DIMENSION_LIMIT, PaintCaptureCrop, PaintCaptureRegion,
    PaintCaptureRequest, PaintCaptureSurface,
};
pub use environment::LayoutEnvironment;
pub use error::LayoutError;
pub use form::{LayoutGauge, LayoutGaugePosition, LayoutGaugeRegion, form_control_text};
pub use layout_tree::{
    EventRelativePosition, FramePlacement, FrozenCoordinateSpace, FrozenEmbeddedFrame,
    FrozenLayoutBox, FrozenLayoutTree, GeometryProvider, LayoutAnswers, LayoutBoxGeometry,
    LayoutBoxModel, LayoutCaretPosition, LayoutClipChainId, LayoutClipKind, LayoutClipNode,
    LayoutCoordinateSpaceId, LayoutCssImagePurpose, LayoutCssImageReference, LayoutDocumentMetrics,
    LayoutElementMetrics, LayoutFlushReason, LayoutFragment, LayoutFragmentBoxModel,
    LayoutFragmentId, LayoutFragmentKind, LayoutFragments, LayoutHit, LayoutIntersectionClip,
    LayoutIntersectionGeometry, LayoutNodeOutput, LayoutObjectGeometry, LayoutOutputBoxId,
    LayoutPaintedSurfaceHit, LayoutPassMetrics, LayoutPassResult, LayoutPoint, LayoutQuad,
    LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutRect, LayoutResizeObserverMetrics,
    LayoutResizeObserverSize, LayoutResolvedGridTrackList, LayoutResolvedGridTracks,
    LayoutScrollContainerMetrics, LayoutScrollExtent, LayoutScrollInput,
    LayoutScrollIntoViewGeometry, LayoutScrollbarControls, LayoutSize, LayoutSourceView,
    LayoutTextControlCaret, LayoutTransform2D, LayoutTreeRetentionMetrics, LayoutUsedInsets,
    LayoutUsedSize, LayoutViewport, MAX_RETAINED_LAYOUT_BOXES, MAX_RETAINED_LAYOUT_FRAGMENTS,
    MAX_RETAINED_LAYOUT_TREE_BYTES, ScrollProjectionRefresh, text_caret_offset,
};
pub use list::{ListCounter, list_marker_text};
pub use normalize::{NormalizedBoxNode, NormalizedBoxTree, NormalizedFormattingContext};
pub use normalize_source::{
    NormalizedLayoutSourceNode, NormalizedLayoutSourceTree, normalize_layout_source,
};
pub use pass::{
    EmbeddedFramePaintRequest, EmbeddedFrameRenderer, EmbeddedFrameSnapshot, ImageBoxChanges,
    LayoutFrameCoverage, LayoutPassRequest, LayoutSourceChange, MeasuredLayoutPass,
    NoEmbeddedFrames, PreparedLayoutPass, RetainedLayoutWorld, ScreenshotLayoutRequest,
    build_layout_pass, build_layout_pass_with_embedded_frames, build_screenshot_snapshot,
    finish_measured_layout_pass, finish_measured_screen_layout_pass, finish_prepared_layout_pass,
    measure_prepared_layout_pass, prepare_layout_pass, prepare_layout_pass_reusing,
    prepare_layout_pass_reusing_with_updates,
};
pub use print::PrintBreaks;
pub use projection::{ScreenLayoutPass, ScreenLayoutUpdate, ScreenStyleUpdate};
pub use scrollbar::{
    LayoutScrollbarAxis, LayoutScrollbarColors, LayoutScrollbarGeometry, LayoutScrollbarHit,
    LayoutScrollbarPart, LayoutScrollbarWidth,
};
pub use snapshot::{
    ImageUnavailable, PaintBlendMode, PaintBorderColors, PaintBorderStyle, PaintBorderStyles,
    PaintBoxShadow, PaintBrush, PaintColor, PaintCompositeMode, PaintConicGradient,
    PaintCornerRadii, PaintCornerRadius, PaintDiagnostic, PaintDiagnosticSeverity, PaintEdgeSizes,
    PaintFillRule, PaintFilter, PaintFontId, PaintFontResource, PaintFragment, PaintGlyph,
    PaintGlyphRun, PaintGradientAlphaSpace, PaintGradientColorSpace, PaintGradientExtend,
    PaintGradientHueDirection, PaintGradientInterpolation, PaintGradientStop, PaintImage,
    PaintImageId, PaintImageResource, PaintImageSampling, PaintImageSource, PaintLineCap,
    PaintLineJoin, PaintLinearGradient, PaintLink, PaintLinkTarget, PaintPath, PaintPathElement,
    PaintPixelGrid, PaintPoint, PaintRadialGradient, PaintRect, PaintShape, PaintSize,
    PaintSnapshot, PaintStroke, PaintSvgImage, PaintSvgImageId, PaintSvgImageResource,
    PaintTextDecoration, PaintTextDecorationStyle, PaintTextSemantics, PaintTextShadow,
    PaintTextStroke, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles, PaintTransform2D,
    PaintViewport,
};
pub use source::{
    ChildBoxPolicy, InlineSvgConsumers, InlineSvgDemand, InlineSvgEmbeddedLayout,
    InlineSvgImageLookup, InlineSvgReuse, InlineSvgSolveOptions, LayoutCssImageState,
    LayoutDetailsSlots, LayoutElementCategory, LayoutElementMetadata, LayoutElementSemantics,
    LayoutElementStyleUpdate, LayoutFormControlData, LayoutFormControlKind, LayoutHyperlink,
    LayoutImageContent, LayoutImageFallback, LayoutImageResource, LayoutInputControlKind,
    LayoutListData, LayoutListRole, LayoutListboxScope, LayoutNamespace, LayoutPseudo,
    LayoutReplacedKind, LayoutSource, LayoutSourceKind, LayoutSourceUpdate, LayoutSourceUpdates,
    LayoutStyleResolver, LayoutTableData, LayoutTableRole, LayoutTextSelection, ReplacedMetrics,
    ResolvedLayoutElementStyles, ResolvedLayoutPseudoStyle, SvgDomMetrics, SvgIdLookup,
    SvgLayoutLookup, SvgLayoutResult, SvgLayoutUpdate, SvgReferenceDependencies,
    html_display_contents_is_none,
};
pub use style::{
    LayoutDisplay, LayoutInlineAlignment, LayoutListMarkerPosition, LayoutListMarkerType,
    LayoutPosition, ResolvedLayoutStyle,
};
pub use text::{
    DocumentLayoutServices, FontFaceData, SystemFontPolicy, WebFontDeclaration, WebFontFace,
    WebFontRegistration, WebFontRegistrationError, WebFontRegistrationOutcome,
    WebFontRegistrationScope, WebFontStyle, WebFontUnicodeRange, validate_web_font_bytes,
};
pub use world::{
    LayoutAnonymousReason, LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutCapabilityDiagnostic,
    LayoutWorld, SvgEmbeddedLayoutPass,
};

pub use text_normalization::{
    AnonymousInlineRunRole, TextCaseMapping, TextCharacter, TextTransform, TextTransformState,
    TextWhiteSpaceCollapse, classify_text_character, text_is_ignorable_in_anonymous_run,
};
