use super::*;
use style::{
    shared_lock::SharedRwLockReadGuard,
    stylesheets::{
        CssRule, Origin, Stylesheet, StylesheetInDocument, function_rule::FunctionDescriptorName,
    },
};
use style_traits::ToCss;

pub(super) fn resolve_computed_custom_function_calls(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
    value: &str,
    inputs: &FullStyleWorldSnapshot,
    context: StyleComputationContext,
) -> String {
    if !property.starts_with("--") || !value.contains("--") || !value.contains("()") {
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
    let functions = visible_custom_functions_for_scope(runtime, inputs, scope, context.viewport());
    if functions.is_empty() {
        return value.to_owned();
    }
    let mut resolved = value.to_owned();
    let mut changed = false;
    for call in calls {
        let Some(function) = functions.get(call.as_str()) else {
            continue;
        };
        let Some(result) = evaluate_custom_function(runtime, handle, function, context) else {
            continue;
        };
        resolved = resolved.replace(&format!("{call}()"), &result);
        changed = true;
    }
    if changed { resolved } else { value.to_owned() }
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

#[derive(Clone, Debug)]
pub(super) struct CustomCssFunction {
    pub(super) result: Option<String>,
    pub(super) container_results: Vec<CustomCssFunctionContainerResult>,
}

#[derive(Clone, Debug)]
pub(super) struct CustomCssFunctionContainerResult {
    pub(super) container_name: String,
    pub(super) width_px: f64,
    pub(super) result: String,
}

fn visible_custom_functions_for_scope(
    runtime: &PageScriptHost,
    inputs: &FullStyleWorldSnapshot,
    scope: DomHandle,
    viewport: StyleViewport,
) -> HashMap<String, CustomCssFunction> {
    let mut functions = HashMap::new();
    for source in inputs
        .document_stylesheet_sources
        .iter()
        .filter(|source| source.media_matches(inputs.environment, viewport))
    {
        collect_custom_functions_from_stylesheet_source(source, inputs.quirks_mode, &mut functions);
    }
    if runtime
        .dom_host()
        .node(scope)
        .is_some_and(Node::is_document)
    {
        return functions;
    }
    let shadow_chain = shadow_root_ancestor_chain(runtime, scope);
    for (root, sources) in &inputs.shadow_stylesheet_sources {
        if shadow_chain.contains(root) {
            for source in sources
                .iter()
                .filter(|source| source.media_matches(inputs.environment, viewport))
            {
                collect_custom_functions_from_stylesheet_source(
                    source,
                    inputs.quirks_mode,
                    &mut functions,
                );
            }
        }
    }
    functions
}

fn collect_custom_functions_from_stylesheet_source(
    source: &StyloStylesheetSource,
    quirks_mode: style::context::QuirksMode,
    functions: &mut HashMap<String, CustomCssFunction>,
) {
    if let Some(sheet) = source.parsed_stylesheet() {
        collect_custom_functions_from_stylesheet(&sheet, functions);
    } else if let Some(css_text) = source.input_css_text() {
        let sheet = moli_css_parse::parse_stylesheet_without_import_loader(
            &style::shared_lock::SharedRwLock::new(),
            source.base_url(),
            css_text,
            Origin::Author,
            quirks_mode,
            "",
        );
        collect_custom_functions_from_stylesheet(&sheet, functions);
    }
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
    chain.reverse();
    chain
}

pub(super) fn collect_custom_functions_from_stylesheet(
    sheet: &Stylesheet,
    functions: &mut HashMap<String, CustomCssFunction>,
) {
    let guard = sheet.shared_lock.read();
    for rule in sheet.contents(&guard).rules(&guard) {
        let CssRule::Function(rule) = rule else {
            continue;
        };
        let name = rule.signature.name.0.to_string();
        if !rule.signature.parameters.is_empty() {
            functions.remove(&name);
            continue;
        }
        let body = &rule.rules.read_with(&guard).0;
        let result = custom_function_result(body, &guard);
        let container_results = body
            .iter()
            .filter_map(|rule| custom_function_container_result(rule, &guard))
            .collect();
        functions.insert(
            name,
            CustomCssFunction {
                result,
                container_results,
            },
        );
    }
}

fn custom_function_result(rules: &[CssRule], guard: &SharedRwLockReadGuard) -> Option<String> {
    rules.iter().rev().find_map(|rule| {
        let CssRule::FunctionDeclarations(block) = rule else {
            return None;
        };
        let (_, value) = block
            .read_with(guard)
            .descriptors
            .iter()
            .find(|(name, _)| *name == FunctionDescriptorName::Result)?;
        Some(value.css_text().to_owned())
    })
}

fn custom_function_container_result(
    rule: &CssRule,
    guard: &SharedRwLockReadGuard,
) -> Option<CustomCssFunctionContainerResult> {
    let CssRule::Container(rule) = rule else {
        return None;
    };
    let [condition] = &*rule.conditions.0 else {
        return None;
    };
    let width_px =
        container_query_width_equality_px(&condition.query_condition()?.to_css_string())?;
    let container_name = condition
        .name()
        .0
        .first()
        .map_or_else(String::new, |name| name.0.to_string());
    let result = custom_function_result(&rule.rules.read_with(guard).0, guard)?;
    Some(CustomCssFunctionContainerResult {
        container_name,
        width_px,
        result,
    })
}

fn container_query_width_equality_px(query: &str) -> Option<f64> {
    let query = query.trim();
    let inner = query.strip_prefix('(')?.strip_suffix(')')?.trim();
    let (feature, value) = inner.split_once('=')?;
    if feature.trim() != "width" {
        return None;
    }
    moli_css_parse::parse_px_length(value, moli_css_parse::UnitlessLength::ZeroOnly)
}

fn evaluate_custom_function(
    runtime: &PageScriptHost,
    handle: DomHandle,
    function: &CustomCssFunction,
    context: StyleComputationContext,
) -> Option<String> {
    for container in &function.container_results {
        if named_container_width(runtime, handle, &container.container_name, context)
            .is_some_and(|width| css_px_values_equal(width, container.width_px))
        {
            return Some(container.result.clone());
        }
    }
    function.result.clone()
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
