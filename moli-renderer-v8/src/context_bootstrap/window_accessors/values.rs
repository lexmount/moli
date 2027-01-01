use super::helpers::{
    window_current_dispatch_scope, window_hidden_value, window_host_ptr, window_is_closed,
};
use super::*;

pub(super) fn window_alias_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    if matches!(slot, WINDOW_PARENT_SLOT | WINDOW_TOP_SLOT) && window_is_closed(scope, receiver) {
        return Some(v8::null(scope).into());
    }
    let accessing_context = scope.get_current_context();
    let context = receiver
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let value =
        window_hidden_value(scope, receiver, slot).unwrap_or_else(|| context.global(scope).into());
    Some(
        v8::Local::<v8::Object>::try_from(value)
            .ok()
            .and_then(|target| {
                super::super::shared_event_targets::window_target_in_realm(
                    scope,
                    target,
                    accessing_context,
                )
            })
            .map(Into::into)
            .unwrap_or(value),
    )
}

macro_rules! alias {
    ($name:ident, $slot:ident) => {
        pub(crate) fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            receiver: v8::Local<'s, v8::Object>,
        ) -> Option<v8::Local<'s, v8::Value>> {
            window_alias_value(scope, receiver, $slot)
        }
    };
}
alias!(window_self_value, WINDOW_SELF_SLOT);
alias!(window_frames_value, WINDOW_FRAMES_SLOT);
alias!(window_parent_value, WINDOW_PARENT_SLOT);
alias!(window_top_value, WINDOW_TOP_SLOT);

pub(crate) fn window_closed_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let closed = window_is_closed(scope, receiver);
    Some(v8::Boolean::new(scope, closed).into())
}

pub(crate) fn window_length_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let count = if !window_is_closed(scope, receiver)
        && let Some(host) = window_host_ptr(scope, receiver)
        && let Some(owner) = window_current_dispatch_scope(scope, receiver, unsafe { &*host })
    {
        let host = unsafe { &mut *host };
        match owner.child_window() {
            Some(handle)
                if host
                    .child_browsing_context_document_handle(handle)
                    .is_some() =>
            {
                host.window_child_frame_handles(Some(handle)).count()
            }
            Some(handle) => host.child_browsing_context_child_frame_count(handle),
            None => host.window_child_frame_handles(None).count(),
        }
    } else {
        0
    };
    Some(v8::Number::new(scope, count as f64).into())
}

pub(crate) fn window_opener_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let null = v8::null(scope).into();
    if window_is_closed(scope, receiver) || window_child_context_handle(scope, receiver).is_some() {
        return Some(null);
    }
    let opener = (|| {
        let host = receiver
            .get_creation_context(scope)
            .and_then(context_host_ptr_from_context_slot)?;
        let environment = unsafe { &*host }.page_script_environment()?;
        let opener = environment.opener_in_scope(scope)?;
        let host = opener
            .get_creation_context(scope)
            .and_then(context_host_ptr_from_context_slot)?;
        (!unsafe { &*host }.browsing_context_is_closed()).then_some(opener)
    })();
    // Reopening a named Page can update its stored opener from a different
    // world. Return the caller's Window view without changing that stored
    // association or reviving a closed browsing context.
    let accessing = scope.get_current_context();
    let opener = opener.and_then(|target| {
        let origin = target.get_creation_context(scope)?;
        if crate::native_bridge::isolated_window_world_for_context(origin)
            == crate::native_bridge::isolated_window_world_for_context(accessing)
        {
            return Some(target);
        }
        super::super::shared_event_targets::window_target_in_realm(scope, target, accessing)
    });
    Some(opener.map(Into::into).unwrap_or(null))
}
