use super::*;
use moli_webapi::web_audio::{format, node};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ScriptProcessorNode, require_prototype)]
struct ScriptProcessorObject {}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ScriptProcessorNode, enumerable)]
struct ScriptProcessorPrototype {
    #[webapi(accessor_property, getter = buffer_size)]
    buffer_size: (),
    #[webapi(
        accessor_property = "onaudioprocess",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onaudioprocess"),
        setter_data = v8str(scope, "onaudioprocess")
    )]
    onaudioprocess: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "BaseAudioContext.createScriptProcessor")]
struct CreateArgs {
    #[webidl(default = 0)]
    buffer_size: u32,
    #[webidl(default = 2)]
    input_channels: u32,
    #[webidl(default = 2)]
    output_channels: u32,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    ScriptProcessorPrototype::initialize_prototype_template(scope, prototype);
}

fn buffer_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(size) = node::script_processor_buffer_size(scope, args.this()) {
        rv.set_uint32(size as u32);
    }
}

pub(super) fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(CreateArgs {
        buffer_size,
        input_channels,
        output_channels,
    }) = webidl::parse_args(scope, &args)
    else {
        return;
    };
    let context = args.this();
    let quantum = context::render_quantum(scope, context) as u32;
    let size = match format::script_processor_size(
        buffer_size,
        input_channels,
        output_channels,
        quantum,
    ) {
        Ok(size) => size,
        Err(format::ScriptProcessorError::IndexSize) => {
            throw_dom_exception(
                scope,
                "IndexSizeError",
                1,
                "Invalid ScriptProcessorNode size.",
            );
            return;
        }
        Err(format::ScriptProcessorError::NotSupported) => {
            throw_dom_exception(
                scope,
                "NotSupportedError",
                9,
                "Unsupported ScriptProcessorNode channel count or render quantum.",
            );
            return;
        }
    };
    let Some(realm) = context.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Ok(node) = ScriptProcessorObject::new().bind(scope) else {
        return;
    };
    graph::initialize_node(scope, node, context);
    node::initialize_script_processor(scope, node, size, input_channels, output_channels);
    graph::mark_unsupported_processor(scope, node);
    rv.set(node.into());
}
