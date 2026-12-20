use super::{HIERARCHICAL_PATH, PATTERN, component, get_private_value, webidl};
use urlpattern::parser::{Options, Part, RegexSyntax, parse_pattern_string};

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
