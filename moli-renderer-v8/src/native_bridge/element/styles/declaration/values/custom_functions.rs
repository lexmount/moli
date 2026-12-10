use super::*;
use crate::style_engine::{CssFunctionBody, CssFunctionGroup};
use style::stylesheets::function_rule::FunctionDeclarations;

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
        let mut calls = Vec::new();
        collect_custom_calls(&mut Parser::new(value), &mut calls).ok()?;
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
        // A definition with container queries can require a style walk.
        // Evaluate each distinct name once, including failed lookups.
        let mut evaluated = HashMap::new();
        for (_, name) in &calls {
            evaluated.entry(name.as_ref()).or_insert_with(|| {
                let function = self.runtime.retained_css_function_body(
                    document,
                    &shadow_chain,
                    &style::Atom::from(name.as_ref()),
                )?;
                let declarations =
                    applicable_function_declarations(runtime, handle, function, self);
                runtime.compute_css_function_body(
                    handle,
                    caller_style,
                    &caller_property,
                    &declarations,
                )
            });
        }
        let mut parts = Vec::new();
        let mut offset = 0;
        for (range, name) in &calls {
            if let Some(result) = &evaluated[name.as_ref()] {
                let Ok(replacement) = result else {
                    return Some(String::new());
                };
                parts.push(&value[offset..range.start]);
                parts.push(replacement);
                offset = range.end;
            }
        }
        if offset == 0 {
            return None;
        }
        parts.push(&value[offset..]);
        Some(serialize(&parts))
    }
}

// Keep source offsets so substitution never touches strings, comments, or
// longer identifiers, including when they contain the same spelling.
fn collect_custom_calls<'i>(
    input: &mut Parser<'i>,
    calls: &mut Vec<(std::ops::Range<usize>, cssparser::CowRcStr<'i>)>,
) -> Result<(), cssparser::ParseError<()>> {
    loop {
        let start = input.position().byte_index();
        let name = match input.next_including_whitespace_and_comments() {
            Ok(Token::Function(name)) if name.starts_with("--") && name.len() > 2 => {
                Some(name.clone())
            }
            Ok(
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock,
            ) => None,
            Ok(_) => continue,
            Err(_) => return Ok(()),
        };
        let empty = input.parse_nested_block(|nested| {
            if nested.is_exhausted() {
                return Ok(true);
            }
            collect_custom_calls(nested, calls)?;
            Ok(false)
        })?;
        if empty && let Some(name) = name {
            calls.push((start..input.position().byte_index(), name));
        }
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
    chain
}

fn applicable_function_declarations(
    runtime: &PageScriptHost,
    handle: DomHandle,
    body: CssFunctionBody,
    read: &ComputedStyleRead<'_>,
) -> FunctionDeclarations {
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
    FunctionDeclarations {
        descriptors,
        return_type: body.return_type,
    }
}
