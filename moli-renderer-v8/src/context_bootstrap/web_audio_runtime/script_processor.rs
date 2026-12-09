use super::*;

const DEFAULT_BUFFER_SIZE: u32 = 2048;
const MAX_BUFFER_SIZE: u32 = 16384;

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
    if (buffer_size != 0
        && (!(256..=MAX_BUFFER_SIZE).contains(&buffer_size) || !buffer_size.is_power_of_two()))
        || input_channels == 0 && output_channels == 0
    {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "Invalid ScriptProcessorNode size.",
        );
        return;
    }
    let context = args.this();
    let quantum = offline_context::render_quantum(scope, context) as u32;
    let size = if buffer_size == 0 {
        DEFAULT_BUFFER_SIZE.max(quantum)
    } else {
        buffer_size
    };
    if input_channels > format::MAX_CHANNEL_COUNT
        || output_channels > format::MAX_CHANNEL_COUNT
        || size > MAX_BUFFER_SIZE
        || !size.is_power_of_two()
        || !size.is_multiple_of(quantum)
    {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Unsupported ScriptProcessorNode channel count or render quantum.",
        );
        return;
    }
    let Some(realm) = context.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Ok(node) = ScriptProcessorObject::new().bind(scope) else {
        return;
    };
    graph::initialize_node(scope, node, context);
    node::initialize_script_processor(scope, node, size, input_channels, output_channels);
    rv.set(node.into());
}

pub(super) fn dispatch_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: &mut graph::AudioRenderSession,
    events: v8::Local<'s, v8::Array>,
) -> bool {
    for index in (0..events.length()).step_by(3) {
        let [node, event, output] = [index, index + 1, index + 2].map(|index| {
            events
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .expect("ScriptProcessorNode render event")
        });
        dispatch_simple_event_target_event(scope, node, "audioprocess", event);
        if active_audio_context_realm(scope, context).is_none()
            || get_private_value(scope, context, AUDIO_CONTEXT_STATE_SLOT)
                .is_some_and(|state| state.strict_equals(v8str(scope, "closed").into()))
        {
            return false;
        }
        session.set_script_processor_output(scope, node, output);
    }
    true
}
