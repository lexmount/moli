//! Plan disclosure recovery on the same composed tree used for export.
//! A closed section owns its contents. Only the hidden wrappers *outside*
//! that section need to restrict traversal to paths leading to it.

use std::collections::HashSet;

use moli_html2md::NodeKind;
use style::{computed_values::visibility::T as Visibility, values::specified::box_::Display};

use super::{Element, NativeNodeId, live_dom::MarkdownSource, visibility::ExportStyle};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Disclosure {
    #[default]
    Normal,
    Excluded,
    Root,
    Path,
    SlotWrapper,
    AssignedSlot,
    SourceTemplate,
}

impl Disclosure {
    pub(super) fn restricts_children(self) -> bool {
        matches!(self, Self::Path | Self::SlotWrapper)
    }

    pub(super) fn restores_content(self) -> bool {
        matches!(self, Self::AssignedSlot | Self::SourceTemplate)
    }
}

#[derive(Clone, Copy, Default)]
struct Scope {
    excluded: bool,
    in_article: bool,
    hidden: bool,
    // The assigned subtree belongs to this panel, including forwarded slots.
    assigned_to: Option<NativeNodeId>,
}

pub(super) fn plan(
    dom: &impl MarkdownSource,
    elements: &[Element],
    styles: &[ExportStyle],
) -> Vec<Disclosure> {
    let mut modes = disclosure_targets(dom, elements, styles);
    if !modes.contains(&Disclosure::Root) {
        return modes;
    }
    // Merge shared paths once per edge. A root or assigned slot replaces its
    // descendants' requests, so they cannot filter its other children.
    for (i, element) in elements.iter().enumerate().rev() {
        let Some(parent) = element.parent else {
            continue;
        };
        match (modes[parent], modes[i]) {
            (Disclosure::Normal, Disclosure::Root | Disclosure::Path) => {
                modes[parent] = Disclosure::Path;
            }
            (
                Disclosure::Normal | Disclosure::Path,
                Disclosure::AssignedSlot | Disclosure::SlotWrapper,
            ) => {
                modes[parent] = Disclosure::SlotWrapper;
            }
            _ => {}
        }
    }

    // Only start a path at a hidden wrapper. A visible ancestor retains
    // its normal siblings and text. Source lines keep their punctuation.
    for (i, element) in elements.iter().enumerate() {
        let on_path = element.parent.is_some_and(|p| {
            modes[p].restricts_children() || modes[p] == Disclosure::SourceTemplate
        });
        match modes[i] {
            Disclosure::Path | Disclosure::SlotWrapper | Disclosure::AssignedSlot
                if !on_path && !hides_subtree(&styles[i]) =>
            {
                modes[i] = Disclosure::Normal;
            }
            Disclosure::SlotWrapper
                if matches!(dom.node_kind(element.node), NodeKind::Element("pre")) =>
            {
                modes[i] = Disclosure::SourceTemplate;
            }
            _ => {}
        }
    }
    modes
}

fn disclosure_targets(
    dom: &impl MarkdownSource,
    elements: &[Element],
    styles: &[ExportStyle],
) -> Vec<Disclosure> {
    let mut controlled = controlled_ids(dom, elements);
    let mut modes = vec![Disclosure::Normal; elements.len()];
    let mut scopes = Vec::<Scope>::with_capacity(elements.len());
    let mut panel_slots = Vec::new();
    let mut visible_panels = HashSet::new();

    for (i, &Element { node, parent }) in elements.iter().enumerate() {
        let outer = parent.map(|p| scopes[p]).unwrap_or_default();
        let NodeKind::Element(tag) = dom.node_kind(node) else {
            unreachable!()
        };
        let role = dom.attribute(node, "role").unwrap_or_default();
        let style = &styles[i];
        // Consume the first occurrence of an ID even if it isn't eligible.
        let target = dom
            .attribute(node, "id")
            .is_some_and(|id| controlled.remove(id));
        // Check every slot in the flat tree, including forwarding slots
        // owned by other components. A blocked branch cannot request a path.
        let excluded = outer.excluded
            || (tag == "slot" && hidden_slot(style))
            || is_control(tag, role, outer.in_article)
            || dom.attribute(node, "popover").is_some();
        let mut scope = Scope {
            excluded,
            in_article: outer.in_article || tag == "article",
            hidden: outer.hidden || hides_subtree(style),
            assigned_to: outer.assigned_to,
        };
        if excluded {
            modes[i] = Disclosure::Excluded;
            scopes.push(scope);
            continue;
        }
        if has_role(role, "tabpanel")
            || dom
                .attribute(node, "hidden")
                .is_some_and(|value| value.eq_ignore_ascii_case("until-found"))
            || (target
                && (matches!(tag, "section" | "article" | "details") || has_role(role, "region")))
        {
            modes[i] = Disclosure::Root;
        } else if tag == "slot"
            && let Some(host) = dom.assigned_slot_host(node)
            && dom
                .attribute(host, "role")
                .is_some_and(|role| has_role(role, "tabpanel"))
        {
            panel_slots.push((i, host));
            scope.assigned_to = Some(host);
        }

        // A separately hidden slot next to visible assigned content is
        // local to the panel. Fallback, indentation and controls don't count.
        if let Some(host) = scope.assigned_to
            && !scope.hidden
            && !matches!(
                style.visibility,
                Some(Visibility::Hidden | Visibility::Collapse)
            )
            && !visible_panels.contains(&host)
            && (matches!(tag, "img" | "video" | "audio")
                || dom.children(node).any(|child| {
                    matches!(dom.node_kind(child), NodeKind::Text(s) if !s.trim().is_empty())
                }))
        {
            visible_panels.insert(host);
        }
        scopes.push(scope);
    }
    for (i, host) in panel_slots {
        if !visible_panels.contains(&host) {
            modes[i] = Disclosure::AssignedSlot;
        }
    }
    modes
}

fn hides_subtree(style: &ExportStyle) -> bool {
    style.display == Some(Display::None) || style.hides_contents
}

pub(super) fn hidden_slot(style: &ExportStyle) -> bool {
    hides_subtree(style)
        || (style.own_visibility
            && matches!(
                style.visibility,
                Some(Visibility::Hidden | Visibility::Collapse)
            ))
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

fn is_control(tag: &str, role: &str, in_article: bool) -> bool {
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
