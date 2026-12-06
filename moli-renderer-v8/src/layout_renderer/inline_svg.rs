#[cfg(test)]
use std::cell::Cell;
use std::{borrow::Cow, cell::RefCell, collections::HashSet, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, InlineSvgSolveOptions, LayoutImageContent, LayoutImageResource,
    LayoutQuad, LayoutSize, ReplacedMetrics, ResolvedLayoutStyle, SvgEmbeddedLayoutPass,
    SvgIdLookup, SvgLayoutResult, SvgLayoutUpdate, SvgReferenceDependencies,
    svg::{
        SvgViewport,
        solver::{
            SvgBoundsKind, SvgForeignObjectLayout, SvgLayoutSource, SvgReference, SvgTextGeometry,
            SvgUseInstance, collect_svg_input_reusing, prepare_svg_text_geometry,
            svg_element_bounds,
        },
    },
};
use moli_svg::{SvgAttributeState, SvgElementDescriptor, SvgLength, SvgPropertyId};
use moli_svg_dom::{
    native_svg_hit_target, native_svg_reference_target, native_svg_text, native_svg_use_instance,
};
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc as ServoArc,
};

use crate::{
    context_bootstrap::svg_runtime::sampled_svg_geometry_length,
    document_runtime::DomHandle,
    dom::native::{DomHost, Element},
    native_bridge::{PageScriptHost, element::StyleObservation},
};

pub(crate) struct PageSvgLayoutSource<'a, 'host> {
    runtime: &'host PageScriptHost,
    reads: &'a RefCell<StyleObservation<'host>>,
    references: RefCell<ReferenceObservation>,
    embedded: RefCell<Option<SvgEmbeddedLayoutPass<'a, DomHandle>>>,
    sample_geometry_lengths: bool,
}

#[derive(Default)]
struct ReferenceObservation {
    targets: HashSet<DomHandle>,
    id_lookups: HashSet<SvgIdLookup<DomHandle>>,
    recheck_on_document_change: bool,
}

impl ReferenceObservation {
    fn finish(self, dom: &DomHost) -> Option<SvgReferenceDependencies<DomHandle>> {
        if self.targets.is_empty() && self.id_lookups.is_empty() && !self.recheck_on_document_change
        {
            return None;
        }
        // Child-list damage records the parent. Deletion or relocation can
        // sever the ancestor path before the next layout observes the change.
        let parent = |node| dom.parent_node(node).or_else(|| dom.shadow_root_host(node));
        let mut ancestors = HashSet::new();
        for &target in &self.targets {
            for node in std::iter::successors(parent(target), |&node| parent(node)) {
                if !ancestors.insert(node) {
                    break;
                }
            }
        }
        for &target in &self.targets {
            let Some(document) = dom.owner_document_handle(target) else {
                continue;
            };
            let parent = |node| crate::dom_presentation::flat_parent(dom, document, node);
            for node in std::iter::successors(parent(target), |&node| parent(node)) {
                ancestors.insert(node);
            }
        }
        Some(SvgReferenceDependencies {
            targets: self.targets.into_iter().collect(),
            ancestors: ancestors.into_iter().collect(),
            id_lookups: self.id_lookups.into_iter().collect(),
            recheck_on_document_change: self.recheck_on_document_change,
        })
    }
}

impl<'a, 'host> PageSvgLayoutSource<'a, 'host> {
    pub(crate) fn new(
        runtime: &'host PageScriptHost,
        reads: &'a RefCell<StyleObservation<'host>>,
    ) -> Self {
        Self {
            runtime,
            reads,
            references: RefCell::default(),
            embedded: RefCell::default(),
            sample_geometry_lengths: false,
        }
    }

    pub(crate) fn for_geometry_query(
        runtime: &'host PageScriptHost,
        reads: &'a RefCell<StyleObservation<'host>>,
        handle: DomHandle,
    ) -> Self {
        Self {
            sample_geometry_lengths: runtime.has_svg_geometry_length_animations(handle),
            ..Self::new(runtime, reads)
        }
    }

    pub(crate) fn text_geometry(
        &self,
        handle: DomHandle,
        viewport: SvgViewport,
    ) -> Option<SvgTextGeometry> {
        #[cfg(test)]
        DOM_QUERY_SOLVE_COUNT.with(|count| count.set(count.get() + 1));
        let document = self.dom_host().owner_document_handle(handle)?;
        self.runtime
            .with_inline_svg_text_services(document, |services| {
                prepare_svg_text_geometry(self, handle, viewport, services?)
            })
    }

    pub(crate) fn dom_host(&self) -> &'host DomHost {
        self.runtime.dom_host()
    }

    pub(crate) fn retained_metrics(
        &self,
        node: DomHandle,
        prepare_scene: bool,
    ) -> Option<moli_layout::SvgDomMetrics> {
        self.runtime.retained_svg_dom_metrics(node, prepare_scene)
    }

    pub(crate) fn samples_geometry_lengths(&self) -> bool {
        self.sample_geometry_lengths
    }

    pub(crate) fn element_bounds(
        &self,
        handle: DomHandle,
        computed: &ComputedValues,
        viewport: SvgViewport,
        kind: SvgBoundsKind,
    ) -> Option<moli_svg::SvgGeometryBox> {
        #[cfg(test)]
        DOM_QUERY_SOLVE_COUNT.with(|count| count.set(count.get() + 1));
        let document = self.dom_host().owner_document_handle(handle)?;
        self.runtime
            .with_inline_svg_text_services(document, |services| {
                let services = services.map(RefCell::new);
                svg_element_bounds(self, handle, computed, viewport, kind, services.as_ref())
            })
    }
}

impl SvgLayoutSource for PageSvgLayoutSource<'_, '_> {
    type NodeId = DomHandle;

    fn descriptor(&self, node: DomHandle) -> Option<&'static SvgElementDescriptor> {
        self.dom_host().element(node)?.svg_descriptor()
    }

    fn children(&self, node: DomHandle) -> impl Iterator<Item = DomHandle> + '_ {
        self.dom_host().child_handles(node)
    }

    fn parent(&self, node: DomHandle) -> Option<DomHandle> {
        self.dom_host().parent_node(node)
    }

    fn invalidation_parent(&self, node: DomHandle) -> Option<DomHandle> {
        let dom = self.dom_host();
        dom.assigned_slot_for_node(node)
            .or_else(|| dom.parent_node(node))
            .or_else(|| dom.shadow_root_host(node))
    }

    fn text(&self, node: DomHandle) -> Option<&str> {
        native_svg_text(self.dom_host(), node)
    }

    fn attribute(&self, node: DomHandle, namespace: &str, name: &str) -> Option<&str> {
        self.dom_host().element(node)?.attribute_ns(namespace, name)
    }

    fn property(&self, node: DomHandle, property: SvgPropertyId) -> Option<SvgAttributeState> {
        self.dom_host().svg_element(node)?.base_value(property)
    }

    fn sampled_geometry_length(
        &self,
        node: DomHandle,
        property: SvgPropertyId,
    ) -> Option<SvgLength> {
        if self.sample_geometry_lengths {
            sampled_svg_geometry_length(self.runtime, node, property)
        } else {
            None
        }
    }

    fn root_style(&self, node: DomHandle) -> Option<ServoArc<ComputedValues>> {
        let dom = self.dom_host();
        let document = dom.owner_document_handle(node)?;
        self.svg_computed_values(dom.document_element_handle_for_document(document)?)
    }

    fn svg_computed_values(&self, element: DomHandle) -> Option<ServoArc<ComputedValues>> {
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

    fn resolve_reference(
        &self,
        element: DomHandle,
        reference: SvgReference<'_>,
    ) -> Option<DomHandle> {
        let mut observed_lookup = false;
        let target = native_svg_reference_target(
            self.dom_host(),
            element,
            reference,
            |node| self.svg_computed_values(node),
            |style, property, url| {
                self.runtime
                    .specified_svg_url_is_local(style, property, url)
            },
            |scope, id, target| {
                observed_lookup = true;
                self.references.borrow_mut().id_lookups.insert(SvgIdLookup {
                    scope,
                    id: Arc::from(id),
                    target,
                });
            },
        );
        if let Some(target) = target {
            let source = self
                .dom_host()
                .svg_use_source_for_node(target)
                .map_or(target, |(_, source)| source);
            self.references.borrow_mut().targets.insert(source);
        } else if !observed_lookup {
            self.references.borrow_mut().recheck_on_document_change = true;
        }
        target
    }

    fn observe_references<T>(
        &self,
        solve: impl FnOnce() -> T,
    ) -> (T, Option<SvgReferenceDependencies<DomHandle>>) {
        let parent = self.references.take();
        let output = solve();
        let references = self.references.replace(parent);
        (output, references.finish(self.dom_host()))
    }

    fn use_instance(&self, element: DomHandle) -> Option<SvgUseInstance<DomHandle>> {
        if let Some((_, instance)) = self.dom_host().svg_use_instance(element) {
            self.references
                .borrow_mut()
                .targets
                .insert(instance.source_root());
        }
        native_svg_use_instance(self.dom_host(), element)
    }

    fn hit_target(&self, element: DomHandle) -> Option<DomHandle> {
        native_svg_hit_target(self.dom_host(), element)
    }

    fn languages(&self, element: DomHandle) -> Cow<'_, [String]> {
        self.runtime
            .owner_dispatch_scope_for_node(element)
            .and_then(|scope| {
                self.runtime
                    .document_resource_loader_for_dispatch_scope(scope)
            })
            .map_or_else(moli_svg_dom::default_svg_languages, |loader| {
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

    fn image_intrinsic_size(&self, handle: DomHandle) -> Option<(f32, f32)> {
        self.runtime.image_resource_intrinsic_size(handle)
    }

    fn foreign_object(
        &self,
        element: DomHandle,
        size: LayoutSize,
        clips_overflow: bool,
        services: &mut DocumentLayoutServices,
    ) -> Option<SvgForeignObjectLayout<DomHandle>> {
        super::inline_svg_html::layout_svg_foreign_object(
            self.reads,
            element,
            size,
            clips_overflow,
            services,
            self.embedded.borrow_mut().as_mut(),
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

pub(crate) type SvgGeometry = Vec<SvgLayoutUpdate<DomHandle>>;

#[cfg(test)]
thread_local! { static SCENE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
thread_local! { static SOLVE_COUNT: Cell<usize> = const { Cell::new(0) }; }

#[cfg(test)]
thread_local! { static DOM_QUERY_SOLVE_COUNT: Cell<usize> = const { Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn dom_query_solve_count() -> usize {
    DOM_QUERY_SOLVE_COUNT.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn scene_count() -> usize {
    SCENE_COUNT.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn solve_count() -> usize {
    SOLVE_COUNT.with(Cell::get)
}

pub(super) fn has_embedded_svg_viewports(runtime: &PageScriptHost, root: DomHandle) -> bool {
    let dom = runtime.dom_host();
    dom.dom()
        .light_subtree_handles(root, false)
        .filter(|&node| {
            dom.element(node)
                .is_some_and(|element| element.is_svg_element("foreignObject"))
        })
        .any(|foreign_object| {
            // Embedded CSS lays out slot assignments from outside the authored subtree.
            let children = |node| crate::dom_presentation::flat_children(dom, foreign_object, node);
            let mut pending = children(foreign_object);
            while let Some(node) = pending.pop() {
                let Some(element) = dom.element(node) else {
                    continue;
                };
                if element.is_svg_element("svg") {
                    return true;
                }
                pending.extend(children(node));
            }
            false
        })
}

pub(super) fn required_embedded_css_svg_roots(
    runtime: &PageScriptHost,
    document: DomHandle,
    layout_root: DomHandle,
) -> HashSet<DomHandle> {
    let host = runtime.dom_host();
    let sources = crate::observer_runtime::resize_observer_sampling_sources(runtime);
    #[cfg(feature = "devtools")]
    let sources = sources
        .into_iter()
        .chain(runtime.watched_wheel_scroll_sources(document));
    let mut roots = HashSet::new();
    for source in sources {
        if host.owner_document_handle(source) != Some(document) {
            continue;
        }
        let ancestors = std::iter::successors(Some(source), |&node| {
            crate::dom_presentation::flat_parent(host, layout_root, node)
        });
        let mut inside_foreign_object = false;
        for node in ancestors.skip(1) {
            let Some(element) = host.element(node) else {
                continue;
            };
            if element.is_svg_element("foreignObject") {
                inside_foreign_object = true;
            } else if inside_foreign_object && element.is_svg_element("svg") {
                roots.insert(node);
            }
        }
    }
    roots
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
    let mut seen = HashSet::new();
    sources
        .filter_map(|source| {
            // Nested SVGs use the nearest ancestor that acquired a measured
            // CSS viewport of its own. Text nodes only have CSS fragments
            // when their nearest SVG ancestor is a foreignObject.
            let source_node = host.node(source)?;
            let mut needs_css_owner = source_node.is_text();
            if !needs_css_owner && !source_node.is_element() {
                return None;
            }
            let mut node = source;
            while let Some(parent) =
                crate::dom_presentation::flat_parent(host, tree.source_root(), node)
            {
                if let Some(element) = host.element(parent) {
                    if needs_css_owner && element.namespace() == moli_svg::SVG_NAMESPACE {
                        if !element.is_svg_element("foreignObject") {
                            return None;
                        }
                        needs_css_owner = false;
                    }
                    if element.is_svg_element("svg")
                        && let Some(size) = tree.pending_svg_viewport(parent)
                    {
                        return Some((parent, size));
                    }
                }
                node = parent;
            }
            None
        })
        .filter(|(root, _)| seen.insert(*root))
        .collect()
}

#[cfg(feature = "ace-protocol")]
pub(crate) fn prepare_svg_geometry(
    runtime: &PageScriptHost,
    document: DomHandle,
    viewport: moli_layout::LayoutViewport,
    pending: Vec<(DomHandle, LayoutSize)>,
) -> SvgGeometry {
    runtime.with_inline_svg_text_services(document, |services| {
        prepare_svg_geometry_for_layout(runtime, document, viewport, pending, None, services)
    })
}

pub(crate) fn prepare_svg_geometry_for_layout(
    runtime: &PageScriptHost,
    document: DomHandle,
    viewport: moli_layout::LayoutViewport,
    pending: Vec<(DomHandle, LayoutSize)>,
    work: Option<&moli_layout::RetainedLayoutWorld<DomHandle>>,
    services: Option<&mut DocumentLayoutServices>,
) -> SvgGeometry {
    let reads = RefCell::new(super::style_resolver::layout_style_read_scope(
        runtime, document, viewport, None,
    ));
    let text_services = services.map(RefCell::new);
    pending
        .into_iter()
        .map(|(node, size)| {
            let solve = |style: &ResolvedLayoutStyle,
                         size,
                         options: InlineSvgSolveOptions<'_, DomHandle>| {
                collect_input(
                    runtime,
                    node,
                    style,
                    size,
                    &reads,
                    text_services.as_ref(),
                    options,
                )
                .map(Arc::new)
            };
            let input = if let Some(work) = work {
                work.resolve_inline_svg_input(node, solve)
            } else {
                let computed = reads.borrow_mut().read(node).computed_values();
                computed.and_then(|computed| {
                    let style = ResolvedLayoutStyle::from_stylo(computed);
                    solve(&style, size, InlineSvgSolveOptions::default())
                })
            };
            SvgLayoutUpdate {
                root: node,
                objects: input.as_deref().map_or_else(Vec::new, project_geometry),
                result: input,
            }
        })
        .collect()
}

pub(super) fn collect_input<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    root_style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
    reads: &RefCell<StyleObservation<'host>>,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
    options: InlineSvgSolveOptions<'_, DomHandle>,
) -> Option<SvgLayoutResult<DomHandle>> {
    #[cfg(test)]
    SOLVE_COUNT.with(|count| count.set(count.get() + 1));
    let source = PageSvgLayoutSource::new(runtime, reads);
    *source.embedded.borrow_mut() = options.embedded;
    collect_svg_input_reusing(
        &source,
        root,
        root_style.stylo_computed_values()?,
        viewport,
        text_services,
        options.reuse,
    )
}

pub(crate) fn project_geometry(input: &SvgLayoutResult<DomHandle>) -> Vec<(DomHandle, LayoutQuad)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    input.project(None, true).1
}

pub(crate) fn project_paint(
    input: &SvgLayoutResult<DomHandle>,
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
pub(crate) fn solve_svg_layout<'host>(
    runtime: &'host PageScriptHost,
    reads: &RefCell<StyleObservation<'host>>,
    node: DomHandle,
    style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
    options: InlineSvgSolveOptions<'_, DomHandle>,
    services: &mut DocumentLayoutServices,
) -> Option<Arc<SvgLayoutResult<DomHandle>>> {
    collect_input(
        runtime,
        node,
        style,
        viewport,
        reads,
        Some(&RefCell::new(services)),
        options,
    )
    .map(Arc::new)
}
