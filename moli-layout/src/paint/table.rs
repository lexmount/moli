//! Projection of table-owner collapsed borders into ordinary snapshot border
//! primitives. Conflict resolution and joint geometry stay in `table`; the
//! raster backend remains unaware of CSS table semantics.

use std::{fmt::Debug, hash::Hash};

use crate::{
    LayoutBoxId, PaintBorderColors, PaintBorderStyle, PaintBorderStyles, PaintColor,
    PaintCornerRadii, PaintEdgeSizes, PaintFragment, PaintSnapshot, projection::PaintProjection,
};

pub(super) fn project_collapsed_table_borders<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return;
    }
    let Some(borders) = projection.world.collapsed_table_borders.get(&id) else {
        return;
    };
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface);

    for segment in borders.segments() {
        let mut widths = PaintEdgeSizes::default();
        let mut colors = PaintBorderColors::all(PaintColor::TRANSPARENT);
        let mut styles = PaintBorderStyles::all(PaintBorderStyle::None);
        if segment.horizontal {
            widths.top = segment.rect.height;
            colors.top = segment.color;
            styles.top = segment.style;
        } else {
            widths.left = segment.rect.width;
            colors.left = segment.color;
            styles.left = segment.style;
        }
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect: paint_space.pre_transform_rect(segment.rect),
            widths,
            colors,
            styles,
            radii: PaintCornerRadii::ZERO,
            transform: paint_space.property_transform(),
        });
    }
}
