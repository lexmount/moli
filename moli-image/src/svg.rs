// SPDX-License-Identifier: MIT OR Apache-2.0
//
// The immutable `usvg::Tree` resource boundary follows DioxusLabs/blitz
// commit d788124ab881f9bb537cb452ec1d837604a374a8. Natural sizing and the
// 300x150 default concrete-object-size algorithm follow Blink's
// LayoutSVGRoot::UnscaledNaturalSizingInfo and ConcreteObjectSize.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

use roxmltree::{Document, Node, ParsingOptions};

pub use usvg::ElementStyleProperty as SvgStyleProperty;
/// Shared final style profile, applied after matching the original SVG XML.
pub type SvgElementStyle = Arc<[SvgStyleProperty]>;

/// Numeric object geometry associated with an original serialized element.
#[derive(Clone, Debug)]
pub struct SvgObjectGeometry {
    pub element_index: usize,
    pub bounds: [f32; 4],
    pub transform: [f32; 6],
}

/// A shaped cell mapped to UTF-16 offsets in an original XML text node.
#[derive(Clone, Debug)]
pub struct SvgTextGeometry {
    pub text_index: usize,
    pub utf16_range: std::ops::Range<usize>,
    pub rtl: bool,
    pub bounds: [f32; 4],
    pub transform: [f32; 6],
}

/// Paint and source geometry produced by one bounded inline SVG parse.
pub struct SvgScene {
    pub image: SvgImage,
    pub objects: Vec<SvgObjectGeometry>,
    pub text: Vec<SvgTextGeometry>,
}

/// Maximum encoded SVG body admitted to the static image decoder.
///
/// SVG parsing expands XML, paths, text, and embedded data into a substantially
/// larger tree. Keeping this below the raster input limit bounds that expansion
/// before `usvg` receives attacker-controlled bytes.
pub const MAX_ENCODED_SVG_BYTES: usize = 16 * 1024 * 1024;
/// Maximum XML element nesting admitted to SVG scene conversion.
pub const MAX_SVG_ELEMENT_DEPTH: usize = 5_000;

const DEFAULT_OBJECT_WIDTH: f32 = 300.0;
const DEFAULT_OBJECT_HEIGHT: f32 = 150.0;

/// Font faces available to one SVG text parse plus the family that unstyled
/// `<text>` falls back to.
#[derive(Clone)]
struct SvgFonts {
    database: Arc<usvg::fontdb::Database>,
    /// An installed family, used wherever `fontdb`'s advertised default is
    /// absent from the machine.
    default_family: String,
}

impl SvgFonts {
    fn from_database(database: usvg::fontdb::Database) -> Self {
        // An empty database cannot shape anything; keep usvg's own default so
        // the failure mode stays "unsupported content is omitted" instead of
        // naming a family the database would try to match as `""`.
        let default_family = installed_default_family(&database).unwrap_or_else(|| {
            database
                .family_name(&usvg::fontdb::Family::Serif)
                .to_owned()
        });
        Self {
            database: Arc::new(database),
            default_family,
        }
    }

    fn options(&self, default_size: usvg::Size) -> usvg::Options<'static> {
        usvg::Options {
            fontdb: self.database.clone(),
            // usvg resolves a missing font family before calling the resolver.
            font_family: self.default_family.clone(),
            font_resolver: self.resolver(),
            default_size,
            // Keep resource fetching and decoding in Moli's image loader.
            // Skip the converter's built-in data URL and filesystem loading.
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..Default::default()
        }
    }

    /// Builds usvg's resolver so a `<text>` node survives to paint.
    ///
    /// usvg drops a text node entirely when its primary font can be neither
    /// selected nor loaded: `usvg::text::layout` returns no bounding box and
    /// `usvg::text::convert` gives up, so the subtree never reaches the tree.
    /// Font selection is a plain family-name lookup, and the shipped
    /// resolver's final candidate is the `serif` generic. That generic, and
    /// `Options::font_family`'s `Times New Roman` default, name whatever
    /// `fontdb` read out of the platform's fontconfig aliases — it keeps only
    /// the first `prefer` family of each alias, so the *last* alias wins. On
    /// Debian that is `FreeSerif` from `69-unifont.conf`, which the image does
    /// not install, so unstyled or uninstalled-family text vanished.
    ///
    /// Keep the shipped selector and only add an installed-face fallback after
    /// it, so family, weight, stretch, and style matching stay upstream.
    fn resolver(&self) -> usvg::FontResolver<'static> {
        let shipped = usvg::FontResolver::default_font_selector();
        let default_family = self.default_family.clone();
        usvg::FontResolver {
            select_font: Box::new(move |font, fontdb| {
                shipped(font, fontdb).or_else(|| {
                    let names = [usvg::fontdb::Family::Name(default_family.as_str())];
                    fontdb
                        .query(&usvg::fontdb::Query {
                            families: &names,
                            weight: usvg::fontdb::Weight(font.weight()),
                            stretch: fontdb_stretch(font.stretch()),
                            style: fontdb_style(font.style()),
                        })
                        // Any installed face is still better than dropping the
                        // node; per-character fallback then covers glyph gaps.
                        .or_else(|| fontdb.faces().next().map(|face| face.id))
                })
            }),
            select_fallback: usvg::FontResolver::default_fallback_selector(),
        }
    }
}

static SVG_FONTS: LazyLock<SvgFonts> = LazyLock::new(|| {
    let mut database = usvg::fontdb::Database::new();
    #[cfg(target_env = "ohos")]
    {
        for data in moli_system_fonts::ohos_system_font_data() {
            database.load_font_source(usvg::fontdb::Source::Binary(data));
        }
        database.set_sans_serif_family("HarmonyOS Sans");
        database.set_serif_family("Noto Serif");
        database.set_monospace_family("Noto Sans Mono");
    }
    #[cfg(not(target_env = "ohos"))]
    database.load_system_fonts();
    SvgFonts::from_database(database)
});

/// Returns the first generic family whose advertised name is installed.
///
/// `fontdb::Database::query` compares family names exactly, which is the same
/// comparison usvg's selector performs, so this only accepts a name that can
/// actually be resolved.
fn installed_default_family(database: &usvg::fontdb::Database) -> Option<String> {
    for generic in [
        usvg::fontdb::Family::Serif,
        usvg::fontdb::Family::SansSerif,
        usvg::fontdb::Family::Monospace,
        usvg::fontdb::Family::Cursive,
        usvg::fontdb::Family::Fantasy,
    ] {
        let name = database.family_name(&generic);
        if family_is_installed(database, name) {
            return Some(name.to_owned());
        }
    }
    // No generic resolved: name any installed face rather than a family the
    // database cannot match. `faces()` follows load order, so this is stable.
    database
        .faces()
        .find_map(|face| face.families.first().map(|family| family.0.clone()))
}

fn family_is_installed(database: &usvg::fontdb::Database, family: &str) -> bool {
    let names = [usvg::fontdb::Family::Name(family)];
    database
        .query(&usvg::fontdb::Query {
            families: &names,
            weight: usvg::fontdb::Weight::NORMAL,
            stretch: usvg::fontdb::Stretch::Normal,
            style: usvg::fontdb::Style::Normal,
        })
        .is_some()
}

fn fontdb_stretch(stretch: usvg::FontStretch) -> usvg::fontdb::Stretch {
    match stretch {
        usvg::FontStretch::UltraCondensed => usvg::fontdb::Stretch::UltraCondensed,
        usvg::FontStretch::ExtraCondensed => usvg::fontdb::Stretch::ExtraCondensed,
        usvg::FontStretch::Condensed => usvg::fontdb::Stretch::Condensed,
        usvg::FontStretch::SemiCondensed => usvg::fontdb::Stretch::SemiCondensed,
        usvg::FontStretch::Normal => usvg::fontdb::Stretch::Normal,
        usvg::FontStretch::SemiExpanded => usvg::fontdb::Stretch::SemiExpanded,
        usvg::FontStretch::Expanded => usvg::fontdb::Stretch::Expanded,
        usvg::FontStretch::ExtraExpanded => usvg::fontdb::Stretch::ExtraExpanded,
        usvg::FontStretch::UltraExpanded => usvg::fontdb::Stretch::UltraExpanded,
    }
}

fn fontdb_style(style: usvg::FontStyle) -> usvg::fontdb::Style {
    match style {
        usvg::FontStyle::Normal => usvg::fontdb::Style::Normal,
        usvg::FontStyle::Italic => usvg::fontdb::Style::Italic,
        usvg::FontStyle::Oblique => usvg::fontdb::Style::Oblique,
    }
}

/// Natural SVG sizing data and its CSS default concrete object size.
///
/// Width and height stay optional because a `viewBox` supplies an intrinsic
/// ratio, not intrinsic pixel dimensions. `concrete_*` applies the CSS Images
/// default-object-size algorithm against 300x150, matching Blink's
/// `ConcreteObjectSize` boundary for SVG image resources.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgImageMetadata {
    pub intrinsic_width: Option<f32>,
    pub intrinsic_height: Option<f32>,
    pub intrinsic_ratio: Option<f32>,
    pub concrete_width: f32,
    pub concrete_height: f32,
}

impl SvgImageMetadata {
    /// Correct the intrinsic axes for an HTML image request's pixel density
    /// before filling in missing dimensions with the default sizing algorithm.
    pub fn density_corrected_natural_size(self, density: f64) -> (f32, f32) {
        let density = if density > 0.0 { density } else { 1.0 };
        let scale = |dimension: f32| (f64::from(dimension) / density) as f32;
        concrete_object_size(
            self.intrinsic_width.map(scale),
            self.intrinsic_height.map(scale),
            self.intrinsic_ratio,
        )
    }

    /// Resolve an image's missing natural dimensions against the consumer's
    /// default object size (for example, the destination Canvas bitmap).
    pub fn with_default_object_size(self, width: f32, height: f32) -> Self {
        let (concrete_width, concrete_height) = concrete_object_size_with_default(
            self.intrinsic_width,
            self.intrinsic_height,
            self.intrinsic_ratio,
            width,
            height,
        );
        Self {
            concrete_width,
            concrete_height,
            ..self
        }
    }

    pub fn concrete_dimensions(self) -> Option<(u32, u32)> {
        Some((
            rounded_dimension(self.concrete_width)?,
            rounded_dimension(self.concrete_height)?,
        ))
    }

    /// Conservative retained-memory charge for the tree and one immutable
    /// encoded body used for consumer-specific viewport resolution.
    pub fn retained_byte_estimate(self, encoded_len: usize) -> Option<usize> {
        let _ = self;
        encoded_len.checked_mul(9)
    }
}

/// Parsed, immutable SVG image shared by the resource owner and paint snapshots.
pub struct SvgImage {
    tree: usvg::Tree,
    encoded: Arc<[u8]>,
    metadata: SvgImageMetadata,
    fonts: SvgFonts,
}

impl SvgImage {
    /// Parse an external image at its resolved viewport. SVG absolute units
    /// remain absolute; scaling a previously resolved tree would distort them
    /// when the original resource has percentage or missing dimensions.
    pub fn with_viewport(&self, width: f32, height: f32) -> Result<Self, SvgDecodeError> {
        let metadata = SvgImageMetadata {
            concrete_width: width,
            concrete_height: height,
            ..self.metadata
        };
        parse_svg_image(Arc::clone(&self.encoded), metadata, true, &self.fonts)
    }

    pub fn tree(&self) -> &usvg::Tree {
        &self.tree
    }

    pub const fn metadata(&self) -> SvgImageMetadata {
        self.metadata
    }
}

impl std::fmt::Debug for SvgImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SvgImage")
            .field("metadata", &self.metadata)
            .field("tree_size", &self.tree.size())
            .finish()
    }
}

// Equality is resource identity. A cloned `Arc<SvgImage>` remains equal while
// independently parsed trees do not require retaining their encoded XML solely
// to support structural comparisons in paint snapshots.
impl PartialEq for SvgImage {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for SvgImage {}

#[derive(Debug, thiserror::Error)]
pub enum SvgDecodeError {
    #[error("encoded SVG contains {actual} bytes, exceeding the {max}-byte input budget")]
    EncodedBufferBudgetExceeded { actual: usize, max: usize },
    #[error("SVG source is not valid UTF-8")]
    InvalidUtf8,
    #[error("SVG source is not well-formed XML: {0}")]
    MalformedXml(String),
    #[error("SVG source has no root <svg> start tag")]
    MissingRoot,
    #[error("SVG concrete object size must be finite and positive")]
    InvalidConcreteSize,
    #[error("SVG style profile count {actual} does not match {expected} serialized elements")]
    StyleElementCount { actual: usize, expected: usize },
    #[error("SVG element nesting exceeds the supported depth of {limit}")]
    ElementNestingDepthExceeded { limit: usize },
    #[error("SVG conversion worker failed: {0}")]
    ConversionWorker(String),
    #[error("SVG tree could not be parsed: {0}")]
    Parse(#[from] usvg::Error),
}

/// Reads SVG natural sizing without constructing a vector tree.
pub fn probe_svg_image(bytes: &[u8]) -> Result<SvgImageMetadata, SvgDecodeError> {
    check_encoded_budget(bytes)?;
    let source = std::str::from_utf8(bytes).map_err(|_| SvgDecodeError::InvalidUtf8)?;
    let attributes = svg_root_attributes(source)?;
    Ok(svg_image_metadata_from_root_attributes(
        attributes.width,
        attributes.height,
        attributes.view_box,
    ))
}

/// Resolves natural SVG sizing directly from one live root element's textual
/// attributes without serializing or constructing a vector tree.
///
/// Inline-SVG layout adapters use this metadata-only boundary so geometry
/// demands can honor `width`, `height`, and `viewBox` while the expensive
/// `usvg::Tree` remains exclusive to a paint demand.
pub fn svg_image_metadata_from_root_attributes(
    width: Option<&str>,
    height: Option<&str>,
    view_box: Option<&str>,
) -> SvgImageMetadata {
    let intrinsic_width = width.and_then(svg_absolute_length);
    let intrinsic_height = height.and_then(svg_absolute_length);
    let view_box_ratio = view_box
        .and_then(svg_view_box)
        .map(|(width, height)| width / height);
    let intrinsic_ratio = intrinsic_width
        .zip(intrinsic_height)
        .filter(|(_, height)| *height > 0.0)
        .map(|(width, height)| width / height)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .or(view_box_ratio)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0);
    let (concrete_width, concrete_height) =
        concrete_object_size(intrinsic_width, intrinsic_height, intrinsic_ratio);
    SvgImageMetadata {
        intrinsic_width,
        intrinsic_height,
        intrinsic_ratio,
        concrete_width,
        concrete_height,
    }
}

pub fn decode_svg_image(bytes: &[u8]) -> Result<SvgImage, SvgDecodeError> {
    let metadata = probe_svg_image(bytes)?;
    decode_svg_image_with_metadata(bytes, metadata)
}

/// Decodes an original XML input with an embedding document's final styles.
/// Generated properties do not count towards the encoded user-input budget,
/// never become selector-visible XML attributes, and share their value storage.
pub fn decode_inline_svg_scene(
    bytes: &[u8],
    styles: &[Option<SvgElementStyle>],
    viewport: (f32, f32),
) -> Result<SvgScene, SvgDecodeError> {
    decode_inline_svg(bytes, styles, viewport, true)
}

/// Decodes the paint resource without collecting per-element geometry.
pub fn decode_inline_svg_image(
    bytes: &[u8],
    styles: &[Option<SvgElementStyle>],
    viewport: (f32, f32),
) -> Result<SvgImage, SvgDecodeError> {
    decode_inline_svg(bytes, styles, viewport, false).map(|scene| scene.image)
}

fn decode_inline_svg(
    bytes: &[u8],
    styles: &[Option<SvgElementStyle>],
    viewport: (f32, f32),
    collect_object_geometry: bool,
) -> Result<SvgScene, SvgDecodeError> {
    let (xml, depth) = parse_svg_xml(bytes)?;
    let elements = xml
        .descendants()
        .filter(Node::is_element)
        .collect::<Vec<_>>();
    if elements.len() != styles.len() {
        return Err(SvgDecodeError::StyleElementCount {
            actual: styles.len(),
            expected: elements.len(),
        });
    }
    let default_size =
        usvg::Size::from_wh(viewport.0, viewport.1).ok_or(SvgDecodeError::InvalidConcreteSize)?;
    let overrides = elements
        .iter()
        .zip(styles)
        .filter_map(|(node, style)| style.clone().map(|style| (node.id(), style)))
        .collect();
    let sources = collect_object_geometry.then(|| {
        elements
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id(), index))
            .collect::<HashMap<_, _>>()
    });
    let options = usvg::Options {
        element_styles: Some(Arc::new(overrides)),
        collect_object_geometry,
        ..SVG_FONTS.options(default_size)
    };
    let mut tree = convert_svg_tree(&xml, &options, depth)?;
    let mut objects = Vec::new();
    let mut text = Vec::new();
    if let Some(sources) = sources {
        let text_sources = xml
            .descendants()
            .filter(|node| node.is_text())
            .enumerate()
            .map(|(index, node)| (node.id(), index))
            .collect::<HashMap<_, _>>();
        for geometry in tree.take_object_geometry() {
            let rect = geometry.bounding_box;
            let t = geometry.transform;
            let bounds = [rect.x(), rect.y(), rect.width(), rect.height()];
            let transform = [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty];
            if let Some(range) = geometry.text_range {
                if let Some(&text_index) = text_sources.get(&geometry.source) {
                    text.push(SvgTextGeometry {
                        text_index,
                        utf16_range: range.start..range.end,
                        rtl: range.rtl,
                        bounds,
                        transform,
                    });
                }
            } else if let Some(&element_index) = sources.get(&geometry.source) {
                objects.push(SvgObjectGeometry {
                    element_index,
                    bounds,
                    transform,
                });
            }
        }
    }
    let metadata = SvgImageMetadata {
        intrinsic_width: Some(viewport.0),
        intrinsic_height: Some(viewport.1),
        intrinsic_ratio: Some(viewport.0 / viewport.1),
        concrete_width: viewport.0,
        concrete_height: viewport.1,
    };
    Ok(SvgScene {
        image: SvgImage {
            tree,
            encoded: Arc::from(bytes),
            metadata,
            fonts: SvgFonts::clone(&SVG_FONTS),
        },
        objects,
        text,
    })
}

/// Parses SVG after the caller has already admitted the immutable byte buffer.
pub fn decode_svg_image_with_metadata(
    bytes: &[u8],
    metadata: SvgImageMetadata,
) -> Result<SvgImage, SvgDecodeError> {
    decode_svg_image_with_fonts(bytes, metadata, &SVG_FONTS)
}

fn decode_svg_image_with_fonts(
    bytes: &[u8],
    metadata: SvgImageMetadata,
    fonts: &SvgFonts,
) -> Result<SvgImage, SvgDecodeError> {
    check_encoded_budget(bytes)?;
    parse_svg_image(Arc::from(bytes), metadata, false, fonts)
}

fn parse_svg_image(
    encoded: Arc<[u8]>,
    metadata: SvgImageMetadata,
    explicit_viewport: bool,
    fonts: &SvgFonts,
) -> Result<SvgImage, SvgDecodeError> {
    let width = metadata.concrete_width;
    let height = metadata.concrete_height;
    let empty_viewport = width == 0.0
        || height == 0.0
        || metadata.intrinsic_width == Some(0.0)
        || metadata.intrinsic_height == Some(0.0);
    // usvg requires positive tree dimensions even for an empty paint tree.
    let positive_axis = |dimension| if dimension == 0.0 { 1.0 } else { dimension };
    let default_size = usvg::Size::from_wh(positive_axis(width), positive_axis(height))
        .ok_or(SvgDecodeError::InvalidConcreteSize)?;
    let viewport_source = if explicit_viewport && !empty_viewport {
        Some(svg_with_viewport(&encoded, width, height)?)
    } else {
        None
    };
    let source = match &viewport_source {
        Some(source) => source.as_bytes(),
        None => &encoded,
    };
    let (xml, depth) = parse_svg_xml(source)?;
    let tree = convert_svg_image_tree(&xml, fonts.options(default_size), depth, empty_viewport)?;
    Ok(SvgImage {
        tree,
        encoded,
        metadata,
        fonts: SvgFonts::clone(fonts),
    })
}

fn convert_svg_image_tree(
    xml: &Document<'_>,
    mut options: usvg::Options<'_>,
    depth: usize,
    empty_viewport: bool,
) -> Result<usvg::Tree, SvgDecodeError> {
    if !empty_viewport {
        match convert_svg_tree(xml, &options, depth) {
            Err(SvgDecodeError::Parse(usvg::Error::InvalidSize)) => {}
            result => return result,
        }
    }

    // The image sizing algorithm already resolved a usable viewport when
    // an invalid root width or height was ignored. Apply it after the XML
    // cascade to preserve selectors that match the original attributes.
    let size = options.default_size;
    let mut styles = vec![
        SvgStyleProperty::new("width", &size.width().to_string()),
        SvgStyleProperty::new("height", &size.height().to_string()),
    ];
    if empty_viewport {
        styles.push(SvgStyleProperty::new("display", "none"));
    }
    options.element_styles = Some(Arc::new(HashMap::from([(
        xml.root_element().id(),
        styles.into(),
    )])));
    convert_svg_tree(xml, &options, depth)
}

/// usvg resolves a standalone root from its XML width/height attributes and
/// can shrink percentage roots to their content bounds. The embedding viewport
/// is supplied on a parsing copy, using XML token spans rather than text search.
fn svg_with_viewport(encoded: &[u8], width: f32, height: f32) -> Result<String, SvgDecodeError> {
    let source = std::str::from_utf8(encoded).map_err(|_| SvgDecodeError::InvalidUtf8)?;
    let mut root = false;
    let mut cursor = 0;
    let mut output = String::with_capacity(source.len() + 80);
    for token in xmlparser::Tokenizer::from(source) {
        match token.map_err(|error| SvgDecodeError::MalformedXml(error.to_string()))? {
            xmlparser::Token::ElementStart { local, .. } => {
                if root || local.as_str() != "svg" {
                    return Err(SvgDecodeError::MissingRoot);
                }
                root = true;
            }
            xmlparser::Token::Attribute {
                prefix,
                local,
                span,
                ..
            } if root
                && prefix.as_str().is_empty()
                && matches!(local.as_str(), "width" | "height") =>
            {
                output.push_str(&source[cursor..span.start()]);
                cursor = span.end();
            }
            xmlparser::Token::ElementEnd { span, .. } if root => {
                output.push_str(&source[cursor..span.start()]);
                output.push_str(&format!(" width=\"{width}\" height=\"{height}\""));
                output.push_str(&source[span.start()..]);
                return Ok(output);
            }
            _ => {}
        }
    }
    Err(SvgDecodeError::MissingRoot)
}

fn concrete_object_size(width: Option<f32>, height: Option<f32>, ratio: Option<f32>) -> (f32, f32) {
    concrete_object_size_with_default(
        width,
        height,
        ratio,
        DEFAULT_OBJECT_WIDTH,
        DEFAULT_OBJECT_HEIGHT,
    )
}

fn concrete_object_size_with_default(
    width: Option<f32>,
    height: Option<f32>,
    ratio: Option<f32>,
    default_width: f32,
    default_height: f32,
) -> (f32, f32) {
    match (width, height, ratio) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(ratio)) => (width, width / ratio),
        (Some(width), None, None) => (width, default_height),
        (None, Some(height), Some(ratio)) => (height * ratio, height),
        (None, Some(height), None) => (default_width, height),
        (None, None, Some(ratio)) => {
            let width_at_default_height = default_height * ratio;
            if width_at_default_height <= default_width {
                (width_at_default_height, default_height)
            } else {
                (default_width, default_width / ratio)
            }
        }
        (None, None, None) => (default_width, default_height),
    }
}

fn check_encoded_budget(bytes: &[u8]) -> Result<(), SvgDecodeError> {
    if bytes.len() > MAX_ENCODED_SVG_BYTES {
        return Err(SvgDecodeError::EncodedBufferBudgetExceeded {
            actual: bytes.len(),
            max: MAX_ENCODED_SVG_BYTES,
        });
    }
    Ok(())
}

fn parse_svg_xml(bytes: &[u8]) -> Result<(Document<'_>, usize), SvgDecodeError> {
    check_encoded_budget(bytes)?;
    let source = std::str::from_utf8(bytes).map_err(|_| SvgDecodeError::InvalidUtf8)?;
    let xml = Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|error| SvgDecodeError::MalformedXml(error.to_string()))?;

    // roxmltree 0.21.2 parses element nesting iteratively. Check the expanded
    // tree in document order before passing it to recursive SVG conversion.
    let mut previous = xml.root();
    let mut depth = 0usize;
    let mut max_depth = 0;
    for element in xml.descendants().filter(Node::is_element) {
        let parent = element.parent().expect("an XML element has a parent");
        while previous != parent {
            previous = previous
                .parent()
                .expect("the next element's parent is on the current path");
            depth -= 1;
        }
        depth += 1;
        if depth > MAX_SVG_ELEMENT_DEPTH {
            return Err(SvgDecodeError::ElementNestingDepthExceeded {
                limit: MAX_SVG_ELEMENT_DEPTH,
            });
        }
        max_depth = max_depth.max(depth);
        previous = element;
    }
    Ok((xml, max_depth))
}

fn convert_svg_tree(
    xml: &Document<'_>,
    options: &usvg::Options<'_>,
    depth: usize,
) -> Result<usvg::Tree, SvgDecodeError> {
    const CALLER_STACK_DEPTH_LIMIT: usize = 128;
    const MIN_WORKER_STACK_BYTES: usize = 16 * 1024 * 1024;
    const WORKER_STACK_BYTES_PER_ELEMENT: usize = 8 * 1024;

    let convert = || usvg::Tree::from_xmltree(xml, options).map_err(SvgDecodeError::from);
    // usvg recurses through the expanded element tree during conversion.
    // Keep shallow images on the caller's stack and reserve room for deep images.
    if depth <= CALLER_STACK_DEPTH_LIMIT {
        return convert();
    }
    // The text chunk collector's debug stack grows by over 6 KiB per nested
    // tspan. Size the worker from the validated depth to cover long text trees.
    let stack_size = (depth * WORKER_STACK_BYTES_PER_ELEMENT).max(MIN_WORKER_STACK_BYTES);
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("svg_scene".into())
            .stack_size(stack_size)
            .spawn_scoped(scope, convert)
            .map_err(|error| SvgDecodeError::ConversionWorker(error.to_string()))?
            .join()
            .map_err(|_| SvgDecodeError::ConversionWorker("thread panicked".into()))?
    })
}

#[derive(Default)]
struct SvgRootAttributes<'a> {
    width: Option<&'a str>,
    height: Option<&'a str>,
    view_box: Option<&'a str>,
}

/// Streams only the XML root start tag. This deliberately avoids constructing
/// either an XML DOM or a `usvg::Tree` on the network completion path; the
/// bounded worker performs the full parse exactly once after admission.
fn svg_root_attributes(source: &str) -> Result<SvgRootAttributes<'_>, SvgDecodeError> {
    let mut root_is_svg = false;
    let mut attributes = SvgRootAttributes::default();
    for token in xmlparser::Tokenizer::from(source) {
        match token.map_err(|error| SvgDecodeError::MalformedXml(error.to_string()))? {
            xmlparser::Token::ElementStart { local, .. } => {
                if root_is_svg || local.as_str() != "svg" {
                    return Err(SvgDecodeError::MissingRoot);
                }
                root_is_svg = true;
            }
            xmlparser::Token::Attribute {
                prefix,
                local,
                value,
                ..
            } if root_is_svg && prefix.as_str().is_empty() => match local.as_str() {
                "width" => attributes.width = Some(value.as_str()),
                "height" => attributes.height = Some(value.as_str()),
                "viewBox" => attributes.view_box = Some(value.as_str()),
                _ => {}
            },
            xmlparser::Token::ElementEnd { .. } if root_is_svg => return Ok(attributes),
            _ => {}
        }
    }
    Err(SvgDecodeError::MissingRoot)
}

fn svg_absolute_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value.ends_with('%') {
        return None;
    }
    let units = [
        ("px", 1.0_f32),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("q", 96.0 / 101.6),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
    ];
    let (number, scale) = units
        .iter()
        .find_map(|(unit, scale)| value.strip_suffix(unit).map(|number| (number, *scale)))
        .unwrap_or((value.as_str(), 1.0));
    let number = number.trim().parse::<f32>().ok()?;
    let resolved = number * scale;
    (resolved.is_finite() && resolved >= 0.0).then_some(resolved)
}

fn svg_view_box(value: &str) -> Option<(f32, f32)> {
    let mut parts = value
        .split(|ch: char| ch == ',' || ch.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .map(str::parse::<f32>);
    let _min_x = parts.next()?.ok()?;
    let _min_y = parts.next()?.ok()?;
    let width = parts.next()?.ok()?;
    let height = parts.next()?.ok()?;
    if parts.next().is_some() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    (width > 0.0 && height > 0.0).then_some((width, height))
}

fn rounded_dimension(value: f32) -> Option<u32> {
    if !value.is_finite() || value < 0.0 || value > u32::MAX as f32 {
        return None;
    }
    Some(value.round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_images_with_zero_and_negative_root_lengths_still_decode() {
        let decode = |dimensions: &str| {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" {dimensions}>
                    <rect id="shape" width="10" height="10"/>
                </svg>"#
            );
            decode_svg_image(source.as_bytes()).unwrap()
        };
        let zero_width = decode(r#"width="0""#);
        assert_eq!(zero_width.metadata().concrete_dimensions(), Some((0, 150)));
        assert!(zero_width.tree().root().children().is_empty());
        assert!(
            zero_width
                .with_viewport(10.0, 20.0)
                .unwrap()
                .tree()
                .root()
                .children()
                .is_empty()
        );

        for width in ["-4", "-400%"] {
            let image = decode(&format!(
                r#"width="{width}" height="20" viewBox="0 0 20 10""#
            ));
            assert_eq!(image.metadata().concrete_dimensions(), Some((40, 20)));
            assert!(image.tree().node_by_id("shape").is_some());
        }

        assert!(matches!(
            decode_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" width="0"><g>"#),
            Err(SvgDecodeError::MalformedXml(_))
        ));
    }

    #[test]
    fn svg_element_depth_is_bounded_before_scene_construction() {
        let svg = |groups| {
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg'>{}<rect width='1' height='1'/>{}</svg>",
                "<g>".repeat(groups),
                "</g>".repeat(groups)
            )
        };
        let at_limit = svg(4_998);
        assert_eq!(parse_svg_xml(at_limit.as_bytes()).unwrap().1, 5_000);
        let deep = svg(4_999);
        assert!(matches!(
            decode_svg_image(deep.as_bytes()),
            Err(SvgDecodeError::ElementNestingDepthExceeded { .. })
        ));
        assert!(matches!(
            decode_inline_svg_scene(deep.as_bytes(), &[], (100.0, 100.0)),
            Err(SvgDecodeError::ElementNestingDepthExceeded { .. })
        ));
    }

    #[test]
    fn svg_element_depth_includes_expanded_entity_content() {
        let svg = |groups| {
            format!(
                r#"<!DOCTYPE svg [<!ENTITY nested "{}<rect id='shape' width='1' height='1'/>{}">]>
                <svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">&nested;</svg>"#,
                "<g opacity='0.999'>".repeat(groups),
                "</g>".repeat(groups)
            )
        };
        let at_limit = svg(4_998);
        assert_eq!(parse_svg_xml(at_limit.as_bytes()).unwrap().1, 5_000);

        let groups = 768;
        let deep_renderable = svg(groups);
        let styles = vec![None; groups + 2];
        let image = decode_svg_image(deep_renderable.as_bytes()).unwrap();
        assert!(image.tree().node_by_id("shape").is_some());
        let scene =
            decode_inline_svg_scene(deep_renderable.as_bytes(), &styles, (10.0, 10.0)).unwrap();
        assert!(scene.image.tree().node_by_id("shape").is_some());

        let over_limit = svg(4_999);
        assert!(matches!(
            decode_svg_image(over_limit.as_bytes()),
            Err(SvgDecodeError::ElementNestingDepthExceeded { limit: 5_000 })
        ));
        assert!(matches!(
            decode_inline_svg_scene(over_limit.as_bytes(), &[], (10.0, 10.0)),
            Err(SvgDecodeError::ElementNestingDepthExceeded { limit: 5_000 })
        ));
        assert!(matches!(
            decode_inline_svg_image(over_limit.as_bytes(), &[], (10.0, 10.0)),
            Err(SvgDecodeError::ElementNestingDepthExceeded { limit: 5_000 })
        ));
    }

    #[test]
    fn svg_text_reaches_the_xml_depth_limit() {
        let svg = |spans| {
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='32' height='32'><text y='24' font-family='Moli Ahem'>{}M{}</text></svg>",
                "<tspan>".repeat(spans),
                "</tspan>".repeat(spans),
            )
        };
        let at_limit = svg(4_998);
        let bytes = at_limit.as_bytes();
        let fonts = fonts_with_only_ahem();
        let image = decode_svg_image_with_fonts(bytes, probe_svg_image(bytes).unwrap(), &fonts)
            .expect("text at the SVG XML depth limit must convert");
        let mut texts = Vec::new();
        text_nodes(image.tree().root(), &mut texts);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].chunks()[0].text(), "M");
        assert!(!texts[0].flattened().children().is_empty());

        let styles = vec![None; MAX_SVG_ELEMENT_DEPTH];
        decode_inline_svg_scene(bytes, &styles, (32.0, 32.0))
            .expect("inline text at the SVG XML depth limit must convert");

        let over_limit = svg(4_999);
        for result in [
            decode_svg_image(over_limit.as_bytes()).map(|_| ()),
            decode_inline_svg_scene(over_limit.as_bytes(), &[], (32.0, 32.0)).map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(SvgDecodeError::ElementNestingDepthExceeded { limit: 5_000 })
            ));
        }
    }

    #[test]
    fn inline_scene_keeps_xml_identity_without_retaining_geometry_in_the_paint_tree() {
        let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><clipPath id="empty"/></defs><rect x="10" y="20" width="30" height="40" clip-path="url(#empty)"/></svg>"##;
        let profile: SvgElementStyle = Arc::from([SvgStyleProperty::new("fill", "red")]);
        let styles = [None, None, None, Some(profile)];
        let mut scene = decode_inline_svg_scene(source, &styles, (100.0, 100.0)).unwrap();
        let shape = scene
            .objects
            .iter()
            .find(|object| object.element_index == 3)
            .unwrap();
        assert_eq!(shape.bounds, [10.0, 20.0, 30.0, 40.0]);
        assert!(
            scene.image.tree.root().children().is_empty(),
            "the clipped shape has no paint node"
        );
        assert!(
            scene.image.tree.take_object_geometry().is_empty(),
            "numeric geometry is moved out, never duplicated in the retained paint tree"
        );
        assert!(matches!(
            decode_inline_svg_scene(source, &[], (100.0, 100.0)),
            Err(SvgDecodeError::StyleElementCount { .. })
        ));
    }

    #[test]
    fn zero_natural_dimensions_preserve_view_box_ratio() {
        for (width, height) in [("0", "40"), ("80", "0"), ("0", "0")] {
            let metadata = svg_image_metadata_from_root_attributes(
                Some(width),
                Some(height),
                Some("0 0 80 40"),
            );
            assert_eq!(metadata.intrinsic_ratio, Some(2.0));
        }
    }

    #[test]
    fn consumer_viewports_resolve_percentage_roots_without_scaling_absolute_units() {
        let svg = decode_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"><rect width="1" height="1" fill="red"/></svg>"#).unwrap();
        let resized = svg.with_viewport(12.0, 8.0).unwrap();
        assert_eq!(
            (
                resized.tree().size().width(),
                resized.tree().size().height()
            ),
            (12.0, 8.0)
        );
        assert_eq!(resized.tree().root().abs_bounding_box().width(), 1.0);
        assert!(Arc::ptr_eq(&svg.encoded, &resized.encoded));
        assert_eq!(resized.metadata().intrinsic_width, None);
        assert_eq!(resized.metadata().intrinsic_height, None);
        let ratio =
            probe_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 2"/>"#)
                .unwrap()
                .with_default_object_size(12.0, 8.0);
        assert_eq!((ratio.concrete_width, ratio.concrete_height), (12.0, 6.0));
        let ratio_image = decode_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 2"><rect width="1" height="1" fill="red"/></svg>"#).unwrap();
        let resized = ratio_image.with_viewport(12.0, 8.0).unwrap();
        assert_eq!(
            (
                resized.tree().size().width(),
                resized.tree().size().height()
            ),
            (12.0, 8.0)
        );
        assert_eq!(resized.tree().root().abs_bounding_box().width(), 3.0);
    }

    #[test]
    fn metadata_preserves_natural_dimensions_and_applies_default_object_size() {
        let explicit = probe_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="2in" height="25.4mm"/>"#,
        )
        .unwrap();
        assert_eq!(explicit.intrinsic_width, Some(192.0));
        assert!((explicit.intrinsic_height.unwrap() - 96.0).abs() < 0.001);
        assert_eq!(explicit.concrete_dimensions(), Some((192, 96)));

        let ratio_only =
            probe_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"/>"#)
                .unwrap();
        assert_eq!(ratio_only.intrinsic_width, None);
        assert_eq!(ratio_only.intrinsic_height, None);
        assert_eq!(ratio_only.intrinsic_ratio, Some(1.0));
        assert_eq!(ratio_only.concrete_dimensions(), Some((150, 150)));

        let no_natural_size =
            probe_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        assert_eq!(no_natural_size.concrete_dimensions(), Some((300, 150)));

        let width_and_ratio = decode_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" viewBox="0 0 100 100"/>"#,
        )
        .unwrap();
        assert_eq!(
            (
                width_and_ratio.tree().size().width(),
                width_and_ratio.tree().size().height(),
            ),
            (200.0, 200.0)
        );
    }

    #[test]
    fn parsed_tree_retains_vector_paths_without_a_raster_surface() {
        let svg = decode_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><path d="M0 0h10v10z" fill="red"/></svg>"#,
        )
        .unwrap();
        assert_eq!(svg.metadata().concrete_dimensions(), Some((20, 10)));
        assert!(matches!(
            svg.tree().root().children(),
            [usvg::Node::Path(_)]
        ));
        assert_eq!(svg.tree().size().width(), 20.0);
        assert_eq!(svg.tree().size().height(), 10.0);
    }

    #[test]
    fn css_color4_gradient_stops_preserve_style_precedence_and_alpha() {
        let svg = decode_svg_image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
                <defs><linearGradient id="paint">
                    <stop offset="0" stop-color="#00ff00" style="stop-color:#ff0000;stop-color:color(display-p3 .5 0 0 / .5);stop-opacity:.5"/>
                    <stop offset="1" stop-color="color(display-p3 0 0 1)"/>
                </linearGradient></defs>
                <rect width="20" height="10" fill="url(#paint)"/>
            </svg>"##,
        )
        .unwrap();
        let stops = svg.tree().linear_gradients()[0].stops();
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0].color(), usvg::Color::new_rgb(140, 0, 0));
        assert!((stops[0].opacity().get() - 128.0 / 255.0 * 0.5).abs() < 1e-6);
        assert_eq!(stops[1].color(), usvg::Color::new_rgb(0, 0, 255));
    }

    #[test]
    fn css_color4_stylesheet_colors_preserve_current_color_inheritance() {
        let rules = "stop { stop-color: color(display-p3 .5 0 0); } .endpoint { stop-color: currentColor; color: color(display-p3 0 0 1); }";
        for stylesheet in [rules.to_owned(), format!("<![CDATA[{rules}]]>")] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
                    <style>{stylesheet}</style>
                    <defs><linearGradient id="paint">
                        <stop offset="0"/><stop class="endpoint" offset="1"/>
                    </linearGradient></defs>
                    <rect width="20" height="10" fill="url(#paint)"/>
                </svg>"##
            );
            let svg = decode_svg_image(source.as_bytes()).unwrap();
            let stops = svg.tree().linear_gradients()[0].stops();
            assert_eq!(stops[0].color(), usvg::Color::new_rgb(140, 0, 0));
            assert_eq!(stops[1].color(), usvg::Color::new_rgb(0, 0, 255));
        }
    }

    #[test]
    fn parsed_tree_preserves_definition_subtrees() {
        let svg = decode_svg_image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
                <defs>
                    <clipPath id="clip"><path d="M0 0h10v10z"/></clipPath>
                    <linearGradient id="paint"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient>
                </defs>
                <rect width="20" height="10" clip-path="url(#clip)" fill="url(#paint)"/>
            </svg>"##,
        )
        .unwrap();

        assert_eq!(svg.tree().clip_paths().len(), 1);
        assert_eq!(svg.tree().linear_gradients().len(), 1);
        assert_eq!(svg.tree().linear_gradients()[0].stops().len(), 2);
    }

    #[test]
    fn complex_paths_remain_available_for_vector_rendering() {
        let path = format!("M0 0{}z", "h1v1h-1v-1".repeat(62_501));
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><path d="{path}"/></svg>"#,
        );
        let svg = decode_svg_image(source.as_bytes()).unwrap();
        let usvg::Node::Path(path) = &svg.tree().root().children()[0] else {
            panic!("the vector path must remain available to the renderer");
        };

        assert!(path.data().segments().count() > 250_000);
    }

    #[test]
    fn encoded_svg_budget_is_checked_before_tree_parsing() {
        let oversized = vec![b' '; MAX_ENCODED_SVG_BYTES + 1];
        assert!(matches!(
            probe_svg_image(&oversized),
            Err(SvgDecodeError::EncodedBufferBudgetExceeded { .. })
        ));
    }

    #[test]
    fn metadata_probe_uses_the_xml_root_instead_of_matching_comment_text() {
        let metadata = probe_svg_image(
            br#"<?xml version="1.0"?><!-- <svg width="999" height="999"> --><svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>"#,
        )
        .unwrap();
        assert_eq!(metadata.concrete_dimensions(), Some((20, 10)));
        assert!(matches!(
            probe_svg_image(br#"<html><svg/></html>"#),
            Err(SvgDecodeError::MissingRoot)
        ));
    }

    #[test]
    fn parser_does_not_retain_nested_image_resources() {
        let svg = decode_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
                <image width="10" height="10" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lw2K7wAAAABJRU5ErkJggg=="/>
                <image width="10" height="10" href="/tmp/moli-must-not-read.png"/>
            </svg>"#,
        )
        .expect("unsupported nested images should be omitted, not fail the outer SVG");

        assert!(!group_contains_image(svg.tree().root()));
    }

    fn group_contains_image(group: &usvg::Group) -> bool {
        group.children().iter().any(|node| match node {
            usvg::Node::Group(group) => group_contains_image(group),
            usvg::Node::Image(_) => true,
            usvg::Node::Path(_) | usvg::Node::Text(_) => false,
        })
    }

    // A text node only survives parsing when its font resolved: usvg drops the
    // whole subtree otherwise, so "text exists and has glyph paths" is the
    // consumer-visible behavior the inline-SVG bridge depends on. These use a
    // database holding only the checked-in Ahem face, so they never depend on
    // which fonts the host has.
    fn fonts_with_only_ahem() -> SvgFonts {
        let mut database = usvg::fontdb::Database::new();
        database.load_font_data(
            include_bytes!("../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
        );
        SvgFonts::from_database(database)
    }

    fn text_nodes<'a>(group: &'a usvg::Group, found: &mut Vec<&'a usvg::Text>) {
        for node in group.children() {
            match node {
                usvg::Node::Group(group) => text_nodes(group, found),
                usvg::Node::Text(text) => found.push(text),
                usvg::Node::Path(_) | usvg::Node::Image(_) => {}
            }
        }
    }

    #[test]
    fn relative_svg_font_weights_follow_css_ranges() {
        let fonts = fonts_with_only_ahem();
        for (inherited, relative, expected) in [
            ("700", "lighter", 400),
            ("500", "bolder", 700),
            ("400", "lighter", 100),
            ("100", "bolder", 400),
            ("300", "bolder", 400),
            ("400", "bolder", 700),
            ("600", "bolder", 900),
            ("800", "lighter", 700),
            ("900", "lighter", 700),
            ("900", "bolder", 900),
            ("1", "lighter", 1),
            ("99", "lighter", 99),
            ("349.9", "bolder", 400),
            ("350", "bolder", 700),
            ("549.9", "bolder", 700),
            ("550", "bolder", 900),
            ("749.9", "lighter", 400),
            ("750", "lighter", 700),
            ("950", "bolder", 950),
            ("1000", "bolder", 1000),
        ] {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="60"
                        font-family="Moli Ahem" font-weight="{inherited}">
                    <text x="8" y="50" font-size="48" font-weight="{relative}">M</text>
                </svg>"#,
            );
            let source = source.as_bytes();
            let svg = decode_svg_image_with_fonts(
                source,
                probe_svg_image(source).expect("metadata"),
                &fonts,
            )
            .expect("relative font weight must parse");
            let mut texts = Vec::new();
            text_nodes(svg.tree().root(), &mut texts);
            assert_eq!(texts.len(), 1, "text must shape without system fonts");
            assert_eq!(
                texts[0].chunks()[0].spans()[0].font().weight(),
                expected,
                "inherited {inherited} with {relative}",
            );
        }
    }

    #[test]
    fn relative_svg_font_weights_resolve_each_ancestor_once() {
        let fonts = fonts_with_only_ahem();
        let source = br#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="60"
                font-family="Moli Ahem" font-weight="700">
            <g font-weight="lighter"><g>
                <text x="8" y="50" font-size="48" font-weight="bolder">M<tspan font-weight="lighter">M</tspan></text>
            </g></g>
        </svg>"#;
        let svg =
            decode_svg_image_with_fonts(source, probe_svg_image(source).expect("metadata"), &fonts)
                .expect("nested relative font weights must parse");
        let mut texts = Vec::new();
        text_nodes(svg.tree().root(), &mut texts);
        assert_eq!(texts.len(), 1);
        let weights: Vec<_> = texts[0]
            .chunks()
            .iter()
            .flat_map(|chunk| chunk.spans())
            .map(|span| span.font().weight())
            .collect();
        assert_eq!(weights, [700, 400]);
    }

    #[test]
    fn unstyled_text_shapes_with_an_installed_default_family() {
        let fonts = fonts_with_only_ahem();
        // `fontdb` advertises defaults this database does not contain, which is
        // the shape of the reported failure.
        assert!(!family_is_installed(&fonts.database, "Times New Roman"));
        let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="40">
                <rect width="90" height="40" fill="#087a65"/>
                <text x="10" y="26" fill="white" font-size="18">SVG OK</text>
            </svg>"##;
        let svg =
            decode_svg_image_with_fonts(source, probe_svg_image(source).expect("metadata"), &fonts)
                .expect("unstyled text must parse");

        let mut texts = Vec::new();
        text_nodes(svg.tree().root(), &mut texts);
        assert_eq!(texts.len(), 1, "text node must survive parsing");
        let glyph_paths = texts[0]
            .flattened()
            .children()
            .iter()
            .filter(|node| matches!(node, usvg::Node::Path(_)))
            .count();
        assert!(
            glyph_paths > 0,
            "text must flatten to glyph paths, got {glyph_paths}"
        );
        // The node only exists because a real face was selected: with no
        // authored family, usvg names `Options::font_family`, which must be the
        // installed face rather than an absent platform default.
        let families = texts[0].chunks()[0].spans()[0].font().families();
        assert_eq!(families.len(), 1, "{families:?}");
        assert_eq!(families[0], usvg::FontFamily::Named("Moli Ahem".to_owned()));
    }

    #[test]
    fn named_family_absent_from_disk_still_shapes_text() {
        let fonts = fonts_with_only_ahem();
        let source = br#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="40">
                <text x="10" y="26" font-family="Missing Family" font-size="18">SVG OK</text>
            </svg>"#;
        let svg =
            decode_svg_image_with_fonts(source, probe_svg_image(source).expect("metadata"), &fonts)
                .expect("an uninstalled family must not erase the text node");

        let mut texts = Vec::new();
        text_nodes(svg.tree().root(), &mut texts);
        assert_eq!(
            texts.len(),
            1,
            "text node must survive an uninstalled family"
        );
        assert!(!texts[0].flattened().children().is_empty());
    }
}
