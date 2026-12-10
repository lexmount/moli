use super::declaration_parser::parse_style_property_entries_with_base;
use super::pdb_compat::{
    cssom_empty_specified_placeholder_property, cssom_style_property_write_uses_pdb,
    parse_style_property_entries_with_pdb,
};
use super::*;
use crate::css_style::{CssomStyleAttribute, InlineStyleParseContext};
use moli_css_parse::{CssDeclarationBlock, CssSetResult, ParsedCssomProperty};
use style::moli_declaration_block::style_context;

pub(crate) fn parse_inline_css_text_with_base(
    style_text: &str,
    base_url: Option<&url::Url>,
) -> Vec<StyleEntry> {
    parse_inline_declaration_entries(&parse_css_declaration_list(style_text), base_url)
}

pub(super) fn parse_inline_declaration_entries(
    declarations: &[StyleEntry],
    base_url: Option<&url::Url>,
) -> Vec<StyleEntry> {
    let mut entries: Vec<StyleEntry> = Vec::new();
    for declaration in declarations {
        let name = canonical_style_property_name(declaration.name.trim());
        if declaration.value.is_empty() && cssom_empty_specified_placeholder_property(&name) {
            entries.push(StyleEntry {
                name,
                value: String::new(),
                priority: declaration.priority,
            });
            continue;
        }
        if name.is_empty() {
            continue;
        }
        if cssom_style_property_write_uses_pdb(&name, &declaration.value) {
            if let Some(parsed) = parse_style_property_entries_with_pdb(
                &name,
                &declaration.value,
                declaration.priority,
            ) {
                entries.extend(parsed.entries);
            }
            continue;
        }
        if let Some(parsed) = parse_style_property_entries_with_base(
            &name,
            &declaration.value,
            declaration.priority,
            base_url,
        ) {
            entries.extend(parsed.entries);
        }
    }
    entries
}

pub(crate) fn parse_style_property_entries_for_cssom_write(
    name: &str,
    value: &str,
    priority: bool,
    base_url: Option<&url::Url>,
) -> Option<ParsedStylePropertyEntries> {
    let name = canonical_style_property_name(name);
    if moli_css_parse::is_cssom_custom_property_name(&name) {
        return (!value.is_empty())
            .then(|| parse_style_property_entries_with_pdb(&name, value, priority))
            .flatten();
    }
    if name.starts_with("--") {
        return None;
    }
    if cssom_style_property_write_uses_pdb(&name, value) {
        return parse_style_property_entries_with_pdb(&name, value, priority);
    }
    parse_style_property_entries_with_base(&name, value, priority, base_url)
}

pub(in crate::native_bridge::element::styles) fn set_inline_style_property(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    name: &str,
    value: &str,
    priority: bool,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return false;
    };
    let blocked = runtime.element_inline_style_csp_state(handle)
        == crate::style_engine::InlineStyleCspState::BlockedAttribute;
    let mode = runtime.inline_style_quirks_mode(document);
    let base_url = runtime.element_inline_style_base_url(handle);
    let url_data = UrlExtraData::from(base_url.clone());
    let context = style_context(&url_data, mode);
    let Some(parsed) = ParsedCssomProperty::parse(name, value, priority, &context) else {
        return false;
    };
    let cached = runtime.element_inline_style_declaration_state(handle);
    let update_base = name == "background-image" && !value.is_empty();
    let parse_context = InlineStyleParseContext {
        document,
        url_data,
        quirks_mode: mode,
    };
    let can_defer = !blocked
        && !update_base
        && runtime.can_defer_cssom_attribute(handle)
        && !crate::custom_elements::observes_attribute_change(runtime_ptr, handle, "style")
        && !crate::observer_runtime::observes_attribute_old_value(runtime_ptr, handle, "style");
    let mutate = |state: &mut CssInlineStyleDeclarationState| {
        let result = state.block.set_parsed_property(parsed);
        if matches!(result, CssSetResult::Unchanged | CssSetResult::ParseError) {
            return false;
        }
        if update_base || state.parse_context.is_none() {
            state.parse_context = Some(parse_context);
        }
        true
    };
    if can_defer {
        let mut initial = CssInlineStyleDeclarationState::default();
        let had_attribute = cached.is_some();
        drop(cached);
        let runtime = unsafe { &mut *runtime_ptr };
        let effects = if had_attribute {
            runtime
                .dom_host_mut()
                .edit_cssom_style_attribute(handle, mutate)
        } else {
            if !mutate(&mut initial) {
                return false;
            }
            runtime
                .dom_host_mut()
                .set_cssom_style_attribute(
                    handle,
                    Box::new(CssomStyleAttribute::new(initial)),
                    None,
                )
                .into_effects()
        };
        let style_input_changed = effects.did_change();
        return runtime.apply_cssom_style_attribute_effects(
            scope,
            runtime_ptr,
            handle,
            effects,
            style_input_changed,
        );
    }
    let mut state = cached.as_deref().cloned().unwrap_or_default();
    drop(cached);
    if !mutate(&mut state) {
        return false;
    }
    commit_inline_style_declaration(
        scope,
        runtime_ptr,
        handle,
        state,
        update_base.then_some(base_url),
        true,
    );
    true
}

pub(in crate::native_bridge::element::styles) fn set_inline_style_css_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    css_text: &str,
    base_url: &url::Url,
) {
    let runtime = unsafe { &*runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return;
    };
    let quirks_mode = runtime.inline_style_quirks_mode(document);
    let url_data = UrlExtraData::from(base_url.clone());
    moli_css_parse::ensure_stylo_browser_compat_prefs();
    let block =
        CssDeclarationBlock::parse_css_text(css_text, &style_context(&url_data, quirks_mode));
    let style_input_changed = runtime
        .element_inline_style_declaration_state(handle)
        .is_none_or(|old| old.block != block);
    let state = CssInlineStyleDeclarationState {
        block,
        parse_context: Some(InlineStyleParseContext {
            document,
            url_data,
            quirks_mode,
        }),
    };
    commit_inline_style_declaration(
        scope,
        runtime_ptr,
        handle,
        state,
        Some(base_url.clone()),
        style_input_changed,
    );
}

fn commit_inline_style_declaration(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    state: CssInlineStyleDeclarationState,
    base_url: Option<url::Url>,
    style_input_changed: bool,
) {
    let text = state.css_text();
    crate::custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let base_url_changed = base_url.as_ref().is_some_and(|base| {
            runtime
                .existing_element_inline_style_base_url(handle)
                .unwrap_or_else(|| runtime.element_inline_style_base_url(handle))
                != *base
        });
        runtime.set_style_attribute_from_cssom_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            handle,
            CssomStyleAttribute::with_text(state, text.clone(), true),
            &text,
            base_url_changed || style_input_changed,
        );
        // Complete the commit before invoking attributeChangedCallback.
        if let Some(base_url) = base_url {
            runtime.set_element_inline_style_base_url(handle, base_url);
        }
    });
}
