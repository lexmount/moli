//! FetchEvent construction and the state shared with native fetch dispatch.
use moli_webapi::events::fetch::fetch_event_constructor_callback;

use super::*;

// Native dispatch and the JS constructor must use the same template even
// after a worker replaces its public FetchEvent binding.
struct FetchEventTemplate(v8::Global<v8::ObjectTemplate>);

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::FetchEvent,
    signature,
    constructor_callback = fetch_event_constructor_callback,
    constructor_length = 2,
    readonly_prototype
)]
struct FetchEventTemplateDeclaration {
    #[webapi(method = "respondWith", enumerable, callback = fetch_event_respond_with_callback, length = 1)]
    respond_with: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct FetchEventConstructorGlobalDeclaration<'scope> {
    #[webapi(data_property = "FetchEvent")]
    fetch_event: v8::Local<'scope, v8::Function>,
}

pub(super) fn install_service_worker_fetch_event_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    parent: v8::Local<'s, v8::FunctionTemplate>,
) -> Result<()> {
    let template = FetchEventTemplateDeclaration::build_with_constructor(
        scope,
        moli_webapi_declare::WebApiConstructor::Initialized,
    );
    template.inherit(parent);
    moli_webapi::events::fetch::install_value_template_bindings(scope, template);
    let constructor = template
        .get_function(scope)
        .ok_or_else(|| anyhow!("failed to build FetchEvent constructor"))?;
    let prototype = constructor_prototype(scope, constructor, "FetchEvent")?;
    set_worker_to_string_tag(scope, prototype, "FetchEvent");
    let parent = global_constructor_object(scope, "ExtendableEvent")
        .ok_or_else(|| anyhow!("missing ExtendableEvent constructor"))?;
    let parent_prototype = global_constructor_prototype(scope, "ExtendableEvent")
        .ok_or_else(|| anyhow!("missing ExtendableEvent prototype"))?;
    let _ = constructor.set_prototype(scope, parent.into());
    let _ = prototype.set_prototype(scope, parent_prototype.into());
    let instance = template.instance_template(scope);
    let cached = FetchEventTemplate(v8::Global::new(scope, instance));
    scope.set_slot(cached);
    FetchEventConstructorGlobalDeclaration::new(constructor)
        .initialize(scope, global)
        .map_err(Into::into)
}

fn fetch_event_respond_with_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    if args.length() == 0 {
        throw_type_error(scope, "FetchEvent.respondWith requires an argument.");
        return;
    }
    crate::worker::thread::service_worker_respond_with_callback(scope, args, rv);
}

pub(in crate::worker) fn new_native_fetch_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fields: impl moli_webapi_declare::WebApiObjectDeclaration<'s>,
    request: v8::Local<'s, v8::Object>,
    handled: v8::Local<'s, v8::Promise>,
    preload_response: v8::Local<'s, v8::Promise>,
    client_id: &str,
    resulting_client_id: &str,
) -> v8::Local<'s, v8::Object> {
    let cached = scope
        .get_slot::<FetchEventTemplate>()
        .expect("FetchEvent template");
    let template = v8::Local::new(scope, &cached.0);
    let event = template.new_instance(scope).expect("FetchEvent instance");
    fields.initialize(scope, event).expect("FetchEvent fields");
    crate::context_bootstrap::initialize_event_object(scope, event, "fetch", false, true);
    crate::context_bootstrap::mark_event_trusted(scope, event);
    moli_webapi::events::fetch::initialize_native_fetch_event_values(
        scope,
        event,
        request,
        handled,
        preload_response,
        client_id,
        resulting_client_id,
    );
    event
}
