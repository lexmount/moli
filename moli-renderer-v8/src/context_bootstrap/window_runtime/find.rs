use icu_segmenter::{WordSegmenter, options::WordBreakInvariantOptions};
use regex::RegexBuilder;

use crate::context_bootstrap::{
    rendered_text::{TextScope, rendered_text},
    selection_callbacks::set_selection_boundaries,
    selection_value_for_window,
    window_accessors::window_host_ptr,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    DocumentSelectionSnapshot, OwnerDispatchScope, PageScriptHost, WindowOperationReceiver,
    element::reveal_target_ancestors,
};
use crate::range_boundary::RangeBoundaryPoint;
use crate::util::node_wrapper_from_handle;
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window.find")]
struct WindowFindArgs {
    #[webidl(default = "")]
    query: String,
    #[webidl(default = false)]
    case_sensitive: bool,
    #[webidl(default = false)]
    backwards: bool,
    #[webidl(default = false)]
    wrap: bool,
    #[webidl(default = false)]
    whole_word: bool,
}

pub(in crate::context_bootstrap) fn window_find_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let target = args.this();
    let receiver = window_host_ptr(scope, target)
        .zip(target.get_creation_context(scope))
        .map(|(host_ptr, context)| {
            let scope = &mut v8::ContextScope::new(scope, context);
            (
                host_ptr,
                WindowOperationReceiver::capture_after_access_check(scope, target, unsafe {
                    &*host_ptr
                }),
            )
        });
    let Some(parsed) = webidl::parse_args::<WindowFindArgs>(scope, &args) else {
        return;
    };
    let found = receiver
        .and_then(|(host_ptr, receiver)| {
            let binding = receiver.resolve_live_binding(unsafe { &*host_ptr })?;
            let window = moli_webapi_declare::web_api_object_target(scope, target)?;
            let window = v8::Global::new(scope, window);
            binding.with_current_scope(scope, host_ptr, |scope, owner| {
                let window = v8::Local::new(scope, &window);
                find_in_document(scope, host_ptr, owner, window, &parsed)
            })?
        })
        .is_some();
    rv.set(v8::Boolean::new(scope, found).into());
}

fn find_in_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    dispatch_scope: OwnerDispatchScope,
    window: v8::Local<'s, v8::Object>,
    args: &WindowFindArgs,
) -> Option<()> {
    if args.query.is_empty() {
        return None;
    }
    let runtime = unsafe { &*host_ptr };
    let owner = runtime.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
    let document = runtime.input_document_for_owner(owner)?;
    let found = find_rendered_text(runtime, document, args)?;

    // Revealing content can run author callbacks before the Selection changes.
    reveal_target_ancestors(scope, host_ptr, found.start.container);
    let runtime = unsafe { &*host_ptr };
    let dom = runtime.dom_host();
    if runtime.input_document_for_owner(owner) != Some(document)
        || [found.start, found.end].into_iter().any(|point| {
            dom.owner_document_handle(point.container) != Some(document)
                || !dom.is_connected(point.container)
                || RangeBoundaryPoint::new(dom, point.container, point.offset).is_none()
        })
    {
        return None;
    }
    let document = node_wrapper_from_handle(scope, document)?;
    let start = node_wrapper_from_handle(scope, found.start.container)?;
    let end = node_wrapper_from_handle(scope, found.end.container)?;
    let selection = selection_value_for_window(scope, window)?;
    set_selection_boundaries(
        scope,
        selection,
        document,
        (start, found.start.offset),
        (end, found.end.offset),
    )
}

fn find_rendered_text(
    runtime: &PageScriptHost,
    document: DomHandle,
    args: &WindowFindArgs,
) -> Option<DocumentSelectionSnapshot> {
    let pattern = RegexBuilder::new(&regex::escape(&args.query))
        .case_insensitive(!args.case_sensitive)
        .build()
        .ok()?;
    let point = runtime
        .document_selection_range(document)
        .or_else(|| runtime.document_selection_snapshot(document))
        .map(|selection| {
            if args.backwards {
                selection.start
            } else {
                selection.end
            }
        });
    let (blocks, [cursor]) = rendered_text(runtime, TextScope::Find(document), [point]);
    let segmenter = args
        .whole_word
        .then(|| WordSegmenter::new_auto(WordBreakInvariantOptions::default()));
    let mut preferred = None;
    let mut wrapped = None;
    for block in blocks {
        let boundaries = segmenter
            .as_ref()
            .map(|segmenter| segmenter.segment_str(&block.text).collect::<Vec<_>>());
        let mut offset = 0;
        while let Some(found) = pattern.find_at(&block.text, offset) {
            // Advance from the beginning so backward search also sees overlaps.
            offset = found.start() + block.text[found.start()..].chars().next()?.len_utf8();
            if boundaries.as_ref().is_some_and(|positions| {
                positions.binary_search(&found.start()).is_err()
                    || positions.binary_search(&found.end()).is_err()
            }) {
                continue;
            }
            let start = block.position(found.start(), false)?;
            let end = block.position(found.end(), true)?;
            let selection = DocumentSelectionSnapshot {
                start: start.boundary(),
                end: end.boundary(),
            };
            if args.backwards {
                wrapped = Some(selection);
                if cursor.is_none_or(|cursor| end.order() <= cursor) {
                    preferred = Some(selection);
                }
            } else {
                wrapped.get_or_insert(selection);
                if cursor.is_none_or(|cursor| start.order() >= cursor) {
                    return Some(selection);
                }
            }
        }
    }
    preferred.or(wrapped.filter(|_| args.wrap))
}
