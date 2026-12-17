use crate::{
    native_bridge::{
        node_runtime_and_handle_from_object_or_detached, set_wrapped_handle_or_null_for_receiver,
    },
    webidl,
};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "SVGSVGElement.getElementById")]
struct GetElementByIdArgs {
    #[webidl(required, converter = "dom_string")]
    element_id: String,
}

pub(super) fn get_element_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<GetElementByIdArgs>(scope, &args) else {
        return;
    };
    let receiver = moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("generated receiver check validates native SVGSVGElement identity");
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        rv.set_null();
        return;
    };
    let host = unsafe { &*runtime_ptr }.dom_host();
    let result = if parsed.element_id.is_empty() {
        None
    } else {
        host.child_handles(handle)
            .find_map(|child| host.element_handle_by_id_in_subtree(child, &parsed.element_id))
    };
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, receiver, result);
}
