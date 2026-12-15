//! Canvas text follows Chromium: the `font` string is parsed as the `font`
//! shorthand and resolved against the canvas element's own computed style.

use style::{
    computed_values::font_variant_caps,
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    values::computed::font::{FontStyle, SingleFontFamily},
};
use style_traits::ToCss;

use crate::document_runtime::DomHandle;

use super::{PageScriptHost, styles::StyleObservation};

/// Chromium's `ctx.font` getter text for a valid canvas font string.
pub(crate) fn resolve_canvas_font(
    runtime: &PageScriptHost,
    canvas: Option<DomHandle>,
    font: &str,
) -> Option<String> {
    canvas_font_computed_values(runtime, canvas, font).map(|style| font_css_text(&style))
}

pub(crate) fn measure_canvas_text(
    runtime: &PageScriptHost,
    canvas: Option<DomHandle>,
    font: &str,
    text: &str,
) -> moli_layout::CanvasTextMetrics {
    let Some(style) = canvas_font_computed_values(runtime, canvas, font) else {
        return moli_layout::CanvasTextMetrics::EMPTY;
    };
    let document = canvas
        .and_then(|handle| runtime.dom_host().owner_document_handle(handle))
        .unwrap_or_else(|| runtime.document_handle());
    runtime.with_inline_svg_text_services(document, |services| {
        services.map_or(moli_layout::CanvasTextMetrics::EMPTY, |services| {
            services.measure_canvas_text(&style, text)
        })
    })
}

/// The canvas font cascaded over the style it inherits from.
fn canvas_font_computed_values(
    runtime: &PageScriptHost,
    canvas: Option<DomHandle>,
    font: &str,
) -> Option<ServoArc<ComputedValues>> {
    let font = system_font_keyword(font).unwrap_or(font);
    let document = canvas
        .and_then(|handle| runtime.dom_host().owner_document_handle(handle))
        .unwrap_or_else(|| runtime.document_handle());
    // Chromium inherits from the canvas element while it is in the document
    // tree. An unattached element uses the default font style instead.
    let inheritance = match canvas {
        Some(handle)
            if runtime
                .dom_host()
                .node(handle)
                .is_some_and(|node| node.is_connected()) =>
        {
            let mut observation = StyleObservation::new(runtime);
            observation.read(handle).computed_values()
        }
        _ => None,
    };
    let mut observation = StyleObservation::new(runtime);
    observation.with_resolution_pass(document, |pass| pass.canvas_font_style(inheritance, font))
}

/// Chromium's system font keywords resolve to the platform's system font.
fn system_font_keyword(font: &str) -> Option<&'static str> {
    if !cfg!(any(target_os = "macos", target_os = "ios")) {
        return None;
    }
    matches!(
        font.trim(),
        "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
    )
    .then_some("16px Arial")
}

/// `BaseRenderingContext2D::font()`: style, weight, variant, size, families.
fn font_css_text(computed: &ComputedValues) -> String {
    let font = computed.get_font();
    let mut css = String::new();
    if !matches!(font.font_style, FontStyle::NORMAL) {
        css.push_str("italic ");
    }
    let weight = font.font_weight.value();
    if weight == 700.0 {
        css.push_str("bold ");
    } else if weight != 400.0 {
        css.push_str(&(weight as i32).to_string());
        css.push(' ');
    }
    if computed.clone_font_variant_caps() == font_variant_caps::T::SmallCaps {
        css.push_str("small-caps ");
    }
    css.push_str(&number_to_string(f64::from(
        font.font_size.computed_size.px(),
    )));
    css.push_str("px ");
    let families = font
        .font_family
        .families
        .list
        .iter()
        .map(|family| match family {
            // Chromium serializes its system font alias as a quoted name.
            SingleFontFamily::FamilyName(name) if &*name.name == "BlinkMacSystemFont" => {
                "\"system-ui\"".to_owned()
            }
            family => family.to_css_string(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    css.push_str(&families);
    css
}

/// `StringBuilder::AppendNumber`: six significant digits, no trailing zeros.
fn number_to_string(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let magnitude = value.abs();
    let mut exponent = magnitude.log10().floor() as i32;
    let mut digits = (magnitude * 10f64.powi(5 - exponent)).round() as i64;
    if digits >= 1_000_000 {
        digits /= 10;
        exponent += 1;
    }
    let digits = digits.to_string();
    let mut out = String::new();
    if value.is_sign_negative() {
        out.push('-');
    }
    if exponent < 0 {
        out.push_str("0.");
        for _ in 0..-exponent - 1 {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let split = usize::try_from(exponent + 1).unwrap_or(digits.len());
        if split >= digits.len() {
            out.push_str(&digits);
            for _ in 0..split - digits.len() {
                out.push('0');
            }
            return out;
        }
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    }
    out.trim_end_matches('0').trim_end_matches('.').to_owned()
}
