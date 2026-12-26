// SPDX-License-Identifier: MIT OR Apache-2.0
//
// A collector shares local paint across consumers. Nested collectors keep
// their own cache because the active reference path changes on descent.

use super::super::{clip::ClipLayout, mask::MaskLayout};
use super::{
    ComputedClipPath, ComputedValues, SvgCollector, SvgLayoutSource, SvgPurpose,
    SvgReferenceDependencies,
};
use crate::{
    LayoutSize, LayoutTransform2D, PaintColor, PaintFilter,
    svg::{SvgClip, SvgClipInstance, SvgMask, SvgResourceScene, SvgSceneInput, SvgViewport},
};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct SceneInputs {
    pub viewport: SvgViewport,
    pub transform: LayoutTransform2D,
    pub size: LayoutSize,
    pub clips_overflow: bool,
    pub context_paint: Option<[PaintColor; 2]>,
    pub depth: usize,
}

type MaskInputs = (SvgViewport, Option<PaintFilter>, usize);
type Entries<N, K, V> = HashMap<N, Entry<N, K, V>>;

pub(super) struct ResourceCache<N> {
    clips: Entries<N, SvgViewport, SvgClip>,
    masks: Entries<N, MaskInputs, SvgMask>,
    scenes: Entries<N, SceneInputs, SvgResourceScene>,
}

impl<N> ResourceCache<N> {
    fn new() -> Self {
        Self {
            clips: HashMap::new(),
            masks: HashMap::new(),
            scenes: HashMap::new(),
        }
    }
}

struct Entry<N, K, V> {
    inputs: K,
    // Rejected branches must not keep a projected resource alive.
    value: Weak<V>,
    references: Option<Arc<SvgReferenceDependencies<N>>>,
}

impl<S: SvgLayoutSource> SvgCollector<'_, '_, S> {
    /// Resolve each URL before lookup. Keep one projection per definition
    /// and attach its transitive reads to every consuming inline branch.
    fn cached_resource<K: PartialEq, V>(
        &mut self,
        source: S::NodeId,
        inputs: K,
        entries: fn(&mut ResourceCache<S::NodeId>) -> &mut Entries<S::NodeId, K, V>,
        reuse: impl FnOnce(Arc<V>) -> Option<Arc<V>>,
        build: impl FnOnce(&mut Self) -> Option<Arc<V>>,
    ) -> Option<Arc<V>> {
        if let Some(cache) = &mut self.cache
            && let Some(entry) = entries(cache).get(&source)
            && entry.inputs == inputs
            && let Some(value) = entry.value.upgrade().and_then(reuse)
        {
            if let Some(references) = &entry.references {
                self.reference_dependencies
                    .push((self.consumer, references.clone()));
            }
            return Some(value);
        }

        // Nested resource reads already belong to the outer observation.
        let (value, references) = if self.purpose == SvgPurpose::Inline {
            self.reads.observe_references(|| build(self))
        } else {
            (build(self), None)
        };
        // A missing target must still invalidate this branch when it appears.
        let references = references.map(Arc::new);
        if let Some(references) = &references {
            self.reference_dependencies
                .push((self.consumer, references.clone()));
        }
        let value = value?;
        let cache = self
            .cache
            .get_or_insert_with(|| Box::new(ResourceCache::new()));
        entries(cache).insert(
            source,
            Entry {
                inputs,
                value: Arc::downgrade(&value),
                references,
            },
        );
        Some(value)
    }

    pub(super) fn clip_path(
        &mut self,
        element: S::NodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        bounds: moli_svg::SvgGeometryBox,
    ) -> Option<SvgClipInstance> {
        let ComputedClipPath::Url(reference) = computed.clone_clip_path() else {
            return None;
        };
        let (definition, to_content) =
            ClipLayout::resolve(self.reads, element, computed, &reference, viewport, bounds)?;
        let geometry = self.cached_resource(
            definition.source,
            definition.space,
            |cache| &mut cache.clips,
            Some,
            |this| {
                definition
                    .build(this.reads, this.text_services, this.resources)
                    .map(Arc::new)
            },
        )?;
        Some(SvgClipInstance {
            geometry,
            to_content,
        })
    }

    pub(super) fn shape_mask(
        &mut self,
        layout: &MaskLayout<S::NodeId>,
        depth: usize,
    ) -> Option<Arc<SvgMask>> {
        self.cached_resource(
            layout.source,
            (layout.viewport, layout.filter.clone(), depth),
            |cache| &mut cache.masks,
            |mask| mask.for_target(layout.region, layout.transform),
            |this| {
                let children = this.resource_children(
                    layout.source,
                    layout.viewport,
                    depth,
                    this.context_paint,
                )?;
                layout.build(children)
            },
        )
    }

    pub(super) fn resource_scene(
        &mut self,
        source: S::NodeId,
        inputs: SceneInputs,
    ) -> Option<Arc<SvgResourceScene>> {
        self.cached_resource(
            source,
            inputs,
            |cache| &mut cache.scenes,
            Some,
            |this| {
                let children = this.resource_children(
                    source,
                    inputs.viewport,
                    inputs.depth,
                    inputs.context_paint,
                )?;
                SvgResourceScene::project(
                    SvgSceneInput {
                        transform: inputs.transform,
                        clips_overflow: inputs.clips_overflow,
                        root_mask: None,
                        children,
                    },
                    inputs.size,
                )
            },
        )
    }
}
