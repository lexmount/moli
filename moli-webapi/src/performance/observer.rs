use moli_webapi_declare::{WebApiObject, serialize_v8_array};
use moli_webidl::{self as webidl, SnapshotPrototype, WebIdlDictionarySerialize};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PerformanceObserver.observe")]
pub struct PerformanceObserverObserveArgs {
    #[webidl(required, dictionary)]
    pub options: PerformanceObserverInit,
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "PerformanceObserverInit")]
pub struct PerformanceObserverInit {
    pub buffered: Option<bool>,
    #[webidl(converter = "double")]
    pub duration_threshold: Option<f64>,
    #[webidl(converter = "raw")]
    pub entry_types: Option<webidl::Sequence<webidl::DomString>>,
    #[webidl(name = "type")]
    pub observed_type: Option<String>,
}

#[derive(WebApiObject)]
#[webapi(fragment, enumerable)]
struct PerformanceObserverConstructorDeclaration<'s> {
    #[webapi(
        accessor_property,
        getter = supported_entry_types_getter,
        data = self.supported_entry_types
    )]
    supported_entry_types: v8::Local<'s, v8::Array>,
}

fn supported_entry_types_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(args.data());
}

pub fn finalize_performance_observer_realm_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Object>,
    supported_entry_types: &'static [&'static str],
) -> anyhow::Result<()> {
    let entries = serialize_v8_array(scope, supported_entry_types)
        .ok_or_else(|| anyhow::anyhow!("failed to serialize supported entry types"))?;
    anyhow::ensure!(
        entries.set_integrity_level(scope, v8::IntegrityLevel::Frozen) == Some(true),
        "failed to freeze supported entry types"
    );
    PerformanceObserverConstructorDeclaration::new(entries)
        .initialize(scope, constructor)
        .map_err(|error| anyhow::anyhow!("failed to finalize PerformanceObserver: {error}"))
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PerformanceObserverCallbackOptions", snapshot)]
struct PerformanceObserverCallbackOptions {
    #[webidl(converter = "unsigned_long_long")]
    dropped_entries_count: Option<u64>,
}

pub fn build_performance_observer_callback_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dropped_entries_count: Option<u64>,
) -> v8::Local<'s, v8::Object> {
    PerformanceObserverCallbackOptions {
        dropped_entries_count,
    }
    .to_js_snapshot(scope, SnapshotPrototype::Ordinary)
    .expect("PerformanceObserver callback options should serialize")
}
