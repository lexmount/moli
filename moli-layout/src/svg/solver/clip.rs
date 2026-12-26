use std::cell::{Cell, RefCell};

use crate::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintFillRule, PaintShape,
    svg::{
        SvgClip, SvgMask, SvgMaskShape, SvgMaskSource, SvgViewport, paint_path_for_svg_geometry,
        resolve_svg_transform,
    },
};
use style::{
    computed_values::visibility,
    values::computed::{FillRule, url::ComputedUrl},
};

use moli_svg::SvgElementKind;
use style::{properties::ComputedValues, values::computed::basic_shape::ClipPath};

use super::{
    SvgElement, SvgLayoutSource, SvgReference,
    gradient::computed_svg_url_target,
    svg_geometry_for_viewport, svg_use_placement,
    text::{SvgTextIntent, shape_inline_svg_text},
};

const MAX_CLIP_GEOMETRY_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn svg_clip<S: SvgLayoutSource>(
    reads: &S,
    element: S::NodeId,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
    resource_bytes: &Cell<usize>,
) -> Option<SvgClip> {
    let element_size = size_of::<crate::PaintPathElement>();
    let available_bytes = resource_bytes.get();
    let max_elements = available_bytes.min(MAX_CLIP_GEOMETRY_BYTES) / element_size;
    let mut budget = ClipBudget {
        ancestors: Vec::new(),
        remaining_elements: max_elements,
    };
    let clip = resolve_clip(
        reads,
        element,
        reference,
        viewport,
        bounds,
        services,
        &mut budget,
    );

    let used_elements = max_elements - budget.remaining_elements;
    resource_bytes.set(available_bytes.saturating_sub(used_elements * element_size));
    clip
}

struct ClipBudget<N> {
    ancestors: Vec<N>,
    remaining_elements: usize,
}

impl<N> ClipBudget<N> {
    /// A path that needs more than is left uses up the rest. Otherwise every
    /// further reference would build it again.
    fn spend(&mut self, elements: usize) -> Option<()> {
        let remaining = self.remaining_elements.checked_sub(elements);
        self.remaining_elements = remaining.unwrap_or(0);
        remaining.map(|_| ())
    }
}

fn resolve_clip<S: SvgLayoutSource>(
    reads: &S,
    element: S::NodeId,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
    budget: &mut ClipBudget<S::NodeId>,
) -> Option<SvgClip> {
    let computed = reads.svg_computed_values(element)?;
    let clip = computed_svg_url_target(
        reads,
        element,
        &computed,
        reference,
        style::properties::LonghandId::ClipPath,
    )?;
    let tag = SvgElement::new(reads, clip)
        .filter(|tag| tag.descriptor().kind == SvgElementKind::ClipPath)?;
    if budget.ancestors.contains(&clip)
        || budget.ancestors.len() >= 16
        || budget.remaining_elements == 0
    {
        return None;
    }
    let (space, mapping) = match tag.attribute("clipPathUnits") {
        None | Some("userSpaceOnUse") => (viewport, LayoutTransform2D::IDENTITY),
        Some("objectBoundingBox") => (
            SvgViewport::new(1.0, 1.0),
            LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]),
        ),
        Some(_) => return None,
    };
    let clip_style = reads.svg_computed_values(clip)?;
    let mapping = mapping.concatenate(resolve_svg_transform(&clip_style, space, || None)?);
    budget.ancestors.push(clip);
    let result = clip_contents(reads, clip, &clip_style, space, mapping, services, budget);
    budget.ancestors.pop();
    result
}

fn clip_contents<S: SvgLayoutSource>(
    reads: &S,
    clip: S::NodeId,
    clip_style: &ComputedValues,
    space: SvgViewport,
    mapping: LayoutTransform2D,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
    budget: &mut ClipBudget<S::NodeId>,
) -> Option<SvgClip> {
    let mut paths = Vec::new();
    let mut local_region: Option<LayoutRect> = None;
    for child in reads.children(clip) {
        let Some(tag) = SvgElement::new(reads, child) else {
            continue;
        };
        if matches!(
            tag.descriptor().kind,
            SvgElementKind::Title | SvgElementKind::Desc | SvgElementKind::Metadata
        ) {
            continue;
        }
        let style = reads.svg_computed_values(child)?;
        if style.clone_display().is_none() || style.clone_visibility() != visibility::T::Visible {
            continue;
        }
        let mut target = child;
        let mut clip_geometry_space = space;
        let mut transform = LayoutTransform2D::IDENTITY;
        let mut style = style;
        if tag.descriptor().kind == SvgElementKind::Use {
            let referenced = reads
                .use_instance(child)
                .map(|instance| instance.target)
                .or_else(|| {
                    tag.href()
                        .and_then(|href| reads.resolve_reference(child, SvgReference::Href(href)))
                });
            let Some(referenced) = referenced.filter(|&target| reads.descriptor(target).is_some())
            else {
                continue;
            };
            let placement = svg_use_placement(reads, referenced, &style, space)?;
            target = referenced;
            transform = transform
                .concatenate(resolve_svg_transform(&style, space, || None)?)
                .concatenate(placement.translation)
                .concatenate(placement.view_box);
            clip_geometry_space = placement.viewport;
            style = reads.svg_computed_values(target)?;
            if style.clone_display().is_none() || style.clone_visibility() != visibility::T::Visible
            {
                continue;
            }
        }
        // Nested clip references operate in the target child's user space.
        // Keep the child transforms separate from the enclosing clip mapping.
        let (shape, local, bounds, cost) = if reads
            .descriptor(target)
            .is_some_and(|tag| tag.kind == SvgElementKind::Text)
        {
            let text = shape_inline_svg_text(
                reads,
                target,
                &style,
                clip_geometry_space,
                &mut services?.borrow_mut(),
                SvgTextIntent::Clip,
            )?;
            let bounds = text.layout.bounds();
            let local = resolve_svg_transform(&style, clip_geometry_space, || {
                Some(moli_svg::SvgGeometryBox {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                })
            })?;
            let local = transform.concatenate(local);
            let cost = text.layout.retained_bytes() / size_of::<crate::PaintPathElement>();
            (
                SvgMaskShape::Text {
                    text: text.layout,
                    transform: mapping.concatenate(local),
                },
                local,
                bounds,
                cost,
            )
        } else {
            let geometry =
                svg_geometry_for_viewport(reads, target, Some(&style), clip_geometry_space)?;
            let local = resolve_svg_transform(&style, clip_geometry_space, || {
                moli_svg::bounding_box_for_element(&geometry)
            })?;
            let local = transform.concatenate(local);
            let bounds = moli_svg::bounding_box_for_element(&geometry)?;
            let path = moli_svg::geometry_path(&geometry)?;
            let bounds = LayoutRect::new(
                bounds.x as f32,
                bounds.y as f32,
                bounds.width as f32,
                bounds.height as f32,
            );
            (
                SvgMaskShape::Path {
                    shape: PaintShape::Path(paint_path_for_svg_geometry(&path, bounds)),
                    transform: mapping.concatenate(local),
                    alpha: 1.0,
                    fill_rule: if style.clone_clip_rule() == FillRule::Evenodd {
                        PaintFillRule::EvenOdd
                    } else {
                        PaintFillRule::NonZero
                    },
                },
                local,
                bounds,
                path.elements().len(),
            )
        };
        budget.spend(cost.max(1))?;
        let corners = local.map_rect(bounds).bounding_rect();
        local_region = Some(local_region.map_or(corners, |region| region.union(corners)));
        let shape = if let ClipPath::Url(reference) = style.clone_clip_path()
            && let Some(nested) = resolve_clip(
                reads,
                target,
                &reference,
                clip_geometry_space,
                geometry_box(bounds),
                services,
                budget,
            ) {
            SvgMaskShape::Clipped {
                children: [shape].into(),
                clip: Box::new(nested),
                transform: mapping.concatenate(local),
            }
        } else {
            shape
        };
        paths.push(shape);
    }
    if let Some(region) = local_region
        && let ClipPath::Url(reference) = clip_style.clone_clip_path()
        && let Some(nested) = resolve_clip(
            reads,
            clip,
            &reference,
            space,
            geometry_box(region),
            services,
            budget,
        )
    {
        paths = vec![SvgMaskShape::Clipped {
            children: paths.into(),
            clip: Box::new(nested),
            transform: mapping,
        }];
    }
    if paths.is_empty() {
        Some(SvgClip::Path {
            shape: PaintShape::rect(LayoutRect::ZERO),
            transform: LayoutTransform2D::IDENTITY,
        })
    } else if let [
        SvgMaskShape::Path {
            shape,
            transform,
            fill_rule: PaintFillRule::NonZero,
            ..
        },
    ] = paths.as_slice()
    {
        Some(SvgClip::Path {
            shape: shape.clone(),
            transform: *transform,
        })
    } else {
        Some(SvgClip::Mask(SvgMask {
            region: mapping.map_rect(local_region?).bounding_rect(),
            source: SvgMaskSource::Geometry(paths.into()),
        }))
    }
}

fn geometry_box(rect: LayoutRect) -> moli_svg::SvgGeometryBox {
    moli_svg::SvgGeometryBox {
        x: rect.x.into(),
        y: rect.y.into(),
        width: rect.width.into(),
        height: rect.height.into(),
    }
}
