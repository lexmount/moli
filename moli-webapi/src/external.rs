//! HTML's legacy External object. Both operations are specified to do nothing.

use moli_webapi_declare::WebApiFunctionTemplate;

use crate::interfaces as web_api_interfaces;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::External, signature, enumerable)]
struct ExternalPrototypeDeclaration {
    #[webapi(method = "AddSearchProvider", length = 0, callback = external_noop)]
    add_search_provider: (),
    #[webapi(method = "IsSearchProviderInstalled", length = 0, callback = external_noop)]
    is_search_provider_installed: (),
}

pub fn install_external_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    if name == "External" {
        ExternalPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

pub fn build_external_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    web_api_interfaces::External::DESCRIPTOR
        .new_instance(scope)
        .ok()
}

fn external_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
}
