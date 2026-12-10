use super::*;
use crate::style_engine::{CssFunctionBody, CssFunctionGroup};
use cssparser::{ParseError, Token, TokenSerializationType};
use std::collections::HashMap;
use std::ops::Range;
use style::{
    properties::{CustomFunctionDefinition, CustomFunctionInvocation},
    stylesheets::function_rule::FunctionDeclarations,
    values::Parser,
};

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
    let calls = dashed_function_calls(value);
    if calls.is_empty() {
        return value.to_owned();
    }
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return value.to_owned();
    };
    let scope = computed_custom_property_source_scope(
        runtime,
        handle,
        property,
        value,
        inputs,
        context.viewport_width(),
    )
    .or_else(|| runtime.dom_host().containing_shadow_root(handle))
    .unwrap_or(document);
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
    let definitions = prepare_custom_function_definitions(
        runtime,
        document,
        handle,
        &shadow_chain,
        &calls,
        context,
    );
    let lookup = |scope, name: &style::Atom| {
        definitions
            .get(&(scope, name.clone()))
            .and_then(Option::as_ref)
    };
    let mut resolved = String::new();
    let mut previous_token = TokenSerializationType::Nothing;
    let mut offset = 0;
    for call in &calls {
        let computed = lookup(0, &call.name).and_then(|_| {
            runtime.compute_css_function_body(
                handle,
                &caller_style,
                &caller_property,
                CustomFunctionInvocation {
                    name: &call.name,
                    arguments: call.arguments,
                    scope: 0,
                    lookup: &lookup,
                },
            )
        });
        let result = match &computed {
            Some(Ok(result)) => result.as_str(),
            Some(Err(())) => return String::new(),
            None => &value[call.range.clone()],
        };
        append_css_tokens(
            &mut resolved,
            &mut previous_token,
            &value[offset..call.range.start],
        );
        append_css_tokens(&mut resolved, &mut previous_token, result);
        offset = call.range.end;
    }
    append_css_tokens(&mut resolved, &mut previous_token, &value[offset..]);
    if resolved.is_empty() {
        // An empty token sequence is a valid custom property value.
        resolved.push(' ');
    }
    resolved
}

fn prepare_custom_function_definitions(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
    shadow_chain: &[DomHandle],
    calls: &[CssFunctionCall<'_>],
    context: StyleComputationContext,
) -> HashMap<(usize, style::Atom), Option<CustomFunctionDefinition>> {
    let mut pending = Vec::new();
    let mut argument_lists = Vec::new();
    for call in calls {
        pending.push((0, call.name.clone()));
        argument_lists.push(call.arguments);
    }
    // Arguments are authored in the caller's scope, including the arguments
    // of nested calls in the same list.
    while let Some(arguments) = argument_lists.pop() {
        for call in dashed_function_calls(arguments) {
            pending.push((0, call.name));
            argument_lists.push(call.arguments);
        }
    }

    // Resolve stylesheet conditions before binding the Stylo element for
    // evaluation. Function bodies look up other functions in their own scope.
    let mut definitions = HashMap::new();
    while let Some((scope, name)) = pending.pop() {
        definitions.entry((scope, name.clone())).or_insert_with(|| {
            let body =
                runtime.retained_css_function_body(document, &shadow_chain[scope..], &name)?;
            let definition =
                applicable_function_declarations(runtime, handle, body, context, scope);
            let referenced = definition
                .parameters
                .iter()
                .filter_map(|p| p.default_value.as_ref())
                .chain(definition.body.descriptors.iter().map(|(_, value)| value));
            for value in referenced {
                value.for_each_custom_function(|name| {
                    pending.push((definition.scope, name.clone()))
                });
            }
            Some(definition)
        });
    }
    definitions
}

pub(super) struct CssFunctionCall<'i> {
    name: style::Atom,
    range: Range<usize>,
    arguments: &'i str,
}

pub(super) fn dashed_function_calls(value: &str) -> Vec<CssFunctionCall<'_>> {
    let mut calls = Vec::new();
    if value.contains('(')
        && (value.contains("--") || value.contains('\\'))
        && collect_dashed_function_calls(&mut Parser::new(value), &mut calls).is_err()
    {
        calls.clear();
    }
    calls
}

fn collect_dashed_function_calls<'i>(
    input: &mut cssparser::Parser<'i>,
    calls: &mut Vec<CssFunctionCall<'i>>,
) -> Result<(), ParseError<()>> {
    while !input.is_exhausted() {
        input.skip_whitespace();
        let start = input.position().byte_index();
        match input.next()?.clone() {
            Token::Function(name) if style::custom_properties::parse_name(&name).is_ok() => {
                let arguments = input.parse_nested_block(|input| {
                    let start = input.position();
                    while input.next_including_whitespace_and_comments().is_ok() {}
                    Ok(input.slice_from(start))
                })?;
                calls.push(CssFunctionCall {
                    name: style::Atom::from(name.as_ref()),
                    range: start..input.position().byte_index(),
                    arguments,
                });
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                input.parse_nested_block(|input| collect_dashed_function_calls(input, calls))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn append_css_tokens(output: &mut String, previous: &mut TokenSerializationType, value: &str) {
    let mut parser = Parser::new(value);
    let Ok(first) = parser.next_including_whitespace_and_comments() else {
        return;
    };
    if previous.needs_separator_when_before(first.serialization_type()) {
        output.push_str("/**/");
    }
    let end_token = |token: &Token<'_>| match token {
        Token::Function(_)
        | Token::ParenthesisBlock
        | Token::SquareBracketBlock
        | Token::CurlyBracketBlock => TokenSerializationType::Other,
        _ => token.serialization_type(),
    };
    *previous = end_token(first);
    while let Ok(token) = parser.next_including_whitespace_and_comments() {
        *previous = end_token(token);
    }
    output.push_str(value);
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
    base_scope: usize,
) -> CustomFunctionDefinition {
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
    CustomFunctionDefinition {
        scope: base_scope + body.scope_index,
        parameters: body.parameters,
        body: FunctionDeclarations {
            descriptors,
            return_type: body.return_type,
        },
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
