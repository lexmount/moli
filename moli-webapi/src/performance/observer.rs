use moli_v8_util::v8str;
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
    let values: Vec<v8::Local<'s, v8::Value>> = supported_entry_types
        .iter()
        .map(|name| v8str(scope, name).into())
        .collect();
    let entries = v8::Array::new_with_elements(scope, &values);
    anyhow::ensure!(
        entries.set_integrity_level(scope, v8::IntegrityLevel::Frozen) == Some(true),
        "failed to freeze supported entry types"
    );
    let getter = v8::Function::builder(supported_entry_types_getter)
        .data(entries.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        .ok_or_else(|| anyhow::anyhow!("failed to build supportedEntryTypes getter"))?;
    getter.set_name(v8str(scope, "get supportedEntryTypes"));
    let mut descriptor =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    descriptor.set_enumerable(true);
    descriptor.set_configurable(true);
    anyhow::ensure!(
        constructor.define_property(
            scope,
            v8str(scope, "supportedEntryTypes").into(),
            &descriptor
        ) == Some(true),
        "failed to finalize PerformanceObserver: failed to define `supportedEntryTypes` value"
    );
    Ok(())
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
