use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, context_slots::MEMORY_INFO_PROTOTYPE,
    get_private_value, throw_type_error,
};
use moli_webapi_declare::WebApiObject;
use std::time::{Duration, Instant};

const TOTAL_HEAP_SLOT: &str = "__moliMemoryInfoTotalHeap";
const USED_HEAP_SLOT: &str = "__moliMemoryInfoUsedHeap";
const HEAP_LIMIT_SLOT: &str = "__moliMemoryInfoHeapLimit";
const MEMORY_SLOTS: &[&str] = &[TOTAL_HEAP_SLOT, USED_HEAP_SLOT, HEAP_LIMIT_SLOT];
const SAMPLE_INTERVAL: Duration = Duration::from_secs(20 * 60);

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct MemoryInfoPrototypeDeclaration {
    #[webapi(accessor_property, name = "totalJSHeapSize", enumerable, getter = memory_info_getter, data = callback_data_index_value(scope, 0))]
    total_js_heap_size: (),

    #[webapi(accessor_property, name = "usedJSHeapSize", enumerable, getter = memory_info_getter, data = callback_data_index_value(scope, 1))]
    used_js_heap_size: (),

    #[webapi(accessor_property, name = "jsHeapSizeLimit", enumerable, getter = memory_info_getter, data = callback_data_index_value(scope, 2))]
    js_heap_size_limit: (),

    #[webapi(to_string_tag, readonly, init = string("MemoryInfo"))]
    tag: (),
}

#[derive(WebApiObject)]
#[webapi(prototype = "Object", interface = web_api_interfaces::MemoryInfo)]
struct MemoryInfoObjectDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: Option<v8::Local<'scope, v8::Object>>,

    #[webapi(slot = TOTAL_HEAP_SLOT)]
    total: f64,
    #[webapi(slot = USED_HEAP_SLOT)]
    used: f64,
    #[webapi(slot = HEAP_LIMIT_SLOT)]
    limit: f64,
}

#[derive(Clone, Copy)]
struct HeapSample {
    taken_at: Instant,
    total: f64,
    used: f64,
    limit: f64,
}

pub fn performance_memory_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(snapshot) = legacy_memory_info(scope) {
        rv.set(snapshot.into());
    }
}

/// Creates a coarse MemoryInfo snapshot using the current realm's prototype.
pub fn legacy_memory_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let sample = heap_sample(scope);
    let context = scope.get_current_context();
    let prototype = match context
        .get_embedder_data(scope, MEMORY_INFO_PROTOTYPE)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        Some(prototype) => prototype,
        None => {
            // The Context keeps this legacy prototype through WindowProxy detachment.
            let prototype = MemoryInfoPrototypeDeclaration::default().bind(scope).ok()?;
            context.set_embedder_data(MEMORY_INFO_PROTOTYPE, prototype.into());
            prototype
        }
    };
    MemoryInfoObjectDeclaration::new(Some(prototype), sample.total, sample.used, sample.limit)
        .bind(scope)
        .ok()
}

fn memory_info_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(slot) = callback_data_item(scope, &args, MEMORY_SLOTS, "MemoryInfo attribute") else {
        return;
    };
    let Some(value) = web_api_interfaces::MemoryInfo::DESCRIPTOR
        .resolve_instance(scope, args.this())
        .and_then(|instance| get_private_value(scope, instance.target(), slot))
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(value);
}

fn heap_sample(scope: &mut v8::PinScope<'_, '_>) -> HeapSample {
    let now = Instant::now();
    if let Some(sample) = scope.get_slot::<HeapSample>()
        && now.duration_since(sample.taken_at) < SAMPLE_INTERVAL
    {
        return *sample;
    }
    let statistics = scope.get_heap_statistics();
    let external = statistics.external_memory();
    let sample = HeapSample {
        taken_at: now,
        total: quantize_heap_size(statistics.total_physical_size().saturating_add(external)) as f64,
        used: quantize_heap_size(statistics.used_heap_size().saturating_add(external)) as f64,
        limit: quantize_heap_size(statistics.heap_size_limit()) as f64,
    };
    scope.set_slot(sample);
    sample
}

// Chromium's legacy API exposes coarse, rate-limited V8 statistics. Use 100
// exponentially spaced buckets from 10 MB towards 4 GB, rounded to three
// significant digits, instead of exposing fine-grained allocation/GC timing.
fn quantize_heap_size(size: usize) -> usize {
    let growth = (400.0_f32.ln() / 100.0).exp();
    let mut boundary = 10_000_000.0_f32;
    let mut decimal_threshold = 100_000_000_u64;
    let mut precision = 100_000_u64;
    let mut rounded = 0;
    for _ in 0..100 {
        rounded = (boundary as u64 / precision * precision) as usize;
        if size <= rounded {
            return rounded;
        }
        boundary *= growth;
        if boundary >= decimal_threshold as f32 {
            decimal_threshold *= 10;
            precision *= 10;
        }
    }
    rounded
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::{legacy_memory_info, quantize_heap_size};

    fn memory_prototype<'s>(
        scope: &mut v8::PinScope<'s, '_, ()>,
        context: v8::Local<'s, v8::Context>,
    ) -> v8::Local<'s, v8::Value> {
        let scope = &mut v8::ContextScope::new(scope, context);
        legacy_memory_info(scope)
            .expect("MemoryInfo")
            .get_prototype(scope)
            .expect("MemoryInfo prototype")
    }

    #[test]
    fn memory_info_prototype_is_stable_across_window_proxy_detach_and_reuse() {
        moli_v8_test_util::ensure_v8();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let old_context = v8::Context::new(scope, Default::default());
        let proxy = old_context.global(scope);
        let old_prototype = memory_prototype(scope, old_context);
        old_context.detach_global();
        assert!(old_prototype.strict_equals(memory_prototype(scope, old_context)));
        assert!(old_prototype.strict_equals(memory_prototype(scope, old_context)));

        let new_context = v8::Context::new(
            scope,
            v8::ContextOptions {
                global_object: Some(proxy.into()),
                ..Default::default()
            },
        );
        assert_eq!(new_context.global(scope), proxy);
        let new_prototype = memory_prototype(scope, new_context);
        assert!(!new_prototype.strict_equals(old_prototype));
        assert!(old_prototype.strict_equals(memory_prototype(scope, old_context)));
        assert!(new_prototype.strict_equals(memory_prototype(scope, new_context)));
    }

    #[test]
    fn memory_heap_buckets_are_coarse_monotonic_and_bounded() {
        assert_eq!(quantize_heap_size(0), 10_000_000);
        assert_eq!(quantize_heap_size(10_000_000), 10_000_000);
        assert_eq!(quantize_heap_size(10_000_001), 10_600_000);
        let mut previous = 0;
        for size in (0..4_000_000_000_usize).step_by(1_000_000) {
            let bucket = quantize_heap_size(size);
            assert!(bucket >= previous);
            assert_eq!(bucket % 100_000, 0);
            previous = bucket;
        }
        assert_eq!(quantize_heap_size(usize::MAX), previous);
        assert!((3_000_000_000..4_000_000_000).contains(&previous));
    }
}
