//! Backup incumbent settings objects for Window promise jobs.
//!
//! V8 enters the handler's realm when running a job. A bound Web IDL
//! function can run without any author frame, in which case HTML uses
//! the incumbent at registration, even for a promise settled elsewhere.

use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Copy)]
struct RealmId(u32);

#[derive(Default)]
struct PromiseJobs {
    next: u32,
    realms: HashMap<u32, v8::Weak<v8::Context>>,
    registration_key: Option<v8::Global<v8::Private>>,
    active: Vec<Option<RealmId>>,
}

pub(super) fn register_window(scope: &mut v8::PinScope<'_, '_>, context: v8::Local<v8::Context>) {
    if context.get_slot::<RealmId>().is_some() {
        return;
    }
    if scope.get_slot::<PromiseJobs>().is_none() {
        scope.set_slot(PromiseJobs::default());
    }
    let weak = v8::Weak::new(scope, context);
    let jobs = scope.get_slot_mut::<PromiseJobs>().unwrap();
    // A retained promise must neither keep a removed frame alive nor
    // acquire the identity of a successor Window after navigation.
    let Some(id) = jobs.next.checked_add(1) else {
        return;
    };
    jobs.next = id;
    jobs.realms.retain(|_, realm| !realm.is_empty());
    jobs.realms.insert(id, weak);
    context.set_slot(Rc::new(RealmId(id)));
}

fn remember_registration(scope: &mut v8::PinScope<'_, '_>, promise: v8::Local<v8::Promise>) {
    // Inside Promise.prototype.then the builtin can be in a different
    // realm from the author who called it. Read the actual script frame.
    // When a reaction returns a thenable, the author frame has already
    // unwound by the time V8 resolves the result in the current job.
    let Some(author) =
        v8::StackTrace::current_script_context(scope).or_else(|| scope.get_incumbent_context())
    else {
        return;
    };
    if promise.get_creation_context(scope) == Some(author) {
        return;
    }
    let Some(id) = author.get_slot::<RealmId>() else {
        return;
    };
    let key = match &scope.get_slot::<PromiseJobs>().unwrap().registration_key {
        Some(key) => v8::Local::new(scope, key),
        None => {
            let key = v8::Private::new(scope, None);
            let global = v8::Global::new(scope, key);
            scope
                .get_slot_mut::<PromiseJobs>()
                .unwrap()
                .registration_key = Some(global);
            key
        }
    };
    let _ = promise.set_private(
        scope,
        key,
        v8::Integer::new_from_unsigned(scope, id.0).into(),
    );
}

fn take_registration(
    scope: &v8::PinScope<'_, '_>,
    promise: v8::Local<v8::Promise>,
) -> Option<RealmId> {
    if let Some(key) = &scope.get_slot::<PromiseJobs>()?.registration_key {
        let key = v8::Local::new(scope, key);
        if let Some(value) = promise.get_private(scope, key)
            && let Ok(id) = v8::Local::<v8::Uint32>::try_from(value)
        {
            // A reaction returning a thenable can enqueue another job on
            // the same promise, with a different incumbent.
            let _ = promise.delete_private(scope, key);
            return Some(RealmId(id.value()));
        }
    }
    // No private property is needed for registration in the result
    // promise's own realm.
    Some(*promise.get_creation_context(scope)?.get_slot::<RealmId>()?)
}

pub(super) fn on_promise_hook(
    scope: &mut v8::PinScope<'_, '_>,
    hook: v8::PromiseHookType,
    promise: v8::Local<v8::Promise>,
    parent: v8::Local<v8::Value>,
) {
    let Some(jobs) = scope.get_slot::<PromiseJobs>() else {
        return;
    };
    if jobs.next < 2 {
        return;
    }
    match hook {
        v8::PromiseHookType::Init if !parent.is_undefined() => {
            remember_registration(scope, promise)
        }
        // A thenable job runs on the promise being resolved.
        v8::PromiseHookType::Resolve => remember_registration(scope, promise),
        v8::PromiseHookType::Before => {
            let id = take_registration(scope, promise);
            scope.get_slot_mut::<PromiseJobs>().unwrap().active.push(id);
        }
        v8::PromiseHookType::After => {
            scope.get_slot_mut::<PromiseJobs>().unwrap().active.pop();
        }
        v8::PromiseHookType::Init => {}
    }
}

pub(crate) fn incumbent_context<'s>(
    scope: &v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Context>> {
    let incumbent = scope.get_incumbent_context()?;
    if incumbent == scope.get_entered_or_microtask_context()
        && let Some(jobs) = scope.get_slot::<PromiseJobs>()
        && let Some(Some(id)) = jobs.active.last()
        && v8::StackTrace::current_script_context(scope).is_none()
        && let Some(context) = jobs
            .realms
            .get(&id.0)
            .and_then(|realm| realm.to_local(scope))
    {
        return Some(context);
    }
    Some(incumbent)
}
