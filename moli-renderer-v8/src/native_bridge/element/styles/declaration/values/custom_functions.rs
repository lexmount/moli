use super::*;
use crate::style_engine::{CssFunctionBody, CssFunctionGroup};
use style::stylesheets::function_rule::FunctionDeclarations;

pub(super) fn resolve_computed_custom_function_calls(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    inputs: &FullStyleWorldSnapshot,
    context: StyleComputationContext,
    prepared_style: Option<&StyloComputedStyleSnapshot>,
) -> String {
    let Ok(property_name) = style::custom_properties::parse_name(property) else {
        return value.to_owned();
    };
    if !value.contains("--") || !value.contains("()") {
        return value.to_owned();
    }
    let calls = dashed_no_arg_function_calls(value);
    if calls.is_empty() {
        return value.to_owned();
    }
    let scope = computed_custom_property_source_scope(
        runtime,
        handle,
        property,
        value,
        inputs,
        context.viewport_width(),
    )
    .or_else(|| runtime.dom_host().containing_shadow_root(handle));
    let Some(scope) = scope else {
        return value.to_owned();
    };
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return value.to_owned();
    };
    let shadow_chain = shadow_root_ancestor_chain(runtime, scope);
    let viewport = StyleViewport {
        width: context
            .viewport_width()
            .or_else(|| runtime.style_viewport().width),
        ..runtime.style_viewport()
    };
    let Some(caller_style) = prepared_style
        .map(StyloComputedStyleSnapshot::computed_values)
        .or_else(|| {
            runtime
                .computed_style_snapshot_from_stylo_after_style_update(
                    handle, inputs, document, viewport,
                )
                .map(|style| style.computed_values())
        })
    else {
        return value.to_owned();
    };
    let caller_property = style::Atom::from(property_name);
    let mut resolved = value.to_owned();
    for call in calls {
        let Some(body) = runtime.retained_css_function_body(
            document,
            &shadow_chain,
            &style::Atom::from(call.as_str()),
        ) else {
            continue;
        };
        let declarations = applicable_function_declarations(runtime, handle, body, context);
        match runtime.compute_css_function_body(
            handle,
            &caller_style,
            &caller_property,
            &declarations,
        ) {
            Some(Ok(result)) => resolved = resolved.replace(&format!("{call}()"), &result),
            Some(Err(())) => return String::new(),
            None => {}
        }
    }
    resolved
}

pub(super) fn dashed_no_arg_function_calls(value: &str) -> Vec<String> {
    let mut calls = Vec::new();
    let bytes = value.as_bytes();
    let mut index = 0;
    while index + 4 <= bytes.len() {
        if bytes[index] != b'-' || bytes.get(index + 1) != Some(&b'-') {
            index += 1;
            continue;
        }
        let start = index;
        index += 2;
        while index < bytes.len() && css_identifier_byte(bytes[index]) {
            index += 1;
        }
        if index == start + 2 || bytes.get(index) != Some(&b'(') {
            continue;
        }
        let mut close = index + 1;
        while close < bytes.len() && bytes[close].is_ascii_whitespace() {
            close += 1;
        }
        if bytes.get(close) != Some(&b')') {
            continue;
        }
        let name = &value[start..index];
        if !calls.iter().any(|call| call == name) {
            calls.push(name.to_owned());
        }
        index = close + 1;
    }
    calls
}

fn css_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn computed_custom_property_source_scope(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    inputs: &FullStyleWorldSnapshot,
    viewport_width: Option<f64>,
) -> Option<DomHandle> {
    for (root, sources) in inputs.shadow_stylesheet_sources.iter().rev() {
        if stylesheet_sources_compute_custom_property_value(
            runtime,
            handle,
            property,
            value,
            inputs,
            Some((*root, sources)),
            viewport_width,
        ) {
            return Some(*root);
        }
    }
    if stylesheet_sources_compute_custom_property_value(
        runtime,
        handle,
        property,
        value,
        inputs,
        None,
        viewport_width,
    ) {
        return runtime.dom_host().owner_document_handle(handle);
    }
    None
}

fn stylesheet_sources_compute_custom_property_value(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    inputs: &FullStyleWorldSnapshot,
    scoped_sources: Option<(DomHandle, &[StyloStylesheetSource])>,
    viewport_width: Option<f64>,
) -> bool {
    let mut scoped_inputs = FullStyleWorldSnapshot {
        document_stylesheet_sources: Vec::new(),
        shadow_stylesheet_sources: Vec::new(),
        script_custom_property_registrations: inputs.script_custom_property_registrations.clone(),
        environment: inputs.environment,
        quirks_mode: inputs.quirks_mode,
    };
    if let Some((root, sources)) = scoped_sources {
        scoped_inputs
            .shadow_stylesheet_sources
            .push((root, sources.to_vec()));
    } else {
        scoped_inputs.document_stylesheet_sources = inputs.document_stylesheet_sources.clone();
    }
    let viewport = StyleViewport {
        width: viewport_width.or_else(|| runtime.style_viewport().width),
        ..runtime.style_viewport()
    };
    let Some(read_document) = runtime.dom_host().owner_document_handle(handle) else {
        return false;
    };
    runtime
        .computed_style_property_value_from_ephemeral_stylo(
            handle,
            property,
            &scoped_inputs,
            read_document,
            viewport,
        )
        .is_some_and(|candidate| candidate.trim() == value.trim())
}

fn shadow_root_ancestor_chain(runtime: &PageScriptHost, scope: DomHandle) -> Vec<DomHandle> {
    let mut chain = Vec::new();
    let mut current = Some(scope);
    while let Some(root) = current {
        if !runtime.dom_host().is_shadow_root(root) {
            break;
        }
        chain.push(root);
        current = runtime
            .dom_host()
            .shadow_root_host(root)
            .and_then(|host| runtime.dom_host().containing_shadow_root(host));
    }
    chain
}

fn applicable_function_declarations(
    runtime: &PageScriptHost,
    handle: DomHandle,
    body: CssFunctionBody,
    context: StyleComputationContext,
) -> FunctionDeclarations {
    let mut descriptors = Vec::new();
    for group in body.groups {
        match group {
            CssFunctionGroup::Declarations(block) => descriptors.extend(block.descriptors),
            CssFunctionGroup::Container {
                name,
                width_px,
                declarations,
            } => {
                if named_container_width(runtime, handle, &name, context)
                    .is_some_and(|width| css_px_values_equal(width, width_px))
                {
                    descriptors
                        .extend(declarations.into_iter().flat_map(|block| block.descriptors));
                }
            }
        }
    }
    FunctionDeclarations {
        descriptors,
        return_type: body.return_type,
    }
}

fn named_container_width(
    runtime: &PageScriptHost,
    handle: DomHandle,
    container_name: &str,
    context: StyleComputationContext,
) -> Option<f64> {
    let mut current = flat_tree_element_parent(runtime, handle);
    let mut visited = HashSet::new();
    while let Some(candidate) = current {
        if !visited.insert(candidate) {
            return None;
        }
        if element_is_named_size_container(runtime, candidate, container_name, context) {
            return inline_width_px(runtime, candidate);
        }
        current = flat_tree_element_parent(runtime, candidate);
    }
    None
}

pub(super) fn flat_tree_element_parent(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    if let Some(slot) = runtime.dom_host().assigned_slot_for_node(handle) {
        return runtime
            .dom_host()
            .node(slot)
            .is_some_and(Node::is_element)
            .then_some(slot);
    }
    if runtime.dom_host().is_shadow_root(handle) {
        return runtime.dom_host().shadow_root_host(handle);
    }
    let parent = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)?;
    if runtime.dom_host().is_shadow_root(parent) {
        return runtime.dom_host().shadow_root_host(parent);
    }
    runtime
        .dom_host()
        .node(parent)
        .is_some_and(Node::is_element)
        .then_some(parent)
}

fn element_is_named_size_container(
    runtime: &PageScriptHost,
    handle: DomHandle,
    container_name: &str,
    context: StyleComputationContext,
) -> bool {
    let name = style_property_value_with_context(
        runtime,
        handle,
        StyleMode::Computed,
        "container-name",
        context,
    );
    if !container_name_list_contains(&name, container_name) {
        return false;
    }
    let ty = style_property_value_with_context(
        runtime,
        handle,
        StyleMode::Computed,
        "container-type",
        context,
    );
    container_type_is_size_container(&ty)
}

fn container_name_list_contains(value: &str, container_name: &str) -> bool {
    value.split_whitespace().any(|name| name == container_name)
}

pub(super) fn container_type_is_size_container(value: &str) -> bool {
    value
        .split_whitespace()
        .any(|ty| matches!(ty, "size" | "inline-size"))
}

fn inline_width_px(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    let read = ComputedStyleRead::new(runtime, handle);
    inline_width_px_with_resolution(runtime, handle, read.resolution_context())
}

pub(super) fn inline_width_px_with_resolution(
    runtime: &PageScriptHost,
    handle: DomHandle,
    resolution: StyleResolutionContext<'_>,
) -> Option<f64> {
    let inline = style_property_value(runtime, handle, StyleMode::Inline, "width");
    let computed = if inline.is_empty() {
        resolution.computed_property(runtime, handle, "width")
    } else {
        inline
    };
    moli_css_parse::parse_px_length(&computed, moli_css_parse::UnitlessLength::ZeroOnly)
}

fn css_px_values_equal(left: f64, right: f64) -> bool {
    (left - right).abs() < 0.001
}
