//! The parsed source for SVG used as an image. This entry point creates no
//! script realm, fetch authority, or owner-page styles.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Weak},
};

use moli_css_parse::CssNumericContext;
use moli_dom::native::{DomHost, NativeDom, NativeNodeId};
use moli_image::{MAX_SVG_ELEMENT_DEPTH, RgbaImage, SvgDecodeError, SvgImageMetadata};
use moli_layout::{
    DocumentLayoutServices, LayoutImageResource, LayoutSize, LayoutTransform2D,
    svg::{SvgPaintScene, SvgSceneNode, SvgViewport},
};
use moli_svg::SvgLengthUnit;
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

use crate::{SvgLayoutSource, collect_svg_input, inert_style::ImageStylesheets, use_tree};

const MAX_SVG_IMAGE_NODES: usize = 262_144;
const MAX_EMBEDDED_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// One inert NativeDom and its stylesheet rules. Each layout evaluates its
/// own viewport, while active consumers can share identical paint scenes.
pub struct SvgImageDocument {
    dom: NativeDom,
    root: NativeNodeId,
    metadata: SvgImageMetadata,
    stylesheets: ImageStylesheets,
    embedded_rasters: HashMap<NativeNodeId, Arc<RgbaImage>>,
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
        let embedded_rasters = embedded_rasters(&host);
        Ok(Self {
            dom: host.into_dom(),
            root,
            metadata,
            stylesheets,
            embedded_rasters,
            depth,
            layouts: Mutex::default(),
        })
    }

    pub const fn metadata(&self) -> SvgImageMetadata {
        self.metadata
    }

    /// Counts the fixed node storage and decoded embedded pixels in addition
    /// to the encoded-source estimate for attributes and stylesheets.
    pub fn retained_byte_estimate(&self, encoded_len: usize) -> usize {
        let nodes = self
            .dom
            .len()
            .saturating_mul(size_of::<moli_dom::native::Node>());
        let pixels = self
            .embedded_rasters
            .values()
            .map(|image| image.rgba.len())
            .sum::<usize>();
        encoded_len
            .saturating_mul(2)
            .saturating_add(nodes)
            .max(encoded_len.saturating_mul(8))
            .saturating_add(pixels)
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
        use_tree::initialize_image_uses(&mut host);
        let computed = self.stylesheets.compute(&host, self.root, size);
        let source = ImageLayoutSource {
            document: self,
            host: &host,
            computed,
            viewport: size,
        };
        let style = source.svg_computed_values(self.root)?;
        let geometry_size = LayoutSize::new(
            self.metadata
                .intrinsic_width
                .filter(|&value| value > 0.0)
                .unwrap_or(size.width),
            self.metadata
                .intrinsic_height
                .filter(|&value| value > 0.0)
                .unwrap_or(size.height),
        );
        let mut services = DocumentLayoutServices::default();
        let services = std::cell::RefCell::new(&mut services);
        let mut input =
            collect_svg_input(&source, self.root, &style, geometry_size, Some(&services))?;
        input.scene.clips_overflow = true;
        input.scene.transform = LayoutTransform2D::scale(
            f64::from(size.width) / f64::from(geometry_size.width),
            f64::from(size.height) / f64::from(geometry_size.height),
        )
        .concatenate(input.scene.transform);
        input.scene.project(Some(size), false).0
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
    }
    Ok(max_depth)
}

fn embedded_rasters(host: &DomHost) -> HashMap<NativeNodeId, Arc<RgbaImage>> {
    let mut remaining = MAX_EMBEDDED_IMAGE_BYTES;
    host.dom()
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
            if !is_image_mime_essence(&mime) || is_svg_image_mime_essence(&mime) {
                return None;
            }
            let metadata = moli_image::probe_raster_image(&bytes).ok()?;
            if metadata.decoded_byte_len() > remaining {
                return None;
            }
            let image = moli_image::decode_raster_image_with_metadata(&bytes, metadata)
                .ok()?
                .image;
            remaining -= image.rgba.len();
            Some((node.id(), Arc::new(image)))
        })
        .collect()
}

struct ImageLayoutSource<'a> {
    document: &'a SvgImageDocument,
    host: &'a DomHost,
    computed: HashMap<NativeNodeId, ServoArc<ComputedValues>>,
    viewport: LayoutSize,
}

impl<'dom> SvgLayoutSource<'dom> for ImageLayoutSource<'dom> {
    fn dom_host(&self) -> &'dom DomHost {
        self.host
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

    fn length_context(&self, element: NativeNodeId, _unit: SvgLengthUnit) -> CssNumericContext {
        let font_size = |node| {
            self.computed.get(&node).map(|style| {
                f64::from(
                    style
                        .effective_zoom
                        .unzoom(style.clone_font_size().computed_size().px()),
                )
            })
        };
        let font_size_px = font_size(element);
        CssNumericContext {
            font_size_px,
            root_font_size_px: font_size(self.document.root),
            line_height_px: font_size_px.map(|size| size * 1.2),
            viewport_width_px: Some(self.viewport.width.into()),
            viewport_height_px: Some(self.viewport.height.into()),
            ..Default::default()
        }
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

    fn specified_svg_url_is_local(
        &self,
        style: &ComputedValues,
        property: LonghandId,
        url: &Url,
    ) -> Option<bool> {
        crate::style_values::specified_svg_url_is_local(
            self.document.stylesheets.lock(),
            style,
            property,
            url,
        )
    }

    fn image(&self, element: NativeNodeId) -> Option<LayoutImageResource> {
        let source = self
            .host
            .svg_use_source_for_node(element)
            .map_or(element, |(_, source)| source);
        let pixels = self.document.embedded_rasters.get(&source)?.clone();
        Some(LayoutImageResource {
            intrinsic_width: pixels.width as f32,
            intrinsic_height: pixels.height as f32,
            pixels: Some(pixels),
            svg: None,
            svg_scene: None,
        })
    }

    fn foreign_object(
        &self,
        _element: NativeNodeId,
        _style: &ComputedValues,
        _viewport: SvgViewport,
        _services: &mut DocumentLayoutServices,
        _element_index: usize,
        _elements: &mut Vec<NativeNodeId>,
    ) -> Option<SvgSceneNode> {
        None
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

    fn pixels(scene: &SvgPaintScene) -> moli_paint::RasterImage {
        let size = scene.size();
        let mut snapshot = PaintSnapshot::new(
            PaintViewport::new(size.width as u32, size.height as u32, 1.0),
            PaintColor::TRANSPARENT,
        );
        scene.paint_image(&mut snapshot, LayoutTransform2D::IDENTITY);
        moli_paint::raster_snapshot(&snapshot).unwrap()
    }

    fn at(image: &moli_paint::RasterImage, x: usize, y: usize) -> [u8; 4] {
        let offset = (y * image.width as usize + x) * 4;
        image.rgba[offset..offset + 4].try_into().unwrap()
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
}
