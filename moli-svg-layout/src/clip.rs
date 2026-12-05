use std::cell::RefCell;

use moli_layout::{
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

use crate::{
    SvgLayoutSource, svg_geometry_for_viewport, svg_use_instance_for_native_layout,
    svg_use_placement,
};
use moli_dom::native::NativeNodeId;
use style::{properties::ComputedValues, values::computed::basic_shape::ClipPath};

use super::{
    gradient::{computed_svg_url_target, svg_href_target},
    text::{SvgTextIntent, shape_inline_svg_text},
};

const MAX_CLIP_GEOMETRY_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn svg_clip(
    reads: &dyn SvgLayoutSource<'_>,
    element: NativeNodeId,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<SvgClip> {
    let mut budget = ClipBudget {
        ancestors: Vec::new(),
        remaining_elements: MAX_CLIP_GEOMETRY_BYTES / size_of::<moli_layout::PaintPathElement>(),
    };
    resolve_clip(
        reads,
        element,
        reference,
        viewport,
        bounds,
        services,
        &mut budget,
    )
}

struct ClipBudget {
    ancestors: Vec<NativeNodeId>,
    remaining_elements: usize,
}

fn resolve_clip(
    reads: &dyn SvgLayoutSource<'_>,
    element: NativeNodeId,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
    budget: &mut ClipBudget,
) -> Option<SvgClip> {
    let dom = reads.dom_host();
    let computed = reads.svg_computed_values(element)?;
    let clip = computed_svg_url_target(
        reads,
        element,
        &computed,
        reference,
        style::properties::LonghandId::ClipPath,
    )?;
    let tag = dom
        .element(clip)
        .filter(|tag| tag.is_svg_element("clipPath"))?;
    if budget.ancestors.contains(&clip) || budget.ancestors.len() >= 16 {
        return None;
    }
    let (space, mapping) = match tag.attribute_ns("", "clipPathUnits") {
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

fn clip_contents(
    reads: &dyn SvgLayoutSource<'_>,
    clip: NativeNodeId,
    clip_style: &ComputedValues,
    space: SvgViewport,
    mapping: LayoutTransform2D,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
    budget: &mut ClipBudget,
) -> Option<SvgClip> {
    let dom = reads.dom_host();
    let mut paths = Vec::new();
    let mut local_region: Option<LayoutRect> = None;
    for child in dom.child_handles(clip) {
        let Some(tag) = dom.element(child) else {
            continue;
        };
        if tag.is_svg_element("title")
            || tag.is_svg_element("desc")
            || tag.is_svg_element("metadata")
        {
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
        if tag.is_svg_element("use") {
            let referenced = svg_use_instance_for_native_layout(dom, child)
                .map(|(_, target)| target)
                .or_else(|| {
                    tag.svg_href()
                        .and_then(|href| svg_href_target(dom, child, href))
                });
            let Some(referenced) = referenced.and_then(|target| dom.svg_element(target)) else {
                continue;
            };
            let placement = svg_use_placement(&style, referenced, space)?;
            target = referenced.handle();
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
        let (shape, local, bounds, cost) = if dom
            .element(target)
            .is_some_and(|tag| tag.is_svg_element("text"))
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
            let cost = text.layout.retained_bytes() / size_of::<moli_layout::PaintPathElement>();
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
            let geometry = svg_geometry_for_viewport(
                dom.svg_element(target)?,
                Some(&style),
                clip_geometry_space,
                |unit| reads.length_context(target, unit),
            )?;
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
        budget.remaining_elements = budget.remaining_elements.checked_sub(cost.max(1))?;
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
