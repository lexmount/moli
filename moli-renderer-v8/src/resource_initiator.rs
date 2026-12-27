//! Immutable resource attribution for script continuations and modules.
//! Attribution uses primitive strings to avoid retaining its creating realm.
use crate::{
    script_continuation::{base_url_value as resource_data, with_base_url as with_resource_data},
    util::{v8_string, v8str},
};
use moli_url::WebOrigin;
use url::Url;

// Serialized URLs and origins cannot contain a literal NUL. The continuation
// is base\0source\0origin; a registration keeps only source\0origin. A legacy
// base-only continuation has no separator, while an empty anchor is unknown.
const SEPARATOR: char = '\0';

pub(crate) fn anchor<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
    if let Ok(data) = v8::Local::<v8::String>::try_from(resource_data(scope))
        && let Some((_, anchor)) = data.to_rust_string_lossy(scope).split_once(SEPARATOR)
    {
        return v8_string(scope, anchor);
    }
    // V8 evaluates the entire module graph in one call. Only the executing
    // module knows its own source. An explicit continuation still wins, even
    // when its source is unknown.
    let options = scope.get_current_host_defined_options()?;
    crate::util::module_initiator_from_host_defined_options(scope, options)
}

pub(crate) fn base_url_value<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    let data = resource_data(scope);
    if let Ok(value) = v8::Local::<v8::String>::try_from(data)
        && let Some((base, _)) = value.to_rust_string_lossy(scope).split_once(SEPARATOR)
    {
        return v8_string(scope, base)
            .filter(|_| !base.is_empty())
            .map_or_else(|| v8::undefined(scope).into(), Into::into);
    }
    data
}

fn data_with_anchor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    base: v8::Local<'s, v8::Value>,
    anchor: v8::Local<'s, v8::String>,
) -> v8::Local<'s, v8::Value> {
    let base = v8::Local::<v8::String>::try_from(base).unwrap_or_else(|_| v8::String::empty(scope));
    let base = v8::String::concat(scope, base, v8str(scope, "\0"))
        .expect("continuation base URL must fit in a V8 string");
    v8::String::concat(scope, base, anchor)
        .expect("continuation URLs must fit in a V8 string")
        .into()
}

pub(crate) fn with_base_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    base: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let data = match anchor(scope) {
        Some(anchor) => data_with_anchor(scope, base, anchor),
        None => base,
    };
    with_resource_data(scope, data)
}

pub(crate) fn classic_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: Option<&Url>,
) -> v8::Local<'s, v8::Value> {
    let anchor = source_anchor(scope, source);
    let base = base_url_value(scope);
    let data = data_with_anchor(scope, base, anchor);
    with_resource_data(scope, data)
}

pub(crate) fn source_anchor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: Option<&Url>,
) -> v8::Local<'s, v8::String> {
    let origin = crate::native_bridge::WindowEnvironmentSettings::for_current_realm(scope)
        .map(|settings| settings.origin().clone())
        .or_else(|| {
            crate::native_bridge::WindowSecurityOrigin::for_context(scope.get_current_context())
                .map(|origin| WebOrigin::from_serialized(&origin.serialized_origin()))
        })
        .or_else(|| {
            crate::util::context_host_ptr_from_global_bridge(scope)
                .and_then(|host| {
                    let host = unsafe { &*host };
                    let identity = host.window_execution_context_identity_for_access_check(
                        scope.get_current_context(),
                    )?;
                    let owner = identity.dispatch_scope();
                    let loader = host.document_resource_loader_for_dispatch_scope(owner)?;
                    Some(
                        host.subresource_request_environment(&loader, owner)?
                            .request_origin,
                    )
                })
                .or_else(|| crate::worker::worker_global_origin(scope))
        });
    // Keep an unknown source explicit so it cannot inherit another script's URL.
    let source = source.filter(|source| {
        origin
            .as_ref()
            .is_some_and(|origin| origin.same_origin_url(source))
    });
    v8_string(
        scope,
        &format!(
            "{}\0{}",
            source.map(Url::as_str).unwrap_or(""),
            origin
                .as_ref()
                .map(WebOrigin::ascii_serialization)
                .unwrap_or(""),
        ),
    )
    .expect("resource initiator URLs must fit in a V8 string")
}

pub(crate) fn current_url(scope: &mut v8::PinScope<'_, '_>, origin: &WebOrigin) -> String {
    if origin.is_opaque() {
        return String::new();
    }
    let Some(anchor) = anchor(scope) else {
        return String::new();
    };
    let anchor = anchor.to_rust_string_lossy(scope);
    let Some((source, captured_origin)) = anchor.split_once(SEPARATOR) else {
        return String::new();
    };
    if captured_origin == origin.ascii_serialization() {
        source.to_owned()
    } else {
        String::new()
    }
}

/// One registration's immutable attribution, independent of later registrations
/// of the same callback. The anchor holds no callback or execution authority.
#[derive(Clone)]
pub(crate) struct CallbackInitiator(std::rc::Rc<v8::Global<v8::String>>);

impl CallbackInitiator {
    pub(crate) fn capture(scope: &mut v8::PinScope<'_, '_>) -> Self {
        let anchor = anchor(scope).unwrap_or_else(|| v8::String::empty(scope));
        Self(std::rc::Rc::new(v8::Global::new(scope, anchor)))
    }

    pub(crate) fn value<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        self.local(scope).into()
    }

    pub(crate) fn from_value<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Self {
        let anchor =
            v8::Local::<v8::String>::try_from(value).unwrap_or_else(|_| v8::String::empty(scope));
        Self(std::rc::Rc::new(v8::Global::new(scope, anchor)))
    }

    fn local<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::String> {
        v8::Local::new(scope, self.0.as_ref())
    }

    /// Reuse an existing registration's attribution while enqueueing its next
    /// notification. This neither enters nor authorizes the callback Realm.
    pub(crate) fn with_current<'s, R>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        enqueue: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
    ) -> R {
        let anchor = self.local(scope);
        with_callback_anchor(scope, Some(anchor), enqueue)
    }
}

/// Choose before entering a callback Realm. An active caller, including an
/// explicit unknown caller, precedes a callback's registration provenance.
pub(crate) fn callback_anchor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registration: Option<&CallbackInitiator>,
) -> Option<v8::Local<'s, v8::String>> {
    let Some(registration) = registration else {
        return anchor(scope);
    };
    let Some(stack) = v8::StackTrace::current_stack_trace(scope, 1) else {
        return Some(v8::String::empty(scope));
    };
    // A native microtask can inherit its trigger's continuation data. Its
    // callback uses registration provenance unless author JS is on the stack.
    if stack.get_frame_count() == 0 {
        return Some(registration.local(scope));
    }
    Some(anchor(scope).unwrap_or_else(|| v8::String::empty(scope)))
}

pub(crate) fn with_callback_anchor<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    anchor: Option<v8::Local<'s, v8::String>>,
    invoke: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let Some(anchor) = anchor else {
        return invoke(scope);
    };
    let previous = scope.get_continuation_preserved_embedder_data();
    let base = base_url_value(scope);
    let data = data_with_anchor(scope, base, anchor);
    let data = with_resource_data(scope, data);
    scope.set_continuation_preserved_embedder_data(data);
    let result = invoke(scope);
    scope.set_continuation_preserved_embedder_data(previous);
    result
}
