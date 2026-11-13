//! Native URLPattern bindings shared by Window and Worker realms.
//!
//! The URL parser owns component canonicalization and pattern syntax. Compiled
//! V8 expressions live only in private slots, away from author RegExp methods
//! and legacy RegExp statics. Constructors use the ordinary V8 allocation path.

use crate::{
    util::{get_private_value, v8_string},
    web_api_interfaces, webidl,
};
use moli_v8_util::NativeRegExp;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use v8::{self, RegExpCreationFlags};

mod component;
mod generate;
mod input;
mod parser;
use component::ComponentName;
use input::{ConstructorArgs, Input, MatchArgs};
use webidl::WebIdlEnumSnapshot;

pub(crate) struct RoutingPatternInput(RoutingPatternValue);

enum RoutingPatternValue {
    Native {
        sources: [String; 8],
        ignore_case: [bool; 8],
        has_groups: bool,
    },
    Input(Input),
}

impl<'s> webidl::WebIdlConverter<'s> for RoutingPatternInput {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && web_api_interfaces::URLPattern::is_instance(scope, object)
        {
            let mut sources = Vec::with_capacity(8);
            let mut ignore_case = [false; 8];
            for (index, flags) in ignore_case.iter_mut().enumerate() {
                let part = component(scope, object, index as u32)
                    .ok_or_else(|| webidl::WebIdlError::pending_exception(context))?;
                let regexp = get_private_value(scope, part, REGEXP)
                    .and_then(|value| v8::Local::<v8::RegExp>::try_from(value).ok())
                    .ok_or_else(|| webidl::WebIdlError::pending_exception(context))?;
                sources.push(regexp.get_source(scope).to_rust_string_lossy(scope));
                *flags = get_private_value(scope, part, IGNORE_CASE)
                    .is_some_and(|value| value.is_true());
            }
            let has_groups =
                get_private_value(scope, object, HAS_GROUPS).is_some_and(|value| value.is_true());
            return Ok(Self(RoutingPatternValue::Native {
                sources: sources.try_into().expect("eight URLPattern components"),
                ignore_case,
                has_groups,
            }));
        }
        webidl::convert::<Input>(scope, value, context)
            .map(|input| Self(RoutingPatternValue::Input(input)))
    }
}

impl RoutingPatternInput {
    pub(crate) fn into_router_pattern(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        base: &url::Url,
    ) -> Result<crate::service_worker_runtime::static_router::RouterUrlPattern, String> {
        let (sources, ignore_case, has_groups) = match self.0 {
            RoutingPatternValue::Native {
                sources,
                ignore_case,
                has_groups,
            } => (sources, ignore_case, has_groups),
            RoutingPatternValue::Input(input) => {
                let input = input.with_router_base_url(base.as_str());
                let base = matches!(input, Input::String(_)).then_some(base.as_str());
                let (pattern, _) = parser::parse(scope, input, base, false)
                    .map_err(|error| format!("Invalid router URLPattern: {error}"))?;
                let sources = [
                    pattern.protocol,
                    pattern.username,
                    pattern.password,
                    pattern.hostname,
                    pattern.port,
                    pattern.pathname,
                    pattern.search,
                    pattern.hash,
                ]
                .map(|part| part.regexp_string);
                (sources, [false; 8], pattern.has_regexp_groups)
            }
        };
        if has_groups {
            return Err("Static router URLPatterns cannot contain regexp groups".to_owned());
        }
        crate::service_worker_runtime::static_router::RouterUrlPattern::new(sources, ignore_case)
    }
}

const COMPONENTS: &str = "__moliURLPatternComponents";
const HAS_GROUPS: &str = "__moliURLPatternHasGroups";
const HIERARCHICAL_PATH: &str = "__moliURLPatternHierarchicalPath";
const SPECIAL_SCHEME: &str = "__moliURLPatternSpecialScheme";
const PATTERN: &str = "__moliURLPatternString";
const REGEXP: &str = "__moliURLPatternRegExp";
const IGNORE_CASE: &str = "__moliURLPatternIgnoreCase";
const NAMES: &str = "__moliURLPatternGroupNames";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::URLPattern)]
struct PatternState<'s> {
    #[webapi(slot = COMPONENTS)]
    components: v8::Local<'s, v8::Array>,
    #[webapi(slot = HAS_GROUPS)]
    has_groups: bool,
    #[webapi(slot = HIERARCHICAL_PATH)]
    hierarchical_path: bool,
    #[webapi(slot = SPECIAL_SCHEME)]
    special_scheme: bool,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ComponentState<'s> {
    #[webapi(slot = PATTERN)]
    pattern: String,
    #[webapi(slot = REGEXP)]
    regexp: v8::Local<'s, v8::RegExp>,
    #[webapi(slot = NAMES)]
    names: v8::Local<'s, v8::Array>,
    #[webapi(slot = IGNORE_CASE)]
    ignore_case: bool,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct ComponentResult<'s> {
    groups: v8::Local<'s, v8::Object>,
    input: String,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct MatchResult<'s> {
    hash: v8::Local<'s, v8::Object>,
    hostname: v8::Local<'s, v8::Object>,
    inputs: v8::Local<'s, v8::Array>,
    password: v8::Local<'s, v8::Object>,
    pathname: v8::Local<'s, v8::Object>,
    port: v8::Local<'s, v8::Object>,
    protocol: v8::Local<'s, v8::Object>,
    search: v8::Local<'s, v8::Object>,
    username: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::URLPattern, constructor_callback = constructor, constructor_length = 0, enumerable, signature)]
struct PatternTemplate {
    #[webapi(static_method, callback = component::compare, length = 3)]
    compare_component: (),
    #[webapi(method, resolved_callback = test, length = 0)]
    test: (),
    #[webapi(method, resolved_callback = exec, length = 0)]
    exec: (),
    #[webapi(method, resolved_callback = generate::generate, length = 2)]
    generate: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Protocol as i32))]
    protocol: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Username as i32))]
    username: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Password as i32))]
    password: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Hostname as i32))]
    hostname: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Port as i32))]
    port: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Pathname as i32))]
    pathname: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Search as i32))]
    search: (),
    #[webapi(accessor_property, resolved_getter = component_getter, data = v8::Integer::new(scope, ComponentName::Hash as i32))]
    hash: (),
    #[webapi(accessor_property, resolved_getter = has_groups_getter)]
    has_reg_exp_groups: (),
}

pub(super) fn build_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    PatternTemplate::build(scope)
}

fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        webidl::throw_type_error(scope, "URLPattern requires the new operator");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    let (base, options) = parsed.options;
    let (pattern, special_scheme) =
        match parser::parse(scope, parsed.input, base.as_deref(), options.ignore_case) {
            Ok(pattern) => pattern,
            Err(error) => {
                webidl::throw_type_error(scope, &format!("Invalid URLPattern: {error}"));
                return;
            }
        };
    let has_groups = pattern.has_regexp_groups;
    // An absolute path uses the hierarchical pattern grammar even when
    // generation encodes its substitutions as non-special URL data.
    let hierarchical_path = special_scheme
        || pattern.protocol.pattern_string.is_empty()
        || pattern.pathname.pattern_string.starts_with('/');
    let parts = [
        (ComponentName::Protocol, pattern.protocol),
        (ComponentName::Username, pattern.username),
        (ComponentName::Password, pattern.password),
        (ComponentName::Hostname, pattern.hostname),
        (ComponentName::Port, pattern.port),
        (ComponentName::Pathname, pattern.pathname),
        (ComponentName::Search, pattern.search),
        (ComponentName::Hash, pattern.hash),
    ];
    let mut components = Vec::with_capacity(parts.len());
    for (name, part) in parts {
        debug_assert_eq!(components.len(), name as usize);
        let mut flags = RegExpCreationFlags::UNICODE_SETS;
        // Protocol, authority and port already use their canonical URL forms.
        if options.ignore_case
            && matches!(
                name,
                ComponentName::Pathname | ComponentName::Search | ComponentName::Hash
            )
        {
            flags |= RegExpCreationFlags::IGNORE_CASE;
        }
        let Some(regexp) = NativeRegExp::new(scope, &part.regexp_string, flags) else {
            webidl::throw_type_error(
                scope,
                &format!("Invalid URLPattern {} expression", name.snapshot_token()),
            );
            return;
        };
        let Some(names) = crate::util::serialize_v8_array(scope, part.group_name_list) else {
            return;
        };
        let Ok(component) = ComponentState::new(
            part.pattern_string,
            regexp.compiled(),
            names,
            flags.contains(RegExpCreationFlags::IGNORE_CASE),
        )
        .bind(scope) else {
            return;
        };
        components.push(component.into());
    }
    let components = v8::Array::new_with_elements(scope, &components);
    if PatternState::new(components, has_groups, hierarchical_path, special_scheme)
        .initialize(scope, args.this())
        .is_ok()
    {
        rv.set(args.this().into());
    }
}

fn component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let parts =
        v8::Local::<v8::Array>::try_from(get_private_value(scope, object, COMPONENTS)?).ok()?;
    v8::Local::<v8::Object>::try_from(parts.get_index(scope, index)?).ok()
}

fn component_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(index) = args.data().uint32_value(scope)
        && let Some(part) = component(scope, instance.target(), index)
        && let Some(value) = get_private_value(scope, part, PATTERN)
    {
        rv.set(value);
    }
}

fn has_groups_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), HAS_GROUPS) {
        rv.set(value);
    }
}

fn test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = matches(scope, instance.target(), &args, false) {
        rv.set(value);
    }
}

fn exec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(value) = matches(scope, instance.target(), &args, true) {
        rv.set(value);
    }
}

fn matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pattern: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    result_needed: bool,
) -> Option<v8::Local<'s, v8::Value>> {
    let parsed = webidl::parse_args::<MatchArgs>(scope, args)?;
    let miss = if result_needed {
        v8::null(scope).into()
    } else {
        v8::Boolean::new(scope, false).into()
    };
    let input = parsed.input;
    let normalized = match urlpattern::quirks::process_match_input(
        input.library_input(),
        parsed.base_url.as_deref(),
    ) {
        Ok(Some((normalized, _))) => normalized,
        Ok(None) => return Some(miss),
        Err(error) => {
            webidl::throw_type_error(scope, &format!("Invalid URLPattern input: {error}"));
            return None;
        }
    };
    let Some(values) = urlpattern::quirks::parse_match_input(normalized) else {
        return Some(miss);
    };
    let values = [
        values.protocol,
        values.username,
        values.password,
        values.hostname,
        values.port,
        values.pathname,
        values.search,
        values.hash,
    ];
    let mut results = Vec::with_capacity(8);
    for (index, value) in values.into_iter().enumerate() {
        let part = component(scope, pattern, index as u32)?;
        let regexp =
            v8::Local::<v8::RegExp>::try_from(get_private_value(scope, part, REGEXP)?).ok()?;
        let regexp = NativeRegExp::from_compiled(scope, regexp);
        let subject = v8_string(scope, &value)?;
        // Host-regexp execution failures (including resource limits) are a
        // failed match, rather than an author exception or an undefined result.
        let Some(matched) = regexp.exec(scope, subject) else {
            return Some(miss);
        };
        if matched.is_null() {
            return Some(miss);
        }
        if !result_needed {
            continue;
        }
        let captures = v8::Local::<v8::Array>::try_from(matched).ok()?;
        let names =
            v8::Local::<v8::Array>::try_from(get_private_value(scope, part, NAMES)?).ok()?;
        let groups = v8::Object::new(scope);
        for i in 0..names.length() {
            let name = v8::Local::<v8::Name>::try_from(names.get_index(scope, i)?).ok()?;
            let capture = captures.get_index(scope, i + 1)?;
            if groups.create_data_property(scope, name, capture) != Some(true) {
                return None;
            }
        }
        results.push(
            ComponentResult {
                groups,
                input: value,
            }
            .bind(scope)
            .ok()?,
        );
    }
    if !result_needed {
        return Some(v8::Boolean::new(scope, true).into());
    }
    let first = input.snapshot(scope)?;
    let mut inputs = vec![first];
    if let Some(base) = parsed.base_url {
        inputs.push(v8_string(scope, &base)?.into());
    }
    let inputs = v8::Array::new_with_elements(scope, &inputs);
    let [
        protocol,
        username,
        password,
        hostname,
        port,
        pathname,
        search,
        hash,
    ]: [_; 8] = results.try_into().ok()?;
    MatchResult {
        hash,
        hostname,
        inputs,
        password,
        pathname,
        port,
        protocol,
        search,
        username,
    }
    .bind(scope)
    .ok()
    .map(Into::into)
}
