use super::*;
use syntax::Rule;

pub(in super::super) const PRELUDE: &str = "__moliCssParserPrelude";

struct CssToken<'s>(v8::Local<'s, v8::Value>);

impl<'s> webidl::WebIdlConverter<'s> for CssToken<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && (web_api_interfaces::CSSStyleValue::is_instance(scope, object)
                || web_api_interfaces::CSSParserValue::is_instance(scope, object))
        {
            return Ok(Self(value));
        }
        let text = webidl::convert::<webidl::DomString>(scope, value, context)?.0;
        Ok(Self(v8_string(scope, &text).expect("CSS token").into()))
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSParserAtRule")]
struct AtArgs<'s> {
    #[webidl(required, converter = "dom_string")]
    name: String,
    #[webidl(required, converter = "raw")]
    prelude: Sequence<CssToken<'s>>,
    #[webidl(with = rule_body)]
    body: Option<v8::Local<'s, v8::Array>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSParserQualifiedRule")]
struct QualifiedArgs<'s> {
    #[webidl(required, converter = "raw")]
    prelude: Sequence<CssToken<'s>>,
    #[webidl(with = rule_body)]
    body: Option<v8::Local<'s, v8::Array>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSParserDeclaration")]
struct DeclarationArgs<'s> {
    #[webidl(required, converter = "dom_string")]
    name: String,
    #[webidl(sequence, interface = web_api_interfaces::CSSParserRule, default = Vec::new())]
    body: Vec<v8::Local<'s, v8::Object>>,
}

fn rule_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<Option<v8::Local<'s, v8::Array>>, webidl::WebIdlError> {
    if args.get(index).is_null_or_undefined() {
        return Ok(None);
    }
    let prefix = if index == 1 {
        "CSSParserQualifiedRule"
    } else {
        "CSSParserAtRule"
    };
    let body = webidl::argument_with_options::<Sequence<InterfaceObject>>(
        scope,
        args,
        index,
        webidl::Context::argument(prefix, (index + 1) as usize),
        &webidl::InterfaceOptions {
            name: web_api_interfaces::CSSParserRule::NAME,
            brand_check: web_api_interfaces::CSSParserRule::is_instance,
        },
    )?;
    let items: Vec<_> = body.0.into_iter().map(|v| v.0.into()).collect();
    Ok(Some(array(scope, &items, true)))
}

fn prelude<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: Sequence<CssToken<'s>>,
) -> v8::Local<'s, v8::Array> {
    let items: Vec<_> = values.0.into_iter().map(|token| token.0).collect();
    array(scope, &items, true)
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSParserAtRule)]
pub(in super::super) struct AtRule<'s> {
    #[webapi(slot = NAME)]
    name: String,
    #[webapi(slot = PRELUDE)]
    prelude: v8::Local<'s, v8::Array>,
    #[webapi(slot = ITEMS)]
    body: v8::Local<'s, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSParserQualifiedRule)]
pub(in super::super) struct QualifiedRule<'s> {
    #[webapi(slot = PRELUDE)]
    prelude: v8::Local<'s, v8::Array>,
    #[webapi(slot = ITEMS)]
    body: v8::Local<'s, v8::Array>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSParserDeclaration)]
pub(in super::super) struct Declaration<'s> {
    #[webapi(slot = NAME)]
    name: String,
    #[webapi(slot = ITEMS)]
    body: v8::Local<'s, v8::Array>,
}

impl AtRule<'_> {
    pub(in super::super) fn construct<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        if !args.is_construct_call() {
            throw_type_error(scope, "CSSParserAtRule requires new");
            return;
        }
        let Some(parsed) = webidl::parse_args::<AtArgs>(scope, &args) else {
            return;
        };
        let body = parsed
            .body
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into());
        AtRule::new(parsed.name, prelude(scope, parsed.prelude), body)
            .initialize(scope, args.this())
            .expect("initialize CSSParserAtRule");
        rv.set(args.this().into());
    }
}

impl QualifiedRule<'_> {
    pub(in super::super) fn construct<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        if !args.is_construct_call() {
            throw_type_error(scope, "CSSParserQualifiedRule requires new");
            return;
        }
        let Some(parsed) = webidl::parse_args::<QualifiedArgs>(scope, &args) else {
            return;
        };
        let body = parsed.body.unwrap_or_else(|| array(scope, &[], true));
        QualifiedRule::new(prelude(scope, parsed.prelude), body)
            .initialize(scope, args.this())
            .expect("initialize CSSParserQualifiedRule");
        rv.set(args.this().into());
    }
}

impl Declaration<'_> {
    pub(in super::super) fn construct<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        if !args.is_construct_call() {
            throw_type_error(scope, "CSSParserDeclaration requires new");
            return;
        }
        let Some(parsed) = webidl::parse_args::<DeclarationArgs>(scope, &args) else {
            return;
        };
        let body: Vec<_> = parsed.body.into_iter().map(Into::into).collect();
        Declaration::new(parsed.name, array(scope, &body, true))
            .initialize(scope, args.this())
            .expect("initialize CSSParserDeclaration");
        rv.set(args.this().into());
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSParserAtRule, enumerable)]
pub(in super::super) struct AtRulePrototype {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = prelude_getter)]
    prelude: (),
    #[webapi(accessor_property, getter = items_getter)]
    body: (),
    #[webapi(method = "toString", callback = serialization::stringify, length = 0)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSParserQualifiedRule, enumerable)]
pub(in super::super) struct QualifiedRulePrototype {
    #[webapi(accessor_property, getter = prelude_getter)]
    prelude: (),
    #[webapi(accessor_property, getter = items_getter)]
    body: (),
    #[webapi(method = "toString", callback = serialization::stringify, length = 0)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSParserDeclaration, enumerable)]
pub(in super::super) struct DeclarationPrototype {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = items_getter)]
    body: (),
    #[webapi(method = "toString", callback = serialization::stringify, length = 0)]
    to_string: (),
}

fn prelude_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(get_private_value(scope, args.this(), PRELUDE).expect("CSS parser rule prelude"));
}

pub(super) fn list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: &[Rule<'_>],
    frozen: bool,
) -> v8::Local<'s, v8::Array> {
    let items: Vec<_> = rules.iter().map(|rule| rule.bind(scope).into()).collect();
    array(scope, &items, frozen)
}

impl Rule<'_> {
    pub(super) fn bind<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        match self {
            Rule::Declaration(name, body) => {
                Declaration::new(name.to_string(), components::list(scope, body, true)).bind(scope)
            }
            Rule::At(name, prelude, body) => {
                let body = match body {
                    Some(rules) => list(scope, rules, true).into(),
                    None => v8::null(scope).into(),
                };
                AtRule::new(
                    name.to_string(),
                    components::list(scope, prelude, true),
                    body,
                )
                .bind(scope)
            }
            Rule::Qualified(prelude, body) => QualifiedRule::new(
                components::list(scope, prelude, true),
                list(scope, body, true),
            )
            .bind(scope),
        }
        .expect("bind CSS parser rule")
    }
}
