use crate::{
    LayoutRect, LayoutScrollbarControls, PaintBrush, PaintColor, PaintCornerRadii,
    PaintCornerRadius, PaintFillRule, PaintFragment, PaintShape, PaintSnapshot,
    projection::PaintSpace,
};

pub(super) fn project_scrollbars(
    controls: &LayoutScrollbarControls,
    paint_space: PaintSpace,
    snapshot: &mut PaintSnapshot,
) {
    let colors = controls.scrollbar_colors;
    for scrollbar in controls
        .horizontal_scrollbar
        .iter()
        .chain(controls.vertical_scrollbar.as_ref())
    {
        paint_scrollbar_part(snapshot, paint_space, scrollbar.frame, colors.track, false);
        paint_scrollbar_part(snapshot, paint_space, scrollbar.thumb, colors.thumb, true);
    }
}

fn paint_scrollbar_part(
    snapshot: &mut PaintSnapshot,
    paint_space: PaintSpace,
    rect: LayoutRect,
    color: PaintColor,
    round: bool,
) {
    if color.alpha <= 0.0 {
        return;
    }
    let Some(rect) = paint_space.pixel_snapped_rect(rect, snapshot.pixel_grid()) else {
        return;
    };
    let shape = if round {
        let radius = rect.width.min(rect.height) * 0.5;
        PaintShape::RoundedRect {
            rect,
            radii: PaintCornerRadii::all(PaintCornerRadius::new(radius, radius)),
        }
    } else {
        PaintShape::Rect(rect)
    };
    snapshot.push_fragment(PaintFragment::Fill {
        fill_rule: PaintFillRule::NonZero,
        shape,
        brush: PaintBrush::Solid(color),
        transform: paint_space.property_transform(),
    });
}
