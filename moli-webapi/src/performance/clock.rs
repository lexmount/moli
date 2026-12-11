//! V8 bindings for a realm's high-resolution clock. Objects with a clock
//! retain the same record as their realm when they are constructed.

use moli_time::HighResolutionClock;
use moli_v8_util::{get_private_value, set_private_value};

const CLOCK_SLOT: &str = "__moliHighResolutionClock";

pub fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    clock: HighResolutionClock,
) {
    let origin = v8::Number::new(scope, clock.origin_epoch_millis());
    let isolated = v8::Boolean::new(scope, clock.cross_origin_isolated());
    let record = v8::Array::new_with_elements(scope, &[origin.into(), isolated.into()]);
    set_private_value(scope, holder, CLOCK_SLOT, record.into());
}

pub fn inherit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
) -> Option<()> {
    let record = record(scope, source)?;
    set_private_value(scope, holder, CLOCK_SLOT, record.into());
    Some(())
}

pub fn set_cross_origin_isolated<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    isolated: bool,
) {
    // A prepared Window can receive its response policy before running script.
    // Reusing an exposed initial Window requires the same isolation capability.
    if let Some(record) = record(scope, holder) {
        let isolated = v8::Boolean::new(scope, isolated);
        let _ = record.set_index(scope, 1, isolated.into());
    }
}

pub fn get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
) -> Option<HighResolutionClock> {
    let record = record(scope, holder)?;
    let origin = record.get_index(scope, 0)?.number_value(scope)?;
    let isolated = record.get_index(scope, 1)?.boolean_value(scope);
    Some(HighResolutionClock::new(origin, isolated))
}

fn record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    v8::Local::<v8::Array>::try_from(get_private_value(scope, holder, CLOCK_SLOT)?).ok()
}

pub fn current(scope: &mut v8::PinScope<'_, '_>) -> Option<HighResolutionClock> {
    let global = scope.get_current_context().global(scope);
    get(scope, global)
}

pub fn now_millis(scope: &mut v8::PinScope<'_, '_>) -> f64 {
    current(scope).map_or(0.0, HighResolutionClock::now_millis)
}
