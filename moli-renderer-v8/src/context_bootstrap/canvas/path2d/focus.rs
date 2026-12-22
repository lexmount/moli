//! Canvas focus indicators are painted in bitmap coordinates, independently
//! of the author's line style, effects and compositing state.

use super::super::{
    backing_store::canvas_owner_from_context,
    clipping::draw_with_clip,
    drawing::{CanvasDrawingState, DrawingSource},
    state::canvas_path_state,
};
use crate::{
    native_bridge::node_runtime_and_handle_from_object_or_detached, web_api_interfaces, webidl,
};
use moli_layout::{
    PaintColor, PaintFragment, PaintLineCap, PaintLineJoin, PaintStroke, PaintTransform2D,
};
use moli_webapi_declare::web_api_object_target;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.drawFocusIfNeeded")]
struct ElementArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Element)]
    element: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CanvasRenderingContext2D.drawFocusIfNeeded")]
struct PathElementArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Path2D)]
    path: v8::Local<'s, v8::Object>,
    #[webidl(required, interface = web_api_interfaces::Element)]
    element: v8::Local<'s, v8::Object>,
}

pub(super) fn draw_focus_if_needed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let (path, element) = if args.length() >= 2 {
        let Some(parsed) = webidl::parse_args::<PathElementArgs>(scope, &args) else {
            return;
        };
        let path = web_api_object_target(scope, parsed.path).expect("validated Path2D argument");
        (Some(path), parsed.element)
    } else {
        let Some(parsed) = webidl::parse_args::<ElementArgs>(scope, &args) else {
            return;
        };
        (None, parsed.element)
    };

    let context = web_api_object_target(scope, args.this()).expect("validated canvas context");
    let Some(canvas) = canvas_owner_from_context(scope, context) else {
        return;
    };
    let Ok((owner, canvas_id)) = node_runtime_and_handle_from_object_or_detached(scope, canvas)
    else {
        return;
    };
    let Ok((runtime, element)) = node_runtime_and_handle_from_object_or_detached(scope, element)
    else {
        return;
    };
    if owner != runtime {
        return;
    }
    let runtime = unsafe { &*runtime };
    if runtime.active_element_handle() != Some(element)
        || !runtime.dom_host().is_ancestor(canvas_id, element)
    {
        return;
    }

    let current = canvas_path_state(scope, context);
    if current.borrow().inverse_transform().is_none() {
        return;
    }
    // The default path already includes the transforms in effect when
    // its segments were added. Only a supplied Path2D needs the current one.
    let path = if let Some(path) = path {
        let source = canvas_path_state(scope, path);
        let source = source.borrow();
        if !source.has_stroke_segments() {
            return;
        }
        source
            .transformed_snapshot(current.borrow().transform())
            .paint_path()
    } else {
        let current = current.borrow();
        if !current.has_stroke_segments() {
            return;
        }
        current.paint_path()
    };
    let stroke = PaintFragment::Stroke(PaintStroke {
        path,
        color: PaintColor::WHITE,
        width: 5.0,
        join: PaintLineJoin::Round,
        start_cap: PaintLineCap::Butt,
        end_cap: PaintLineCap::Butt,
        miter_limit: 4.0,
        dash_pattern: Vec::new(),
        dash_offset: 0.0,
        transform: PaintTransform2D::IDENTITY,
    });
    // Use a fixed dark ring like the Linux headless browser, with the
    // normal source-over operation and no author effects.
    let shade = 16.0 / 255.0;
    let ink = [shade, shade, shade, 1.0];
    draw_with_clip(scope, context, canvas, |image, clip| {
        CanvasDrawingState::default().draw(
            image,
            clip,
            DrawingSource::Geometry {
                fragment: &stroke,
                paint: &ink,
            },
        )
    });
}
