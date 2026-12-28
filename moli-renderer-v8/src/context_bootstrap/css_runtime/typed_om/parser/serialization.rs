use super::*;
use cssparser::TokenSerializationType;

// Use native slots throughout. Re-read mutable Typed OM leaves on each call
// without invoking overridden getters or stringifiers on child objects.
#[derive(Default)]
struct Writer {
    text: String,
    previous: TokenSerializationType,
    visited: usize,
}

impl Writer {
    fn separate(&mut self, next: TokenSerializationType) {
        if self.previous.needs_separator_when_before(next) {
            self.text.push_str("/**/");
        }
        self.previous = next;
    }

    fn list<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        items: v8::Local<'s, v8::Array>,
        depth: u8,
    ) -> Option<()> {
        for index in 0..items.length() {
            let item = items.get_index(scope, index)?;
            let token = if let Ok(object) = v8::Local::<v8::Object>::try_from(item) {
                if let Some(instance) =
                    web_api_interfaces::CSSStyleValue::DESCRIPTOR.resolve_instance(scope, object)
                {
                    values::serialize(scope, instance)?
                } else {
                    self.component(scope, object, depth)?;
                    continue;
                }
            } else {
                item.to_rust_string_lossy(scope)
            };
            if token.is_empty() {
                continue;
            }
            let mut parser = Parser::new(&token);
            self.separate(
                parser
                    .next_including_whitespace_and_comments()
                    .ok()?
                    .serialization_type(),
            );
            self.text.push_str(&token);
        }
        Some(())
    }

    fn rule<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        depth: u8,
    ) -> Option<()> {
        self.previous = TokenSerializationType::Nothing;
        let body = get_private_value(scope, object, ITEMS)?;
        if web_api_interfaces::CSSParserDeclaration::is_instance(scope, object) {
            let name = get_private_value(scope, object, NAME)?.to_rust_string_lossy(scope);
            cssparser::serialize_identifier(&name, &mut self.text).ok()?;
            self.text.push(':');
            self.list(scope, body.try_into().ok()?, depth + 1)?;
            self.previous = TokenSerializationType::Nothing;
            return Some(());
        }
        if web_api_interfaces::CSSParserAtRule::is_instance(scope, object) {
            self.text.push('@');
            let name = get_private_value(scope, object, NAME)?.to_rust_string_lossy(scope);
            cssparser::serialize_identifier(&name, &mut self.text).ok()?;
            self.previous = TokenSerializationType::AtKeywordOrHash;
        }
        let prelude = get_private_value(scope, object, rules::objects::PRELUDE)?;
        self.list(scope, prelude.try_into().ok()?, depth + 1)?;
        if body.is_null() {
            self.text.push(';');
        } else {
            self.text.push('{');
            let items = v8::Local::<v8::Array>::try_from(body).ok()?;
            for index in 0..items.length() {
                let item = items.get_index(scope, index)?.try_into().ok()?;
                self.component(scope, item, depth + 1)?;
                if web_api_interfaces::CSSParserDeclaration::is_instance(scope, item) {
                    self.text.push(';');
                }
            }
            self.text.push('}');
        }
        self.previous = TokenSerializationType::Nothing;
        Some(())
    }

    fn component<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        depth: u8,
    ) -> Option<()> {
        // Constructors can share children and build deeper trees than parseValue.
        if depth >= MAX_DEPTH || self.visited >= MAX_NODES {
            return None;
        }
        self.visited += 1;
        if web_api_interfaces::CSSParserRule::is_instance(scope, object) {
            return self.rule(scope, object, depth);
        }
        let name = get_private_value(scope, object, NAME)?.to_rust_string_lossy(scope);
        let items =
            v8::Local::<v8::Array>::try_from(get_private_value(scope, object, ITEMS)?).ok()?;
        if web_api_interfaces::CSSParserFunction::is_instance(scope, object) {
            self.separate(TokenSerializationType::Function);
            cssparser::serialize_identifier(&name, &mut self.text).ok()?;
            self.text.push('(');
            for index in 0..items.length() {
                if index > 0 {
                    self.text.push(',');
                    self.previous = TokenSerializationType::Nothing;
                }
                let group =
                    v8::Local::<v8::Array>::try_from(items.get_index(scope, index)?).ok()?;
                self.list(scope, group, depth + 1)?;
            }
            self.text.push(')');
        } else {
            let (open, close) = match name.as_str() {
                "[]" => ('[', ']'),
                "{}" => ('{', '}'),
                _ => ('(', ')'),
            };
            if open == '(' {
                self.separate(TokenSerializationType::OpenParen);
            }
            self.text.push(open);
            self.previous = TokenSerializationType::Nothing;
            self.list(scope, items, depth + 1)?;
            self.text.push(close);
        }
        self.previous = TokenSerializationType::Nothing;
        Some(())
    }
}

pub(super) fn stringify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let mut writer = Writer::default();
    if writer.component(scope, args.this(), 0).is_none() {
        crate::util::throw_range_error(scope, "CSS component value is too large");
        return;
    }
    rv.set(
        v8_string(scope, &writer.text)
            .expect("serialized CSS value")
            .into(),
    );
}
