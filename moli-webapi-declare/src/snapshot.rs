use crate::brand::{signed_instance, signed_shared_instance};
use crate::{WebApiInstance, WebApiInterfaceDescriptor, callback::throw_illegal_invocation};
use moli_v8_util::{get_private_value, js, throw_type_error};

/// Data-only Web IDL results. A snapshot cannot run an implementation
/// callback, convert an argument, or invoke JavaScript.
#[derive(Clone, Copy)]
pub enum WebApiSnapshot {
    Boolean(bool),
    /// An immutable internal field with a private slot for standalone hosts.
    Field {
        index: usize,
        slot: &'static str,
        property: &'static str,
    },
}

#[inline(always)]
pub fn return_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    rv: v8::ReturnValue<'s>,
    interfaces: &[WebApiInterfaceDescriptor],
    signed: bool,
    snapshot: WebApiSnapshot,
) {
    if js::is_stopping(scope) {
        return;
    }
    // Only ordinary field reads and native template checks are safe outside
    // invoke_native. A native Proxy needs a private lookup to find its target.
    let instance = match interfaces {
        [owner] if signed => signed_instance(scope, object, *owner),
        [a, b] if signed => signed_shared_instance(scope, object, [*a, *b]),
        _ if object.is_proxy() => {
            return js::invoke_native(scope, |scope| {
                let Some(instance) = WebApiInstance::resolve_any(scope, object, interfaces) else {
                    return throw_illegal_invocation(scope);
                };
                snapshot.read::<true>(scope, instance, rv);
            });
        }
        [owner] => owner.resolve_instance(scope, object),
        _ => WebApiInstance::resolve_any(scope, object, interfaces),
    };
    let Some(instance) = instance else {
        return js::invoke_native(scope, throw_illegal_invocation);
    };
    snapshot.read::<false>(scope, instance, rv);
}

impl WebApiSnapshot {
    #[inline(always)]
    fn read<'s, const IN_HANDLER: bool>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        mut rv: v8::ReturnValue<'s>,
    ) {
        match self {
            Self::Boolean(value) => rv.set_bool(value),
            Self::Field {
                index,
                slot,
                property,
            } => {
                let target = instance.target();
                if let Some(value) = target
                    .get_internal_field(scope, index)
                    .and_then(|data| v8::Local::<v8::Value>::try_from(data).ok())
                    .filter(|value| !value.is_undefined())
                {
                    rv.set(value);
                } else if IN_HANDLER {
                    read_private(scope, target, rv, slot, property);
                } else {
                    js::invoke_native(scope, |scope| {
                        read_private(scope, target, rv, slot, property)
                    });
                }
            }
        }
    }
}

#[cold]
fn read_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s>,
    slot: &str,
    property: &str,
) {
    if let Some(value) = get_private_value(scope, target, slot) {
        rv.set(value);
    } else {
        throw_type_error(
            scope,
            &format!("{property} called on incompatible receiver."),
        );
    }
}
