use crate::context_bootstrap::window_accessors;
use crate::web_api_interfaces;
use moli_webapi::dom_rect::build_dom_rect_object;
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Viewport, signature)]
struct ViewportPrototypeDeclaration {
    #[webapi(accessor_property, getter = viewport_segments_getter, enumerable)]
    segments: (),
}

pub(in crate::context_bootstrap) fn install_viewport_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "Viewport" {
        ViewportPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

pub(in crate::context_bootstrap) fn build_window_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> anyhow::Result<v8::Local<'s, v8::Object>> {
    Ok(web_api_interfaces::Viewport::DESCRIPTOR.new_instance(scope)?)
}

fn viewport_segments_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set_null();
    // A retained Viewport belongs to the original Window, even if the frame
    // has been removed or its WindowProxy now points at a new Document.
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    let Some(host_ptr) = window_accessors::window_host_ptr(scope, window) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    let Some(owner) = window_accessors::window_current_dispatch_scope(scope, window, host) else {
        return;
    };
    if !host
        .window_document_handle_for_dispatch_scope(owner)
        .is_some_and(|document| host.document_is_fully_active(document))
        || !window_accessors::prepare_window_viewport_read(scope, window)
    {
        return;
    }

    // The renderer currently exposes a single continuous display. Snapshot
    // its CSS pixel bounds, independent of replaceable Window properties.
    let width = window_accessors::window_inner_surface_width(scope, window);
    let height = window_accessors::window_inner_surface_height(scope, window);
    let rect = build_dom_rect_object(scope, 0., 0., width, height);
    let segments = v8::Array::new_with_elements(scope, &[rect.into()]);
    if segments.set_integrity_level(scope, v8::IntegrityLevel::Frozen) == Some(true) {
        rv.set(segments.into());
    }
}
