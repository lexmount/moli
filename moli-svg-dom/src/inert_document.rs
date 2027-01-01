//! The parsed source for SVG used as an image. This entry point creates no
//! script realm, fetch authority, or owner-page styles.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Weak},
};

use moli_dom::native::{DomHost, NativeDom, NativeNodeId, ShadowRootBindingSnapshot};
use moli_image::{RasterImageMetadata, SvgDecodeError, SvgImageMetadata};
use moli_layout::{
    DocumentLayoutServices, LayoutImageContent, LayoutImageResource, LayoutSize, LayoutTransform2D,
    svg::{
        SvgPaintScene, SvgViewport,
        solver::{SvgLayoutSource, SvgReference, SvgUseInstance, collect_svg_image_scene},
    },
};
use moli_svg::{SvgAttributeState, SvgElementDescriptor, SvgPropertyId, SvgValue};
use moli_web_mime::{
    MimeSniffingContext, data_url_body_and_computed_mime_type, is_image_mime_essence,
    is_svg_image_mime_essence,
};
use parking_lot::Mutex;
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc as ServoArc,
};
use url::Url;

use crate::{inert_style::ImageStylesheets, native_source, use_tree};

const MAX_SVG_IMAGE_NODES: usize = 262_144;
const MAX_EMBEDDED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SVG_ELEMENT_DEPTH: usize = 5_000;
const MAX_EMBEDDED_SVG_DEPTH: usize = 8;

type RasterFactory<'a> =
    dyn Fn(Vec<u8>, RasterImageMetadata) -> Option<moli_layout::PaintImageResource> + 'a;

enum EmbeddedImage {
    Raster(moli_layout::PaintImageResource),
    Svg(Arc<SvgImageDocument>),
}

/// One inert NativeDom and its stylesheet rules. Each layout evaluates its
/// own viewport, while active consumers can share identical paint scenes.
pub struct SvgImageDocument {
    dom: NativeDom,
    shadow_bindings: Vec<ShadowRootBindingSnapshot>,
    root: NativeNodeId,
    metadata: SvgImageMetadata,
    stylesheets: ImageStylesheets,
    embedded_images: HashMap<NativeNodeId, EmbeddedImage>,
    embedded_bytes: usize,
    deferred_bytes: usize,
    depth: usize,
    layouts: Mutex<HashMap<[u32; 2], Weak<SvgPaintScene>>>,
}

impl fmt::Debug for SvgImageDocument {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SvgImageDocument")
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SvgImageDocumentError {
    #[error(transparent)]
    Metadata(#[from] SvgDecodeError),
    #[error("SVG image source is not UTF-8")]
    InvalidUtf8,
    #[error("SVG image source is not a well-formed SVG document")]
    InvalidDocument,
    #[error("SVG image tree exceeds the supported size")]
    TreeBudget,
}

impl SvgImageDocument {
    pub fn parse(bytes: &[u8], url: Url) -> Result<Self, SvgImageDocumentError> {
        Self::parse_with_rasters(bytes, url, &|bytes, metadata| {
            let decoded = moli_image::decode_raster_image_with_metadata(&bytes, metadata).ok()?;
            Some(Arc::new(decoded.image).into())
        })
    }

    /// Supply the host's immutable raster sources for nested data URLs.
    /// No resolver or callback is retained by the parsed document.
    pub fn parse_with_rasters(
        bytes: &[u8],
        url: Url,
        raster: &RasterFactory<'_>,
    ) -> Result<Self, SvgImageDocumentError> {
        Self::parse_document(bytes, url, MAX_EMBEDDED_IMAGE_BYTES, 0, raster)
    }

    fn parse_document(
        bytes: &[u8],
        url: Url,
        embedded_budget: usize,
        embedding_depth: usize,
        raster: &RasterFactory<'_>,
    ) -> Result<Self, SvgImageDocumentError> {
        let metadata = moli_image::probe_svg_image(bytes)?;
        let text = std::str::from_utf8(bytes).map_err(|_| SvgImageDocumentError::InvalidUtf8)?;
        let mut host = DomHost::from_dom(NativeDom::new_xml(url.clone()));
        let document = host.document_handle();
        moli_parser::XmlParser
            .parse_inert_tree_into_document(
                &mut host,
                document,
                text.trim_start_matches('\u{feff}'),
            )
            .ok_or(SvgImageDocumentError::InvalidDocument)?;
        let root = host
            .document_element_handle()
            .filter(|&node| {
                host.element(node)
                    .is_some_and(|element| element.is_svg_element("svg"))
            })
            .filter(|_| host.dom().parse_errors().is_empty())
            .ok_or(SvgImageDocumentError::InvalidDocument)?;
        let depth = checked_depth(&host, root)?;
        let stylesheets = ImageStylesheets::parse(&host, document, &url);
        let (embedded_images, embedded_bytes, deferred_bytes) =
            embedded_images(&host, embedded_budget, embedding_depth, raster);
        let initial_nodes = host.dom().len();
        use_tree::initialize_image_uses(&mut host);
        let depth = if host.dom().len() == initial_nodes {
            depth
        } else {
            checked_depth(&host, root)?
        };
        Ok(Self {
            shadow_bindings: host.snapshot_shadow_root_bindings(),
            dom: host.into_dom(),
            root,
            metadata,
            stylesheets,
            embedded_images,
            embedded_bytes,
            deferred_bytes,
            depth,
            layouts: Mutex::default(),
        })
    }

    pub const fn metadata(&self) -> SvgImageMetadata {
        self.metadata
    }

    /// Deferred pixels count towards the SVG safety limit, but their host
    /// already budgets encoded storage and charges actual pixels on demand.
    pub fn retained_byte_estimate(&self, encoded_len: usize) -> usize {
        let nodes = self
            .dom
            .len()
            .saturating_mul(size_of::<moli_dom::native::Node>());
        encoded_len
            .saturating_mul(2)
            .saturating_add(nodes)
            .saturating_add(size_of_val(self.shadow_bindings.as_slice()))
            .saturating_add(self.embedded_bytes - self.deferred_bytes)
    }

    pub fn layout(&self, size: LayoutSize) -> Option<Arc<SvgPaintScene>> {
        if [size.width, size.height]
            .into_iter()
            .any(|length| !length.is_finite() || length <= 0.0)
        {
            return None;
        }
        let key = [size.width.to_bits(), size.height.to_bits()];
        let mut layouts = self.layouts.lock();
        if let Some(scene) = layouts.get(&key).and_then(Weak::upgrade) {
            return Some(scene);
        }
        layouts.retain(|_, entry| entry.strong_count() != 0);
        let project = || self.layout_image(size);
        let scene = if self.depth <= 128 {
            project()
        } else {
            // Scene projection contains recursive group and effect processing.
            // The input walk above admits a bounded depth on small worker stacks.
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .name("svg-image-layout".into())
                    .stack_size((self.depth * 8 * 1024).max(16 * 1024 * 1024))
                    .spawn_scoped(scope, project)
                    .ok()?
                    .join()
                    .ok()?
            })
        }?;
        let scene = Arc::new(scene);
        layouts.insert(key, Arc::downgrade(&scene));
        Some(scene)
    }

    fn layout_image(&self, size: LayoutSize) -> Option<SvgPaintScene> {
        let mut host = DomHost::from_dom(self.dom.clone());
        host.restore_shadow_root_bindings(self.shadow_bindings.clone());
        let computed = self.stylesheets.compute(&host, self.root, size);
        let source = ImageLayoutSource {
            document: self,
            host: &host,
            computed,
            viewport: size,
        };
        let style = source.svg_computed_values(self.root)?;
        let has_view_box = matches!(
            host.svg_element(self.root)?.base_value(SvgPropertyId::ViewBox),
            Some(SvgAttributeState::Valid(SvgValue::ViewBox(view_box)))
                if SvgViewport::from_view_box(view_box).is_some()
        );
        // A viewBox maps to the used viewport. Images with natural dimensions
        // and no viewBox scale their natural coordinate space to that viewport.
        let geometry_size = if has_view_box {
            size
        } else {
            LayoutSize::new(
                self.metadata
                    .intrinsic_width
                    .filter(|&value| value > 0.0)
                    .unwrap_or(size.width),
                self.metadata
                    .intrinsic_height
                    .filter(|&value| value > 0.0)
                    .unwrap_or(size.height),
            )
        };
        let mut services = DocumentLayoutServices::default();
        let services = std::cell::RefCell::new(&mut services);
        let mut scene =
            collect_svg_image_scene(&source, self.root, &style, geometry_size, Some(&services))?;
        scene.transform = LayoutTransform2D::scale(
            f64::from(size.width) / f64::from(geometry_size.width),
            f64::from(size.height) / f64::from(geometry_size.height),
        )
        .concatenate(scene.transform);
        scene.project(Some(size), false).0
    }
}

impl moli_layout::svg::SvgImageSource for SvgImageDocument {
    fn metadata(&self) -> SvgImageMetadata {
        self.metadata()
    }

    fn layout(&self, viewport: LayoutSize) -> Option<Arc<SvgPaintScene>> {
        self.layout(viewport)
    }
}

fn checked_depth(host: &DomHost, root: NativeNodeId) -> Result<usize, SvgImageDocumentError> {
    if host.dom().len() > MAX_SVG_IMAGE_NODES {
        return Err(SvgImageDocumentError::TreeBudget);
    }
    let mut max_depth = 0;
    let mut pending = vec![(root, 1)];
    while let Some((node, depth)) = pending.pop() {
        if depth > MAX_SVG_ELEMENT_DEPTH {
            return Err(SvgImageDocumentError::TreeBudget);
        }
        max_depth = max_depth.max(depth);
        pending.extend(
            host.child_handles(node)
                .filter(|&child| host.element(child).is_some())
                .map(|child| (child, depth + 1)),
        );
        if let Some((shadow, _)) = host.svg_use_instance(node) {
            pending.extend(host.child_handles(shadow).map(|child| (child, depth + 1)));
        }
    }
    Ok(max_depth)
}

fn embedded_images(
    host: &DomHost,
    budget: usize,
    embedding_depth: usize,
    raster: &RasterFactory<'_>,
) -> (HashMap<NativeNodeId, EmbeddedImage>, usize, usize) {
    let mut deferred_bytes = 0;
    let mut remaining = budget;
    let images = host
        .dom()
        .nodes()
        .filter_map(|node| {
            let element = node
                .as_element()
                .filter(|element| element.is_svg_element("image"))?;
            let href = element.svg_href()?;
            if !href
                .get(..5)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
            {
                return None;
            }
            let (bytes, mime) =
                data_url_body_and_computed_mime_type(href, MimeSniffingContext::Image)?;
            if !is_image_mime_essence(&mime) || bytes.len() > remaining {
                return None;
            }
            if is_svg_image_mime_essence(&mime) {
                if embedding_depth >= MAX_EMBEDDED_SVG_DEPTH {
                    return None;
                }
                let document_charge = bytes.len().checked_mul(8)?;
                let child_budget = remaining.checked_sub(document_charge)?;
                let base = Url::parse("about:blank").expect("valid inert SVG base URL");
                let svg = SvgImageDocument::parse_document(
                    &bytes,
                    base,
                    child_budget,
                    embedding_depth + 1,
                    raster,
                )
                .ok()?;
                let cost = svg
                    .retained_byte_estimate(bytes.len())
                    .checked_add(svg.deferred_bytes)?;
                remaining = remaining.checked_sub(cost)?;
                deferred_bytes += svg.deferred_bytes;
                return Some((node.id(), EmbeddedImage::Svg(Arc::new(svg))));
            }
            let metadata = moli_image::probe_raster_image(&bytes).ok()?;
            if metadata.decoded_byte_len() > remaining {
                return None;
            }
            let image = raster(bytes, metadata)?;
            remaining -= metadata.decoded_byte_len();
            if matches!(image, moli_layout::PaintImageResource::Source(_)) {
                deferred_bytes += metadata.decoded_byte_len();
            }
            Some((node.id(), EmbeddedImage::Raster(image)))
        })
        .collect();
    (images, budget - remaining, deferred_bytes)
}

struct ImageLayoutSource<'a> {
    document: &'a SvgImageDocument,
    host: &'a DomHost,
    computed: HashMap<NativeNodeId, ServoArc<ComputedValues>>,
    viewport: LayoutSize,
}

impl SvgLayoutSource for ImageLayoutSource<'_> {
    type NodeId = NativeNodeId;

    fn descriptor(&self, node: NativeNodeId) -> Option<&'static SvgElementDescriptor> {
        self.host.element(node)?.svg_descriptor()
    }

    fn children(&self, node: NativeNodeId) -> impl Iterator<Item = NativeNodeId> + '_ {
        self.host.child_handles(node)
    }

    fn parent(&self, node: NativeNodeId) -> Option<NativeNodeId> {
        self.host.parent_node(node)
    }

    fn text(&self, node: NativeNodeId) -> Option<&str> {
        native_source::native_svg_text(self.host, node)
    }

    fn attribute(&self, node: NativeNodeId, namespace: &str, name: &str) -> Option<&str> {
        self.host.element(node)?.attribute_ns(namespace, name)
    }

    fn property(&self, node: NativeNodeId, property: SvgPropertyId) -> Option<SvgAttributeState> {
        self.host.svg_element(node)?.base_value(property)
    }

    fn root_style(&self, node: NativeNodeId) -> Option<ServoArc<ComputedValues>> {
        let document = self.host.owner_document_handle(node)?;
        self.svg_computed_values(self.host.document_element_handle_for_document(document)?)
    }

    fn svg_computed_values(&self, element: NativeNodeId) -> Option<ServoArc<ComputedValues>> {
        self.computed.get(&element).cloned()
    }

    fn css_viewport(&self) -> (Option<f64>, Option<f64>) {
        (
            Some(self.viewport.width.into()),
            Some(self.viewport.height.into()),
        )
    }

    fn computed_style_overrides_presentation_attribute(
        &self,
        style: &ComputedValues,
        property: LonghandId,
    ) -> bool {
        crate::style_values::overrides_presentation_attribute(
            self.document.stylesheets.lock(),
            style,
            property,
        )
    }

    fn resolve_reference(
        &self,
        element: NativeNodeId,
        reference: SvgReference<'_>,
    ) -> Option<NativeNodeId> {
        native_source::native_svg_reference_target(
            self.host,
            element,
            reference,
            |node| self.svg_computed_values(node),
            |style, property, url| {
                crate::style_values::specified_svg_url_is_local(
                    self.document.stylesheets.lock(),
                    style,
                    property,
                    url,
                )
            },
            |_, _, _| {},
        )
    }

    fn use_instance(&self, element: NativeNodeId) -> Option<SvgUseInstance<NativeNodeId>> {
        native_source::native_svg_use_instance(self.host, element)
    }

    fn languages(&self, _node: NativeNodeId) -> std::borrow::Cow<'_, [String]> {
        crate::default_svg_languages()
    }

    fn image(&self, element: NativeNodeId) -> Option<LayoutImageResource> {
        let source = self
            .host
            .svg_use_source_for_node(element)
            .map_or(element, |(_, source)| source);
        Some(match self.document.embedded_images.get(&source)? {
            EmbeddedImage::Raster(pixels) => LayoutImageResource {
                intrinsic_width: pixels.dimensions().0 as f32,
                intrinsic_height: pixels.dimensions().1 as f32,
                content: LayoutImageContent::Raster(pixels.clone()),
            },
            EmbeddedImage::Svg(svg) => LayoutImageResource {
                intrinsic_width: svg.metadata().concrete_width,
                intrinsic_height: svg.metadata().concrete_height,
                content: LayoutImageContent::SvgSource(svg.clone()),
            },
        })
    }

    fn max_tree_depth(&self) -> usize {
        MAX_SVG_ELEMENT_DEPTH + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_layout::{PaintColor, PaintSnapshot, PaintViewport};

    fn image(source: &[u8]) -> SvgImageDocument {
        SvgImageDocument::parse(source, Url::parse("https://example.test/tile.svg").unwrap())
            .expect("valid SVG image document")
    }

    fn snapshot(scene: &SvgPaintScene) -> PaintSnapshot {
        let size = scene.size();
        let mut snapshot = PaintSnapshot::new(
            PaintViewport::new(size.width as u32, size.height as u32, 1.0),
            PaintColor::TRANSPARENT,
        );
        scene.paint_image(&mut snapshot, LayoutTransform2D::IDENTITY);
        snapshot
    }

    fn pixels(scene: &SvgPaintScene) -> moli_paint::RasterImage {
        moli_paint::raster_snapshot(&snapshot(scene)).unwrap()
    }

    fn at(image: &moli_paint::RasterImage, x: usize, y: usize) -> [u8; 4] {
        let offset = (y * image.width as usize + x) * 4;
        image.rgba[offset..offset + 4].try_into().unwrap()
    }

    #[test]
    fn image_document_paints_typed_css_function_results() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="4">
                <style><![CDATA[
                    @function --span(--n <length>) returns <length> { result: calc(var(--n) * 2); }
                    @function --ink() returns <color> { result: red; }
                    rect { width: --span(4px); fill: --ink(); }
                ]]></style>
                <rect width="12" height="4" fill="blue"/>
            </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(12.0, 4.0)).unwrap());
        assert_eq!(at(&rendered, 7, 2), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 8, 2), [0; 4]);
    }

    #[test]
    fn image_document_uses_generic_family_defaults_for_em_lengths() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="8">
                <rect width="1em" height="4" style="font-family:monospace"/>
                <rect width="1em" height="4" y="4" style="font-family:serif"/>
            </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(20.0, 8.0)).unwrap());
        for (y, width) in [(2, 13), (6, 16)] {
            assert_eq!(at(&rendered, width - 1, y)[3], 255);
            assert_eq!(at(&rendered, width, y)[3], 0);
        }
    }

    #[test]
    fn image_document_resolves_ch_and_rch_with_local_and_root_font_metrics() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="12" style="font:20px Ahem">
                <rect width="2ch" height="4"/>
                <rect width="2ch" height="4" y="4" style="font-family:serif"/>
                <rect height="4" y="8" style="font:10px serif; width:2rch"/>
            </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(48.0, 12.0)).unwrap());
        for (y, width) in [(2, 40), (6, 20), (10, 40)] {
            assert_eq!(at(&rendered, width - 1, y)[3], 255, "row {y}");
            assert_eq!(at(&rendered, width, y)[3], 0, "row {y}");
        }
    }

    #[test]
    fn image_document_paints_use_effects_in_instance_coordinates() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32">
            <defs>
                <rect id="tile" width="20" height="8" fill="red"/>
                <symbol id="scaled" viewBox="0 0 10 4">
                    <rect width="10" height="4" fill="red"/>
                </symbol>
                <clipPath id="cut"><rect width="6" height="8"/></clipPath>
                <mask id="half" maskContentUnits="objectBoundingBox">
                    <rect width=".5" height="1" fill="white"/>
                </mask>
                <filter id="shift" filterUnits="userSpaceOnUse" x="0" y="0" width="36" height="8">
                    <feOffset dx="7"/>
                </filter>
            </defs>
            <use href="#tile" x="8" y="1" clip-path="url(#cut)"/>
            <use href="#scaled" x="8" y="11" width="20" height="8" mask="url(#half)"/>
            <use href="#scaled" x="8" y="21" width="20" height="8" filter="url(#shift)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(48.0, 32.0)).unwrap());
        for (y, left, right) in [(4, 8, 14), (14, 8, 18), (24, 15, 35)] {
            assert_eq!(at(&rendered, left - 1, y), [0; 4]);
            assert_eq!(at(&rendered, left, y), [255, 0, 0, 255]);
            assert_eq!(at(&rendered, right - 1, y), [255, 0, 0, 255]);
            assert_eq!(at(&rendered, right, y), [0; 4]);
        }
    }

    #[test]
    fn image_document_applies_root_filter_functions() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"
                style="filter: opacity(0)">
            <rect width="12" height="12" fill="red"/>
        </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(12.0, 12.0)).unwrap());
        assert_eq!(at(&rendered, 6, 6), [0; 4]);
    }

    #[test]
    fn image_document_blur_respects_the_filter_color_space() {
        let parsed = image(br##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="40">
            <defs>
                <filter id="linear" filterUnits="userSpaceOnUse" x="0" y="0" width="100" height="40">
                    <feGaussianBlur stdDeviation="4"/>
                </filter>
                <filter id="graph" filterUnits="userSpaceOnUse" x="0" y="0" width="100" height="40">
                    <feGaussianBlur stdDeviation="4" result="blurred"/>
                    <feMerge><feMergeNode in="blurred"/></feMerge>
                </filter>
                <filter id="srgb" color-interpolation-filters="sRGB"
                        filterUnits="userSpaceOnUse" x="0" y="0" width="100" height="40">
                    <feGaussianBlur stdDeviation="4"/>
                </filter>
                <g id="split">
                    <rect x="10" y="5" width="40" height="30" fill="red"/>
                    <rect x="50" y="5" width="40" height="30" fill="lime"/>
                </g>
            </defs>
            <use href="#split" filter="url(#linear)"/>
            <use href="#split" x="100" filter="url(#graph)"/>
            <use href="#split" x="200" filter="url(#srgb)"/>
        </svg>"##);
        let scene = parsed.layout(LayoutSize::new(300.0, 40.0)).unwrap();
        assert!(scene.requires_raster_tiles());
        let rendered = pixels(&scene);
        let [red, green, _, 255] = at(&rendered, 50, 20) else {
            panic!("the two colors cover the blur sample")
        };
        let [graph_red, graph_green, _, _] = at(&rendered, 150, 20);
        let [srgb_red, srgb_green, _, _] = at(&rendered, 250, 20);
        assert!(red.abs_diff(graph_red) <= 1 && green.abs_diff(graph_green) <= 1);
        assert!(red > srgb_red + 30 && green > srgb_green + 30);
    }

    #[test]
    fn image_document_uses_the_used_viewport_for_explicit_viewbox_aspect_ratios() {
        for (view_box, aspect, left, top, right, bottom) in [
            (r#"viewBox="0 0 100 100""#, "xMidYMid meet", 60, 30, 80, 50),
            (r#"viewBox="0 0 100 100""#, "xMidYMid slice", 20, 10, 60, 50),
            (r#"viewBox="0 0 100 100""#, "none", 20, 30, 60, 50),
            ("", "xMidYMid meet", 20, 30, 60, 50),
        ] {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"
                    {view_box} preserveAspectRatio="{aspect}">
                <rect x="10" y="30" width="20" height="20" fill="red"/>
            </svg>"#
            );
            let parsed = image(source.as_bytes());
            let rendered = pixels(&parsed.layout(LayoutSize::new(200.0, 100.0)).unwrap());
            assert_eq!(at(&rendered, left, top), [255, 0, 0, 255], "{aspect}");
            assert_eq!(
                at(&rendered, right - 1, bottom - 1),
                [255, 0, 0, 255],
                "{aspect}"
            );
            for (x, y) in [
                (left - 1, top),
                (left, top - 1),
                (right, top),
                (left, bottom),
            ] {
                assert_eq!(at(&rendered, x, y), [0; 4], "{aspect} at ({x}, {y})");
            }
        }
    }

    #[test]
    fn image_document_paints_the_cascaded_svg_filter_reference() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="50">
                <filter id="fx" filterUnits="userSpaceOnUse" x="0" y="0" width="80" height="50">
                    <feOffset dx="40"/>
                </filter>
                <style>#override { filter: url(#fx); }</style>
                <g fill="red">
                    <rect width="10" height="10" filter="url(#fx)" style="filter:url(#fx)"/>
                    <rect width="10" height="10" y="10" style="filter:url(#fx)"/>
                    <rect width="10" height="10" y="20" id="override" filter="url(#missing)"/>
                    <rect width="10" height="10" y="30" filter="url(#fx)" style="filter:none"/>
                    <rect width="10" height="10" y="40" style="filter:url(other.svg#fx)"/>
                </g>
            </svg>"##,
        );
        let scene = parsed.layout(LayoutSize::new(80.0, 50.0)).unwrap();
        let rendered = pixels(&scene);
        for (y, painted, empty) in [
            (5, 45, 5),
            (15, 45, 5),
            (25, 45, 5),
            (35, 5, 45),
            (45, 5, 45),
        ] {
            assert_eq!(at(&rendered, painted, y), [255, 0, 0, 255], "y={y}");
            assert_eq!(at(&rendered, empty, y), [0; 4], "y={y}");
        }
    }

    #[test]
    fn image_document_filters_can_move_intermediate_ink_outside_the_viewport_and_back() {
        for (source_x, away, primitive_region, returns) in [
            (20, 150, "", true),
            (20, 1_000_000, "", true),
            (170, -150, "", true),
            (20, 150, r#"x="0" width="100""#, false),
        ] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
                <filter id="effect" filterUnits="userSpaceOnUse" x="0" y="0" width="1000300" height="100">
                    <feOffset dx="{away}" {primitive_region} result="away"/>
                    <feOffset in="away" dx="{}" result="back"/>
                    <feMerge><feMergeNode in="back"/></feMerge>
                </filter>
                <rect x="{source_x}" y="20" width="10" height="10" fill="red" filter="url(#effect)"/>
            </svg>"##,
                20 - source_x - away
            );
            let parsed = image(source.as_bytes());
            let scene = parsed.layout(LayoutSize::new(100.0, 100.0)).unwrap();
            let rendered = pixels(&scene);
            assert_eq!(
                at(&rendered, 25, 25),
                if returns { [255, 0, 0, 255] } else { [0; 4] },
                "{source_x}, {away}"
            );
            assert_eq!(at(&rendered, 19, 25), [0; 4]);
            assert_eq!(at(&rendered, 30, 25), [0; 4]);
            let pdf = moli_paint::pdf::pdf_snapshot(
                &snapshot(&scene),
                &moli_paint::pdf::PdfOptions::default(),
            )
            .expect("PDF should allocate for the filter output region");
            assert!(pdf.starts_with(b"%PDF-"));
        }
    }

    #[test]
    fn image_document_clips_both_standard_filter_inputs_before_offset() {
        for input in ["SourceGraphic", "SourceAlpha"] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40">
                <filter id="effect" filterUnits="userSpaceOnUse" x="30" y="0" width="60" height="40">
                    <feOffset in="{input}" dx="20"/>
                </filter>
                <rect x="10" y="5" width="8" height="12" fill="red" filter="url(#effect)"/>
                <rect x="20" y="20" width="20" height="12" fill="red" filter="url(#effect)"/>
            </svg>"##
            );
            let scene = image(source.as_bytes())
                .layout(LayoutSize::new(100.0, 40.0))
                .unwrap();
            let rendered = pixels(&scene);
            assert_eq!(at(&rendered, 33, 10), [0; 4], "{input}");
            assert_eq!(at(&rendered, 45, 25), [0; 4], "{input}");
            let inside = if input == "SourceGraphic" {
                [255, 0, 0, 255]
            } else {
                [0, 0, 0, 255]
            };
            assert_eq!(at(&rendered, 55, 25), inside, "{input}");
        }
    }

    #[test]
    fn image_document_keeps_dark_colors_through_svg_offset() {
        for dx in [0, 15] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="70" height="35">
                <filter id="effect" filterUnits="userSpaceOnUse" x="0" y="0" width="70" height="35"
                        color-interpolation-filters="linearRGB"><feOffset dx="{dx}"/></filter>
                <rect x="10" y="5" width="14" height="15" fill="#060606" filter="url(#effect)"/>
            </svg>"##
            );
            let scene = image(source.as_bytes())
                .layout(LayoutSize::new(70.0, 35.0))
                .unwrap();
            let rendered = pixels(&scene);
            assert_eq!(
                at(&rendered, (15 + dx) as usize, 10),
                [6, 6, 6, 255],
                "dx={dx}"
            );
        }
    }

    #[test]
    fn image_document_uses_the_previous_filter_result_for_unresolved_inputs() {
        for inputs in [
            r#"in="SourceGraphic""#,
            r#"in="SourceGraphic" in2="future""#,
            r#"in="missing" in2="SourceGraphic""#,
        ] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12">
                <filter id="effect" filterUnits="userSpaceOnUse" x="0" y="0" width="12" height="12"
                        color-interpolation-filters="sRGB">
                    <feFlood flood-color="red"/>
                    <feComposite {inputs} operator="in"/>
                    <feColorMatrix result="future"/>
                </filter>
                <rect width="12" height="12" fill="red" fill-opacity=".5" filter="url(#effect)"/>
            </svg>"##
            );
            let parsed = image(source.as_bytes());
            let rendered = pixels(&parsed.layout(LayoutSize::new(12.0, 12.0)).unwrap());
            assert_eq!(at(&rendered, 6, 6), [255, 0, 0, 128], "{inputs}");
        }
    }

    #[test]
    fn image_document_assigns_collapsible_space_to_the_text_that_contains_it() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="188" height="68">
            <g font-family="monospace" font-size="20">
                <text><tspan x="10" y="24">A</tspan> <tspan x="150" y="24">B</tspan></text>
                <text><tspan x="10" y="58">A</tspan><tspan x="150" y="58">B</tspan></text>
            </g>
        </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(188.0, 68.0)).unwrap());
        assert!((150..168).any(|x| (38..59).any(|y| at(&rendered, x, y)[3] > 160)));
        for x in 140..188 {
            for y in 4..30 {
                assert_eq!(at(&rendered, x, y), at(&rendered, x, y + 34), "({x}, {y})");
            }
        }
    }

    #[test]
    fn image_layout_uses_its_actual_media_viewport_and_shares_matching_scenes() {
        let image = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <style>
                rect { fill: red }
                @media (min-width:40px) { rect { fill: lime } }
            </style>
            <rect width="8" height="100%"/>
        </svg>"#,
        );
        let small_size = LayoutSize::new(20.0, 20.0);
        let small = image.layout(small_size).unwrap();
        let large = image.layout(LayoutSize::new(40.0, 40.0)).unwrap();
        assert!(Arc::ptr_eq(&small, &image.layout(small_size).unwrap()));
        assert_eq!(at(&pixels(&small), 7, 5), [255, 0, 0, 255]);
        let large = pixels(&large);
        assert_eq!(at(&large, 15, 5), [0, 255, 0, 255]);
        assert_eq!(at(&large, 17, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn image_root_transform_applies_to_the_viewport_after_viewbox_mapping() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg"
                width="20" height="10" viewBox="0 0 10 5" transform="translate(5 1)">
            <rect width="4" height="4" fill="red"/>
        </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(40.0, 20.0)).unwrap());
        assert_eq!(at(&rendered, 4, 8), [0, 0, 0, 0]);
        assert_eq!(at(&rendered, 5, 1), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 20, 16), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 21, 8), [0, 0, 0, 0]);
    }

    #[test]
    fn image_document_paints_positioned_text_with_independent_fill_and_stroke_servers() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="48">
            <defs>
                <linearGradient id="green"><stop stop-color="lime"/><stop offset="1" stop-color="#00ff18"/></linearGradient>
                <linearGradient id="blue"><stop stop-color="blue"/><stop offset="1" stop-color="#1800ff"/></linearGradient>
            </defs>
            <text x="4" y="24" font-size="20" font-family="sans-serif" fill="red">A<tspan
                x="36" y="20" fill="none" stroke="url(#blue)" stroke-width="2"
                stroke-linejoin="round" stroke-dasharray="3 1">B</tspan><tspan
                x="68" y="41" fill="url(#green)" stroke="purple" stroke-width="1">C</tspan></text>
        </svg>"##,
        );
        let scene = parsed.layout(LayoutSize::new(100.0, 48.0)).unwrap();
        let snapshot = snapshot(&scene);
        let rendered = moli_paint::raster_snapshot(&snapshot).unwrap();
        let has_color =
            |xs: std::ops::Range<_>, ys: std::ops::Range<_>, accept: fn([u8; 4]) -> bool| {
                ys.into_iter()
                    .any(|y| xs.clone().any(|x| accept(at(&rendered, x, y))))
            };
        assert!(has_color(4..22, 8..25, |[r, g, b, a]| r > 200
            && g < 32
            && b < 32
            && a > 160));
        assert!(has_color(32..55, 4..23, |[r, g, b, a]| b > 200
            && r < 32
            && g < 32
            && a > 160));
        assert!(has_color(66..92, 24..44, |[r, g, b, a]| g > 200
            && r < 32
            && b < 32
            && a > 160));
        assert!(has_color(66..92, 24..44, |[r, g, b, a]| r > 64
            && g < 32
            && b > 64
            && a > 160));
        assert_eq!(at(&rendered, 25, 16), [0; 4]);
        let pdf = moli_paint::pdf::pdf_snapshot(&snapshot, &moli_paint::pdf::PdfOptions::default())
            .expect("gradient glyph coverage must export to PDF");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn image_document_preserves_xml_space_and_text_path_siblings() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="110" height="98"
                xml:space="preserve">
            <defs><path id="line" d="M37 50 H76"/></defs>
            <g font-family="monospace" font-size="16" fill="red">
                <text x="3" y="18">  A</text>
                <text x="3" y="38" xml:space="default">  A</text>
                <text x="3" y="72">A<textPath href="#line" startOffset="6">B</textPath>C</text>
                <text x="3" y="93"><tspan textLength="40" lengthAdjust="spacingAndGlyphs" rotate="20 0">AB</tspan><tspan fill="blue">C</tspan></text>
            </g>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(110.0, 98.0)).unwrap());
        let has_ink = |xs: std::ops::Range<_>, ys: std::ops::Range<_>| {
            ys.into_iter()
                .any(|y| xs.clone().any(|x| at(&rendered, x, y)[3] > 160))
        };
        assert!(!has_ink(3..16, 5..19));
        assert!(has_ink(16..38, 5..19));
        assert!(has_ink(3..16, 24..39));
        assert!(has_ink(3..16, 57..73));
        assert!(has_ink(43..59, 35..52));
        assert!(has_ink(76..92, 35..52));
        assert!(!has_ink(0..3, 74..98));
        assert!((43..59).any(|x| (76..94).any(|y| {
            let [r, g, b, a] = at(&rendered, x, y);
            b > 200 && r < 32 && g < 32 && a > 160
        })));
    }

    #[test]
    fn the_image_document_instantiates_local_references_and_keeps_external_images_inert() {
        let image = image(br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <style>@import url(https://example.test/outer.css); #tile rect { fill: currentColor }</style>
            <defs><symbol id="tile" viewBox="0 0 10 10"><rect width="10" height="10"/></symbol></defs>
            <use href="#tile" width="10" height="10" color="blue"/>
            <image x="10" width="10" height="10" href="https://example.test/outer.png"/>
        </svg>"##);
        let rendered = pixels(&image.layout(LayoutSize::new(20.0, 10.0)).unwrap());
        assert_eq!(at(&rendered, 5, 5), [0, 0, 255, 255]);
        assert_eq!(at(&rendered, 15, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn image_document_resolves_internal_xml_entities_and_bounds_expanded_depth() {
        let source = |groups| {
            format!(
                r#"<!DOCTYPE svg [<!ENTITY shape "{}<rect width='10' height='10' fill='red'/>{}">]>
                   <svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">&shape;</svg>"#,
                "<g>".repeat(groups),
                "</g>".repeat(groups),
            )
        };
        let parsed = image(source(256).as_bytes());
        let scene = parsed.layout(LayoutSize::new(10.0, 10.0)).unwrap();
        assert_eq!(at(&pixels(&scene), 5, 5), [255, 0, 0, 255]);

        let url = Url::parse("https://example.test/tile.svg").unwrap();
        let too_deep = source(MAX_SVG_ELEMENT_DEPTH - 1);
        assert!(matches!(
            SvgImageDocument::parse(too_deep.as_bytes(), url),
            Err(SvgImageDocumentError::TreeBudget)
        ));
    }

    #[test]
    fn image_document_preserves_stylesheet_colors_inside_paint_servers() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <style><![CDATA[
                stop { stop-color: color(display-p3 .5 0 0) }
                .blue { stop-color: currentColor }
            ]]></style>
            <defs color="color(display-p3 0 0 1)">
                <linearGradient id="g">
                    <stop offset=".4" style="stop-opacity:.5"/>
                    <stop offset=".6" class="blue"/>
                </linearGradient>
                <clipPath id="c"><rect width="20" height="8"/></clipPath>
            </defs>
            <rect width="20" height="10" clip-path="url(#c)" fill="url(#g)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(20.0, 10.0)).unwrap());
        let left = at(&rendered, 2, 4);
        assert!((137..=143).contains(&left[0]), "{left:?}");
        assert_eq!(left[1..], [0, 0, 128]);
        assert_eq!(at(&rendered, 17, 4), [0, 0, 255, 255]);
        assert_eq!(at(&rendered, 17, 9), [0, 0, 0, 0]);
    }

    #[test]
    fn image_document_interpolates_svg_gradient_channels_before_alpha_compositing() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="20">
            <linearGradient id="g">
                <stop stop-color="red" stop-opacity="0"/>
                <stop offset="1" stop-color="blue"/>
            </linearGradient>
            <rect width="100" height="20" fill="white"/>
            <rect width="100" height="20" fill="url(#g)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(100.0, 20.0)).unwrap());
        let actual = at(&rendered, 49, 10);
        for (channel, expected) in actual.into_iter().zip([193, 129, 192, 255]) {
            assert!(channel.abs_diff(expected) <= 2, "{actual:?}");
        }
    }

    #[test]
    fn image_document_resolves_branched_filter_inputs_and_primitive_subregions() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="12">
            <filter id="shadow" filterUnits="userSpaceOnUse" x="0" y="0" width="32" height="12"
                    color-interpolation-filters="sRGB">
                <feOffset in="SourceAlpha" dx="12" result="shape"/>
                <feFlood flood-color="blue" x="15" width="10" result="paint"/>
                <feComposite in="paint" in2="shape" operator="in" result="shadow"/>
                <feMerge><feMergeNode in="shadow"/><feMergeNode in="SourceGraphic"/></feMerge>
            </filter>
            <rect x="1" y="1" width="6" height="8" fill="red" filter="url(#shadow)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(32.0, 12.0)).unwrap());
        assert_eq!(at(&rendered, 3, 5), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 14, 5), [0, 0, 0, 0]);
        assert_eq!(at(&rendered, 16, 5), [0, 0, 255, 255]);
        assert_eq!(at(&rendered, 22, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn image_document_paints_inert_embedded_raster_and_vector_images() {
        let parsed = image(br#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="10">
            <image width="10" height="10" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAwAAAAMCAIAAADZF8uwAAAAFUlEQVR4nGP4z8BAEBFWMapoABQBAPuQj3FCf3VbAAAAAElFTkSuQmCC"/>
            <image x="10" width="10" height="10" href="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20viewBox='0%200%2010%2010'%3E%3Crect%20width='10'%20height='10'%20fill='lime'/%3E%3C/svg%3E"/>
            <image x="20" width="10" height="10" href="https://example.test/outer.png"/>
        </svg>"#);
        let rendered = pixels(&parsed.layout(LayoutSize::new(30.0, 10.0)).unwrap());
        assert_eq!(at(&rendered, 5, 5), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 15, 5), [0, 255, 0, 255]);
        assert_eq!(at(&rendered, 25, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn image_document_paints_root_background_across_the_viewport() {
        let size = LayoutSize::new(20.0, 20.0);
        let empty = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 5 1"
                style="background-color: green"/>"#,
        );
        let rendered = pixels(&empty.layout(size).unwrap());
        assert!(
            rendered
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|&p| p == [0, 128, 0, 255])
        );

        let layered = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="5 6 2 1"
                style="color:blue; background:currentColor; opacity:.5">
                <rect x="5" y="6" width="2" height="1" fill="red"/>
            </svg>"#,
        );
        let rendered = pixels(&layered.layout(size).unwrap());
        assert_eq!(at(&rendered, 0, 0), [0, 0, 255, 128]);
        assert_eq!(at(&rendered, 10, 10), [255, 0, 0, 128]);
        assert_eq!(at(&rendered, 19, 19), [0, 0, 255, 128]);

        let hidden = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" style="visibility:hidden; background:blue"/>"#,
        );
        assert_eq!(at(&pixels(&hidden.layout(size).unwrap()), 10, 10), [0; 4]);
    }

    #[test]
    fn image_document_paints_root_opacity_as_one_group() {
        let parsed = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8" style="opacity:.5">
            <rect width="8" height="8" fill="blue"/><rect x="4" width="8" height="8" fill="red"/>
        </svg>"#,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(12.0, 8.0)).unwrap());
        assert_eq!(at(&rendered, 2, 4), [0, 0, 255, 128]);
        assert_eq!(at(&rendered, 6, 4), [255, 0, 0, 128]);
        assert_eq!(at(&rendered, 10, 4), [255, 0, 0, 128]);

        let hidden = image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8" style="display:none; background:red">
            <rect width="12" height="8" fill="red"/>
        </svg>"#,
        );
        let rendered = pixels(&hidden.layout(LayoutSize::new(12.0, 8.0)).unwrap());
        assert!(rendered.rgba.iter().all(|&channel| channel == 0));
    }

    #[test]
    fn image_document_intersects_nested_clips_and_unions_the_clipped_children() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="12">
            <clipPath id="child"><rect x="6" width="6" height="12"/></clipPath>
            <clipPath id="outer"><rect x="9" width="10" height="12"/></clipPath>
            <clipPath id="combined" clip-path="url(#outer)">
                <rect width="16" height="12" clip-path="url(#child)"/>
                <rect x="15" width="9" height="12"/>
            </clipPath>
            <rect width="32" height="12" fill="red" clip-path="url(#combined)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(32.0, 12.0)).unwrap());
        for x in 0..32 {
            let expected = if (9..12).contains(&x) || (15..19).contains(&x) {
                [255, 0, 0, 255]
            } else {
                [0, 0, 0, 0]
            };
            assert_eq!(at(&rendered, x, 5), expected, "pixel {x}");
        }
    }

    #[test]
    fn nested_object_box_clips_use_their_own_reference_boxes() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="16">
            <clipPath id="top" clipPathUnits="objectBoundingBox">
                <rect width="1" height=".5"/>
            </clipPath>
            <clipPath id="left" clipPathUnits="objectBoundingBox">
                <rect width=".5" height="1"/>
            </clipPath>
            <clipPath id="window" clipPathUnits="objectBoundingBox" clip-path="url(#top)">
                <rect x=".125" y=".25" width=".5" height=".5" clip-path="url(#left)"/>
            </clipPath>
            <rect x="2" y="2" width="16" height="8" fill="red" clip-path="url(#window)"/>
            <rect x="20" width="24" height="16" fill="red" clip-path="url(#window)"/>
        </svg>"##,
        );
        let scene = parsed.layout(LayoutSize::new(48., 16.)).unwrap();
        let snapshot = snapshot(&scene);
        // The source and destination layers must use the target's coordinates.
        // Leaving these bounds normalized changes coverage at rotated edges.
        let regions: Vec<_> = snapshot
            .fragments
            .iter()
            .filter_map(|fragment| {
                if let moli_layout::PaintFragment::PushLayer { clip, .. } = fragment {
                    Some(clip.bounds())
                } else {
                    None
                }
            })
            .collect();
        let first = moli_layout::LayoutRect::new(4., 4., 8., 4.);
        let second = moli_layout::LayoutRect::new(23., 4., 12., 8.);
        assert_eq!(regions, [first, first, second, second]);
        let rendered = moli_paint::raster_snapshot(&snapshot).unwrap();
        for y in 0..16 {
            for x in 0..48 {
                let painted = ((4..8).contains(&x) && (4..6).contains(&y))
                    || ((23..29).contains(&x) && (4..8).contains(&y));
                let expected = if painted { [255, 0, 0, 255] } else { [0; 4] };
                assert_eq!(at(&rendered, x, y), expected, "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn object_box_masks_keep_non_scaling_strokes_in_viewport_units() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="16">
            <mask id="band" maskContentUnits="objectBoundingBox">
                <g><path d="M0 .5H1" fill="none" stroke="white" stroke-width="2"
                    vector-effect="non-scaling-stroke"/></g>
            </mask>
            <rect x="2" width="12" height="8" fill="red" mask="url(#band)"/>
            <rect x="18" width="20" height="16" fill="red" mask="url(#band)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(40., 16.)).unwrap());
        for (x, start) in [(8, 3), (28, 7)] {
            for y in 0..16 {
                let expected = if (start..start + 2).contains(&y) {
                    [255, 0, 0, 255]
                } else {
                    [0; 4]
                };
                assert_eq!(at(&rendered, x, y), expected, "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn shared_svg_resources_respect_each_consumers_mapping_and_context_paint() {
        let parsed = image(br##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32">
            <clipPath id="left" clipPathUnits="objectBoundingBox">
                <rect width="0.5" height="1"/>
            </clipPath>
            <mask id="top" maskContentUnits="objectBoundingBox">
                <rect width="1" height="0.5" fill="white"/>
            </mask>
            <pattern id="tile" width="0.5" height="1" patternContentUnits="objectBoundingBox">
                <rect width="0.25" height="1" fill="lime"/>
            </pattern>
            <marker id="dot" markerUnits="userSpaceOnUse" markerWidth="6" markerHeight="6">
                <rect width="6" height="6" fill="context-stroke"/>
            </marker>
            <rect width="16" height="16" fill="url(#tile)" clip-path="url(#left)" mask="url(#top)"/>
            <rect x="20" width="24" height="20" fill="url(#tile)" clip-path="url(#left)" mask="url(#top)"/>
            <g marker-start="url(#dot)">
                <path d="M0 24h12" stroke="red"/>
                <path d="M20 24h12" stroke="blue"/>
            </g>
        </svg>"##);
        let rendered = pixels(&parsed.layout(LayoutSize::new(48., 32.)).unwrap());
        for y in 0..20 {
            for x in 0..48 {
                let painted = (x < 4 && y < 8) || ((20..26).contains(&x) && y < 10);
                let expected = if painted { [0, 255, 0, 255] } else { [0; 4] };
                assert_eq!(at(&rendered, x, y), expected, "pixel ({x}, {y})");
            }
        }
        assert_eq!(at(&rendered, 3, 27), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 23, 27), [0, 0, 255, 255]);
    }

    #[test]
    fn image_document_layers_masks_on_mask_contents() {
        let parsed = image(br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="12">
            <mask id="inner" mask-type="alpha"><rect x="8" width="8" height="12" fill="black"/></mask>
            <mask id="outer" mask="url(#inner)">
                <g mask="url(#inner)"><rect width="32" height="12" fill="white"/></g>
                <rect x="22" width="8" height="12" fill="white"/>
            </mask>
            <rect width="32" height="12" fill="red" mask="url(#outer)"/>
        </svg>"##);
        let rendered = pixels(&parsed.layout(LayoutSize::new(32.0, 12.0)).unwrap());
        assert_eq!(at(&rendered, 5, 5), [0, 0, 0, 0]);
        assert_eq!(at(&rendered, 11, 5), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 18, 5), [0, 0, 0, 0]);
        assert_eq!(at(&rendered, 25, 5), [255, 0, 0, 255]);
    }

    #[test]
    fn image_document_includes_markers_in_single_shape_masks() {
        let parsed = image(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="70" height="40">
            <marker id="marker" markerUnits="userSpaceOnUse" markerWidth="45" markerHeight="25">
                <rect x="20" width="10" height="10" fill="white"/>
            </marker>
            <mask id="mask" mask-type="alpha" maskUnits="userSpaceOnUse"
                  x="0" y="0" width="70" height="40">
                <path d="M10 10 L20 10 L10 20 Z" fill="white" marker-start="url(#marker)"/>
            </mask>
            <rect width="70" height="40" fill="blue"/>
            <rect width="70" height="40" fill="red" mask="url(#mask)"/>
        </svg>"##,
        );
        let rendered = pixels(&parsed.layout(LayoutSize::new(70.0, 40.0)).unwrap());
        assert_eq!(at(&rendered, 12, 12), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 32, 12), [255, 0, 0, 255]);
        assert_eq!(at(&rendered, 25, 12), [0, 0, 255, 255]);
    }
}
