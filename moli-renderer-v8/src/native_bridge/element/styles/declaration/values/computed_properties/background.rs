use super::*;
use std::fmt::Write;
use style::properties::{LonghandId, PropertyId};
use style::values::resolved::{Context, ToResolvedValue};
use style_traits::ToCss;

/// CSSOM includes initial components and puts the color on the final layer.
/// The specified shorthand serializer intentionally elides these components.
pub(super) fn computed_shorthand(style: &ComputedValues) -> String {
    let background = style.get_background();
    let resolved = |id| Context {
        style,
        for_property: PropertyId::NonCustom(ShorthandId::Background.into()),
        current_longhand: Some(id),
    };
    let mut result = String::new();
    let mut out = style_traits::CssWriter::new(&mut result);
    for index in 0..background.background_image.0.len() {
        if index > 0 {
            out.write_str(", ").unwrap();
        }
        if index + 1 == background.background_image.0.len() {
            style
                .clone_background_color()
                .to_resolved_value(&resolved(LonghandId::BackgroundColor))
                .to_css(&mut out)
                .unwrap();
            out.write_str(" ").unwrap();
        }
        // Repeat shorter component lists to the image count.
        macro_rules! item {
            ($separator:literal, $method:ident, $id:ident) => {{
                out.write_str($separator).unwrap();
                let list = &background.$method.0;
                list[index % list.len()]
                    .clone()
                    .to_resolved_value(&resolved(LonghandId::$id))
                    .to_css(&mut out)
                    .unwrap();
            }};
        }
        item!("", background_image, BackgroundImage);
        item!(" ", background_repeat, BackgroundRepeat);
        item!(" ", background_attachment, BackgroundAttachment);
        item!(" ", background_position_x, BackgroundPositionX);
        item!(" ", background_position_y, BackgroundPositionY);
        item!(" / ", background_size, BackgroundSize);
        item!(" ", background_origin, BackgroundOrigin);
        item!(" ", background_clip, BackgroundClip);
    }
    result
}
