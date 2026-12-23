use super::{SPECIAL_SCHEME, component::ComponentName, get_private_value, v8_string, webidl};
use std::collections::HashMap;
use urlpattern::parser::{Part, PartModifier, PartType};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "URLPattern.generate")]
struct GenerateArgs {
    #[webidl(required, converter = "enum")]
    component: ComponentName,
    #[webidl(required, converter = "raw")]
    groups: webidl::Record<webidl::UsvString, webidl::UsvString>,
}

pub(super) fn generate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<GenerateArgs>(scope, &args) else {
        return;
    };
    let Some(parts) = parsed.component.parts(scope, instance.target()) else {
        return;
    };
    let special_scheme = get_private_value(scope, instance.target(), SPECIAL_SCHEME)
        .is_some_and(|value| value.is_true());
    let Some(result) = parsed.expand(parts, special_scheme) else {
        webidl::throw_type_error(
            scope,
            "Cannot generate this URLPattern component from the supplied groups",
        );
        return;
    };
    if let Some(value) = v8_string(scope, &result) {
        rv.set(value.into());
    }
}

impl GenerateArgs {
    fn expand(self, parts: Vec<Part>, special_scheme: bool) -> Option<String> {
        let mut groups: HashMap<_, _> = self
            .groups
            .0
            .into_iter()
            .map(|(key, value)| (key.0, value.0))
            .collect();
        let mut result = String::new();
        for part in parts {
            if part.modifier != PartModifier::None {
                return None;
            }
            match part.kind {
                PartType::FixedText => result.push_str(&part.value),
                // The parser assigns decimal names to anonymous captures.
                PartType::SegmentWildcard
                    if !part.name.starts_with(|c: char| c.is_ascii_digit()) =>
                {
                    let value = self
                        .component
                        .encode(groups.remove(&part.name)?, special_scheme)?;
                    result.push_str(&part.prefix);
                    result.push_str(&value);
                    result.push_str(&part.suffix);
                }
                _ => return None,
            }
        }
        Some(result)
    }
}

impl ComponentName {
    fn encode(self, value: String, special_scheme: bool) -> Option<String> {
        use urlpattern::{UrlPatternInit, UrlPatternMatchInput, quirks::parse_match_input};

        // Use the same component canonicalizers as exec(). Only a special
        // scheme treats the supplied pathname value as a single segment.
        let mut input = UrlPatternInit::default();
        match self {
            // The input parser consumes the trailing scheme separator.
            Self::Protocol => input.protocol = Some(format!("{value}:")),
            Self::Username => input.username = Some(value),
            Self::Password => input.password = Some(value),
            Self::Hostname => input.hostname = Some(value),
            Self::Port => {
                // Component generation normalizes ports against an HTTPS base.
                input.protocol = Some("https".to_owned());
                input.port = Some(value);
            }
            Self::Pathname if !special_scheme => {
                // Keep a leading slash in a group from changing the path grammar.
                input.protocol = Some("data".to_owned());
                input.pathname = Some(format!("-{value}"));
            }
            Self::Pathname => input.pathname = Some(value),
            Self::Search => input.search = Some(value),
            // An initial '#' belongs to the group, not the fragment delimiter.
            Self::Hash => input.hash = Some(format!("#{value}")),
        }
        let encoded = parse_match_input(UrlPatternMatchInput::Init(input))?;
        match self {
            Self::Protocol => Some(encoded.protocol),
            Self::Username => Some(encoded.username),
            Self::Password => Some(encoded.password),
            Self::Hostname => (!encoded.hostname.contains(['.', ':'])).then_some(encoded.hostname),
            Self::Port => Some(encoded.port),
            Self::Pathname if !special_scheme => {
                encoded.pathname.strip_prefix('-').map(str::to_owned)
            }
            Self::Pathname => (!encoded.pathname.contains('/')).then_some(encoded.pathname),
            Self::Search => Some(encoded.search),
            Self::Hash => Some(encoded.hash),
        }
    }
}
