//! Readiness promises belong to the Document wrapper in each world. The
//! underlying milestones can be reached before that wrapper even exists.

use super::{canonical_detached_node_object, document_receiver_runtime_and_handle};
use crate::{
    document_runtime::DomHandle,
    dom::native::{DocumentReadyState, Node},
    native_bridge::{PageScriptHost, node::node_backing_object, node_relevant_context},
    util::{get_private_object, set_private_value},
};

// A windowless Document can have a JS object paired with its cached native
// wrapper. Both paths must use the same backing for private resolver slots.
fn promise_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = canonical_detached_node_object(scope, document)?;
    node_backing_object(document)
}

#[derive(Clone, Copy)]
enum Milestone {
    Parsed,
    ContentLoaded,
    Loaded,
}

impl Milestone {
    fn slot(self) -> &'static str {
        match self {
            Self::Parsed => "__lmDocumentParsedResolver",
            Self::ContentLoaded => "__lmDocumentContentLoadedResolver",
            Self::Loaded => "__lmDocumentLoadedResolver",
        }
    }

    fn reached(self, state: DocumentReadyState, content_loaded: bool) -> bool {
        match state {
            DocumentReadyState::Loading => false,
            DocumentReadyState::Interactive => match self {
                Self::Parsed => true,
                Self::ContentLoaded => content_loaded,
                Self::Loaded => false,
            },
            // A document without a parser can go straight to complete.
            DocumentReadyState::Complete => true,
        }
    }

    fn resolver<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        backing: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::PromiseResolver>> {
        let value = get_private_object(scope, backing, self.slot())?;
        // SAFETY: only get() writes objects to these private slots, and only
        // PromiseResolver::new results are stored there.
        Some(unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(value) })
    }

    fn get<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        receiver: v8::Local<'s, v8::Object>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        let Some((host, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
            return;
        };
        let Some(backing) = promise_target(scope, receiver) else {
            return;
        };
        let Some(context) = node_relevant_context(scope, backing) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(resolver) = self.resolver(scope, backing) {
            rv.set(resolver.get_promise(scope).into());
            return;
        }
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return;
        };
        set_private_value(scope, backing, self.slot(), resolver.into());
        if let Some(doc) = unsafe { &*host }
            .dom_host()
            .node(handle)
            .and_then(Node::as_document)
            && self.reached(doc.ready_state(), doc.dom_content_loaded_dispatched())
        {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        rv.set(resolver.get_promise(scope).into());
    }
}

pub(super) fn parsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    Milestone::Parsed.get(scope, args.this(), rv);
}

pub(super) fn content_loaded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    Milestone::ContentLoaded.get(scope, args.this(), rv);
}

pub(super) fn loaded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    Milestone::Loaded.get(scope, args.this(), rv);
}

impl PageScriptHost {
    pub(crate) fn document_has_parsed_reactions(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
    ) -> bool {
        self.native_bridge()
            .cached_handle_wrappers_in_worlds(scope, document)
            .into_iter()
            .any(|wrapper| {
                promise_target(scope, wrapper)
                    .and_then(|backing| Milestone::Parsed.resolver(scope, backing))
                    .is_some_and(|resolver| resolver.get_promise(scope).has_handler())
            })
    }

    /// Settle observed promises before dispatching the corresponding lifecycle
    /// event. No checkpoint here: the event and parser own callback timing.
    pub(crate) fn sync_document_readiness_promises(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
    ) {
        let Some(doc) = self.dom_host().node(document).and_then(Node::as_document) else {
            return;
        };
        let state = doc.ready_state();
        let content_loaded = doc.dom_content_loaded_dispatched();
        let wrappers = self
            .native_bridge()
            .cached_handle_wrappers_in_worlds(scope, document);
        for wrapper in wrappers {
            let Some(backing) = promise_target(scope, wrapper) else {
                continue;
            };
            let Some(context) = node_relevant_context(scope, backing) else {
                continue;
            };
            let scope = &mut v8::ContextScope::new(scope, context);
            for milestone in [
                Milestone::Parsed,
                Milestone::ContentLoaded,
                Milestone::Loaded,
            ] {
                let Some(resolver) = milestone.resolver(scope, backing) else {
                    continue;
                };
                if state == DocumentReadyState::Loading {
                    // open() starts a new stream on this same Document. Old
                    // unfulfilled promises must never be settled by that stream.
                    let undefined = v8::undefined(scope);
                    set_private_value(scope, backing, milestone.slot(), undefined.into());
                } else if milestone.reached(state, content_loaded)
                    && resolver.get_promise(scope).state() == v8::PromiseState::Pending
                {
                    let _ = moli_v8_util::js::pending::resolve(
                        scope,
                        resolver,
                        v8::undefined(scope).into(),
                    );
                }
            }
        }
    }
}
