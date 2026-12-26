// SPDX-License-Identifier: MIT OR Apache-2.0
//
// A collector shares local paint across consumers. Nested collectors keep
// their own cache because the active reference path changes on descent.

use super::super::{
    clip::ClipLayout,
    mask::{MaskLayout, simple_svg_mask},
};
use super::{
    ComputedClipPath, ComputedValues, SvgCollector, SvgLayoutSource, SvgPurpose,
    SvgReferenceDependencies,
};
use crate::{
    LayoutSize, LayoutTransform2D, PaintColor, PaintFilter,
    svg::{
        SvgClip, SvgMask, SvgMaskScene, SvgMaskShape, SvgMaskSource, SvgResourceScene,
        SvgSceneInput, SvgViewport,
    },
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

type MaskInputs = (
    SvgViewport,
    LayoutTransform2D,
    LayoutSize,
    Option<PaintFilter>,
    usize,
);
type Entries<N, K, V> = HashMap<N, Entry<N, K, V>>;

pub(super) struct ResourceCache<N> {
    clips: Entries<N, ClipLayout<N>, Arc<SvgClip>>,
    masks: Entries<N, MaskInputs, SvgMaskSource>,
    scenes: Entries<N, SceneInputs, Arc<SvgResourceScene>>,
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

struct Entry<N, K, V: SharedResource> {
    inputs: K,
    value: V::Weak,
    references: Option<Arc<SvgReferenceDependencies<N>>>,
}

// A consumer can still be discarded, for example when its tile count is too
// large. Only accepted scene nodes should keep the projected content alive.
trait SharedResource: Sized {
    type Weak;
    fn downgrade(&self) -> Self::Weak;
    fn upgrade(value: &Self::Weak) -> Option<Self>;
}

impl<T> SharedResource for Arc<T> {
    type Weak = Weak<T>;
    fn downgrade(&self) -> Self::Weak {
        Arc::downgrade(self)
    }
    fn upgrade(value: &Self::Weak) -> Option<Self> {
        value.upgrade()
    }
}

enum WeakMask {
    Geometry(Weak<[SvgMaskShape]>),
    Scene(Weak<SvgMaskScene>),
}

impl SharedResource for SvgMaskSource {
    type Weak = WeakMask;
    fn downgrade(&self) -> WeakMask {
        match self {
            Self::Geometry(shapes) => WeakMask::Geometry(Arc::downgrade(shapes)),
            Self::Scene(scene) => WeakMask::Scene(Arc::downgrade(scene)),
        }
    }
    fn upgrade(value: &WeakMask) -> Option<Self> {
        match value {
            WeakMask::Geometry(shapes) => shapes.upgrade().map(Self::Geometry),
            WeakMask::Scene(scene) => scene.upgrade().map(Self::Scene),
        }
    }
}

impl<S: SvgLayoutSource> SvgCollector<'_, '_, S> {
    /// Resolve each URL before lookup. Keep one projection per definition
    /// and attach its transitive reads to every consuming inline branch.
    fn cached_resource<K: PartialEq, V: SharedResource>(
        &mut self,
        source: S::NodeId,
        inputs: K,
        entries: fn(&mut ResourceCache<S::NodeId>) -> &mut Entries<S::NodeId, K, V>,
        build: impl FnOnce(&mut Self) -> Option<V>,
    ) -> Option<V> {
        if let Some(cache) = &mut self.cache
            && let Some(entry) = entries(cache).get(&source)
            && entry.inputs == inputs
            && let Some(value) = V::upgrade(&entry.value)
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
                value: value.downgrade(),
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
    ) -> Option<Arc<SvgClip>> {
        let ComputedClipPath::Url(reference) = computed.clone_clip_path() else {
            return None;
        };
        let clip =
            ClipLayout::resolve(self.reads, element, computed, &reference, viewport, bounds)?;
        self.cached_resource(
            clip.source,
            clip,
            |cache| &mut cache.clips,
            |this| {
                clip.build(this.reads, this.text_services, this.resources)
                    .map(Arc::new)
            },
        )
    }

    pub(super) fn shape_mask(
        &mut self,
        layout: &MaskLayout<S::NodeId>,
        depth: usize,
    ) -> Option<SvgMask> {
        let size = LayoutSize::new(layout.region.width, layout.region.height);
        // The region's origin belongs to the consumer. A content transform
        // in objectBoundingBox units already includes the required offset.
        let inputs = (
            layout.viewport,
            layout.transform,
            size,
            layout.filter.clone(),
            depth,
        );
        let source = self.cached_resource(
            layout.source,
            inputs,
            |cache| &mut cache.masks,
            |this| {
                let children = this.resource_children(
                    layout.source,
                    layout.viewport,
                    depth,
                    this.context_paint,
                )?;
                if let Some(mask) = simple_svg_mask(layout, &children) {
                    return Some(mask.source);
                }
                let scene = SvgSceneInput {
                    transform: layout.transform,
                    clips_overflow: false,
                    root_mask: None,
                    children,
                };
                SvgMaskScene::from_input(scene, size, layout.filter.clone())
                    .map(|scene| SvgMaskSource::Scene(Arc::new(scene)))
            },
        )?;
        Some(SvgMask {
            region: layout.region,
            source,
        })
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
