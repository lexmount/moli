use super::*;
use crate::css_custom_function::{CustomCssProjectionRule, custom_function_body};
use style::stylesheets::container_rule::ContainerConditions;

impl ComputedStyleRead<'_> {
    /// Evaluate the token stream already selected by the style sample. Only
    /// actual function tokens need the more expensive stylesheet projection.
    pub(super) fn resolve_custom_functions(
        &self,
        handle: DomHandle,
        property: &str,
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
        let inputs = self.observation_inputs.stylesheet_query_snapshot();
        let scope = computed_custom_property_source_scope(
            self.runtime,
            handle,
            property,
            value,
            &inputs,
            self.context.viewport_width(),
        )
        .or_else(|| self.runtime.dom_host().containing_shadow_root(handle))?;
        let functions = visible_custom_functions_for_scope(
            self.runtime,
            &inputs,
            scope,
            self.context.viewport(),
        );
        // A definition with container queries can require a style walk.
        // Evaluate each distinct name once, including failed lookups.
        if calls.iter().any(|(_, name)| {
            functions
                .get(name.as_ref())
                .is_some_and(|f| !f.container_results.is_empty())
        }) {
            // Size dependencies hidden inside a function do not tag the
            // consuming custom property as using container units.
            let _ = self.read_after_measuring_containers();
        }
        let mut evaluated = HashMap::new();
        for (_, name) in &calls {
            evaluated.entry(name.as_ref()).or_insert_with(|| {
                let function = functions.get(name.as_ref())?;
                evaluate_custom_function(self.runtime, handle, function)
            });
        }
        let mut parts = Vec::new();
        let mut offset = 0;
        for (range, name) in &calls {
            if let Some(replacement) = evaluated[name.as_ref()].as_deref() {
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
    pub(super) conditions: ContainerConditions,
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
        collect_custom_functions_from_stylesheet_source(runtime, source, &mut functions);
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
                collect_custom_functions_from_stylesheet_source(runtime, source, &mut functions);
            }
        }
    }
    functions
}

fn collect_custom_functions_from_stylesheet_source(
    runtime: &PageScriptHost,
    source: &StyloStylesheetSource,
    functions: &mut HashMap<String, CustomCssFunction>,
) {
    if let Some(owner) = source.owner_style_sheet_owner()
        && let Some(processing_source) = runtime.owner_style_sheet_processing_source(owner)
    {
        // `@function` is a renderer compatibility extension that Stylo does not
        // retain in its parsed rule tree. Inline owners therefore project this
        // extension from their immutable processing input while cascade and
        // CSSOM continue to share the live Stylo stylesheet.
        collect_custom_functions_from_css(processing_source.css_text(), functions);
        return;
    }
    collect_custom_functions_from_css(&source.serialized_css_text(), functions);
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

pub(super) fn collect_custom_functions_from_css(
    css_text: &str,
    functions: &mut HashMap<String, CustomCssFunction>,
) {
    for rule in custom_css_projection_at_rules(css_text) {
        if rule.name.eq_ignore_ascii_case("function")
            && let Some(name) = custom_function_name(&rule.prelude)
            && let Some(function) =
                parse_custom_css_function(rule.block.as_deref().unwrap_or_default())
        {
            functions.insert(name, function);
        }
    }
}

fn custom_function_name(prelude: &str) -> Option<String> {
    let mut input = Parser::new(prelude);
    let name = input.expect_function().ok()?.to_string();
    input
        .parse_nested_block(|args| {
            args.expect_exhausted()
                .map_err(cssparser::ParseError::<()>::from)
        })
        .ok()?;
    (name.starts_with("--") && name.len() > 2).then_some(name)
}

fn parse_custom_css_function(block: &str) -> Option<CustomCssFunction> {
    let mut result = None;
    let mut container_results = Vec::new();
    for item in custom_function_body(block) {
        match item {
            CustomCssProjectionRule::Result(value) => {
                result = Some(value);
                // A later unconditional result overrides all previous branches.
                container_results.clear();
            }
            CustomCssProjectionRule::AtRule(rule) => {
                let rule = rule.into_rule();
                if !rule.name.eq_ignore_ascii_case("container") {
                    continue;
                }
                let Some(conditions) =
                    moli_css_parse::parse_container_rule_with_stylo(&rule.css_text, Clone::clone)
                else {
                    continue;
                };
                let Some(result) = rule.block.as_deref().and_then(|body| {
                    custom_function_body(body)
                        .into_iter()
                        .rev()
                        .find_map(|item| match item {
                            CustomCssProjectionRule::Result(value) => Some(value),
                            _ => None,
                        })
                }) else {
                    continue;
                };
                container_results.push(CustomCssFunctionContainerResult { conditions, result });
            }
            CustomCssProjectionRule::Qualified => {}
        }
    }
    (result.is_some() || !container_results.is_empty()).then_some(CustomCssFunction {
        result,
        container_results,
    })
}

fn evaluate_custom_function(
    runtime: &PageScriptHost,
    handle: DomHandle,
    function: &CustomCssFunction,
) -> Option<String> {
    if function.container_results.is_empty() {
        return function.result.clone();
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
                .map(|rule| rule.result.clone())
        })
        .flatten()
        .or_else(|| function.result.clone())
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
