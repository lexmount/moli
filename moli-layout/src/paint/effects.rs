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
    backdrop_root: bool,
    isolate_panel_contents: bool,
    group: bool,
}

pub(super) struct OpenEffects {
    prior_backdrop_depth: usize,
    filter_output_clips: usize,
    source_layers: usize,
    mask_layer: bool,
    group: bool,
}

fn anticipates_backdrop_root(style: &ResolvedLayoutStyle) -> bool {
    use style::values::specified::WillChangeBits;
    use style_traits::ToCss;
    let Some(computed) = style.stylo_computed_values() else {
        return false;
    };
    let hint = &computed.get_box().will_change;
    if hint.bits.contains(WillChangeBits::BACKDROP_ROOT) {
        return true;
    }
    // Stylo gives mask-image and isolation the same stacking-context bit.
    // Only the mask establishes a backdrop root. The feature list is private.
    hint.bits
        .contains(WillChangeBits::STACKING_CONTEXT_UNCONDITIONAL)
        && hint.to_css_string().split(',').any(|name| {
            name.trim().eq_ignore_ascii_case("mask")
                || name.trim().eq_ignore_ascii_case("mask-image")
        })
}

impl ContextEffects {
    pub(super) fn plan(
        style: &ResolvedLayoutStyle,
        isolate_children: bool,
        has_reader: bool,
    ) -> Self {
        let filters = project_filters(style);
        let mask = inspect_css_mask(style);
        // A mask needs a destination for DestIn. Reuse that same group for
        // opacity and blending. A real filter already isolates its children.
        let backdrop = !filters.backdrop.is_empty() || filters.backdrop_url;
        let hinted = has_reader && anticipates_backdrop_root(style);
        let group = backdrop
            || hinted
            || matches!(mask, CssMaskPlan::Supported { .. })
            || style.opacity() < 1.0
            || style.blend_mode() != PaintBlendMode::Normal
            || (filters.effects.is_empty() && (filters.has_identity_effect || isolate_children));
        let backdrop_root = backdrop
            || hinted
            || filters.has_identity_effect
            || filters.skipped_url
            || !filters.effects.is_empty()
            || !matches!(mask, CssMaskPlan::None)
            || style.opacity() < 1.0
            || style.blend_mode() != PaintBlendMode::Normal;
        Self {
            backdrop_root,
            isolate_panel_contents: backdrop && has_reader,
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
        let filter_output_clips = if has_filter_group || !filters.backdrop.is_empty() {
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

        let mut source_layers = filters.effects.len() + usize::from(clip_path_layer);
        let prior_backdrop_depth = active_clips.backdrop_depth;
        let ancestor_layers =
            prior_backdrop_depth + source_layers + usize::from(self.group) + filter_output_clips;
        // The document root has no page backdrop of its own.
        if id != projection.world.root
            && style.is_visible()
            && (filters.backdrop_url || !filters.backdrop.is_empty())
        {
            let [_, b, c, _, _, _] = transform.coefficients;
            if filters.backdrop_url {
                push_diagnostic_once(
                    snapshot,
                    "backdrop-filter-url-unsupported",
                    format!("{} requires a URL backdrop filter", layout_box.source_label),
                );
            } else if projection.resolved_transform_has_unsupported_3d(id)
                || ((b != 0. || c != 0.)
                    && filters.backdrop.iter().any(|f| {
                        matches!(
                            f,
                            crate::PaintFilter::Blur(_) | crate::PaintFilter::DropShadow { .. }
                        )
                    }))
            {
                push_diagnostic_once(
                    snapshot,
                    "backdrop-filter-transform-unsupported",
                    format!(
                        "{} requires non-axis-aligned spatial sampling",
                        layout_box.source_label
                    ),
                );
            } else {
                // Match the box background's overflow clips. They constrain
                // the result only, so the read can still reach pixels outside.
                active_clips.transition_to(
                    projection,
                    projection
                        .geometry(projection.world.boxes.index_of(id))
                        .clip_chain,
                    snapshot,
                );
                snapshot.push_fragment(PaintFragment::Backdrop {
                    filters: filters.backdrop.clone().into_boxed_slice(),
                    clip: paint_space.pixel_snapped_box_clip(
                        areas.shape(BoxModelBox::Border),
                        snapshot.pixel_grid(),
                    ),
                    transform: paint_space.property_transform(),
                    ancestor_layers: ancestor_layers + active_clips.nodes.len(),
                });
                active_clips.clear(snapshot);
                // A nested reader sees this panel's own background and earlier
                // children. Keep the image imported from outside its root
                // below that source, or nested invert() will undo the parent.
                if self.isolate_panel_contents {
                    snapshot.push_fragment(PaintFragment::PushLayer {
                        opacity: 1.0,
                        blend_mode: PaintBlendMode::Normal,
                        composite: PaintCompositeMode::SrcOver,
                        clip: PaintShape::Rect(effect_clip),
                        transform,
                        filter: None,
                    });
                    source_layers += 1;
                }
            }
        }
        active_clips.backdrop_depth = if self.backdrop_root || clip_path_layer {
            0
        } else {
            ancestor_layers
        };

        OpenEffects {
            prior_backdrop_depth,
            source_layers,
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
        active_clips.backdrop_depth = self.prior_backdrop_depth;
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
