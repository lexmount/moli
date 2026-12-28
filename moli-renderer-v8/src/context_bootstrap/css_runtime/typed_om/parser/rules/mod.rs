use super::*;
use crate::context_bootstrap::css_runtime::resolved_promise;
use std::collections::HashMap;

pub(super) mod objects;
mod streams;
mod syntax;

type Options = HashMap<String, bool>;

#[derive(Clone, Copy)]
enum Mode {
    Declaration,
    Declarations,
    Rule,
    Rules,
    Stylesheet,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "CSSParserOptions")]
struct ParserOptions {
    #[webidl(name = "atRules", converter = "raw")]
    at_rules: Option<webidl::Record<webidl::DomString, webidl::DomString>>,
}

impl ParserOptions {
    fn grammars(self) -> Options {
        self.at_rules
            .into_iter()
            .flat_map(|record| record.0)
            .filter_map(|(name, value)| {
                let declarations = match value.0.as_str() {
                    "declarations" | "declaration-list" => true,
                    "rules" | "rule-list" => false,
                    _ => return None,
                };
                Some((
                    name.0.trim_start_matches('@').to_ascii_lowercase(),
                    declarations,
                ))
            })
            .collect()
    }
}

enum Source<'s> {
    Text(String),
    Stream(v8::Local<'s, v8::Object>),
}

impl<'s> webidl::WebIdlConverter<'s> for Source<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(stream) = v8::Local::<v8::Object>::try_from(value)
            && web_api_interfaces::ReadableStream::is_instance(scope, stream)
        {
            return Ok(Self::Stream(stream));
        }
        webidl::convert::<webidl::DomString>(scope, value, context).map(|s| Self::Text(s.0))
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSS.parseDeclaration")]
struct DeclarationInput {
    #[webidl(required, converter = "dom_string")]
    css: String,
    #[webidl(dictionary)]
    options: ParserOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSS.parseRule")]
struct RuleInput<'s> {
    #[webidl(required, converter = "raw")]
    css: Source<'s>,
    #[webidl(dictionary)]
    options: ParserOptions,
}

fn parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    css: &str,
    options: &Options,
    mode: Mode,
) -> Option<v8::Local<'s, v8::Value>> {
    match syntax::parse(css, mode, options) {
        Ok(rules) => Some(match mode {
            Mode::Rule | Mode::Declaration => rules[0].bind(scope).into(),
            _ => objects::list(scope, &rules, false).into(),
        }),
        Err(error) => {
            if matches!(
                error.kind,
                cssparser::ParseErrorKind::Custom(components::Error::TooLarge)
            ) {
                crate::util::throw_range_error(scope, "CSS rule list is too large");
            } else {
                webidl::throw_dom_exception(
                    scope,
                    "SyntaxError",
                    "Invalid CSS rule or declaration",
                );
            }
            None
        }
    }
}

pub(in crate::context_bootstrap) fn parse_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(input) = webidl::parse_args::<DeclarationInput>(scope, &args)
        && let Some(rule) = parse(
            scope,
            &input.css,
            &input.options.grammars(),
            Mode::Declaration,
        )
    {
        rv.set(rule);
    }
}

fn parse_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mode: Mode,
) -> Option<v8::Local<'s, v8::Promise>> {
    let input = webidl::parse_args::<RuleInput>(scope, args)?;
    let options = input.options.grammars();
    match input.css {
        Source::Text(css) => {
            let parsed = parse(scope, &css, &options, mode)?;
            resolved_promise(scope, parsed)
        }
        Source::Stream(stream) => streams::read(scope, stream, options, mode),
    }
}

macro_rules! async_parsers {
    ($($callback:ident => $mode:ident),* $(,)?) => {$(
        pub(in crate::context_bootstrap) fn $callback<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(promise) = parse_async(scope, &args, Mode::$mode) {
                rv.set(promise.into());
            }
        }
    )*};
}

async_parsers! {
    parse_stylesheet => Stylesheet,
    parse_rule_list => Rules,
    parse_rule => Rule,
    parse_declaration_list => Declarations,
}
