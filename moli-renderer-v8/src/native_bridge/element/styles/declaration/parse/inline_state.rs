use super::*;

pub(super) fn style_entries_equal(left: &StyleEntry, right: &StyleEntry) -> bool {
    left.name == right.name && left.value == right.value && left.priority == right.priority
}

pub(super) fn unresolved_box_shorthand_longhands(
    property: &str,
) -> Option<&'static [&'static str]> {
    match property {
        "margin" => Some(&["margin-top", "margin-right", "margin-bottom", "margin-left"]),
        "margin-inline" => Some(&["margin-inline-start", "margin-inline-end"]),
        "margin-block" => Some(&["margin-block-start", "margin-block-end"]),
        "padding" => Some(&[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ]),
        "padding-block" => Some(&["padding-block-start", "padding-block-end"]),
        "padding-inline" => Some(&["padding-inline-start", "padding-inline-end"]),
        "overflow" => Some(&["overflow-x", "overflow-y"]),
        "outline" => Some(&["outline-width", "outline-style", "outline-color"]),
        "text-decoration" => Some(text_decoration_shorthand_longhands()),
        "text-emphasis" => Some(&["text-emphasis-style", "text-emphasis-color"]),
        "font-variant" => Some(font_variant_longhands()),
        "transition" => Some(transition_shorthand_longhands()),
        "animation" => Some(animation_shorthand_longhands()),
        "font" => Some(font_shorthand_longhands()),
        "background" => Some(&[
            "background-image",
            "background-position-x",
            "background-position-y",
            "background-size",
            "background-repeat",
            "background-attachment",
            "background-origin",
            "background-clip",
            "background-color",
        ]),
        "gap" => Some(&["row-gap", "column-gap"]),
        "place-content" => Some(&["align-content", "justify-content"]),
        "border-width" => Some(&[
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ]),
        "border-style" => Some(&[
            "border-top-style",
            "border-right-style",
            "border-bottom-style",
            "border-left-style",
        ]),
        "border-color" => Some(&[
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ]),
        "overscroll-behavior" => Some(&["overscroll-behavior-x", "overscroll-behavior-y"]),
        _ => None,
    }
}
