use super::{HIERARCHICAL_PATH, PATTERN, component, get_private_value, web_api_interfaces, webidl};
use std::cmp::Ordering;
use urlpattern::parser::{
    Options, Part, PartModifier, PartType, RegexSyntax, parse_pattern_string,
};

// Discriminants index the private component array in URL order.
#[derive(Clone, Copy, webidl::WebIdlEnum)]
#[webidl(name = "URLPatternComponent", rename_all = "lowercase")]
pub(super) enum ComponentName {
    Protocol,
    Username,
    Password,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
}

impl ComponentName {
    pub(super) fn parts<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        pattern: v8::Local<'s, v8::Object>,
    ) -> Option<Vec<Part>> {
        let state = component(scope, pattern, self as u32)?;
        let source = get_private_value(scope, state, PATTERN)?.to_rust_string_lossy(scope);
        let mut options = match self {
            Self::Hostname => Options::hostname(),
            Self::Pathname if get_private_value(scope, pattern, HIERARCHICAL_PATH)?.is_true() => {
                Options::pathname()
            }
            _ => Options::default(),
        };
        options.regex_syntax = RegexSyntax::EcmaScript;
        // The serialized component is already canonical. Recover only the
        // selected part list and avoid encoding its fixed text a second time.
        match parse_pattern_string(&source, &options, |text| Ok(text.to_owned())) {
            Ok(parts) => Some(parts),
            Err(_) => {
                webidl::throw_type_error(scope, "Invalid URLPattern component");
                None
            }
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "URLPattern.compareComponent")]
struct CompareArgs<'s> {
    #[webidl(required, converter = "enum")]
    component: ComponentName,
    #[webidl(required, interface = web_api_interfaces::URLPattern)]
    left: v8::Local<'s, v8::Object>,
    #[webidl(required, interface = web_api_interfaces::URLPattern)]
    right: v8::Local<'s, v8::Object>,
}

pub(super) fn compare<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(args) = webidl::parse_args::<CompareArgs>(scope, &args) else {
        return;
    };
    if args.left == args.right {
        rv.set_int32(0);
        return;
    }
    let Some(left) = args.component.parts(scope, args.left) else {
        return;
    };
    let Some(right) = args.component.parts(scope, args.right) else {
        return;
    };
    rv.set_int32(compare_parts(&left, &right) as i32);
}

fn compare_parts(left: &[Part], right: &[Part]) -> Ordering {
    // More restrictive parts sort higher. Capture names do not affect what
    // matches, and the end of a component behaves like empty fixed text.
    fn key(part: &Part) -> (u8, u8, &str, &str, &str) {
        let kind = match part.kind {
            PartType::FixedText => 3,
            PartType::Regexp => 2,
            PartType::SegmentWildcard => 1,
            PartType::FullWildcard => 0,
        };
        let modifier = match part.modifier {
            PartModifier::None => 3,
            PartModifier::OneOrMore => 2,
            PartModifier::Optional => 1,
            PartModifier::ZeroOrMore => 0,
        };
        (kind, modifier, &part.prefix, &part.value, &part.suffix)
    }
    let end = (3, 3, "", "", "");
    left.iter()
        .map(key)
        .chain([end])
        .cmp(right.iter().map(key).chain([end]))
}
