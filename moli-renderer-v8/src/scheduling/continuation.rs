//! Carries task cancellation alongside resource attribution in V8 reactions.

use super::SchedulerId;

struct ContinuationData<'s> {
    resource: v8::Local<'s, v8::Value>,
    scheduler: SchedulerId,
    signal: v8::Local<'s, v8::Object>,
}

impl<'s> ContinuationData<'s> {
    fn read(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Option<Self> {
        // This hidden array is created with all three elements present.
        let array = v8::Local::<v8::Array>::try_from(value).ok()?;
        if array.length() != 3 {
            return None;
        }
        let resource = array.get_index(scope, 0)?;
        let scheduler = v8::Local::<v8::BigInt>::try_from(array.get_index(scope, 1)?).ok()?;
        let signal = v8::Local::<v8::Object>::try_from(array.get_index(scope, 2)?).ok()?;
        Some(Self {
            resource,
            scheduler: SchedulerId(scheduler.u64_value().0),
            signal,
        })
    }

    fn into_value(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        // The array traces the signal on the V8 heap. Allocating it in the
        // signal's realm avoids retaining the callback's realm through its map.
        let Some(context) = self.signal.get_creation_context(scope) else {
            return self.resource;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let scheduler = v8::BigInt::new_from_u64(scope, self.scheduler.0);
        v8::Array::new_with_elements(
            scope,
            &[self.resource, scheduler.into(), self.signal.into()],
        )
        .into()
    }
}

pub(super) fn with_task_abort_signal<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    scheduler: SchedulerId,
    signal: Option<v8::Local<'s, v8::Object>>,
    invoke: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let previous = scope.get_continuation_preserved_embedder_data();
    let resource = resource_data(scope);
    let data = match signal {
        Some(signal) => ContinuationData {
            resource,
            scheduler,
            signal,
        }
        .into_value(scope),
        None => resource,
    };
    scope.set_continuation_preserved_embedder_data(data);
    let result = invoke(scope);
    scope.set_continuation_preserved_embedder_data(previous);
    result
}

pub(super) fn task_abort_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    scheduler: SchedulerId,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = scope.get_continuation_preserved_embedder_data();
    let data = ContinuationData::read(scope, value)?;
    (data.scheduler == scheduler).then_some(data.signal)
}

pub(crate) fn resource_data<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    let value = scope.get_continuation_preserved_embedder_data();
    ContinuationData::read(scope, value).map_or(value, |data| data.resource)
}

pub(crate) fn with_resource_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resource: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let value = scope.get_continuation_preserved_embedder_data();
    let Some(mut data) = ContinuationData::read(scope, value) else {
        return resource;
    };
    data.resource = resource;
    data.into_value(scope)
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::*;

    #[test]
    fn scheduler_abort_continuation_retains_signal_without_retaining_callback_realm() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let (continuation, callback_realm, signal) = {
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let signal_realm = v8::Context::new(scope, Default::default());
            let signal = {
                let scope = &mut v8::ContextScope::new(scope, signal_realm);
                v8::Object::new(scope)
            };
            let callback_realm = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, callback_realm);
            // Model a pending Promise reaction keeping its continuation data alive.
            let data = with_task_abort_signal(scope, SchedulerId(1), Some(signal), |scope| {
                let data = scope.get_continuation_preserved_embedder_data();
                v8::Global::new(scope, data)
            });
            (
                data,
                v8::Weak::new(scope, callback_realm),
                v8::Weak::new(scope, signal),
            )
        };
        isolate.low_memory_notification();
        assert!(callback_realm.is_empty());
        assert!(!signal.is_empty());

        drop(continuation);
        isolate.low_memory_notification();
        assert!(signal.is_empty());
    }
}
