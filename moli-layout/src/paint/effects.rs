//! Plan once per stacking context. Isolation applies to the children, whereas
//! the context's own blend mode composites its finished source into its parent.

use std::{fmt::Debug, hash::Hash};

use super::{
    ActivePaintClipChain,
    clip_path::{ClipPathUnsupported, project_clip_path},
    filters::{ProjectedFilters, expanded_filter_clip, project_filters},
    geometry::{BoxAreas, BoxModelBox},
    mask::{CssMaskPlan, inspect_css_mask, project_css_mask},
    pop_clips, push_diagnostic_once,
};
use crate::{
    LayoutBoxId, LayoutImageContent, PaintBlendMode, PaintCompositeMode, PaintFragment, PaintShape,
    PaintSnapshot, ResolvedLayoutStyle, capture::ResolvedPaintCapture, projection::PaintProjection,
};

pub(super) struct ContextEffects {
    pub(super) filters: ProjectedFilters,
    mask: CssMaskPlan,
    group: bool,
}

pub(super) struct OpenEffects {
    filter_output_clips: usize,
    source_layers: usize,
    mask_layer: bool,
    group: bool,
}

impl ContextEffects {
    pub(super) fn plan(style: &ResolvedLayoutStyle, isolate_children: bool) -> Self {
        let filters = project_filters(style);
        let mask = inspect_css_mask(style);
        // A mask needs a destination for DestIn. Reuse that same group for
        // opacity and blending. A real filter already isolates its children.
        let group = matches!(mask, CssMaskPlan::Supported { .. })
            || style.opacity() < 1.0
            || style.blend_mode() != PaintBlendMode::Normal
            || (filters.effects.is_empty() && (filters.has_identity_effect || isolate_children));
        Self {
            filters,
            mask,
            group,
        }
    }

    pub(super) fn open<N: Copy + Debug + Eq + Hash>(
        &self,
        projection: &PaintProjection<'_, N>,
        id: LayoutBoxId,
        capture: ResolvedPaintCapture,
        active_clips: &mut ActivePaintClipChain,
        snapshot: &mut PaintSnapshot,
    ) -> OpenEffects {
        let layout_box = &projection.world.boxes[id];
        let style = &layout_box.style;
        let geometry = projection.geometry(projection.world.boxes.index_of(id));
        let space = &projection.paint_spaces[geometry.coordinate_space.index()];
        let viewport_transform = space.local_transform();
        let paint_space = space.with_outer_transform(capture.viewport_to_surface);
        let transform = paint_space.local_transform();
        let areas = BoxAreas::for_box(projection, id);

        let filters = &self.filters;
        let has_filter_group = filters.has_identity_effect || !filters.effects.is_empty();
        // Filter source paint may sample outside a CSS clip. Keep the
        // rectangle around the filtered output and omit it from the
        // per-fragment clip chain until this context closes.
        let filter_output_clips = if has_filter_group {
            active_clips.push_filter_output_clips(
                projection,
                projection
                    .geometry(projection.world.boxes.index_of(id))
                    .clip_chain,
                snapshot,
            )
        } else {
            0
        };
        let mask_layer = match self.mask {
            CssMaskPlan::None => false,
            CssMaskPlan::Supported { luminance_fallback } => {
                if luminance_fallback {
                    push_diagnostic_once(
                        snapshot,
                        "mask-mode-luminance-fallback",
                        format!(
                            "{} uses mask-mode:luminance; software paint currently applies the image alpha channel",
                            layout_box.source_label
                        ),
                    );
                }
                true
            }
            CssMaskPlan::ResourceDeferred => {
                push_diagnostic_once(
                    snapshot,
                    "mask-image-type-unsupported",
                    format!(
                        "{} uses an unsupported computed mask image type",
                        layout_box.source_label
                    ),
                );
                false
            }
        };
        if filters.skipped_url {
            push_diagnostic_once(
                snapshot,
                "filter-url-reference-unsupported",
                format!(
                    "{} uses a URL-referenced filter that software paint cannot resolve",
                    layout_box.source_label
                ),
            );
        }
        if filters.has_backdrop_filter {
            push_diagnostic_once(
                snapshot,
                "backdrop-filter-unsupported",
                format!(
                    "{} uses backdrop-filter, which the CPU backend does not implement",
                    layout_box.source_label
                ),
            );
        }

        // Visible overflow can extend beyond a zero-sized parent. Filters
        // also need source pixels outside the output viewport.
        let effect_source_clip = viewport_transform
            .inverse()
            .map_or(areas.border_rect, |inverse| {
                inverse.map_rect(capture.viewport_rect).bounding_rect()
            });
        let effect_clip = expanded_filter_clip(effect_source_clip, &filters.effects);
        // Open from outside in. On pop we filter the source, then clip and
        // mask it, then apply opacity and blend with the real backdrop once.
        if self.group {
            let (clip, transform) = if mask_layer {
                (
                    paint_space.pixel_snapped_box_clip(
                        areas.shape(BoxModelBox::Border),
                        snapshot.pixel_grid(),
                    ),
                    paint_space.property_transform(),
                )
            } else {
                (PaintShape::Rect(effect_clip), transform)
            };
            snapshot.push_fragment(PaintFragment::PushLayer {
                opacity: style.opacity(),
                blend_mode: style.blend_mode(),
                composite: PaintCompositeMode::SrcOver,
                clip,
                transform,
                filter: None,
            });
        }
        let clip_path_layer = match project_clip_path(style, areas) {
            Ok(Some(shape)) => {
                snapshot.push_fragment(PaintFragment::PushClip { shape, transform });
                true
            }
            Ok(None) => false,
            Err(reason) => {
                let (code, capability) = match reason {
                    ClipPathUnsupported::UrlReference => (
                        "clip-path-url-reference-unsupported",
                        "URL-referenced clip paths",
                    ),
                };
                push_diagnostic_once(
                    snapshot,
                    code,
                    format!("{} uses unsupported {capability}", layout_box.source_label),
                );
                false
            }
        };
        // CSS applies filter functions in list order. Nest the list in
        // reverse so pop order evaluates f1, f2, ... while every CPU
        // layer contains one backend-supported filter node.
        for filter in filters.effects.iter().rev() {
            snapshot.push_fragment(PaintFragment::PushLayer {
                opacity: 1.0,
                blend_mode: PaintBlendMode::Normal,
                composite: PaintCompositeMode::SrcOver,
                clip: PaintShape::Rect(effect_clip),
                transform,
                filter: Some(filter.clone()),
            });
        }

        OpenEffects {
            source_layers: filters.effects.len() + usize::from(clip_path_layer),
            filter_output_clips,
            mask_layer,
            group: self.group,
        }
    }
}

impl OpenEffects {
    pub(super) fn close<N: Copy + Debug + Eq + Hash>(
        self,
        projection: &PaintProjection<'_, N>,
        id: LayoutBoxId,
        capture: ResolvedPaintCapture,
        active_clips: &mut ActivePaintClipChain,
        snapshot: &mut PaintSnapshot,
    ) {
        pop_clips(self.source_layers, snapshot);
        if self.mask_layer {
            let layout_box = &projection.world.boxes[id];
            let geometry = projection.geometry(projection.world.boxes.index_of(id));
            let paint_space = projection.paint_spaces[geometry.coordinate_space.index()]
                .with_outer_transform(capture.viewport_to_surface);
            let areas = BoxAreas::for_box(projection, id);
            snapshot.push_fragment(PaintFragment::PushLayer {
                opacity: 1.0,
                blend_mode: PaintBlendMode::Normal,
                composite: PaintCompositeMode::DestIn,
                clip: paint_space.pixel_snapped_box_clip(
                    areas.shape(BoxModelBox::Border),
                    snapshot.pixel_grid(),
                ),
                transform: paint_space.property_transform(),
                filter: None,
            });
            let native_mask = layout_box.element_semantics().is_some_and(|semantics| {
                semantics.replaced == Some(crate::LayoutReplacedKind::Svg)
            }) && projection.replaced_image(id).is_some_and(|resource| {
                let LayoutImageContent::SvgScene(scene) = &resource.content else {
                    return false;
                };
                let destination = paint_space.pre_transform_rect(areas.content_rect);
                let transform = paint_space.property_transform().concatenate(
                    crate::LayoutTransform2D::translation(destination.x, destination.y),
                );
                scene.paint_root_mask(snapshot, transform)
            });
            if !native_mask {
                project_css_mask(
                    layout_box,
                    areas,
                    paint_space,
                    projection.css_images,
                    snapshot,
                );
            }
            snapshot.push_fragment(PaintFragment::PopLayer); // DestIn mask
        }
        if self.group {
            snapshot.push_fragment(PaintFragment::PopLayer);
        }
        active_clips.pop_filter_output_clips(self.filter_output_clips, snapshot);
    }
}
