use super::*;
use crate::style_engine::StyloStylesheetSource;
use style::stylesheets::container_rule::ContainerConditions;
use style::{
    shared_lock::SharedRwLockReadGuard,
    stylesheets::{
        CssRule, Origin, Stylesheet, StylesheetInDocument, function_rule::FunctionDescriptorName,
    },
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
        let mut result = None;
        let mut container_results = Vec::new();
        for rule in body {
            if let Some(value) = custom_function_result(std::slice::from_ref(rule), &guard) {
                result = Some(value);
                container_results.clear();
            } else if let Some(value) = custom_function_container_result(rule, &guard) {
                container_results.push(value);
            }
        }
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
    let result = custom_function_result(&rule.rules.read_with(guard).0, guard)?;
    Some(CustomCssFunctionContainerResult {
        conditions: rule.conditions.clone(),
        result,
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
