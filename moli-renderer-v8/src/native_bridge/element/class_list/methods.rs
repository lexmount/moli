pub(super) use super::properties::class_list_value_getter_callback as class_list_to_string_callback;
use super::{
    identity::class_list_runtime_handle_and_kind_from_object,
    tokens::{attribute_tokens, class_list_tokens, existing_tokens, set_class_list_tokens},
    *,
};
use crate::{util::throw_type_error, webidl};
use indexmap::IndexSet;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.item")]
struct ClassListItemArgs {
    #[webidl(required)]
    index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList")]
struct ClassListTokenArgs {
    #[webidl(required, converter = "dom_string16")]
    token: Vec<u16>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.contains")]
struct ClassListContainsArgs {
    #[webidl(required, converter = "dom_string16")]
    token: Vec<u16>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.add")]
struct ClassListAddArgs {
    #[webidl(variadic, converter = "dom_string16")]
    tokens: Vec<Vec<u16>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.remove")]
struct ClassListRemoveArgs {
    #[webidl(variadic, converter = "dom_string16")]
    tokens: Vec<Vec<u16>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.toggle")]
struct ClassListToggleArgs {
    #[webidl(required, converter = "dom_string16")]
    token: Vec<u16>,
    force: Option<bool>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMTokenList.replace")]
struct ClassListReplaceArgs {
    #[webidl(required, converter = "dom_string16")]
    from: Vec<u16>,
    #[webidl(required, converter = "dom_string16")]
    to: Vec<u16>,
}

const LINK_REL_LIST_SUPPORTED_TOKENS: &[&str] = &[
    "preload",
    "preconnect",
    "dns-prefetch",
    "stylesheet",
    "icon",
    "alternate",
    "prefetch",
    "prerender",
    "next",
    "manifest",
    "apple-touch-icon",
    "apple-touch-icon-precomposed",
    "canonical",
    "modulepreload",
    "allowed-alt-sxg",
    "compression-dictionary",
];

const NAVIGATION_REL_LIST_SUPPORTED_TOKENS: &[&str] = &["noreferrer", "noopener", "opener"];

const SANDBOX_SUPPORTED_TOKENS: &[&str] = &[
    "allow-downloads",
    "allow-forms",
    "allow-modals",
    "allow-orientation-lock",
    "allow-pointer-lock",
    "allow-popups",
    "allow-popups-to-escape-sandbox",
    "allow-presentation",
    "allow-same-origin",
    "allow-scripts",
    "allow-storage-access-by-user-activation",
    "allow-top-navigation",
    "allow-top-navigation-by-user-activation",
    "allow-top-navigation-to-custom-protocols",
];

fn rel_list_supports_token(runtime: &PageScriptHost, handle: DomHandle, token: &[u16]) -> bool {
    let supported_tokens = if runtime.dom_host().is_html_element_named(handle, "link") {
        LINK_REL_LIST_SUPPORTED_TOKENS
    } else if ["a", "area", "form"]
        .into_iter()
        .any(|name| runtime.dom_host().is_html_element_named(handle, name))
        || runtime
            .dom_host()
            .node(handle)
            .and_then(|node| node.as_element())
            .is_some_and(|element| element.is_svg_element("a") || element.is_mathml_element("a"))
    {
        NAVIGATION_REL_LIST_SUPPORTED_TOKENS
    } else {
        return false;
    };
    supported_tokens
        .iter()
        .any(|supported| token_matches_ascii_case_insensitively(token, supported))
}

fn sandbox_supports_token(token: &[u16]) -> bool {
    SANDBOX_SUPPORTED_TOKENS
        .iter()
        .any(|supported| token_matches_ascii_case_insensitively(token, supported))
}

fn token_matches_ascii_case_insensitively(token: &[u16], supported: &str) -> bool {
    token.len() == supported.len()
        && token.iter().zip(supported.bytes()).all(|(&unit, byte)| {
            u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte))
        })
}

pub(super) fn class_list_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListItemArgs>(scope, &args) else {
        rv.set_null();
        return;
    };
    let Some(value) = super::tokens::indexed_tokens(unsafe { &*runtime_ptr }, handle, kind)
        .nth(parsed.index as usize)
        .and_then(|token| token.to_v8(scope))
    else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(super) fn class_list_contains_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        rv.set_bool(false);
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListContainsArgs>(scope, &args) else {
        rv.set_bool(false);
        return;
    };
    // Conversion can mutate the attribute. Read it now and compare code
    // units directly without materializing the ordered set for a lookup.
    rv.set_bool(
        attribute_tokens(unsafe { &*runtime_ptr }, handle, kind)
            .is_some_and(|mut tokens| tokens.any(|token| token.matches(&parsed.token))),
    );
}

pub(super) fn class_list_add_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListAddArgs>(scope, &args) else {
        return;
    };
    let current = existing_tokens(unsafe { &*runtime_ptr }, handle, kind);
    let had_attribute = current.is_some();
    let mut tokens = current.unwrap_or_default();
    for token in parsed.tokens {
        if let Err((name, code, message)) = validate_class_list_token(&token) {
            throw_dom_exception(scope, name, code, message);
            return;
        }
        tokens.insert(token);
    }
    // Spec: DOMTokenList update steps run only when something changed OR the
    // attribute already existed (the latter still re-serialises to normalise).
    if !tokens.is_empty() || had_attribute {
        set_class_list_tokens(scope, runtime_ptr, handle, kind, &tokens);
    }
}

pub(super) fn class_list_remove_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListRemoveArgs>(scope, &args) else {
        return;
    };
    for token in &parsed.tokens {
        if let Err((name, code, message)) = validate_class_list_token(token) {
            throw_dom_exception(scope, name, code, message);
            return;
        }
    }
    let Some(mut tokens) = existing_tokens(unsafe { &*runtime_ptr }, handle, kind) else {
        return;
    };
    let removed = parsed.tokens.into_iter().collect::<IndexSet<_>>();
    tokens.retain(|token| !removed.contains(token));
    set_class_list_tokens(scope, runtime_ptr, handle, kind, &tokens);
}

pub(super) fn class_list_toggle_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        rv.set_bool(false);
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListToggleArgs>(scope, &args) else {
        rv.set_bool(false);
        return;
    };
    let token = parsed.token;
    if let Err((name, code, message)) = validate_class_list_token(&token) {
        throw_dom_exception(scope, name, code, message);
        return;
    }
    let mut tokens = class_list_tokens(unsafe { &*runtime_ptr }, handle, kind);
    let next_value = parsed.force.unwrap_or_else(|| !tokens.contains(&token));
    let mutated = if next_value {
        tokens.insert(token)
    } else {
        tokens.shift_remove(&token)
    };
    // Spec: only update the attribute when the token list actually changed.
    // This preserves the original `class` attribute value (including
    // non-normalised whitespace) when toggle() is a no-op.
    if mutated {
        set_class_list_tokens(scope, runtime_ptr, handle, kind, &tokens);
    }
    rv.set_bool(next_value);
}

pub(super) fn class_list_replace_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        rv.set_bool(false);
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListReplaceArgs>(scope, &args) else {
        rv.set_bool(false);
        return;
    };
    let from = parsed.from;
    let to = parsed.to;
    if let Err((name, code, message)) = validate_class_list_token_pair(&from, &to) {
        throw_dom_exception(scope, name, code, message);
        return;
    }
    let mut tokens = class_list_tokens(unsafe { &*runtime_ptr }, handle, kind);
    let Some(position) = tokens.get_index_of(&from) else {
        rv.set_bool(false);
        return;
    };
    // Per DOM spec, replace() always re-serializes the attribute when from
    // is found — even if from == to or to is already present. This is the
    // distinguishing behaviour from toggle()'s no-op-skip optimisation.
    if let Err((other, _)) = tokens.replace_index(position, to) {
        // Keep the earlier position regardless of which spelling came first.
        if position < other {
            tokens.swap_indices(position, other);
        }
        tokens.shift_remove_index(position.max(other));
    }
    set_class_list_tokens(scope, runtime_ptr, handle, kind, &tokens);
    rv.set_bool(true);
}

pub(super) fn class_list_supports_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, kind)) =
        class_list_runtime_handle_and_kind_from_object(scope, args.this())
    else {
        rv.set_bool(false);
        return;
    };
    let Some(parsed) = webidl::parse_args::<ClassListTokenArgs>(scope, &args) else {
        rv.set_bool(false);
        return;
    };
    match kind {
        DomTokenListKind::Class
        | DomTokenListKind::Part
        | DomTokenListKind::HtmlFor
        | DomTokenListKind::Sizes => {
            throw_type_error(scope, "DOMTokenList has no supported tokens.");
            return;
        }
        DomTokenListKind::Controls => {
            let supported = [
                "nodownload",
                "nofullscreen",
                "noplaybackrate",
                "noremoteplayback",
            ];
            rv.set_bool(
                supported
                    .iter()
                    .any(|token| token_matches_ascii_case_insensitively(&parsed.token, token)),
            );
            return;
        }
        DomTokenListKind::Rel => {}
        DomTokenListKind::Sandbox => {
            rv.set_bool(sandbox_supports_token(&parsed.token));
            return;
        }
    }
    rv.set_bool(rel_list_supports_token(
        unsafe { &*runtime_ptr },
        handle,
        &parsed.token,
    ));
}
