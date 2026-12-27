use super::super::collections::build_live_collection_for_node;
use super::super::identity::{CollectionKind, LiveCollectionQueryKind};
use super::super::node::{node_is_document, node_runtime_and_handle_from_object_or_detached};

pub(crate) fn document_all_value_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver).ok()?;
    if !node_is_document(unsafe { &*runtime_ptr }, handle) {
        return None;
    }
    let context = receiver.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    Some(
        build_live_collection_for_node(
            scope,
            runtime_ptr,
            handle,
            CollectionKind::HtmlAllCollection,
            LiveCollectionQueryKind::TagName,
            Some("*".into()),
            false,
        )
        .into(),
    )
}
