use super::*;
use crate::context_bootstrap::media_queries::read_window_media_query_matches;
use crate::native_bridge::{OwnerDispatchScope, PageScriptHost};

use indexed::IndexedList;
use style::media_queries::MediaList;
use style_traits::ToCss;

const OUTPUTS_SLOT: &str = "__moliMediaListOutputs";
const OUTPUT_REVISION_SLOT: &str = "__moliMediaListOutputRevision";

// Cache only requested strings. The private map never supplies the length,
// a matching input or mutation state. Invalid indices allocate no entries.
fn media_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    index: Option<u32>,
) -> Option<v8::Local<'s, v8::Value>> {
    let revision = crate::live_stylesheet::media_output_revision();
    let key = match index {
        Some(index) => v8::Integer::new_from_unsigned(scope, index),
        None => v8::Integer::new(scope, -1),
    };
    let outputs = if private_u64(scope, list, OUTPUT_REVISION_SLOT) == Some(revision)
        && let Some(outputs) = get_private_value(scope, list, OUTPUTS_SLOT)
            .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
    {
        if let Some(value) = outputs.get(scope, key.into())
            && value.is_string()
        {
            return Some(value);
        }
        outputs
    } else {
        let outputs = v8::Map::new(scope);
        set_private_value(scope, list, OUTPUTS_SLOT, outputs.into());
        set_private_u64(scope, list, OUTPUT_REVISION_SLOT, revision);
        outputs
    };
    let text = with_media_list(scope, list, |media| match index {
        Some(index) => media
            .media_queries
            .get(index as usize)
            .map(ToCss::to_css_string),
        None => Some(media.to_css_string()),
    })??;
    let value = v8_dynamic_string_value(scope, &text);
    outputs.set(scope, key.into(), value);
    Some(value)
}

pub(super) struct MediaItems;

impl IndexedList for MediaItems {
    fn length<'s>(scope: &mut v8::PinScope<'s, '_>, list: v8::Local<'s, v8::Object>) -> u32 {
        with_media_list(scope, list, |media| media.media_queries.len() as u32).unwrap_or_default()
    }

    fn item<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        list: v8::Local<'s, v8::Object>,
        index: u32,
    ) -> Option<v8::Local<'s, v8::Value>> {
        media_output(scope, list, Some(index))
    }
}

pub(super) fn build_media_list_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let context = owner
        .get_creation_context(scope)
        .expect("MediaList owner has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let list = indexed::new_object::<MediaItems>(scope);
    MediaListDeclaration { owner }
        .bind_into(scope, list)
        .expect("MediaList declaration should bind");
    list
}

/// Follow the current lease even after rule replacement or detachment.
/// Never read back author-visible indices or hold a Stylo guard across JS.
pub(super) fn with_media_list<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&MediaList) -> R,
) -> Option<R> {
    let owner = get_private_object(scope, list, CSS_MEDIA_LIST_OWNER_RULE_SLOT)?;
    if let Some(sheet) = css_style_sheet_live_stylesheet(scope, owner) {
        return Some(sheet.with_media_list(read));
    }
    with_css_rule_native_binding(scope, owner, |binding| binding.with_media_list(read))?
}

enum MediaEdit {
    Replace,
    Append,
    Delete,
}

fn edit_media_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<'s, v8::Object>,
    text: &str,
    edit: MediaEdit,
) {
    let Some(owner) = get_private_object(scope, list, CSS_MEDIA_LIST_OWNER_RULE_SLOT) else {
        return;
    };
    let sheet = css_style_sheet_live_stylesheet(scope, owner);
    let binding = css_rule_native_binding(scope, owner);
    let parsed = if let Some(sheet) = &sheet {
        sheet.parse_media(text)
    } else if let Some(rule) = &binding {
        rule.parse_media(text)
    } else {
        return;
    };
    let media = match edit {
        MediaEdit::Replace => parsed,
        MediaEdit::Append | MediaEdit::Delete => {
            let Some(mut current) = with_media_list(scope, list, Clone::clone) else {
                return;
            };
            if matches!(edit, MediaEdit::Append) {
                if !moli_css_parse::append_media_query_list_medium(&mut current, parsed) {
                    return;
                }
            } else {
                match moli_css_parse::delete_media_query_list_medium(&mut current, parsed) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(_) => {
                        return webidl::throw_dom_exception(
                            scope,
                            "NotFoundError",
                            "Medium was not found.",
                        );
                    }
                }
            }
            current
        }
    };
    if sheet.is_some() {
        set_style_sheet_media(scope, owner, media);
    } else if let Some(rule) = binding.filter(|rule| rule.is_isolated()) {
        let _ = rule.replace_media(media);
    } else if let Some(parent) = get_private_object(scope, owner, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        && let Some(path) = css_rule_attached_native_path(scope, owner, parent)
        && let Some(sheet) = css_style_sheet_live_stylesheet(scope, parent)
        && sheet.set_rule_media(&path, media).is_ok()
    {
        sync_css_style_sheet_change(scope, parent);
    }
}

pub(crate) fn css_media_rule_media_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(list) = get_private_value(scope, instance.target(), CSS_MEDIA_RULE_MEDIA_LIST_SLOT)
    {
        rv.set(list);
        return;
    }
    let list = build_media_list_object(scope, instance.target());
    set_private_value(
        scope,
        instance.target(),
        CSS_MEDIA_RULE_MEDIA_LIST_SLOT,
        list.into(),
    );
    rv.set(list.into());
}

pub(super) fn forward_media_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(media) = args
        .this()
        .get(scope, crate::util::v8str(scope, "media").into())
    else {
        return;
    };
    let Ok(media) = v8::Local::<v8::Object>::try_from(media) else {
        crate::util::throw_type_error(scope, "The media getter did not return an object.");
        return;
    };
    let _ = media.set(
        scope,
        crate::util::v8str(scope, "mediaText").into(),
        args.get(0),
    );
}

pub(crate) fn css_media_rule_media_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    super::media_list::forward_media_text(scope, &args);
}

pub(crate) fn css_media_rule_matches_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // Take a native snapshot before viewport preparation can run script.
    let Some(media) = with_css_rule_native_binding(scope, instance.target(), |binding| {
        binding.with_media_list(Clone::clone)
    })
    .flatten() else {
        return;
    };
    let matches = if let Some((host, owner)) =
        get_private_object(scope, instance.target(), CSS_RULE_PARENT_STYLE_SHEET_SLOT)
            .and_then(|sheet| stylesheet_owner(scope, sheet))
    {
        read_window_media_query_matches(scope, unsafe { &*host }, Some(owner), &media)
    } else {
        // Unowned rule wrappers can still be queried using their Window's media.
        let context = args
            .this()
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            let host = unsafe { &*host_ptr };
            let global = context.global(scope);
            let owner = crate::context_bootstrap::window_accessors::window_current_dispatch_scope(
                scope, global, host,
            );
            read_window_media_query_matches(scope, host, owner, &media)
        } else {
            Some(crate::style_engine::media_list::evaluate_parsed_media_list(
                &media,
                Default::default(),
                Default::default(),
                style::context::QuirksMode::NoQuirks,
            ))
        }
    };
    if let Some(matches) = matches {
        rv.set_bool(matches);
    }
}

fn stylesheet_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut sheet: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, OwnerDispatchScope)> {
    // Imported sheets inherit the association of their root stylesheet.
    while let Some(rule) = get_private_object(scope, sheet, CSS_STYLE_SHEET_OWNER_RULE_SLOT) {
        sheet = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)?;
    }
    let (host_ptr, document) = if let Some(node) = css_style_sheet_owner_node(scope, sheet) {
        let (host_ptr, node) =
            crate::native_bridge::node_runtime_and_handle_from_object(scope, node).ok()?;
        let dom = unsafe { &*host_ptr }.dom_host();
        if !dom.is_connected_to_document(node) {
            return None;
        }
        (host_ptr, dom.owner_document_handle(node)?)
    } else {
        // A constructed stylesheet uses its constructor document before
        // adoption as well. It can only be adopted by that same document.
        let document = css_style_sheet_constructor_document_handle(scope, sheet)?;
        let host_ptr = sheet
            .get_creation_context(scope)
            .and_then(crate::util::context_host_ptr_from_context_slot)?;
        (host_ptr, document)
    };
    let owner = unsafe { &*host_ptr }.owner_dispatch_scope_for_node(document)?;
    Some((host_ptr, owner))
}

pub(crate) fn media_list_media_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(text) = media_output(scope, instance.target(), None) {
        rv.set(text);
    } else {
        rv.set(v8::String::empty(scope).into());
    }
}

pub(crate) fn media_list_media_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let media_text = if args.get(0).is_null_or_undefined() {
        String::new()
    } else {
        let Some(value) =
            cssom_dom_string_property_value(scope, args.get(0), "MediaList", "mediaText")
        else {
            return;
        };
        value
    };
    edit_media_list(scope, instance.target(), &media_text, MediaEdit::Replace);
}

pub(crate) fn media_list_length_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let length = MediaItems::length(scope, instance.target());
    rv.set(v8::Integer::new_from_unsigned(scope, length).into());
}

pub(crate) fn media_list_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<MediaListItemArgs>(scope, &args) else {
        return;
    };
    if let Some(value) = MediaItems::item(scope, instance.target(), parsed.index) {
        rv.set(value);
    } else {
        rv.set(v8::null(scope).into());
    }
}

pub(crate) fn media_list_delete_medium_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<MediaListDeleteMediumArgs>(scope, &args) else {
        return;
    };
    edit_media_list(scope, instance.target(), &parsed.medium, MediaEdit::Delete);
}

pub(crate) fn media_list_append_medium_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<MediaListAppendMediumArgs>(scope, &args) else {
        return;
    };
    edit_media_list(scope, instance.target(), &parsed.medium, MediaEdit::Append);
}
