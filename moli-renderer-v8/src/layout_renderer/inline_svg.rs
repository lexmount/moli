use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::HashSet,
    sync::Arc,
};

use moli_layout::{
    DocumentLayoutServices, InlineSvgGeometry, InlineSvgInput, LayoutImageContent,
    LayoutImageResource, LayoutQuad, LayoutSize, ReplacedMetrics, ResolvedLayoutStyle,
    svg::SvgViewport,
};
use moli_svg_layout::{SvgForeignObjectLayout, SvgLayoutSource, collect_svg_input};
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc as ServoArc,
};

use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, Element},
    native_bridge::{PageScriptHost, element::StyleObservation},
};

pub(crate) struct PageSvgLayoutSource<'a, 'host> {
    runtime: &'host PageScriptHost,
    reads: &'a RefCell<StyleObservation<'host>>,
    depends_on_document: Cell<bool>,
}

impl<'a, 'host> PageSvgLayoutSource<'a, 'host> {
    pub(crate) fn new(
        runtime: &'host PageScriptHost,
        reads: &'a RefCell<StyleObservation<'host>>,
    ) -> Self {
        Self {
            runtime,
            reads,
            depends_on_document: Cell::new(false),
        }
    }

    pub(crate) fn text_geometry(
        &self,
        handle: DomHandle,
        viewport: SvgViewport,
    ) -> Option<moli_svg_layout::SvgTextGeometry> {
        let document = self.dom_host().owner_document_handle(handle)?;
        self.runtime
            .with_inline_svg_text_services(document, |services| {
                moli_svg_layout::prepare_svg_text_geometry(self, handle, viewport, services?)
            })
    }

    pub(crate) fn image_intrinsic_size(&self, handle: DomHandle) -> Option<(f32, f32)> {
        self.runtime.image_resource_intrinsic_size(handle)
    }
}

impl<'host> SvgLayoutSource<'host> for PageSvgLayoutSource<'_, 'host> {
    fn dom_host(&self) -> &'host DomHost {
        self.runtime.dom_host()
    }

    fn svg_computed_values(&self, element: DomHandle) -> Option<ServoArc<ComputedValues>> {
        if self.runtime.dom_host().element(element).is_some_and(|tag| {
            matches!(tag.local_name(), "use" | "text" | "image" | "foreignObject")
        }) {
            self.depends_on_document.set(true);
        }
        self.reads.borrow_mut().svg_computed_values(element)
    }

    fn css_viewport(&self) -> (Option<f64>, Option<f64>) {
        let viewport = self.runtime.style_viewport();
        (viewport.width, viewport.height)
    }

    fn computed_style_overrides_presentation_attribute(
        &self,
        style: &ComputedValues,
        property: LonghandId,
    ) -> bool {
        self.runtime
            .computed_style_overrides_presentation_attribute(style, property)
    }

    fn specified_svg_url_is_local(
        &self,
        style: &ComputedValues,
        property: LonghandId,
        url: &url::Url,
    ) -> Option<bool> {
        self.depends_on_document.set(true);
        self.runtime
            .specified_svg_url_is_local(style, property, url)
    }

    fn languages(&self, element: DomHandle) -> Cow<'_, [String]> {
        self.depends_on_document.set(true);
        self.runtime
            .owner_dispatch_scope_for_node(element)
            .and_then(|scope| {
                self.runtime
                    .document_resource_loader_for_dispatch_scope(scope)
            })
            .map_or_else(moli_svg_layout::default_svg_languages, |loader| {
                Cow::Owned(
                    loader
                        .request_client()
                        .effective_browser_identity()
                        .languages()
                        .to_vec(),
                )
            })
    }

    fn image(&self, element: DomHandle) -> Option<LayoutImageResource> {
        self.runtime.ready_image_for_layout(element)
    }

    fn foreign_object(
        &self,
        element: DomHandle,
        style: &ComputedValues,
        viewport: SvgViewport,
        services: &mut DocumentLayoutServices,
        element_index: usize,
        elements: &mut Vec<DomHandle>,
    ) -> Option<SvgForeignObjectLayout> {
        super::inline_svg_html::layout_svg_foreign_object(
            self.reads,
            element,
            style,
            viewport,
            services,
            element_index,
            elements,
        )
    }
}

pub(super) fn replaced_metrics(element: &Element) -> ReplacedMetrics {
    let metadata = moli_image::svg_image_metadata_from_root_attributes(
        element.attribute("width").map(intrinsic_size_attribute),
        element.attribute("height").map(intrinsic_size_attribute),
        element.attribute("viewBox"),
    );
    ReplacedMetrics {
        intrinsic_width: metadata.intrinsic_width,
        intrinsic_height: metadata.intrinsic_height,
        attribute_width: None,
        attribute_height: None,
        intrinsic_ratio: metadata.intrinsic_ratio,
    }
}

fn intrinsic_size_attribute(value: &str) -> &str {
    // Negative intrinsic lengths are zero, not a missing natural dimension
    // that can fall back to 300x150. Keep this in natural sizing so author CSS
    // (including min-width/height) still determines the final scene viewport.
    // Percentages have no intrinsic length and retain their existing fallback.
    if moli_svg::parse_length(value).is_some_and(|length| {
        length.value.is_finite()
            && length.value < 0.0
            && length.unit != moli_svg::SvgLengthUnit::Percentage
    }) {
        "0"
    } else {
        value
    }
}

pub(crate) type SvgGeometry = Vec<InlineSvgGeometry<DomHandle>>;

#[cfg(test)]
thread_local! { static SCENE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
thread_local! { static SOLVE_COUNT: Cell<usize> = const { Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn scene_count() -> usize {
    SCENE_COUNT.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn solve_count() -> usize {
    SOLVE_COUNT.with(Cell::get)
}

pub(crate) fn pending_svg_geometry(
    runtime: &PageScriptHost,
    tree: &moli_layout::FrozenLayoutTree<DomHandle>,
    sources: impl Iterator<Item = DomHandle>,
) -> Vec<(DomHandle, LayoutSize)> {
    if !tree.has_svg_viewports() {
        return Vec::new();
    }
    let host = runtime.dom_host();
    let dom = host.dom();
    let mut seen = HashSet::new();
    sources
        .filter_map(|source| {
            // Object quads belong to elements. Nested SVGs use the nearest
            // ancestor that acquired a measured CSS viewport of its own.
            dom.element(source)?;
            let mut node = source;
            while let Some(parent) = dom.parent_node(node) {
                let parent = host.shadow_root_host(parent).unwrap_or(parent);
                if dom
                    .element(parent)
                    .is_some_and(|element| element.is_svg_element("svg"))
                    && let Some(size) = tree.pending_svg_viewport(parent)
                {
                    return Some((parent, size));
                }
                node = parent;
            }
            None
        })
        .filter(|(root, _)| seen.insert(*root))
        .collect()
}

pub(crate) fn prepare_svg_geometry(
    runtime: &PageScriptHost,
    document: DomHandle,
    viewport: moli_layout::LayoutViewport,
    pending: Vec<(DomHandle, LayoutSize)>,
) -> SvgGeometry {
    let reads = RefCell::new(super::style_resolver::layout_style_read_scope(
        runtime, document, viewport, None,
    ));
    runtime.with_inline_svg_text_services(document, |services| {
        let text_services = services.map(RefCell::new);
        pending
            .into_iter()
            .map(|(node, size)| {
                let computed = reads.borrow_mut().read(node).computed_values();
                let input = computed
                    .and_then(|computed| {
                        let style = ResolvedLayoutStyle::from_stylo(computed);
                        collect_input(runtime, node, &style, size, &reads, text_services.as_ref())
                    })
                    .map(Arc::new);
                InlineSvgGeometry {
                    root: node,
                    objects: input.as_deref().map_or_else(Vec::new, project_geometry),
                    input,
                }
            })
            .collect()
    })
}

pub(super) fn collect_input<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    root_style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
    reads: &RefCell<StyleObservation<'host>>,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<InlineSvgInput<DomHandle>> {
    #[cfg(test)]
    SOLVE_COUNT.with(|count| count.set(count.get() + 1));
    let source = PageSvgLayoutSource::new(runtime, reads);
    let mut input = collect_svg_input(
        &source,
        root,
        root_style.stylo_computed_values()?,
        viewport,
        text_services,
    )?;
    input.depends_on_document = source.depends_on_document.get();
    Some(input)
}

pub(crate) fn project_geometry(input: &InlineSvgInput<DomHandle>) -> Vec<(DomHandle, LayoutQuad)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    input.project(None, true).1
}

pub(crate) fn project_paint(
    input: &InlineSvgInput<DomHandle>,
    viewport: LayoutSize,
    collect_geometry: bool,
) -> Option<(LayoutImageResource, Vec<(DomHandle, LayoutQuad)>)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    let (paint, objects) = input.project(Some(viewport), collect_geometry);
    Some((
        LayoutImageResource {
            intrinsic_width: viewport.width,
            intrinsic_height: viewport.height,
            content: LayoutImageContent::SvgScene(Arc::new(paint?)),
        },
        objects,
    ))
}

#[cfg(feature = "devtools")]
pub(crate) fn solve_svg_layout(
    runtime: &PageScriptHost,
    source_root: DomHandle,
    document_viewport: moli_layout::LayoutViewport,
    node: DomHandle,
    style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
) -> Option<Arc<InlineSvgInput<DomHandle>>> {
    let document = runtime.layout_document_for_source(source_root)?;
    let reads = RefCell::new(super::style_resolver::layout_style_read_scope(
        runtime,
        document,
        document_viewport,
        None,
    ));
    runtime.with_inline_svg_text_services(document, |services| {
        let text_services = services.map(RefCell::new);
        collect_input(
            runtime,
            node,
            style,
            viewport,
            &reads,
            text_services.as_ref(),
        )
        .map(Arc::new)
    })
}
