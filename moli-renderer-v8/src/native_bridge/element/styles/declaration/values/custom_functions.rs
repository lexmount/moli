use super::*;
use crate::css_custom_function::CustomCssFunction;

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
        if !property.starts_with("--") || !value.contains('(') {
            return None;
        }
        let mut calls = Vec::new();
        collect_custom_calls(&mut Parser::new(value), &mut calls).ok()?;
        if calls.is_empty() {
            return None;
        }
        let scope = self
            .runtime
            .custom_property_scope(handle, style?, property)
            .or_else(|| self.runtime.dom_host().containing_shadow_root(handle))
            .or_else(|| self.runtime.dom_host().owner_document_handle(handle))?;
        let inputs = self.observation_inputs.stylesheet_query_snapshot();
        let functions = visible_custom_functions_for_scope(
            self.runtime,
            &inputs,
            scope,
            self.context.viewport(),
            &calls,
        );
        if functions.is_empty() {
            return None;
        }
        if functions.values().any(|f| !f.container_results.is_empty()) {
            // Size dependencies hidden inside a function do not tag the
            // consuming custom property as using container units.
            let _ = self.read_after_measuring_containers();
        }
        let evaluated: HashMap<_, _> = functions
            .iter()
            .filter_map(|(&name, function)| {
                Some((
                    name,
                    evaluate_custom_function(self.runtime, handle, function)?,
                ))
            })
            .collect();
        let mut parts = Vec::new();
        let mut offset = 0;
        for (range, name) in &calls {
            if let Some(replacement) = evaluated.get(name.as_ref()) {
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

fn visible_custom_functions_for_scope<'a>(
    runtime: &PageScriptHost,
    inputs: &FullStyleWorldSnapshot,
    scope: DomHandle,
    viewport: StyleViewport,
    calls: &'a [(std::ops::Range<usize>, cssparser::CowRcStr<'_>)],
) -> HashMap<&'a str, std::sync::Arc<CustomCssFunction>> {
    let mut functions = HashMap::new();
    // Visit the innermost scope and latest sheets first. Only look up
    // referenced names, regardless of how many functions a sheet defines.
    let mut visit = |sources: &[crate::style_engine::StyloStylesheetSource]| {
        for source in sources.iter().rev() {
            let owner = source
                .owner_style_sheet_owner()
                .and_then(|id| runtime.owner_style_sheet_processing_source(id));
            let input = owner.as_ref().map_or(source, |owner| owner.source());
            let Some(definitions) = input.custom_functions() else {
                continue;
            };
            if definitions.is_empty()
                || !source.media_matches(inputs.environment, viewport, inputs.quirks_mode)
            {
                continue;
            }
            for (_, name) in calls {
                if let Some(function) = definitions.get(name.as_ref()) {
                    functions
                        .entry(name.as_ref())
                        .or_insert_with(|| function.clone());
                }
            }
        }
    };
    let mut current = Some(scope);
    while let Some(root) = current.filter(|root| runtime.dom_host().is_shadow_root(*root)) {
        if let Some((_, sources)) = inputs
            .shadow_stylesheet_sources
            .iter()
            .find(|(id, _)| *id == root)
        {
            visit(sources);
        }
        current = runtime
            .dom_host()
            .shadow_root_host(root)
            .and_then(|host| runtime.dom_host().containing_shadow_root(host));
    }
    visit(&inputs.document_stylesheet_sources);
    functions
}

fn evaluate_custom_function<'a>(
    runtime: &PageScriptHost,
    handle: DomHandle,
    function: &'a CustomCssFunction,
) -> Option<&'a str> {
    if function.container_results.is_empty() {
        return function.result.as_deref();
    }
    runtime
        .with_query_containers(handle, |stylist, element| {
            let mut flags = style::computed_value_flags::ComputedValueFlags::empty();
            function
                .container_results
                .iter()
                .rev()
                .find(|rule| {
                    rule.conditions.0.iter().any(|condition| {
                        condition
                            .matches(stylist, element, None, &mut flags)
                            .to_bool(false)
                    })
                })
                .map(|rule| rule.result.as_str())
        })
        .flatten()
        .or(function.result.as_deref())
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
