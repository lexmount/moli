use moli_layout::{
    LayoutRect, LayoutTransform2D,
    svg::{SvgViewport, resolve_svg_transform},
};
use moli_svg::{
    SvgElementKind, SvgGeometryBox, SvgGeometryElement, SvgMatrixComponents,
    bounding_box_for_transformed_element,
};
use moli_svg_layout::SvgLayoutSource;
use style::properties::ComputedValues;

use crate::{document_runtime::DomHandle, layout_renderer::PageSvgLayoutSource};

pub(super) fn graphics_bounds(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    viewport: impl FnOnce() -> SvgViewport,
) -> Option<SvgGeometryBox> {
    let dom = reads.dom_host();
    if !dom.is_connected(handle) {
        return None;
    }
    let mut current = Some(handle);
    let style = reads.svg_computed_values(handle)?;
    while let Some(candidate) = current {
        let non_rendered = dom.svg_element(candidate).is_some_and(|element| {
            matches!(
                element.descriptor().kind,
                SvgElementKind::Symbol
                    | SvgElementKind::Defs
                    | SvgElementKind::ClipPath
                    | SvgElementKind::Mask
                    | SvgElementKind::Marker
                    | SvgElementKind::Pattern
            )
        });
        let display_none = if candidate == handle {
            style.clone_display().is_none()
        } else {
            reads
                .svg_computed_values(candidate)
                .is_some_and(|style| style.clone_display().is_none())
        };
        if non_rendered || display_none {
            return None;
        }
        current = dom
            .parent_node(candidate)
            .map(|parent| dom.shadow_root_host(parent).unwrap_or(parent));
    }
    object_geometry(reads, handle, &style, viewport(), 0).bounds(LayoutTransform2D::IDENTITY)
}

pub(super) fn local_transform(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    style: &ComputedValues,
    viewport: SvgViewport,
    content_viewport: SvgViewport,
) -> Option<LayoutTransform2D> {
    resolve_svg_transform(style, viewport, || {
        object_geometry(reads, handle, style, content_viewport, 0).transform_reference_bounds()
    })
}

enum ObjectGeometry {
    Empty,
    Primitive(SvgGeometryElement),
    Children(Vec<(LayoutTransform2D, ObjectGeometry)>),
    Instance {
        translation: LayoutTransform2D,
        mapping: LayoutTransform2D,
        content: Box<ObjectGeometry>,
    },
}

impl ObjectGeometry {
    fn rect(rect: LayoutRect) -> Self {
        Self::Primitive(SvgGeometryElement::Rect {
            x: rect.x.into(),
            y: rect.y.into(),
            width: rect.width.into(),
            height: rect.height.into(),
            rx: 0.0,
            ry: 0.0,
        })
    }

    fn transform_reference_bounds(&self) -> Option<SvgGeometryBox> {
        match self {
            // x/y position the instance after choosing the CSS reference box.
            Self::Instance {
                mapping, content, ..
            } => content.bounds(*mapping),
            _ => self.bounds(LayoutTransform2D::IDENTITY),
        }
    }

    fn bounds(&self, transform: LayoutTransform2D) -> Option<SvgGeometryBox> {
        match self {
            Self::Empty => None,
            Self::Primitive(geometry) => {
                let [a, b, c, d, e, f] = transform.coefficients;
                bounding_box_for_transformed_element(
                    geometry,
                    SvgMatrixComponents { a, b, c, d, e, f },
                )
            }
            Self::Children(children) => children
                .iter()
                .filter_map(|(local, geometry)| geometry.bounds(transform.concatenate(*local)))
                .reduce(SvgGeometryBox::union),
            Self::Instance {
                translation,
                mapping,
                content,
            } => content.bounds(transform.concatenate(*translation).concatenate(*mapping)),
        }
    }
}

fn object_geometry(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    style: &ComputedValues,
    viewport: SvgViewport,
    depth: usize,
) -> ObjectGeometry {
    use SvgElementKind::*;

    let Some(element) = reads.dom_host().svg_element(handle) else {
        return ObjectGeometry::Empty;
    };
    if depth >= reads.max_tree_depth() || style.clone_display().is_none() {
        return ObjectGeometry::Empty;
    }
    if let Some(geometry) =
        moli_svg_layout::svg_geometry_for_viewport(element, Some(style), viewport, |unit| {
            reads.length_context(handle, unit)
        })
    {
        return ObjectGeometry::Primitive(geometry);
    }
    let kind = element.descriptor().kind;
    if matches!(kind, Text | Tspan | TextPath | A)
        && let Some(text) = reads.text_geometry(handle, viewport)
    {
        return ObjectGeometry::rect(text.bounds);
    }
    match kind {
        Svg | G | A | Switch | Symbol => {
            let dom = reads.dom_host();
            let children = if kind == Switch {
                moli_svg_layout::svg_switch_child(reads, handle)
                    .and_then(|child| placed_object(reads, child, viewport, depth + 1))
                    .into_iter()
                    .collect()
            } else {
                dom.child_handles(handle)
                    .filter_map(|child| placed_object(reads, child, viewport, depth + 1))
                    .collect()
            };
            ObjectGeometry::Children(children)
        }
        Image => {
            let (width, height) = reads.image_intrinsic_size(handle).unwrap_or_default();
            moli_svg_layout::svg_image_positioning_rect(style, viewport, width, height)
                .map_or(ObjectGeometry::Empty, ObjectGeometry::rect)
        }
        ForeignObject => moli_layout::svg::svg_positioning_rect(style, viewport)
            .map_or(ObjectGeometry::Empty, ObjectGeometry::rect),
        Use => {
            use_geometry(reads, handle, style, viewport, depth + 1).unwrap_or(ObjectGeometry::Empty)
        }
        _ => ObjectGeometry::Empty,
    }
}

fn placed_object(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    viewport: SvgViewport,
    depth: usize,
) -> Option<(LayoutTransform2D, ObjectGeometry)> {
    let element = reads.dom_host().svg_element(handle)?;
    if matches!(
        element.descriptor().kind,
        SvgElementKind::Symbol | SvgElementKind::Tspan | SvgElementKind::TextPath
    ) {
        return None;
    }
    let style = reads.svg_computed_values(handle)?;
    if style.clone_display().is_none() {
        return None;
    }
    let (content_viewport, mapping) = if element.descriptor().kind == SvgElementKind::Svg {
        let (viewport, mapping, _) =
            moli_svg_layout::svg_nested_viewport(element, viewport, |unit| {
                reads.length_context(handle, unit)
            })?;
        (viewport, mapping)
    } else {
        (viewport, LayoutTransform2D::IDENTITY)
    };
    let geometry = object_geometry(reads, handle, &style, content_viewport, depth);
    if matches!(geometry, ObjectGeometry::Empty) {
        return None;
    }
    let transform =
        resolve_svg_transform(&style, viewport, || geometry.transform_reference_bounds())?;
    Some((transform.concatenate(mapping), geometry))
}

fn use_geometry(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    style: &ComputedValues,
    viewport: SvgViewport,
    depth: usize,
) -> Option<ObjectGeometry> {
    let dom = reads.dom_host();
    let (_, target) = moli_svg_layout::svg_use_instance_for_native_layout(dom, handle)?;
    let target_element = dom.svg_element(target)?;
    let placement = moli_svg_layout::svg_use_placement(style, target_element, viewport)?;
    let (target_transform, geometry) = if placement.clip.is_some() {
        // The instance establishes the referenced svg or symbol viewport.
        let style = reads.svg_computed_values(target)?;
        (
            LayoutTransform2D::IDENTITY,
            object_geometry(reads, target, &style, placement.viewport, depth),
        )
    } else {
        placed_object(reads, target, placement.viewport, depth)?
    };
    Some(ObjectGeometry::Instance {
        translation: placement.translation,
        mapping: placement.view_box.concatenate(target_transform),
        content: Box::new(geometry),
    })
}
