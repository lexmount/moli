use super::*;
use crate::style_engine::{CssFunctionBody, CssFunctionGroup};
use cssparser::{CowRcStr, ParseError, Token};
use std::ops::Range;
use style::{
    properties::CustomFunctionInvocation,
    stylesheets::function_rule::{FunctionDeclarations, FunctionParameter},
    values::Parser,
};

impl ComputedStyleRead<'_> {
    /// Evaluate the token stream already selected by the style sample. Only
    /// actual function tokens need the more expensive stylesheet projection.
    pub(super) fn resolve_custom_functions(
        &self,
        handle: DomHandle,
        property: &str,
        style: Option<&ComputedValues>,
        value: &str,
        serialize: impl FnOnce(&[&str]) -> String,
    ) -> Option<String> {
        let property_name = style::custom_properties::parse_name(property).ok()?;
        let runtime = self.runtime;
        let calls = dashed_function_calls(value);
        if calls.is_empty() {
            return None;
        }
        let caller_style = style?;
        let document = runtime.dom_host().owner_document_handle(handle)?;
        let scope = runtime
            .custom_property_scope(handle, caller_style, property)
            .or_else(|| runtime.dom_host().containing_shadow_root(handle))
            .unwrap_or(document);
        let shadow_chain = shadow_root_ancestor_chain(runtime, scope);
        let caller_property = style::Atom::from(property_name);
        // Keep replacements alive until all token boundaries have been joined.
        let mut replacements = Vec::new();
        for call in &calls {
            let computed = runtime
                .retained_css_function_body(
                    document,
                    &shadow_chain,
                    &style::Atom::from(call.name.as_ref()),
                )
                .and_then(|body| {
                    let (parameters, declarations) =
                        applicable_function_declarations(runtime, handle, body, self);
                    runtime.compute_css_function_body(
                        handle,
                        caller_style,
                        &caller_property,
                        CustomFunctionInvocation {
                            parameters: &parameters,
                            arguments: call.arguments,
                            body: &declarations,
                        },
                    )
                });
            match computed {
                Some(Ok(result)) => replacements.push((call.range.clone(), result)),
                Some(Err(())) => return Some(String::new()),
                None => {}
            }
        }
        if replacements.is_empty() {
            return None;
        }
        let mut parts = Vec::with_capacity(2 * replacements.len() + 1);
        let mut offset = 0;
        for (range, result) in &replacements {
            parts.push(&value[offset..range.start]);
            parts.push(result);
            offset = range.end;
        }
        parts.push(&value[offset..]);
        let mut resolved = serialize(&parts);
        if resolved.is_empty() {
            // An empty token sequence is a valid custom property value.
            resolved.push(' ');
        }
        Some(resolved)
    }
}

struct CssFunctionCall<'i> {
    name: CowRcStr<'i>,
    range: Range<usize>,
    arguments: &'i str,
}

fn dashed_function_calls(value: &str) -> Vec<CssFunctionCall<'_>> {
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
                    name,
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
    read: &ComputedStyleRead<'_>,
) -> (Vec<FunctionParameter>, FunctionDeclarations) {
    if body
        .groups
        .iter()
        .any(|group| matches!(group, CssFunctionGroup::Container { .. }))
    {
        let _ = read.read_after_measuring_containers();
    }
    let mut descriptors = Vec::new();
    for group in body.groups {
        match group {
            CssFunctionGroup::Declarations(block) => descriptors.extend(block.descriptors),
            CssFunctionGroup::Container {
                conditions,
                declarations,
            } => {
                if runtime
                    .with_query_containers(handle, |stylist, element| {
                        let mut flags = style::computed_value_flags::ComputedValueFlags::empty();
                        conditions.0.iter().any(|condition| {
                            condition
                                .matches(stylist, element, None, &mut flags)
                                .to_bool(false)
                        })
                    })
                    .unwrap_or(false)
                {
                    descriptors
                        .extend(declarations.into_iter().flat_map(|block| block.descriptors));
                }
            }
        }
    }
    (
        body.parameters,
        FunctionDeclarations {
            descriptors,
            return_type: body.return_type,
        },
    )
}
