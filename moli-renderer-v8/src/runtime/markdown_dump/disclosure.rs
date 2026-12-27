//! Explicit disclosures can reveal content hidden by visibility or
//! content-visibility. They never reopen a display:none subtree.

use std::collections::HashSet;

use moli_html2md::NodeKind;

use super::{
    Element,
    live_dom::MarkdownSource,
    visibility::{ExportStyle, css_hidden},
};

#[derive(Clone, Copy, Default)]
struct Scope {
    excluded: bool,
    in_article: bool,
}

pub(super) fn roots(
    dom: &impl MarkdownSource,
    elements: &[Element],
    styles: &[ExportStyle],
) -> Vec<bool> {
    let mut roots = vec![false; elements.len()];
    if !styles
        .iter()
        .any(|style| style.hides_contents || css_hidden(style))
    {
        return roots;
    }
    let mut controlled = controlled_ids(dom, elements);
    let mut scopes = Vec::<Scope>::with_capacity(elements.len());
    for (i, &Element { node, parent }) in elements.iter().enumerate() {
        let outer = parent.map(|p| scopes[p]).unwrap_or_default();
        let NodeKind::Element(tag) = dom.node_kind(node) else {
            unreachable!()
        };
        let role = dom.attribute(node, "role").unwrap_or_default();
        // Only the first occurrence of a controlled ID can be its target.
        let target = dom
            .attribute(node, "id")
            .is_some_and(|id| controlled.remove(id));
        let excluded = outer.excluded
            || (tag == "slot" && hidden_slot(&styles[i]))
            || is_excluded_region(tag, role, outer.in_article)
            || dom.attribute(node, "popover").is_some();
        scopes.push(Scope {
            excluded,
            in_article: outer.in_article || tag == "article",
        });
        roots[i] = !excluded
            && (has_role(role, "tabpanel")
                || dom
                    .attribute(node, "hidden")
                    .is_some_and(|value| value.eq_ignore_ascii_case("until-found"))
                || (target
                    && (matches!(tag, "section" | "article" | "details")
                        || has_role(role, "region"))));
    }
    roots
}

pub(super) fn hidden_slot(style: &ExportStyle) -> bool {
    style.hides_contents || (style.own_visibility && css_hidden(style))
}

fn controlled_ids<'a>(dom: &'a impl MarkdownSource, elements: &[Element]) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    for &Element { node, .. } in elements {
        if let Some(controlled) = dom.attribute(node, "aria-controls")
            && (dom.attribute(node, "aria-expanded").is_some()
                || dom
                    .attribute(node, "role")
                    .is_some_and(|role| has_role(role, "tab")))
            && !dom.attribute(node, "aria-haspopup").is_some_and(has_popup)
        {
            ids.extend(controlled.split_ascii_whitespace());
        }
    }
    ids
}

fn is_excluded_region(tag: &str, role: &str, in_article: bool) -> bool {
    matches!(tag, "nav" | "menu" | "dialog")
        || (!in_article && matches!(tag, "header" | "footer"))
        || (!role.is_empty()
            && [
                "navigation",
                "banner",
                "contentinfo",
                "menu",
                "dialog",
                "alertdialog",
            ]
            .iter()
            .any(|excluded| has_role(role, excluded)))
}

fn has_popup(value: &str) -> bool {
    ["true", "menu", "listbox", "tree", "grid", "dialog"]
        .iter()
        .any(|popup| value.eq_ignore_ascii_case(popup))
}

fn has_role(value: &str, expected: &str) -> bool {
    value
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(expected))
}
