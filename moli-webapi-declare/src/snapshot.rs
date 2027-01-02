use crate::brand::signed_receiver_ready;
use crate::{WebApiInterfaceDescriptor, WebApiPayload, callback::throw_illegal_invocation};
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
    /// A field relative to the business data on both native and guarded
    /// templates. A private binding may omit the block entirely.
    PayloadField {
        layout: WebApiPayload,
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
    owner: WebApiInterfaceDescriptor,
    signed: bool,
    snapshot: WebApiSnapshot,
) {
    if js::is_stopping(scope) {
        return;
    }
    // Only field reads and native template checks run outside invoke_native.
    let ready = if signed {
        signed_receiver_ready(scope, object, owner)
    } else {
        owner.resolve_instance(scope, object).is_some()
    };
    if !ready {
        return js::invoke_native(scope, throw_illegal_invocation);
    }
    snapshot.read(scope, object, rv);
}

/// V8 already verified a receiver from a published native hierarchy.
#[inline(always)]
pub fn return_published_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    rv: v8::ReturnValue<'s>,
    snapshot: WebApiSnapshot,
) {
    if !js::is_stopping(scope) {
        snapshot.read(scope, object, rv);
    }
}

impl WebApiSnapshot {
    #[inline(always)]
    fn read<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        mut rv: v8::ReturnValue<'s>,
    ) {
        let (index, slot, property) = match self {
            Self::Boolean(value) => return rv.set_bool(value),
            Self::Field {
                index,
                slot,
                property,
            } => (Some(index), slot, property),
            Self::PayloadField {
                layout,
                index,
                slot,
                property,
            } => (
                layout
                    .offset(target)
                    .and_then(|offset| offset.checked_add(index)),
                slot,
                property,
            ),
        };
        if let Some(value) = index
            .and_then(|index| target.get_internal_field(scope, index))
            .and_then(|data| v8::Local::<v8::Value>::try_from(data).ok())
            .filter(|value| !value.is_undefined())
        {
            rv.set(value);
        } else {
            js::invoke_native(scope, |scope| {
                read_private(scope, target, rv, slot, property)
            });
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
