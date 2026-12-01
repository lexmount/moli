use crate::native_bridge::element;
use crate::util::v8str;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSStyleDeclaration)]
struct CssStyleDeclarationPrototypeDeclaration {
    #[webapi(
        accessor_property = "cssText",
        enumerable,
        getter = element::style_css_text_getter_callback,
        setter = element::style_css_text_setter_callback
    )]
    css_text: (),

    #[webapi(accessor_property, enumerable, getter = element::style_length_getter_callback)]
    length: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

pub(in crate::context_bootstrap) fn install_css_style_declaration_template_accessors<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name != "CSSStyleDeclaration" {
        return;
    }
    let prototype = template.prototype_template(scope);
    // Install the brand before the iterable symbol so both retain their IDL order.
    prototype.set_with_attr(
        v8::Symbol::get_to_string_tag(scope).into(),
        v8str(scope, "CSSStyleDeclaration").into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    CssStyleDeclarationPrototypeDeclaration::initialize_prototype_template(scope, prototype);
}
