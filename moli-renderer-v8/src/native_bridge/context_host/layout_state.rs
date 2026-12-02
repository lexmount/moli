use std::collections::HashMap;

use moli_layout::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutError, LayoutPoint, LayoutViewport,
    RetainedLayoutWorld, ScrollProjectionRefresh,
};

use super::layout_snapshot::LatestLayoutTreeCache;
#[cfg(feature = "devtools")]
use super::layout_snapshot::PublishedFrameGeometry;
use crate::{
    css_resource_urls::{CompletedStylesheetWebFont, StylesheetLoadBlockingResource},
    document_runtime::DomHandle,
    script_vm::web_fonts::{
        DocumentWebFontCompletion, DocumentWebFontState, PreparedStylesheetResourceLoad,
    },
    style_engine::{StyleViewport, StylesheetResourceGeneration, StyloStyleEnvironment},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InferredFrameStyleViewportCacheKey {
    pub(super) dom_version: u64,
    pub(super) parent_style_epoch: u64,
    pub(super) parent_viewport: StyleViewport,
    pub(super) environment: StyloStyleEnvironment,
}

#[derive(Clone, Copy, Debug)]
struct CachedInferredFrameStyleViewport {
    key: InferredFrameStyleViewportCacheKey,
    viewport: StyleViewport,
}

/// Layout-facing state whose lifetime is bounded by exactly one main Document.
///
/// `ScriptVm` outlives `document.open()`, so the main-document owner
/// transition replaces this value explicitly. This state owns the latest
/// frozen layout tree, retained working tree, and document font/text services.
/// Embedded documents receive separate Parley services so a main-document
/// `@font-face` registration cannot leak across the browsing-context boundary.
/// The single snapshot slot records the exact root Document it was built for;
/// embedded Document member trees remain recursively owned by that same
/// snapshot instead of becoming separately keyed cache entries.
#[derive(Default)]
pub(super) struct DocumentLayoutState {
    services: DocumentLayoutServices,
    embedded_document_services: HashMap<DomHandle, DocumentLayoutServices>,
    web_fonts: DocumentWebFontState,
    // Allocated only when a child has enabled font resource work. The existing
    // child Parley service remains the sole owner of its registered fonts.
    #[expect(
        clippy::box_collection,
        reason = "Keep the per-Page field pointer-sized when child font loading is unused"
    )]
    embedded_web_fonts: Option<Box<HashMap<DomHandle, DocumentWebFontState>>>,
    visual_state_generation: u64,
    latest_layout: LatestLayoutTreeCache,
    /// The working tree for this publication and the next Realtime pass.
    /// The frozen tree remains available while the next pass owns the world.
    retained_layout: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    #[cfg(test)]
    retained_layout_metrics: Option<crate::layout_renderer::NativeLayoutWorkingSetMetrics>,
    /// Last used content viewport published by each live iframe owner's
    /// parent layout. Blink keeps the equivalent size on LocalFrameView; it is
    /// separate from the single latest-tree slot because a later fresh layout
    /// may replace that slot while the frame view remains live.
    frame_viewports: HashMap<DomHandle, LayoutViewport>,
    /// Authored-size fallback used before parent layout publishes an exact
    /// iframe content viewport. The dependency key makes clean style reads
    /// cheap without turning this into independently valid layout state.
    inferred_frame_style_viewports: HashMap<DomHandle, CachedInferredFrameStyleViewport>,
    #[cfg(test)]
    inferred_frame_style_viewport_cache_hits: u64,
    #[cfg(test)]
    inferred_frame_style_viewport_cache_misses: u64,
}

impl DocumentLayoutState {
    /// Both conditions are required: a request can own a slot before its
    /// stylesheet generation is published, while an empty published manifest
    /// still records reconciliation state that later mutations must advance.
    pub(super) fn web_font_sidecar_is_pristine(
        &self,
        document: DomHandle,
        main_document: DomHandle,
    ) -> bool {
        self.web_fonts_for_document(document, main_document)
            .is_none_or(DocumentWebFontState::is_pristine)
    }

    pub(super) fn web_font_resources_are_current(
        &self,
        document: DomHandle,
        main_document: DomHandle,
        generation: StylesheetResourceGeneration,
    ) -> bool {
        self.web_fonts_for_document(document, main_document)
            .is_some_and(|fonts| fonts.resources_are_current(generation))
    }

    pub(super) fn publish_web_font_resource_generation(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        generation: StylesheetResourceGeneration,
    ) {
        let fonts = if document == main_document {
            &mut self.web_fonts
        } else {
            self.embedded_web_fonts
                .get_or_insert_with(Default::default)
                .entry(document)
                .or_default()
        };
        // An empty manifest needs a revision, but no text/layout service.
        fonts.publish_resource_generation(generation);
    }

    fn web_fonts_for_document(
        &self,
        document: DomHandle,
        main_document: DomHandle,
    ) -> Option<&DocumentWebFontState> {
        if document == main_document {
            Some(&self.web_fonts)
        } else {
            self.embedded_web_fonts.as_ref()?.get(&document)
        }
    }

    fn with_web_fonts_for_document<T>(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        consume: impl FnOnce(&mut DocumentWebFontState, &mut DocumentLayoutServices) -> T,
    ) -> T {
        if document == main_document {
            return consume(&mut self.web_fonts, &mut self.services);
        }
        let fonts = self
            .embedded_web_fonts
            .get_or_insert_with(Default::default)
            .entry(document)
            .or_default();
        let services = self.embedded_document_services.entry(document).or_default();
        consume(fonts, services)
    }

    pub(super) fn retire_embedded_document_fonts(&mut self, document: DomHandle) {
        if let Some(fonts) = &mut self.embedded_web_fonts {
            if fonts.remove(&document).is_some() {
                self.embedded_document_services.remove(&document);
            }
            if fonts.is_empty() {
                self.embedded_web_fonts = None;
            }
        }
    }

    pub(super) const fn visual_state_generation(&self) -> u64 {
        self.visual_state_generation
    }

    pub(super) fn mark_visual_state_dirty(&mut self) {
        self.visual_state_generation = self.visual_state_generation.saturating_add(1);
    }

    pub(crate) fn with_services_for_document<T>(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        consume: impl FnOnce(
            &mut DocumentLayoutServices,
            &mut HashMap<DomHandle, DocumentLayoutServices>,
        ) -> T,
    ) -> T {
        if document == main_document {
            return consume(&mut self.services, &mut self.embedded_document_services);
        }

        // Remove the exact child service while its recursive pass runs so the
        // same map can lend distinct services to nested documents. Reinsert on
        // every ordinary Result path; no pointer into the map escapes.
        let mut services = self
            .embedded_document_services
            .remove(&document)
            .unwrap_or_default();
        let output = consume(&mut services, &mut self.embedded_document_services);
        self.embedded_document_services.insert(document, services);
        output
    }

    pub(super) fn retain_live_embedded_document_services(
        &mut self,
        mut is_live: impl FnMut(DomHandle) -> bool,
    ) {
        self.embedded_document_services
            .retain(|document, _| is_live(*document));
        if let Some(fonts) = &mut self.embedded_web_fonts {
            fonts.retain(|document, _| is_live(*document));
            if fonts.is_empty() {
                self.embedded_web_fonts = None;
            }
        }
    }

    pub(super) fn latest_layout(
        &self,
        document: DomHandle,
    ) -> Option<&FrozenLayoutTree<DomHandle>> {
        self.latest_layout.get(document)
    }

    pub(super) fn latest_layout_for_root(
        &self,
        root: DomHandle,
    ) -> Option<&FrozenLayoutTree<DomHandle>> {
        self.latest_layout.get_for_root(root)
    }

    pub(super) fn append_svg_geometry(
        &mut self,
        root: DomHandle,
        scenes: crate::layout_renderer::SvgGeometry,
    ) -> Result<(), LayoutError> {
        self.latest_layout.append_svg_geometry(root, scenes)
    }

    #[cfg(feature = "devtools")]
    pub(super) fn frame_geometry(&self) -> Option<&std::rc::Rc<PublishedFrameGeometry>> {
        self.latest_layout.frame_geometry()
    }

    pub(super) fn publish_latest_layout(
        &mut self,
        document: DomHandle,
        tree: FrozenLayoutTree<DomHandle>,
        retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
        retain_paint: bool,
        #[cfg(test)] metrics: crate::layout_renderer::NativeLayoutWorkingSetMetrics,
        #[cfg(feature = "devtools")] frame_geometry: PublishedFrameGeometry,
    ) {
        self.retained_layout = retained;
        #[cfg(test)]
        {
            self.retained_layout_metrics = Some(metrics);
        }
        if !retain_paint {
            self.discard_full_screen_paint();
        }
        self.latest_layout.publish(
            document,
            tree,
            #[cfg(feature = "devtools")]
            frame_geometry,
        );
    }

    pub(super) fn clear_inline_svg_content(&mut self) {
        self.latest_layout.clear_inline_svg_geometry();
        if let Some(retained) = &mut self.retained_layout {
            retained.clear_inline_svg_images();
        }
    }

    pub(super) fn take_retained_layout(&mut self) -> Option<Box<RetainedLayoutWorld<DomHandle>>> {
        self.retained_layout.take()
    }

    #[cfg(test)]
    pub(super) fn retained_layout_for_test(&self) -> Option<&RetainedLayoutWorld<DomHandle>> {
        self.retained_layout.as_deref()
    }

    pub(super) fn discard_screen_paint(&mut self) {
        if let Some(retained) = &mut self.retained_layout {
            if retained.can_reuse_layout() {
                retained.discard_paint();
            } else {
                self.retained_layout = None;
            }
        }
    }

    pub(super) fn discard_full_screen_paint(&mut self) {
        if self
            .retained_layout
            .as_ref()
            .is_some_and(|world| world.has_full_paint())
        {
            self.discard_screen_paint();
        }
    }

    #[cfg(feature = "devtools")]
    pub(super) fn retained_screen_paint(
        &self,
        document: DomHandle,
    ) -> Option<(
        &FrozenLayoutTree<DomHandle>,
        &RetainedLayoutWorld<DomHandle>,
    )> {
        let retained = self.retained_layout.as_ref()?;
        if !retained.has_paint() {
            return None;
        }
        Some((self.latest_layout(document)?, retained))
    }

    pub(super) fn update_repaint_styles(
        &mut self,
        styles: Vec<(
            DomHandle,
            style::servo_arc::Arc<style::properties::ComputedValues>,
        )>,
    ) -> bool {
        self.retained_layout
            .as_mut()
            .is_some_and(|retained| retained.update_repaint_styles(styles))
    }

    pub(super) fn update_screen_style_projection(
        &mut self,
        document: DomHandle,
        styles: Vec<(
            DomHandle,
            style::servo_arc::Arc<style::properties::ComputedValues>,
        )>,
        scroll_offset: impl Fn(DomHandle) -> LayoutPoint,
    ) -> bool {
        let (Some(previous), Some(retained)) = (
            self.latest_layout.get(document),
            self.retained_layout.as_mut(),
        ) else {
            return false;
        };
        let Some(tree) = retained.project_screen_styles(previous, styles, scroll_offset) else {
            return false;
        };
        self.latest_layout.replace_projection(tree);
        self.mark_visual_state_dirty();
        true
    }

    pub(super) fn retire_embedded_layout(&mut self, frame: DomHandle) {
        if let Some(retained) = &mut self.retained_layout {
            retained.retire_embedded_layout(frame);
        }
    }

    pub(super) fn has_reusable_layout(&self) -> bool {
        self.retained_layout
            .as_ref()
            .is_some_and(|retained| retained.can_reuse_layout())
    }

    #[cfg(test)]
    pub(super) fn retained_layout_metrics_for_test(
        &self,
    ) -> Option<crate::layout_renderer::NativeLayoutWorkingSetMetrics> {
        if !self.has_reusable_layout() {
            return None;
        }
        self.retained_layout_metrics
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(super) fn has_retained_paint_for_test(&self) -> bool {
        self.retained_layout
            .as_ref()
            .is_some_and(|retained| retained.has_full_paint())
    }

    pub(super) fn refresh_scroll_projection(
        &mut self,
        document: DomHandle,
        offset: impl Fn(DomHandle) -> LayoutPoint,
        #[cfg(feature = "devtools")] frame_geometry: impl FnOnce(
            &FrozenLayoutTree<DomHandle>,
        ) -> PublishedFrameGeometry,
    ) -> Result<ScrollProjectionRefresh, LayoutError> {
        self.latest_layout.refresh_scroll_projection(
            document,
            offset,
            #[cfg(feature = "devtools")]
            frame_geometry,
        )
    }

    pub(super) fn clear_latest_layout(&mut self) {
        self.latest_layout.clear();
        self.retained_layout = None;
        self.mark_visual_state_dirty();
    }

    pub(super) fn frame_viewport(&self, frame: DomHandle) -> Option<LayoutViewport> {
        self.frame_viewports.get(&frame).copied()
    }

    pub(super) fn retire_frame_viewport(&mut self, frame: DomHandle) {
        self.frame_viewports.remove(&frame);
        self.inferred_frame_style_viewports.remove(&frame);
    }

    pub(super) fn inferred_frame_style_viewport(
        &mut self,
        frame: DomHandle,
        key: InferredFrameStyleViewportCacheKey,
    ) -> Option<StyleViewport> {
        let viewport = self
            .inferred_frame_style_viewports
            .get(&frame)
            .filter(|cached| cached.key == key)
            .map(|cached| cached.viewport);
        #[cfg(test)]
        if viewport.is_some() {
            self.inferred_frame_style_viewport_cache_hits = self
                .inferred_frame_style_viewport_cache_hits
                .saturating_add(1);
        } else {
            self.inferred_frame_style_viewport_cache_misses = self
                .inferred_frame_style_viewport_cache_misses
                .saturating_add(1);
        }
        viewport
    }

    pub(super) fn publish_inferred_frame_style_viewport(
        &mut self,
        frame: DomHandle,
        key: InferredFrameStyleViewportCacheKey,
        viewport: StyleViewport,
    ) {
        self.inferred_frame_style_viewports
            .insert(frame, CachedInferredFrameStyleViewport { key, viewport });
    }

    pub(super) fn update_frame_viewports(
        &mut self,
        updates: impl IntoIterator<Item = (DomHandle, Option<LayoutViewport>)>,
    ) -> bool {
        let mut changed = false;
        for (frame, viewport) in updates {
            match viewport {
                Some(viewport) => {
                    if self.frame_viewports.get(&frame) != Some(&viewport) {
                        self.frame_viewports.insert(frame, viewport);
                        changed = true;
                    }
                }
                None => {
                    changed |= self.frame_viewports.remove(&frame).is_some();
                }
            }
        }
        changed
    }

    pub(super) fn retain_live_frame_viewports(
        &mut self,
        mut is_live: impl FnMut(DomHandle) -> bool,
    ) {
        self.frame_viewports.retain(|frame, _| is_live(*frame));
        self.inferred_frame_style_viewports
            .retain(|frame, _| is_live(*frame));
    }

    #[cfg(test)]
    pub(super) fn inferred_frame_style_viewport_cache_observability(&self) -> (u64, u64, usize) {
        (
            self.inferred_frame_style_viewport_cache_hits,
            self.inferred_frame_style_viewport_cache_misses,
            self.inferred_frame_style_viewports.len(),
        )
    }

    #[cfg(test)]
    pub(super) fn latest_layout_observability(
        &self,
    ) -> Option<(DomHandle, moli_layout::LayoutTreeRetentionMetrics)> {
        self.latest_layout.observability()
    }

    pub(super) fn retain_active_slots<'a>(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        resources: impl IntoIterator<Item = &'a StylesheetLoadBlockingResource>,
    ) -> bool {
        if document == main_document {
            return self
                .web_fonts
                .retain_active_slots(resources, &mut self.services);
        }
        let mut resources = resources.into_iter().peekable();
        if resources.peek().is_some() {
            return self.with_web_fonts_for_document(document, main_document, |fonts, services| {
                fonts.retain_active_slots(resources, services)
            });
        }
        if let Some(fonts) = self
            .embedded_web_fonts
            .as_mut()
            .and_then(|fonts| fonts.get_mut(&document))
            && let Some(services) = self.embedded_document_services.get_mut(&document)
        {
            return fonts.retain_active_slots(resources, services);
        }
        false
    }

    pub(super) fn admit(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        resource: StylesheetLoadBlockingResource,
    ) -> PreparedStylesheetResourceLoad {
        // Ready faces are revisited by read-only font projections.
        self.with_web_fonts_for_document(document, main_document, |fonts, services| {
            fonts.admit(resource, services)
        })
    }

    pub(super) fn observe_font(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        font: &crate::css_resource_urls::StylesheetWebFont,
    ) -> crate::font_loading::FontFaceLoad {
        let fonts = if document == main_document {
            &mut self.web_fonts
        } else {
            self.embedded_web_fonts
                .get_or_insert_with(Default::default)
                .entry(document)
                .or_default()
        };
        fonts.observe(font)
    }

    pub(super) fn complete(
        &mut self,
        document: DomHandle,
        main_document: DomHandle,
        terminal: CompletedStylesheetWebFont,
    ) -> DocumentWebFontCompletion {
        // A stale completion must not recreate an already-retired sidecar.
        if self
            .web_fonts_for_document(document, main_document)
            .is_none()
        {
            return DocumentWebFontCompletion::Stale;
        }
        let completion =
            self.with_web_fonts_for_document(document, main_document, |fonts, services| {
                fonts.complete(terminal, services)
            });
        if !matches!(&completion, DocumentWebFontCompletion::Stale) {
            self.mark_visual_state_dirty();
        }
        completion
    }

    pub(super) fn web_fonts_have_pending_requests(
        &self,
        document: DomHandle,
        main_document: DomHandle,
    ) -> bool {
        self.web_fonts_for_document(document, main_document)
            .is_some_and(DocumentWebFontState::has_pending_requests)
    }

    #[cfg(test)]
    pub(super) fn web_font_counts(&self) -> (usize, usize, usize) {
        (
            self.web_fonts.slot_count(),
            self.web_fonts.ready_slot_count(),
            self.services.web_font_count(),
        )
    }
}
