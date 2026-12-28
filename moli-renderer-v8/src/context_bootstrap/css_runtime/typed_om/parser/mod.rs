//! CSS Parser API component values. Parsed lists can contain raw string tokens
//! and Typed OM values as well as nested CSSParserValue objects.
use super::*;
use crate::web_api_interfaces;
use cssparser::{Parser, Token};
use webidl::{InterfaceObject, Sequence};

mod components;
mod rules;
mod serialization;

pub(in crate::context_bootstrap) use components::{
    parse_comma_value_list, parse_value, parse_value_list,
};
use rules::objects::{
    AtRule, AtRulePrototype, Declaration, DeclarationPrototype, QualifiedRule,
    QualifiedRulePrototype,
};
pub(in crate::context_bootstrap) use rules::{
    parse_declaration, parse_declaration_list, parse_rule, parse_rule_list, parse_stylesheet,
};

const NAME: &str = "__moliCssParserName";
const ITEMS: &str = "__moliCssParserItems";
const MAX_DEPTH: u8 = 128;
const MAX_NODES: usize = 131_072;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::context_bootstrap) enum Kind {
    AtRule,
    QualifiedRule,
    Declaration,
    Block,
    Function,
}

class_templates!(CssParser,
    AT_RULE: AtRule, CSSParserAtRule, AtRule, AtRulePrototype, 2;
    QUALIFIED_RULE: QualifiedRule, CSSParserQualifiedRule, QualifiedRule, QualifiedRulePrototype, 1;
    DECLARATION: Declaration, CSSParserDeclaration, Declaration, DeclarationPrototype, 1;
    BLOCK: Block, CSSParserBlock, Block, BlockPrototype, 2;
    FUNCTION: Function, CSSParserFunction, Function, FunctionPrototype, 2;
);

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    install_class(scope, prototype, name);
}

fn array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[v8::Local<'s, v8::Value>],
    frozen: bool,
) -> v8::Local<'s, v8::Array> {
    let array = v8::Array::new_with_elements(scope, values);
    if frozen {
        array
            .set_integrity_level(scope, v8::IntegrityLevel::Frozen)
            .expect("freeze fresh CSS parser array");
    }
    array
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSParserBlock")]
struct BlockArgs<'s> {
    #[webidl(required, converter = "dom_string")]
    name: String,
    #[webidl(required, sequence, interface = web_api_interfaces::CSSParserValue)]
    body: Vec<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSParserFunction")]
struct FunctionArgs<'s> {
    #[webidl(required, converter = "dom_string")]
    name: String,
    #[webidl(required, with = function_arguments)]
    args: v8::Local<'s, v8::Array>,
}

fn function_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<v8::Local<'s, v8::Array>, webidl::WebIdlError> {
    let context = webidl::Context::argument("CSSParserFunction", (index + 1) as usize);
    if args.length() <= index {
        return Err(webidl::WebIdlError::missing_required(context));
    }
    let groups = webidl::argument_with_options::<Sequence<Sequence<InterfaceObject>>>(
        scope,
        args,
        index,
        context,
        &webidl::InterfaceOptions {
            name: web_api_interfaces::CSSParserValue::NAME,
            brand_check: web_api_interfaces::CSSParserValue::is_instance,
        },
    )?;
    let values: Vec<_> = groups
        .0
        .into_iter()
        .map(|group| {
            let items: Vec<_> = group.0.into_iter().map(|item| item.0.into()).collect();
            array(scope, &items, true).into()
        })
        .collect();
    Ok(array(scope, &values, true))
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSParserBlock)]
struct Block<'s> {
    #[webapi(slot = NAME)]
    name: String,
    #[webapi(slot = ITEMS)]
    body: v8::Local<'s, v8::Array>,
}

impl Block<'_> {
    fn construct<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        if !args.is_construct_call() {
            throw_type_error(scope, "CSSParserBlock requires new");
            return;
        }
        let Some(BlockArgs { name, body }) = webidl::parse_args(scope, &args) else {
            return;
        };
        let items: Vec<_> = body.into_iter().map(Into::into).collect();
        Block::new(name, array(scope, &items, true))
            .initialize(scope, args.this())
            .expect("CSSParserBlock should initialize");
        rv.set(args.this().into());
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSParserFunction)]
struct Function<'s> {
    #[webapi(slot = NAME)]
    name: String,
    #[webapi(slot = ITEMS)]
    args: v8::Local<'s, v8::Array>,
}

impl Function<'_> {
    fn construct<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        if !args.is_construct_call() {
            throw_type_error(scope, "CSSParserFunction requires new");
            return;
        }
        let Some(parsed) = webidl::parse_args::<FunctionArgs>(scope, &args) else {
            return;
        };
        Function::new(parsed.name, parsed.args)
            .initialize(scope, args.this())
            .expect("CSSParserFunction should initialize");
        rv.set(args.this().into());
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSParserBlock, enumerable)]
struct BlockPrototype {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = items_getter)]
    body: (),
    #[webapi(method = "toString", callback = serialization::stringify, length = 0)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSParserFunction, enumerable)]
struct FunctionPrototype {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = items_getter)]
    args: (),
    #[webapi(method = "toString", callback = serialization::stringify, length = 0)]
    to_string: (),
}

fn name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(get_private_value(scope, args.this(), NAME).expect("CSS parser name"));
}

fn items_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(get_private_value(scope, args.this(), ITEMS).expect("CSS parser items"));
}
