use moli_css_parse::{CssCustomMediaQuery, CssCustomMediaRuleView};

use super::*;
use crate::web_api_interfaces;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSCustomMediaRule, enumerable)]
pub(super) struct CssCustomMediaRulePrototypeDeclaration {
    #[webapi(accessor_property, getter = name_getter)]
    name: (),
    #[webapi(accessor_property, getter = query_getter)]
    query: (),
}

pub(super) fn custom_media_rule_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssCustomMediaRuleView> {
    css_rule_attached_native_custom_media_read(scope, rule).or_else(|| {
        css_rule_detached_snapshot_typed_view(scope, rule, CssCustomMediaRuleView::from_css_text)
    })
}

fn name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(view) = custom_media_rule_view(scope, args.this()) {
        rv.set(v8_dynamic_string_value(scope, &view.name));
    }
}

fn query_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let rule = args.this();
    if let Some(list) = get_private_value(scope, rule, CSS_CUSTOM_MEDIA_RULE_QUERY_SLOT) {
        rv.set(list);
        return;
    }
    let Some(view) = custom_media_rule_view(scope, rule) else {
        return;
    };
    match view.query {
        CssCustomMediaQuery::Boolean(value) => rv.set_bool(value),
        CssCustomMediaQuery::MediaList(text) => {
            let list =
                build_media_list_object(scope, rule, &text, CSS_MEDIA_LIST_OWNER_CUSTOM_MEDIA_RULE);
            set_private_value(scope, rule, CSS_CUSTOM_MEDIA_RULE_QUERY_SLOT, list.into());
            rv.set(list.into());
        }
    }
}

pub(super) fn sync_custom_media_rule_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    list: v8::Local<'s, v8::Object>,
    media_text: &str,
) {
    if let Some(sheet) = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        && let Some(path) = css_rule_attached_native_path(scope, rule, sheet)
        && let Some(stylesheet) = css_style_sheet_live_stylesheet(scope, sheet)
    {
        if stylesheet.set_custom_media_rule_query(&path, media_text) {
            sync_css_style_sheet_change(scope, sheet);
        } else {
            let current_text = media_list_native_text(scope, list);
            set_media_list_from_text(scope, list, &current_text, false);
        }
        return;
    }
    let Some(mut view) = custom_media_rule_view(scope, rule) else {
        return;
    };
    view.query = CssCustomMediaQuery::MediaList(media_text.to_owned());
    if !commit_detached_css_rule_snapshot_text(scope, rule, &view.css_text(), true) {
        let current_text = media_list_native_text(scope, list);
        set_media_list_from_text(scope, list, &current_text, false);
    }
}
