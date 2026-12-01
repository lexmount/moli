use moli_webapi_declare::WebApiObject;

use crate::context_bootstrap::window_accessors::window_current_dispatch_scope;
use crate::style_engine::StyloStyleEnvironment;
use crate::util::{
    context_host_ptr_from_global_bridge, get_private_value, set_private_value, v8str,
};
use crate::{web_api_interfaces, webidl};

const STYLE_MEDIA_SLOT: &str = "__moliStyleMedia";

#[derive(Default, WebApiObject)]
#[webapi(plain, enumerable, receiver = web_api_interfaces::StyleMedia::is_instance)]
struct StyleMediaPrototypeDeclaration {
    #[webapi(accessor_property, getter = style_media_type_getter)]
    r#type: (),
    #[webapi(method, length = 0, callback = style_media_match_medium_callback)]
    match_medium: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::StyleMedia)]
struct StyleMediaDeclaration<'s> {
    #[webapi(prototype)]
    prototype: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "StyleMedia.matchMedium")]
struct StyleMediaMatchMediumArgs {
    #[webidl(default = "undefined")]
    query: String,
}

pub(in crate::context_bootstrap) fn window_style_media_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    let Some(context) = window.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(existing) = get_private_value(scope, window, STYLE_MEDIA_SLOT) {
        rv.set(existing);
        return;
    }
    let Ok(prototype) = StyleMediaPrototypeDeclaration::default().bind(scope) else {
        return;
    };
    let tag = v8::Symbol::get_to_string_tag(scope);
    let name = v8str(scope, "StyleMedia");
    if prototype.define_own_property(
        scope,
        tag.into(),
        name.into(),
        v8::PropertyAttribute::DONT_ENUM | v8::PropertyAttribute::READ_ONLY,
    ) != Some(true)
    {
        return;
    }
    let Ok(style_media) = StyleMediaDeclaration::new(prototype).bind(scope) else {
        return;
    };
    set_private_value(scope, window, STYLE_MEDIA_SLOT, style_media.into());
    rv.set(style_media.into());
}

fn style_media_type_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set(v8::String::empty(scope).into());
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    let media_type = context_host_ptr_from_global_bridge(scope)
        .and_then(|host_ptr| {
            let host = unsafe { &*host_ptr };
            let dispatch = window_current_dispatch_scope(scope, global, host)?;
            host.window_document_handle_for_dispatch_scope(dispatch)?;
            Some(
                StyloStyleEnvironment::from_emulated_media(host.emulated_media()).media_type_name(),
            )
        })
        .unwrap_or("");
    rv.set(v8str(scope, media_type).into());
}

fn style_media_match_medium_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<StyleMediaMatchMediumArgs>(scope, &args) else {
        return;
    };
    let Some(context) = args.this().get_creation_context(scope) else {
        rv.set_bool(false);
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(matches) = super::evaluation::read_window_media_query_matches(scope, &parsed.query)
    {
        rv.set_bool(matches);
    }
}
