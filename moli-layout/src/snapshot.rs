use parley::FontData;

use crate::PaintCaptureSurface;

/// Paint-facing compatibility name for the canonical layout viewport.
pub type PaintViewport = crate::LayoutViewport;

/// Paint-facing compatibility name for a canonical CSS-pixel extent.
pub type PaintSize = crate::LayoutSize;

/// A straight-alpha sRGB color.
///
/// Components normally use the inclusive `0.0..=1.0` range. The paint
/// backend clamps non-finite and out-of-range values at its trust boundary so
/// malformed input cannot reach the rasterizer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintColor {
    /// Red component.
    pub red: f32,
    /// Green component.
    pub green: f32,
    /// Blue component.
    pub blue: f32,
    /// Alpha component.
    pub alpha: f32,
}

impl PaintColor {
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    /// Opaque white.
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);
    /// Opaque black.
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    /// Creates a straight-alpha sRGB color.
    pub const fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    fn relative_luminance(self) -> f32 {
        let linear = |channel: f32| {
            let channel = channel.clamp(0.0, 1.0);
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    /// Returns the WCAG contrast ratio of two sRGB colors, ignoring alpha.
    pub fn contrast_ratio(self, other: Self) -> f32 {
        let first = self.relative_luminance() + 0.05;
        let second = other.relative_luminance() + 0.05;
        if first > second {
            first / second
        } else {
            second / first
        }
    }

    /// Returns the four straight-alpha sRGB components in RGBA order.
    pub const fn components(self) -> [f32; 4] {
        [self.red, self.green, self.blue, self.alpha]
    }
}

impl Default for PaintColor {
    fn default() -> Self {
        Self::BLACK
    }
}

/// Paint-facing compatibility name for a canonical CSS-pixel rectangle.
pub type PaintRect = crate::LayoutRect;

/// The device-pixel grid for CSS geometry before property transforms.
#[derive(Clone, Copy)]
pub struct PaintPixelGrid(f64);

impl PaintPixelGrid {
    pub fn new(device_scale: f32) -> Self {
        Self(if device_scale.is_finite() && device_scale > 0.0 {
            f64::from(device_scale)
        } else {
            1.0
        })
    }

    /// The size of one device pixel in pre-transform CSS coordinates.
    pub fn pixel_size(self) -> f64 {
        1.0 / self.0
    }

    pub fn snap_rect(self, rect: PaintRect) -> Option<PaintRect> {
        let (x, width) = self.snap_axis(f64::from(rect.x), f64::from(rect.width));
        let (y, height) = self.snap_axis(f64::from(rect.y), f64::from(rect.height));
        let rect = PaintRect::new(x as f32, y as f32, width as f32, height as f32);
        (rect.width > 0.0
            && rect.height > 0.0
            && [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .all(f32::is_finite))
        .then_some(rect)
    }

    /// Snap an extent, preserving a non-trivial nonzero size. Location and
    /// size are resolved together so neighboring boxes share an edge.
    pub fn snap_axis(self, location: f64, size: f64) -> (f64, f64) {
        self.snap_axis_impl(location, size, false)
    }

    /// Snap an extent that can collapse, such as the inside of a border.
    pub fn snap_axis_allowing_zero(self, location: f64, size: f64) -> (f64, f64) {
        self.snap_axis_impl(location, size, true)
    }

    fn snap_axis_impl(self, location: f64, size: f64, allow_zero: bool) -> (f64, f64) {
        let round_pixel = |value: f64| (value + 0.5).floor();
        let location = location * self.0;
        let size = size * self.0;
        let fraction = location % 1.0;
        let snapped_location = round_pixel(location);
        let mut snapped_size = round_pixel(fraction + size) - round_pixel(fraction);
        let layout_unit_epsilon = 1.0 / f64::from(crate::LAYOUT_SUBPIXELS_PER_CSS_PIXEL);
        if !allow_zero && snapped_size == 0.0 && size.abs() > 4.0 * layout_unit_epsilon {
            snapped_size = size.signum();
        }
        (snapped_location / self.0, snapped_size / self.0)
    }
}

/// Paint-facing compatibility name for a canonical CSS-pixel point.
pub type PaintPoint = crate::LayoutPoint;

/// Paint-facing compatibility name for an owned CSS 2D affine transform.
pub type PaintTransform2D = crate::LayoutTransform2D;

/// One command in an owned backend-neutral Bézier path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaintPathElement {
    MoveTo(PaintPoint),
    LineTo(PaintPoint),
    QuadTo(PaintPoint, PaintPoint),
    CubicTo(PaintPoint, PaintPoint, PaintPoint),
    Close,
}

/// One owned Bézier path and its conservative local bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintPath {
    pub elements: Vec<PaintPathElement>,
    pub bounds: PaintRect,
}

/// Cap style for an owned stroked path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintLineCap {
    #[default]
    Butt,
    Round,
    Square,
}

/// Join style for an owned stroked path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintLineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Backend-neutral stroke data. Dash lengths are in local CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintStroke {
    pub path: PaintPath,
    pub color: PaintColor,
    pub width: f32,
    pub join: PaintLineJoin,
    pub start_cap: PaintLineCap,
    pub end_cap: PaintLineCap,
    pub miter_limit: f32,
    pub dash_pattern: Vec<f32>,
    pub dash_offset: f32,
    pub transform: PaintTransform2D,
}

/// Four physical edge sizes in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaintEdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl PaintEdgeSizes {
    /// Creates physical edge sizes in top/right/bottom/left order.
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    /// Returns whether at least one edge has positive extent.
    pub fn has_positive_edge(self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .into_iter()
            .any(|value| value.is_finite() && value > 0.0)
    }
}

/// Straight-alpha sRGB colors for four physical border edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintBorderColors {
    pub top: PaintColor,
    pub right: PaintColor,
    pub bottom: PaintColor,
    pub left: PaintColor,
}

impl PaintBorderColors {
    /// Uses the same color for every physical edge.
    pub const fn all(color: PaintColor) -> Self {
        Self {
            top: color,
            right: color,
            bottom: color,
            left: color,
        }
    }

    /// Returns whether at least one edge can affect output.
    pub fn has_visible_edge(self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .into_iter()
            .any(|color| color.alpha.is_finite() && color.alpha > 0.0)
    }
}

impl Default for PaintBorderColors {
    fn default() -> Self {
        Self::all(PaintColor::TRANSPARENT)
    }
}

/// One elliptical corner radius in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaintCornerRadius {
    pub x: f32,
    pub y: f32,
}

impl PaintCornerRadius {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Elliptical radii for the four physical corners of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaintCornerRadii {
    pub top_left: PaintCornerRadius,
    pub top_right: PaintCornerRadius,
    pub bottom_right: PaintCornerRadius,
    pub bottom_left: PaintCornerRadius,
}

impl PaintCornerRadii {
    pub const ZERO: Self = Self::all(PaintCornerRadius::ZERO);

    pub const fn all(radius: PaintCornerRadius) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    pub fn is_zero(self) -> bool {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
        .into_iter()
        .all(|radius| radius.x <= 0.0 || radius.y <= 0.0)
    }
}

/// The winding rule used when filling a shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintFillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// A backend-neutral shape embedded in an owned paint command.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintShape {
    Rect(PaintRect),
    RoundedRect {
        rect: PaintRect,
        radii: PaintCornerRadii,
    },
    Path(PaintPath),
}

impl PaintShape {
    pub const fn rect(rect: PaintRect) -> Self {
        Self::Rect(rect)
    }

    pub const fn rounded_rect(rect: PaintRect, radii: PaintCornerRadii) -> Self {
        Self::RoundedRect { rect, radii }
    }

    pub const fn bounds(&self) -> PaintRect {
        match self {
            Self::Rect(rect) | Self::RoundedRect { rect, .. } => *rect,
            Self::Path(path) => path.bounds,
        }
    }
}

/// How a gradient continues outside its first and last stops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintGradientExtend {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

/// Color space used to interpolate an owned gradient's resolved stops.
///
/// The variants are limited to color spaces that the raster backend can
/// represent exactly. CSS interpolation methods outside this set are sampled
/// into sRGB stops while the DOM-neutral snapshot is built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintGradientColorSpace {
    #[default]
    Srgb,
    LinearSrgb,
    Hsl,
    Hwb,
    Lab,
    Lch,
    Oklab,
    Oklch,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
}

/// Direction used when interpolating hue in a cylindrical color space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintGradientHueDirection {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintGradientAlphaSpace {
    #[default]
    Premultiplied,
    Straight,
}

/// Backend-neutral interpolation contract for one owned gradient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintGradientInterpolation {
    pub color_space: PaintGradientColorSpace,
    pub hue_direction: PaintGradientHueDirection,
    pub alpha_space: PaintGradientAlphaSpace,
}

/// One resolved gradient stop. Offsets are normalized to the gradient line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintGradientStop {
    pub offset: f32,
    pub color: PaintColor,
}

/// An owned, resolved linear gradient in the primitive's local coordinate space.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintLinearGradient {
    pub start: PaintPoint,
    pub end: PaintPoint,
    pub stops: Vec<PaintGradientStop>,
    pub extend: PaintGradientExtend,
    pub interpolation: PaintGradientInterpolation,
}

/// An owned, resolved two-circle radial gradient.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintRadialGradient {
    pub start_center: PaintPoint,
    pub start_radius: f32,
    pub end_center: PaintPoint,
    pub end_radius: f32,
    pub stops: Vec<PaintGradientStop>,
    pub extend: PaintGradientExtend,
    pub interpolation: PaintGradientInterpolation,
    /// Optional local transform used for elliptical CSS radial gradients.
    pub transform: PaintTransform2D,
}

/// An owned, resolved conic gradient.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintConicGradient {
    pub center: PaintPoint,
    pub start_angle_radians: f32,
    pub end_angle_radians: f32,
    pub stops: Vec<PaintGradientStop>,
    pub extend: PaintGradientExtend,
    pub interpolation: PaintGradientInterpolation,
    /// Local rotation and center translation for CSS conic coordinates.
    pub transform: PaintTransform2D,
}

/// Backend-neutral brush data. Image brushes deliberately remain a Phase 9 concern.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintBrush {
    Solid(PaintColor),
    LinearGradient(PaintLinearGradient),
    RadialGradient(PaintRadialGradient),
    ConicGradient(PaintConicGradient),
}

/// CSS border/outline line style after cascade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintBorderStyle {
    None,
    Hidden,
    #[default]
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// Physical border styles for the four box edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintBorderStyles {
    pub top: PaintBorderStyle,
    pub right: PaintBorderStyle,
    pub bottom: PaintBorderStyle,
    pub left: PaintBorderStyle,
}

impl PaintBorderStyles {
    pub const fn all(style: PaintBorderStyle) -> Self {
        Self {
            top: style,
            right: style,
            bottom: style,
            left: style,
        }
    }
}

impl Default for PaintBorderStyles {
    fn default() -> Self {
        Self::all(PaintBorderStyle::Solid)
    }
}

/// CSS blend mode used when compositing a stacking-context layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintBlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

/// Porter-Duff operator for an isolated owned layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintCompositeMode {
    #[default]
    SrcOver,
    Clear,
    Copy,
    DestOver,
    DestIn,
    DestOut,
    SrcOut,
    SrcIn,
    SrcAtop,
    DestAtop,
    Xor,
    PlusLighter,
}

/// One resolved CSS filter function or an SVG filter's named operations.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintFilter {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    Offset(PaintPoint),
    LuminanceToAlpha {
        linear_rgb: bool,
    },
    DropShadow {
        offset: PaintPoint,
        blur_radius: f32,
        color: PaintColor,
    },
    SvgGraph(std::sync::Arc<crate::svg::SvgFilterGraph>),
}

/// One resolved CSS box shadow.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintBoxShadow {
    pub rect: PaintRect,
    pub radii: PaintCornerRadii,
    pub color: PaintColor,
    pub offset: PaintPoint,
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub inset: bool,
    pub transform: PaintTransform2D,
}

/// Dense snapshot-local font identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaintFontId(u32);

impl PaintFontId {
    /// Creates an identifier from a resource-table index.
    pub fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("one snapshot exceeded the u32 font resource limit"))
    }

    /// Returns the dense resource-table index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// One snapshot-owned, shareable font resource.
///
/// `FontData` holds the immutable font blob through an internal `Arc`; cloning
/// a snapshot does not duplicate font bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintFontResource {
    /// Immutable font blob and collection index.
    pub font: FontData,
}

/// Dense snapshot-local image identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaintImageId(u32);

impl PaintImageId {
    pub fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("one snapshot exceeded the u32 image resource limit"))
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A recoverable bitmap. Implementations must be independent of the page
/// thread: a capture may run after the Document and its executor are gone.
pub trait PaintImageSource: std::fmt::Debug + Send + Sync {
    fn dimensions(&self) -> (u32, u32);
    fn pixels(&self) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
        self.pixels_at_scale(1.)
    }
    /// Supply the requested window or the whole level at the same scale.
    /// The caller handles both without changing intrinsic image geometry.
    fn pixels_for_region(
        &self,
        region: moli_image::RasterRegion,
    ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
        self.pixels_at_scale(region.scale())
    }

    /// Border fallback needs a validity decision, not a second surface.
    fn is_drawable(&self) -> Result<bool, ImageUnavailable> {
        Ok(self.pixels()?.is_some())
    }

    /// Maximum stretch in device pixels per original pixel. This affects
    /// acquisition only. Layout and slicing still use the original dimensions.
    /// A corrupt stream has no pixels. Transient failures must propagate to
    /// the output consumer, so a partial capture cannot be reported as complete.
    fn pixels_at_scale(
        &self,
        scale: f64,
    ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable>;
}

#[derive(Clone, Copy, Debug)]
pub enum ImageUnavailable {
    /// Input retrieval failed. Changing the output region cannot help.
    Input,
    /// Releasing other brushes may make this request fit.
    PixelBudget,
}

#[derive(Clone, Debug)]
pub enum PaintImageResource {
    Pixels(std::sync::Arc<moli_image::RgbaImage>),
    Source(std::sync::Arc<dyn PaintImageSource>),
}

impl From<std::sync::Arc<moli_image::RgbaImage>> for PaintImageResource {
    fn from(image: std::sync::Arc<moli_image::RgbaImage>) -> Self {
        Self::Pixels(image)
    }
}

impl PaintImageResource {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Pixels(image) => (image.width, image.height),
            Self::Source(source) => source.dimensions(),
        }
    }

    pub fn is_drawable(&self) -> Result<bool, ImageUnavailable> {
        match self {
            Self::Pixels(_) => Ok(true),
            Self::Source(source) => source.is_drawable(),
        }
    }

    pub fn pixels(&self) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
        self.pixels_at_scale(1.)
    }

    pub fn pixels_at_scale(
        &self,
        scale: f64,
    ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
        match self {
            Self::Pixels(image) => Ok(Some(image.clone())),
            Self::Source(source) => source.pixels_at_scale(scale),
        }
    }

    pub fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Pixels(a), Self::Pixels(b)) => std::sync::Arc::ptr_eq(a, b),
            (Self::Source(a), Self::Source(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl PartialEq for PaintImageResource {
    fn eq(&self, other: &Self) -> bool {
        self.same_source(other)
            || matches!((self, other), (Self::Pixels(a), Self::Pixels(b)) if a == b)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintImageSampling {
    Nearest,
    #[default]
    Linear,
}

/// One resolved image destination in local CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintImage {
    pub image: PaintImageId,
    pub destination: PaintRect,
    pub sampling: PaintImageSampling,
    pub transform: PaintTransform2D,
}

/// One axis of a finite tile grid in local CSS pixels. The step includes the
/// tile size and any gap. A single tile does not require a step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintTileAxis {
    pub start: f64,
    pub size: f64,
    pub step: f64,
    pub count: u32,
}

impl PaintTileAxis {
    pub const fn new(start: f64, size: f64, step: f64, count: u32) -> Self {
        Self {
            start,
            size,
            step,
            count,
        }
    }
}

/// A tile grid in the same coordinate space as its projected `coverage`.
/// Backends use the supplied coverage without rounding it again. Tile edge
/// snapping never accumulates into the grid phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintTileGrid {
    pub x: PaintTileAxis,
    pub y: PaintTileAxis,
    pub coverage: PaintRect,
    pub snap_tiles: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaintTileSource {
    Image(PaintImageId, PaintImageSampling),
    Svg(PaintSvgImageId, PaintSize),
    Brush(PaintBrush),
}

/// Draws a rectangle of a source once or repeatedly. Raster source rectangles
/// use image pixels and constrain filtering to the texels they intersect.
/// SVG source rectangles use coordinates in the supplied SVG viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintTiles {
    pub source: PaintTileSource,
    pub source_rect: PaintRect,
    pub grid: PaintTileGrid,
    pub transform: PaintTransform2D,
}

/// Dense snapshot-local SVG image identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaintSvgImageId(u32);

impl PaintSvgImageId {
    pub fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("one snapshot exceeded the u32 SVG resource limit"))
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Native vector commands resolved for one SVG image viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintSvgImageResource {
    pub image: std::sync::Arc<crate::svg::SvgPaintScene>,
}

/// One resolved SVG destination in local CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintSvgImage {
    pub image: PaintSvgImageId,
    pub destination: PaintRect,
    pub transform: PaintTransform2D,
}

/// One positioned glyph in CSS-pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintGlyph {
    /// Font-specific glyph identifier.
    pub id: u32,
    /// Horizontal baseline position in CSS pixels.
    pub x: f32,
    /// Vertical baseline position in CSS pixels.
    pub y: f32,
}

/// Positioned glyphs of one paint record. Repainting a retained line shares
/// the allocation across snapshots, masks and text shadows. A writer detaches
/// from earlier versions, including the weak handle held by layout.
#[derive(Clone, Debug)]
pub struct PaintGlyphs(pub(crate) std::sync::Arc<Vec<PaintGlyph>>);

impl From<Vec<PaintGlyph>> for PaintGlyphs {
    fn from(glyphs: Vec<PaintGlyph>) -> Self {
        Self(std::sync::Arc::new(glyphs))
    }
}

impl std::ops::Deref for PaintGlyphs {
    type Target = [PaintGlyph];

    fn deref(&self) -> &[PaintGlyph] {
        &self.0
    }
}

impl std::ops::DerefMut for PaintGlyphs {
    fn deref_mut(&mut self) -> &mut [PaintGlyph] {
        std::sync::Arc::make_mut(&mut self.0).as_mut_slice()
    }
}

impl PartialEq for PaintGlyphs {
    fn eq(&self, other: &Self) -> bool {
        // The immutable allocation identifies one exact version. Independent
        // captures still compare by value, without trusting a hash or row ID.
        std::sync::Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

/// Minimal owned output of Parley shaping needed by the paint backend.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintGlyphRun {
    /// Snapshot-local font resource.
    pub font: PaintFontId,
    /// Font size in CSS pixels.
    pub font_size: f32,
    /// Font variation coordinates in normalized font units.
    pub normalized_coords: Vec<i16>,
    /// Glyph fill color.
    pub color: PaintColor,
    /// Optional synthetic italic skew.
    pub glyph_skew_radians: Option<f32>,
    /// Synthetic weight expansion in CSS pixels, or zero for a real face.
    pub glyph_embolden: PaintPoint,
    /// Fully positioned glyphs.
    pub glyphs: PaintGlyphs,
    /// Logical text and UTF-8 cluster ranges, shared with other runs in this paragraph.
    /// Masks and other purely visual glyphs have no text semantics.
    pub text: Option<PaintTextSemantics>,
    /// Maps the glyph positions from their layout coordinate space to viewport CSS pixels.
    pub transform: PaintTransform2D,
    /// Stroke paint, if any.
    pub stroke: Option<PaintTextStroke>,
}

/// Outline stroke paint for one glyph run.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintTextStroke {
    geometry: TextStrokeGeometry,
    pub color: PaintColor,
    /// `paint-order` paints the stroke before (beneath) the fill.
    pub paint_first: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum TextStrokeGeometry {
    Css(f32),
    Svg(std::sync::Arc<kurbo::Stroke>),
}

impl PaintTextStroke {
    /// Ordinary HTML text uses miter joins with this fixed limit, matching
    /// Chromium's PaintFlags. Backends must not substitute their defaults.
    pub const MITER_LIMIT: f32 = 4.0;

    pub fn css(width: f32, color: PaintColor, paint_first: bool) -> Self {
        Self {
            geometry: TextStrokeGeometry::Css(width),
            color,
            paint_first,
        }
    }

    pub fn svg(outline: kurbo::Stroke, color: PaintColor, paint_first: bool) -> Self {
        Self {
            geometry: TextStrokeGeometry::Svg(std::sync::Arc::new(outline)),
            color,
            paint_first,
        }
    }

    pub fn width(&self) -> f32 {
        match &self.geometry {
            TextStrokeGeometry::Css(width) => *width,
            TextStrokeGeometry::Svg(stroke) => stroke.width as f32,
        }
    }

    pub fn outline(&self) -> std::borrow::Cow<'_, kurbo::Stroke> {
        use std::borrow::Cow;
        match &self.geometry {
            TextStrokeGeometry::Css(width) => Cow::Owned(
                kurbo::Stroke::new(f64::from(*width))
                    .with_join(kurbo::Join::Miter)
                    .with_miter_limit(f64::from(Self::MITER_LIMIT)),
            ),
            TextStrokeGeometry::Svg(stroke) => Cow::Borrowed(stroke),
        }
    }

    pub fn outline_outset(&self, embolden: f32) -> f32 {
        let extent = match &self.geometry {
            TextStrokeGeometry::Css(_) => Self::MITER_LIMIT,
            TextStrokeGeometry::Svg(stroke) => {
                if stroke.join == kurbo::Join::Miter {
                    stroke.miter_limit.max(1.0) as f32
                } else {
                    1.0
                }
            }
        };
        (self.width().max(0.0) * 0.5 + embolden.max(0.0)) * extent
    }

    /// Conservative ink expansion in local CSS pixels for a centered miter
    /// stroke, including the widening used to follow synthetic bold.
    pub fn ink_outset(width: f32, embolden: f32) -> f32 {
        (width.max(0.0) * 0.5 + embolden.max(0.0)) * Self::MITER_LIMIT
    }
}

/// Owned text mapping retained across the layout/paint boundary for document export.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintTextSemantics {
    pub text: std::sync::Arc<str>,
    /// One range per positioned glyph; a cluster may cover several glyphs or characters.
    pub clusters: Vec<std::ops::Range<usize>>,
}

/// CSS line style for an owned text-decoration command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintTextDecorationStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// One resolved decoration segment for a shaped style run.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintTextDecoration {
    /// Local horizontal start in CSS pixels.
    pub x: f32,
    /// Local vertical center of the decoration stroke.
    pub y: f32,
    /// Segment advance in CSS pixels.
    pub width: f32,
    /// Used stroke thickness in CSS pixels.
    pub thickness: f32,
    pub color: PaintColor,
    pub style: PaintTextDecorationStyle,
    pub transform: PaintTransform2D,
}

/// One resolved text shadow applied to one owned glyph run.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintTextShadow {
    pub run: PaintGlyphRun,
    pub color: PaintColor,
    pub offset: PaintPoint,
    /// CSS shadow blur radius in CSS pixels.
    pub blur_radius: f32,
}

impl PaintGlyphRun {
    /// Copies positioned glyphs into capture-surface CSS coordinates.
    pub fn glyphs_in_surface(&self) -> Vec<PaintGlyph> {
        self.glyphs
            .iter()
            .map(|glyph| {
                let point = self
                    .transform
                    .map_point(crate::LayoutPoint::new(glyph.x, glyph.y));
                PaintGlyph {
                    id: glyph.id,
                    x: point.x,
                    y: point.y,
                }
            })
            .collect()
    }
}

/// One owned paint command emitted by layout.
///
/// Push commands and [`PaintFragment::PopLayer`] form a single well-nested
/// compositor stack. Geometry and brushes are source-free, and every primitive
/// carries the exact transform needed to map its local CSS coordinates to the
/// viewport. The raster backend therefore never needs the live layout world.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintFragment {
    /// Begins an isolated stacking-context layer.
    PushLayer {
        opacity: f32,
        blend_mode: PaintBlendMode,
        composite: PaintCompositeMode,
        clip: PaintShape,
        transform: PaintTransform2D,
        /// Foreground functions in CSS order, or one standalone SVG operation.
        filters: Box<[PaintFilter]>,
    },
    /// Sample the unfinished sources through the nearest backdrop root.
    /// The border clip applies only to the filtered pixels, before foreground paint.
    Backdrop {
        filters: Box<[PaintFilter]>,
        clip: PaintShape,
        transform: PaintTransform2D,
        ancestor_layers: usize,
    },
    /// Begins a clip-only layer.
    PushClip {
        shape: PaintShape,
        transform: PaintTransform2D,
    },
    /// Ends the most recently opened layer or clip.
    PopLayer,
    /// Fills one shape with a solid color or CSS gradient.
    Fill {
        shape: PaintShape,
        brush: PaintBrush,
        transform: PaintTransform2D,
        fill_rule: PaintFillRule,
    },
    /// Strokes one owned path.
    Stroke(PaintStroke),
    /// Four physical styled border edges around one border box.
    Border {
        /// An ordinary CSS border replaces a broken border-image even when
        /// corruption is discovered only at first paint.
        fallback_for: Option<PaintImageId>,
        rect: PaintRect,
        widths: PaintEdgeSizes,
        colors: PaintBorderColors,
        styles: PaintBorderStyles,
        radii: PaintCornerRadii,
        transform: PaintTransform2D,
    },
    /// One outset or inset CSS box shadow.
    BoxShadow(PaintBoxShadow),
    /// One line segment belonging to underline/overline/line-through paint.
    TextDecoration(PaintTextDecoration),
    /// One glyph shadow, painted before its source glyph run.
    TextShadow(PaintTextShadow),
    /// One shaped, positioned glyph run backed by a snapshot font resource.
    GlyphRun(PaintGlyphRun),
    /// One decoded raster image backed by a snapshot-local resource table.
    Image(PaintImage),
    /// One parsed vector image backed by a snapshot-local SVG resource table.
    SvgImage(PaintSvgImage),
    /// One clipped, finite grid sharing a source rectangle across all tiles.
    Tiles(Box<PaintTiles>),
}

impl PaintFragment {
    /// Creates a solid rectangle fragment.
    pub const fn solid_rect(rect: PaintRect, color: PaintColor) -> Self {
        Self::Fill {
            fill_rule: crate::PaintFillRule::NonZero,
            shape: PaintShape::Rect(rect),
            brush: PaintBrush::Solid(color),
            transform: PaintTransform2D::IDENTITY,
        }
    }

    /// Creates a transformed solid rounded rectangle fragment.
    pub const fn solid_rounded_rect(
        rect: PaintRect,
        radii: PaintCornerRadii,
        color: PaintColor,
        transform: PaintTransform2D,
    ) -> Self {
        if radii.top_left.x <= 0.0
            && radii.top_left.y <= 0.0
            && radii.top_right.x <= 0.0
            && radii.top_right.y <= 0.0
            && radii.bottom_right.x <= 0.0
            && radii.bottom_right.y <= 0.0
            && radii.bottom_left.x <= 0.0
            && radii.bottom_left.y <= 0.0
        {
            return Self::Fill {
                fill_rule: crate::PaintFillRule::NonZero,
                shape: PaintShape::Rect(rect),
                brush: PaintBrush::Solid(color),
                transform,
            };
        }
        Self::Fill {
            fill_rule: crate::PaintFillRule::NonZero,
            shape: PaintShape::RoundedRect { rect, radii },
            brush: PaintBrush::Solid(color),
            transform,
        }
    }

    /// Creates a physical border fragment.
    pub const fn border(
        rect: PaintRect,
        widths: PaintEdgeSizes,
        colors: PaintBorderColors,
    ) -> Self {
        Self::Border {
            fallback_for: None,
            rect,
            widths,
            colors,
            styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
            radii: PaintCornerRadii::ZERO,
            transform: PaintTransform2D::IDENTITY,
        }
    }

    /// Begins a rectangular clip scope.
    pub const fn push_clip(rect: PaintRect) -> Self {
        Self::PushClip {
            shape: PaintShape::Rect(rect),
            transform: PaintTransform2D::IDENTITY,
        }
    }

    /// Returns a solid fill's local bounds, color, and local-to-surface transform.
    pub fn solid_fill(&self) -> Option<(PaintRect, PaintColor, PaintTransform2D)> {
        let Self::Fill {
            shape,
            brush: PaintBrush::Solid(color),
            transform,
            ..
        } = self
        else {
            return None;
        };
        Some((shape.bounds(), *color, *transform))
    }

    /// Returns a solid fill's axis-aligned capture-surface bounds and color.
    pub fn solid_fill_in_surface(&self) -> Option<(PaintRect, PaintColor)> {
        self.solid_fill()
            .map(|(rect, color, transform)| (transform.map_rect(rect).bounding_rect(), color))
    }
}

/// Severity attached to a diagnostic emitted while building a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintDiagnosticSeverity {
    /// Informational context that did not change output.
    Info,
    /// A supported fallback changed the requested output.
    Warning,
}

/// An owned diagnostic carried with a paint snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaintDiagnostic {
    /// Stable machine-readable identifier.
    pub code: String,
    /// Human-readable detail.
    pub message: String,
    /// Diagnostic severity.
    pub severity: PaintDiagnosticSeverity,
}

impl PaintDiagnostic {
    /// Creates an owned diagnostic.
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        severity: PaintDiagnosticSeverity,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            severity,
        }
    }
}

/// An owned hyperlink region in the coordinate system of its paint scope.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintLink {
    /// Scopes active immediately before this paint command also clip the link.
    /// May equal `fragments.len()` (before closing an embedded snapshot).
    pub before_fragment: usize,
    pub rect: PaintRect,
    pub transform: PaintTransform2D,
    pub target: PaintLinkTarget,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaintLinkTarget {
    /// Absolute URL; also the fallback if an internal destination is not printed.
    pub url: std::sync::Arc<str>,
    /// Same-document destination in capture-surface CSS pixels.
    pub destination: Option<PaintPoint>,
}

/// Fully owned input to a paint backend.
///
/// No source-tree identifier, computed-style handle, or renderer borrow is
/// retained here. Layout is responsible for projecting those values into this
/// representation before returning.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintSnapshot {
    /// Print projections retain Unicode mappings; raster-only captures omit them.
    pub(crate) retain_text_semantics: bool,
    /// Live CSS layout viewport used to build this snapshot.
    pub viewport: PaintViewport,
    /// Short-lived raster surface selected for this capture.
    pub surface: PaintCaptureSurface,
    /// Requested output when this snapshot includes a filter neighborhood.
    pub raster_crop: Option<crate::PaintCaptureCrop>,
    /// Maps projection viewport coordinates into capture-surface CSS pixels.
    pub viewport_to_surface: PaintTransform2D,
    /// Color composited over the whole output before any fragments.
    pub canvas_color: PaintColor,
    /// Basic document overflow extent for this layout demand.
    ///
    /// This is independent of device pixel ratio and excludes fixed-position
    /// subtrees. Per-node scroll geometry remains a later layout-output concern.
    pub content_size: PaintSize,
    /// Paint operations in back-to-front order.
    pub fragments: Vec<PaintFragment>,
    /// Boundary between the print canvas layers and document paint.
    pub(crate) print_canvas_end: usize,
    /// Print-only hyperlinks. No DOM handles or live layout borrows are retained.
    pub links: Vec<PaintLink>,
    /// Immutable resources referenced by glyph fragments.
    pub fonts: Vec<PaintFontResource>,
    /// Immutable resources referenced by image fragments.
    pub images: Vec<PaintImageResource>,
    /// Immutable vector resources referenced by SVG image fragments.
    pub svg_images: Vec<PaintSvgImageResource>,
    /// Non-fatal projection diagnostics.
    pub diagnostics: Vec<PaintDiagnostic>,
}

impl PaintSnapshot {
    /// Creates an empty snapshot for a viewport and canvas color.
    pub fn new(viewport: PaintViewport, canvas_color: PaintColor) -> Self {
        Self {
            retain_text_semantics: false,
            viewport,
            surface: PaintCaptureSurface::for_viewport(viewport),
            raster_crop: None,
            viewport_to_surface: PaintTransform2D::IDENTITY,
            canvas_color,
            content_size: PaintSize::new(viewport.css_width as f32, viewport.css_height as f32),
            fragments: Vec::new(),
            print_canvas_end: 0,
            links: Vec::new(),
            fonts: Vec::new(),
            images: Vec::new(),
            svg_images: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    /// Returns the live viewport grid for geometry before property transforms.
    /// Capture scaling is applied after paint has aligned to this grid.
    pub fn pixel_grid(&self) -> PaintPixelGrid {
        PaintPixelGrid::new(self.viewport.device_pixel_ratio)
    }

    /// Appends a paint fragment.
    pub fn push_fragment(&mut self, fragment: PaintFragment) {
        self.fragments.push(fragment);
    }

    /// Returns independently clipped canvas and document paint for vector printing.
    pub fn split_print_canvas(&self) -> (&[PaintFragment], &[PaintFragment]) {
        self.fragments
            .split_at(self.print_canvas_end.min(self.fragments.len()))
    }

    /// Interns a font by resource identity and collection index.
    pub fn intern_font(&mut self, font: &FontData) -> PaintFontId {
        if let Some(index) = self
            .fonts
            .iter()
            .position(|resource| resource.font == *font)
        {
            return PaintFontId::from_index(index);
        }
        let id = PaintFontId::from_index(self.fonts.len());
        self.fonts.push(PaintFontResource { font: font.clone() });
        id
    }

    /// Resolves a snapshot-local font identifier without consulting live state.
    pub fn font(&self, id: PaintFontId) -> Option<&PaintFontResource> {
        self.fonts.get(id.index())
    }

    /// Adds one renderer-owned immutable image without copying its pixels.
    ///
    /// Image projection currently emits one image fragment per resource
    /// reference, so an O(n) interning scan would cost CPU without eliminating
    /// table entries. Callers that emit repeated fragments should reuse the
    /// returned identifier themselves.
    pub fn add_image(&mut self, image: impl Into<PaintImageResource>) -> PaintImageId {
        let id = PaintImageId::from_index(self.images.len());
        self.images.push(image.into());
        id
    }

    pub fn image(&self, id: PaintImageId) -> Option<&PaintImageResource> {
        self.images.get(id.index())
    }

    /// Adds a native SVG scene without rasterizing it.
    pub fn add_svg_image(
        &mut self,
        image: std::sync::Arc<crate::svg::SvgPaintScene>,
    ) -> PaintSvgImageId {
        let id = PaintSvgImageId::from_index(self.svg_images.len());
        self.svg_images.push(PaintSvgImageResource { image });
        id
    }

    pub fn svg_image(&self, id: PaintSvgImageId) -> Option<&PaintSvgImageResource> {
        self.svg_images.get(id.index())
    }

    /// Appends an owned diagnostic.
    pub fn push_diagnostic(&mut self, diagnostic: PaintDiagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Consumes one child-document snapshot into this snapshot's resource and
    /// command stream.
    ///
    /// `local_to_surface` maps the child viewport origin into the parent's
    /// capture surface. The explicit clip is the iframe's exact used content
    /// box; it can differ fractionally from the integer child layout viewport.
    /// Snapshot-local resource identifiers are remapped while immutable font,
    /// raster, and SVG allocations remain shared.
    pub fn append_embedded_snapshot(
        &mut self,
        child: PaintSnapshot,
        clip: PaintRect,
        local_to_surface: PaintTransform2D,
    ) {
        self.append_subtree_snapshot(child, Some(clip), local_to_surface);
    }

    pub(crate) fn append_subtree_snapshot(
        &mut self,
        child: PaintSnapshot,
        clip: Option<PaintRect>,
        local_to_surface: PaintTransform2D,
    ) {
        if !local_to_surface.is_finite()
            || clip.is_some_and(|clip| {
                !clip.width.is_finite()
                    || !clip.height.is_finite()
                    || clip.width <= 0.0
                    || clip.height <= 0.0
            })
        {
            return;
        }

        let font_ids = child
            .fonts
            .iter()
            .map(|resource| self.intern_font(&resource.font))
            .collect::<Vec<_>>();
        let image_ids = child
            .images
            .iter()
            .map(|resource| self.add_image(resource.clone()))
            .collect::<Vec<_>>();
        let svg_image_ids = child
            .svg_images
            .iter()
            .map(|resource| self.add_svg_image(resource.image.clone()))
            .collect::<Vec<_>>();

        if let Some(clip) = clip {
            self.push_fragment(PaintFragment::PushClip {
                shape: PaintShape::Rect(clip),
                transform: local_to_surface,
            });
        }
        if child.canvas_color.alpha > 0.0 {
            let bounds = clip.unwrap_or_else(|| {
                PaintRect::new(0.0, 0.0, child.surface.css_width, child.surface.css_height)
            });
            self.push_fragment(PaintFragment::Fill {
                fill_rule: crate::PaintFillRule::NonZero,
                shape: PaintShape::Rect(bounds),
                brush: PaintBrush::Solid(child.canvas_color),
                transform: local_to_surface,
            });
        }
        let mut fragment_offsets =
            (!child.links.is_empty()).then(|| Vec::with_capacity(child.fragments.len() + 1));
        for fragment in child.fragments {
            if let Some(offsets) = &mut fragment_offsets {
                offsets.push(self.fragments.len());
            }
            if let Some(fragment) = rebase_embedded_fragment(
                fragment,
                local_to_surface,
                &font_ids,
                &image_ids,
                &svg_image_ids,
            ) {
                self.push_fragment(fragment);
            }
        }
        if let Some(offsets) = &mut fragment_offsets {
            offsets.push(self.fragments.len());
        }
        for mut link in child.links {
            // Do not turn malformed child metadata into a valid parent index.
            link.before_fragment = fragment_offsets
                .as_ref()
                .and_then(|offsets| offsets.get(link.before_fragment))
                .copied()
                .unwrap_or(usize::MAX);
            link.transform = local_to_surface.concatenate(link.transform);
            link.target.destination = link
                .target
                .destination
                .map(|point| local_to_surface.map_point(point));
            self.links.push(link);
        }
        if clip.is_some() {
            self.push_fragment(PaintFragment::PopLayer);
        }
        for diagnostic in child.diagnostics {
            if !self.diagnostics.contains(&diagnostic) {
                self.push_diagnostic(diagnostic);
            }
        }
    }
}

fn rebase_embedded_fragment(
    fragment: PaintFragment,
    parent: PaintTransform2D,
    font_ids: &[PaintFontId],
    image_ids: &[PaintImageId],
    svg_image_ids: &[PaintSvgImageId],
) -> Option<PaintFragment> {
    Some(match fragment {
        PaintFragment::PushLayer {
            opacity,
            blend_mode,
            composite,
            clip,
            transform,
            filters,
        } => PaintFragment::PushLayer {
            opacity,
            blend_mode,
            composite,
            clip,
            transform: parent.concatenate(transform),
            filters,
        },
        PaintFragment::Backdrop {
            filters,
            clip,
            transform,
            ancestor_layers,
        } => PaintFragment::Backdrop {
            filters,
            clip,
            transform: parent.concatenate(transform),
            ancestor_layers,
        },
        PaintFragment::PushClip { shape, transform } => PaintFragment::PushClip {
            shape,
            transform: parent.concatenate(transform),
        },
        PaintFragment::PopLayer => PaintFragment::PopLayer,
        PaintFragment::Fill {
            shape,
            brush,
            transform,
            fill_rule,
        } => PaintFragment::Fill {
            shape,
            brush,
            transform: parent.concatenate(transform),
            fill_rule,
        },
        PaintFragment::Stroke(mut stroke) => {
            stroke.transform = parent.concatenate(stroke.transform);
            PaintFragment::Stroke(stroke)
        }
        PaintFragment::Border {
            fallback_for,
            rect,
            widths,
            colors,
            styles,
            radii,
            transform,
        } => PaintFragment::Border {
            fallback_for: match fallback_for {
                Some(id) => Some(*image_ids.get(id.index())?),
                None => None,
            },
            rect,
            widths,
            colors,
            styles,
            radii,
            transform: parent.concatenate(transform),
        },
        PaintFragment::BoxShadow(mut shadow) => {
            shadow.transform = parent.concatenate(shadow.transform);
            PaintFragment::BoxShadow(shadow)
        }
        PaintFragment::TextDecoration(mut decoration) => {
            decoration.transform = parent.concatenate(decoration.transform);
            PaintFragment::TextDecoration(decoration)
        }
        PaintFragment::TextShadow(mut shadow) => {
            shadow.run.font = *font_ids.get(shadow.run.font.index())?;
            shadow.run.transform = parent.concatenate(shadow.run.transform);
            PaintFragment::TextShadow(shadow)
        }
        PaintFragment::GlyphRun(mut run) => {
            run.font = *font_ids.get(run.font.index())?;
            run.transform = parent.concatenate(run.transform);
            PaintFragment::GlyphRun(run)
        }
        PaintFragment::Image(mut image) => {
            image.image = *image_ids.get(image.image.index())?;
            image.transform = parent.concatenate(image.transform);
            PaintFragment::Image(image)
        }
        PaintFragment::SvgImage(mut image) => {
            image.image = *svg_image_ids.get(image.image.index())?;
            image.transform = parent.concatenate(image.transform);
            PaintFragment::SvgImage(image)
        }
        PaintFragment::Tiles(mut tiles) => {
            match &mut tiles.source {
                PaintTileSource::Image(image, _) => *image = *image_ids.get(image.index())?,
                PaintTileSource::Svg(image, _) => *image = *svg_image_ids.get(image.index())?,
                PaintTileSource::Brush(_) => {}
            }
            tiles.transform = parent.concatenate(tiles.transform);
            PaintFragment::Tiles(tiles)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_source_free<T: Send + Sync + 'static>() {}

    #[test]
    fn paint_pixel_snapping_preserves_blink_layout_unit_semantics() {
        let grid = PaintPixelGrid::new(1.0);
        assert_eq!(grid.snap_axis(0.0, 3.0 / 64.0), (0.0, 0.0));
        assert_eq!(grid.snap_axis(0.0, 5.0 / 64.0), (0.0, 1.0));
        assert_eq!(grid.snap_axis(0.5, 1.5), (1.0, 1.0));
        assert_eq!(grid.snap_axis_allowing_zero(0.5, 0.5), (1.0, 0.0));
        assert_eq!(
            grid.snap_rect(PaintRect::new(151.09375, 24.0, 90.0, 90.0)),
            Some(PaintRect::new(151.0, 24.0, 90.0, 90.0))
        );
    }

    #[test]
    fn snapshot_is_owned_and_source_free() {
        assert_source_free::<PaintSnapshot>();

        let source_code = String::from("unsupported-gradient");
        let source_message = String::from("fell back to a solid color");
        let mut snapshot = PaintSnapshot::new(PaintViewport::new(800, 600, 1.0), PaintColor::WHITE);
        snapshot.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(10.0, 20.0, 30.0, 40.0),
            PaintColor::new(1.0, 0.0, 0.0, 0.5),
        ));
        snapshot.push_diagnostic(PaintDiagnostic::new(
            source_code,
            source_message,
            PaintDiagnosticSeverity::Warning,
        ));

        let moved = snapshot;
        assert_eq!(moved.viewport, PaintViewport::new(800, 600, 1.0));
        assert_eq!(moved.fragments.len(), 1);
        assert_eq!(moved.diagnostics[0].code, "unsupported-gradient");
    }

    #[test]
    fn embedded_snapshot_is_clipped_and_rebased_into_parent_surface() {
        let mut parent = PaintSnapshot::new(PaintViewport::new(300, 200, 1.0), PaintColor::WHITE);
        let mut child = PaintSnapshot::new(
            PaintViewport::new(100, 50, 1.0),
            PaintColor::new(0.1, 0.2, 0.3, 1.0),
        );
        let svg = crate::svg::SvgSceneInput {
            transform: PaintTransform2D::IDENTITY,
            clips_overflow: false,
            root_mask: None,
            children: Vec::new(),
        };
        let svg_scene = |size| std::sync::Arc::new(svg.project(Some(size), false).0.unwrap());
        let parent_image = svg_scene(PaintSize::new(20.0, 10.0));
        let child_image = svg_scene(PaintSize::new(10.0, 5.0));
        let parent_image_id = parent.add_svg_image(parent_image.clone());
        let child_image_id = child.add_svg_image(child_image.clone());
        assert_eq!(child_image_id, parent_image_id);
        child.push_fragment(PaintFragment::Fill {
            fill_rule: crate::PaintFillRule::NonZero,
            shape: PaintShape::Rect(PaintRect::new(0.0, 0.0, 10.0, 5.0)),
            brush: PaintBrush::Solid(PaintColor::BLACK),
            transform: PaintTransform2D::translation(1.0, 2.0),
        });
        child.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
            image: child_image_id,
            destination: PaintRect::new(0.0, 0.0, 10.0, 5.0),
            transform: PaintTransform2D::translation(3.0, 4.0),
        }));

        parent.append_embedded_snapshot(
            child,
            PaintRect::new(0.0, 0.0, 100.0, 50.0),
            PaintTransform2D::translation(20.0, 30.0),
        );

        assert_eq!(parent.fragments.len(), 5);
        assert!(matches!(
            parent.fragments[0],
            PaintFragment::PushClip {
                shape: PaintShape::Rect(PaintRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 50.0,
                }),
                transform,
            } if transform == PaintTransform2D::translation(20.0, 30.0)
        ));
        assert!(matches!(
            parent.fragments[1],
            PaintFragment::Fill {
                brush: PaintBrush::Solid(PaintColor {
                    red: 0.1,
                    green: 0.2,
                    blue: 0.3,
                    alpha: 1.0,
                }),
                ..
            }
        ));
        let PaintFragment::Fill { transform, .. } = parent.fragments[2] else {
            panic!("child fill was not retained");
        };
        assert_eq!(transform, PaintTransform2D::translation(21.0, 32.0));
        let PaintFragment::SvgImage(image) = &parent.fragments[3] else {
            panic!("child SVG image was not retained");
        };
        assert_ne!(image.image, parent_image_id);
        assert_eq!(parent.svg_image(image.image).unwrap().image, child_image);
        assert_eq!(
            parent.svg_image(parent_image_id).unwrap().image,
            parent_image
        );
        assert_eq!(image.transform, PaintTransform2D::translation(23.0, 34.0));
        assert_eq!(parent.fragments[4], PaintFragment::PopLayer);
    }
}
