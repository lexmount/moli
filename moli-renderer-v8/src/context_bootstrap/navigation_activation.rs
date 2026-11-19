use super::history_runtime::native;
use super::location_history_storage::{NAVIGATION_ACTIVATION_SLOT, NAVIGATION_TRANSITION_SLOT};
use super::navigation_entry::navigation_entry_public_token;
use super::navigation_lifecycle::enqueue_navigation_lifecycle_microtask;
use super::navigation_result::suppress_unhandled_rejection;
use super::navigation_seed::history_entry_from_snapshot;
use super::navigation_window::runtime_window_owner;
use super::*;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::{NavigationActivationSeed, NavigationHistorySerializedEntry};
use crate::util::{get_private_value, set_private_value};
use moli_history::{HistoryEntryRef, NavigationActivation, WindowHistory};
pub(super) use moli_webapi::navigation_values::install_navigation_activation_template_bindings;
use moli_webapi::navigation_values::{
    new_navigation_activation, new_navigation_transition, take_transition_committed_resolver,
    transition_finished,
};
use moli_webapi_declare::WebApiObject;

pub(super) const NAVIGATE_EVENT_PRECOMMIT_TRANSITION_RESOLVER_SLOT: &str =
    "__lmNavigateEventPrecommitTransitionResolver";

#[derive(WebApiObject)]
#[webapi(plain)]
struct NavigationTransitionSettleDataDeclaration<'scope> {
    #[webapi(slot = NAVIGATION_TRANSITION_SETTLE_NAVIGATION_SLOT)]
    navigation: v8::Local<'scope, v8::Object>,

    #[webapi(slot = NAVIGATION_TRANSITION_SETTLE_RESOLVER_SLOT)]
    resolver: v8::Local<'scope, v8::PromiseResolver>,

    #[webapi(slot = NAVIGATION_TRANSITION_SETTLE_ERROR_SLOT)]
    error: Option<v8::Local<'scope, v8::Value>>,

    #[webapi(slot = NAVIGATION_TRANSITION_SETTLE_REJECTED_SLOT)]
    rejected: bool,
}

const ACTIVATION_REVISION_SLOT: &str = "__moliActivationRevision";

pub(super) fn existing_navigation_entry_from_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    current_entry: v8::Local<'s, v8::Object>,
    snapshot: &NavigationHistorySerializedEntry,
) -> Option<v8::Local<'s, v8::Object>> {
    let owner = runtime_window_owner(scope, current_entry);
    let history = native::window_history(scope, owner)?;
    let entry = existing_activation_entry(&history.borrow(), snapshot)?;
    Some(entry_wrappers::for_window(scope, owner, entry))
}

fn existing_activation_entry(
    history: &WindowHistory,
    snapshot: &NavigationHistorySerializedEntry,
) -> Option<HistoryEntryRef> {
    let id = navigation_entry_public_token(&snapshot.id);
    let key = navigation_entry_public_token(&snapshot.key);
    history
        .entries()
        .iter()
        .find(|record| {
            let entry = record.borrow();
            entry.id == id && entry.key.as_str() == key
        })
        .cloned()
}

fn activation_entry(
    history: &WindowHistory,
    snapshot: &NavigationHistorySerializedEntry,
) -> HistoryEntryRef {
    existing_activation_entry(history, snapshot)
        .unwrap_or_else(|| history_entry_from_snapshot(snapshot))
}

pub(super) fn set_history_activation(
    history: &mut WindowHistory,
    seed: Option<&NavigationActivationSeed>,
) {
    let activation = seed.map(|seed| {
        let source_was_initial =
            seed.source_document == moli_page_types::NavigationSourceDocument::InitialEmpty;
        let from = seed.from.as_ref().filter(|from| {
            !source_was_initial
                && from.document_origin != "null"
                && history
                    .current_entry()
                    .is_some_and(|entry| entry.borrow().document_origin == from.document_origin)
        });
        NavigationActivation {
            source_was_initial,
            entry: activation_entry(history, &seed.entry),
            from: from.map(|snapshot| activation_entry(history, snapshot)),
            navigation_type: seed.navigation_type.clone(),
        }
    });
    history.set_activation(activation);
}

pub(super) fn clear_navigation_activation_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) {
    set_private_value(
        scope,
        navigation,
        NAVIGATION_ACTIVATION_SLOT,
        v8::undefined(scope).into(),
    );
    set_navigation_transition_value(scope, navigation, v8::null(scope).into());
}

pub(super) fn install_navigation_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    from: v8::Local<'s, v8::Object>,
    to: Option<v8::Local<'s, v8::Object>>,
    navigation_type: &'static str,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    // Joint traversals can install another Window's transition from the
    // initiating realm. The transition and both promises belong to Navigation.
    let context = navigation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let resolver = v8::PromiseResolver::new(scope)?;
    let finished = resolver.get_promise(scope);
    suppress_unhandled_rejection(scope, finished);
    let committed_resolver = v8::PromiseResolver::new(scope)?;
    let committed = committed_resolver.get_promise(scope);
    suppress_unhandled_rejection(scope, committed);
    let context = scope.get_current_context();
    let from = entry_wrappers::in_realm(scope, from, context);
    let to =
        to.and_then(|to| super::navigation_events::navigation_destination_for_realm(scope, to));
    let transition = new_navigation_transition(
        scope,
        from,
        to,
        navigation_type,
        committed_resolver,
        finished,
    );
    set_navigation_transition_value(scope, navigation, transition.into());
    Some(resolver)
}

pub(super) fn resolve_navigation_transition_committed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) {
    if let Some(resolver) = take_navigation_transition_committed_resolver(scope, navigation) {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    }
}

pub(super) fn precommit_transition_resolver_from_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    event_private_value(
        scope,
        event,
        NAVIGATE_EVENT_PRECOMMIT_TRANSITION_RESOLVER_SLOT,
    )
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    .map(|object| unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(object) })
}

pub(super) fn reject_navigation_transition_committed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    error: v8::Local<'s, v8::Value>,
) {
    if let Some(resolver) = take_navigation_transition_committed_resolver(scope, navigation) {
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
}

pub(super) fn clear_navigation_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) {
    set_navigation_transition_value(scope, navigation, v8::null(scope).into());
}

const NAVIGATION_TRANSITION_SETTLE_NAVIGATION_SLOT: &str =
    "__lmNavigationTransitionSettleNavigation";
const NAVIGATION_TRANSITION_SETTLE_RESOLVER_SLOT: &str = "__lmNavigationTransitionSettleResolver";
const NAVIGATION_TRANSITION_SETTLE_ERROR_SLOT: &str = "__lmNavigationTransitionSettleError";
const NAVIGATION_TRANSITION_SETTLE_REJECTED_SLOT: &str = "__lmNavigationTransitionSettleRejected";

pub(super) fn take_navigation_transition_committed_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let transition = navigation_transition_object(scope, navigation)?;
    take_transition_committed_resolver(scope, transition)
}

pub(super) fn schedule_settle_navigation_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error: Option<v8::Local<'s, v8::Value>>,
) {
    let data = NavigationTransitionSettleDataDeclaration {
        navigation,
        resolver,
        error,
        rejected: error.is_some(),
    }
    .bind(scope)
    .expect("navigation transition settle data should bind");
    let Some(callback) = v8::Function::builder(settle_navigation_transition_callback)
        .data(data.into())
        .build(scope)
    else {
        if navigation_transition_matches_resolver(scope, navigation, resolver) {
            clear_navigation_transition(scope, navigation);
        }
        return;
    };
    enqueue_navigation_lifecycle_microtask(scope, callback);
}

fn settle_navigation_transition_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(navigation) =
        get_private_value(scope, data, NAVIGATION_TRANSITION_SETTLE_NAVIGATION_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(resolver) = get_private_value(scope, data, NAVIGATION_TRANSITION_SETTLE_RESOLVER_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .map(|object| unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(object) })
    else {
        return;
    };
    if navigation_transition_matches_resolver(scope, navigation, resolver) {
        clear_navigation_transition(scope, navigation);
    }
    if get_private_value(scope, data, NAVIGATION_TRANSITION_SETTLE_REJECTED_SLOT)
        .is_some_and(|value| value.is_true())
    {
        let error = get_private_value(scope, data, NAVIGATION_TRANSITION_SETTLE_ERROR_SLOT)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    } else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    }
}

pub(super) fn navigation_transition_matches_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> bool {
    let current_finished = navigation_transition_object(scope, navigation)
        .and_then(|transition| transition_finished(scope, transition));
    current_finished
        .is_some_and(|finished| finished.strict_equals(resolver.get_promise(scope).into()))
}

pub(super) fn navigation_current_entry_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let entry = super::navigation_entry::navigation_current_entry(scope, owner)?;
    let context = navigation.get_creation_context(scope)?;
    Some(entry_wrappers::in_realm(scope, entry, context).into())
}

pub(super) fn navigation_activation_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    // Retired Navigation objects must not read the replacement Document's
    // activation through the shared Window history.
    if !super::navigation_window::navigation_has_current_document(scope, navigation) {
        return get_private_value(scope, navigation, NAVIGATION_ACTIVATION_SLOT);
    }
    let owner = runtime_window_owner(scope, navigation);
    let record = native::window_history(scope, owner)?;
    let revision = record.borrow().activation_revision();
    if let Some(cached) = get_private_value(scope, navigation, NAVIGATION_ACTIVATION_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        && get_private_value(scope, cached, ACTIVATION_REVISION_SLOT)
            .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
            .is_some_and(|value| value.u64_value().0 == revision)
    {
        return Some(cached.into());
    }
    let activation = record.borrow().activation()?.clone();
    let context = navigation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let mut wrap = |entry| {
        let live = record
            .borrow()
            .entries()
            .iter()
            .any(|other| std::rc::Rc::ptr_eq(other, &entry));
        let canonical = if live {
            entry_wrappers::for_window(scope, owner, entry)
        } else {
            entry_wrappers::for_removed_entry(scope, owner, entry)
        };
        entry_wrappers::in_realm(scope, canonical, context)
    };
    let entry = wrap(activation.entry);
    let from = activation
        .from
        .map(wrap)
        .map(v8::Local::<v8::Value>::from)
        .unwrap_or_else(|| v8::null(scope).into());
    let navigation_type = activation
        .navigation_type
        .as_deref()
        .and_then(|value| v8_string(scope, value))
        .map(v8::Local::<v8::Value>::from)
        .unwrap_or_else(|| v8::null(scope).into());
    let value = new_navigation_activation(
        scope,
        entry,
        from,
        navigation_type,
        activation.source_was_initial,
    );
    let revision = v8::BigInt::new_from_u64(scope, revision);
    set_private_value(scope, value, ACTIVATION_REVISION_SLOT, revision.into());
    set_private_value(scope, navigation, NAVIGATION_ACTIVATION_SLOT, value.into());
    Some(value.into())
}

pub(super) fn navigation_transition_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let context = navigation.get_creation_context(scope)?;
    let Some(transition) = navigation_transition_object(scope, navigation) else {
        return Some(v8::null(scope).into());
    };
    super::navigation_transition_worlds::transition_in_realm(scope, transition, context)
        .map(Into::into)
}

fn navigation_transition_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let navigation = super::shared_event_targets::shared_target_owner(scope, navigation);
    get_private_value(scope, navigation, NAVIGATION_TRANSITION_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn set_navigation_transition_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    let navigation = super::shared_event_targets::shared_target_owner(scope, navigation);
    set_private_value(scope, navigation, NAVIGATION_TRANSITION_SLOT, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn navigation_transition_constructor<'s>(
        _scope: &mut v8::PinScope<'s, '_>,
        _args: v8::FunctionCallbackArguments<'s>,
        _rv: v8::ReturnValue<'_, v8::Value>,
    ) {
    }

    #[test]
    fn navigation_transition_and_promises_use_navigation_creation_realm() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let first = v8::Context::new(scope, Default::default());
        let second = v8::Context::new(scope, Default::default());
        for (owner, caller) in [(first, second), (second, first)] {
            let (navigation, from) = {
                let scope = &mut v8::ContextScope::new(scope, owner);
                let template = v8::FunctionTemplate::new(scope, navigation_transition_constructor);
                install_navigation_activation_template_bindings(
                    scope,
                    template,
                    "NavigationTransition",
                );
                let constructor = template.get_function(scope).unwrap();
                let global = owner.global(scope);
                assert_eq!(
                    global.create_data_property(
                        scope,
                        v8str(scope, "NavigationTransition").into(),
                        constructor.into()
                    ),
                    Some(true)
                );
                (v8::Object::new(scope), v8::Object::new(scope))
            };
            let scope = &mut v8::ContextScope::new(scope, caller);
            let resolver = install_navigation_transition(scope, navigation, from, None, "traverse")
                .expect("transition should be installed");
            assert_eq!(scope.get_current_context(), caller);
            let transition = navigation_transition_object(scope, navigation).unwrap();
            assert_eq!(transition.get_creation_context(scope), Some(owner));
            for name in ["committed", "finished"] {
                let value = transition.get(scope, v8str(scope, name).into()).unwrap();
                let promise = v8::Local::<v8::Promise>::try_from(value).unwrap();
                assert_eq!(promise.get_creation_context(scope), Some(owner), "{name}");
                if name == "finished" {
                    assert_eq!(promise, resolver.get_promise(scope));
                }
            }
            assert!(
                transition
                    .get(scope, v8str(scope, "from").into())
                    .unwrap()
                    .strict_equals(from.into())
            );
            resolve_navigation_transition_committed(scope, navigation);
            let committed = transition
                .get(scope, v8str(scope, "committed").into())
                .unwrap();
            let committed = v8::Local::<v8::Promise>::try_from(committed).unwrap();
            assert_eq!(committed.state(), v8::PromiseState::Fulfilled);
            assert!(committed.result(scope).is_undefined());
        }
    }
}
