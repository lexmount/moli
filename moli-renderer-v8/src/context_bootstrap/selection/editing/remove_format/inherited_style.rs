use super::super::create_editing_element;
use super::{
    Boundary, RemoveFormatting, is_prohibited_paragraph_child, move_editing_nodes,
    selection_overlap, set_style_property_from_object, style_for_element_handle,
    unwrap_editing_element,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::{Element, Node};
use crate::native_bridge::PageScriptHost;
use crate::native_bridge::document::XHTML_NS;
use crate::native_bridge::element::{
    parse_inline_css_text_with_base, raw_inline_style_property_value,
};
use style::moli_declaration_block::CssDeclarationEntry;

pub(super) fn inherited_formatting(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<(Vec<CssDeclarationEntry>, bool)> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    if let Some((name, value)) = presentational_formatting(element)
        && element.attributes().is_empty()
    {
        return Some((
            vec![CssDeclarationEntry {
                name: name.to_owned(),
                value: value.to_owned(),
                priority: false,
            }],
            true,
        ));
    }
    let input = element.attribute_ns("", "style")?;
    let declarations = parse_inline_css_text_with_base(input, None);
    let properties = [
        "font-weight",
        "font-family",
        "font-size",
        "font-style",
        "color",
    ]
    .into_iter()
    .filter_map(|name| {
        let value = raw_inline_style_property_value(runtime, handle, name)?;
        if value.is_empty() {
            return None;
        }
        let priority = runtime
            .element_inline_style_declaration_state(handle)
            .filter(|state| state.block.property_is_declared(name))
            .map_or_else(
                || {
                    declarations
                        .iter()
                        .any(|entry| entry.name == name && entry.priority)
                },
                |state| state.block.property_priority(name),
            );
        Some(CssDeclarationEntry {
            name: name.to_owned(),
            value,
            priority,
        })
    })
    .collect::<Vec<_>>();
    (!properties.is_empty()).then_some((properties, false))
}

fn presentational_formatting(element: &Element) -> Option<(&'static str, &'static str)> {
    if element.namespace() != XHTML_NS {
        return None;
    }
    match element.local_name() {
        "b" | "strong" => Some(("font-weight", "bold")),
        "em" | "i" | "cite" | "dfn" | "var" => Some(("font-style", "italic")),
        "code" | "kbd" | "samp" | "tt" => Some(("font-family", "monospace")),
        "big" => Some(("font-size", "larger")),
        "small" => Some(("font-size", "smaller")),
        _ => None,
    }
}

pub(super) struct InheritedFormattingEdit {
    ancestor: DomHandle,
    properties: Vec<CssDeclarationEntry>,
    unwrap: bool,
    restorations: Vec<RestoreFormatting>,
}

enum RestoreFormatting {
    Wrap(Vec<DomHandle>, Vec<CssDeclarationEntry>),
    SetOnElement(DomHandle, Vec<CssDeclarationEntry>),
}

impl InheritedFormattingEdit {
    pub(super) fn plan(
        runtime: &PageScriptHost,
        ancestor: DomHandle,
        bounds: [Boundary; 2],
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<Option<Self>> {
        let Some((properties, unwrap)) = inherited_formatting(runtime, ancestor) else {
            return Some(None);
        };
        let dom = runtime.dom_host();
        // Keep the block intact. Move its typography to the branches outside
        // the selection before clearing the declarations on the ancestor.
        let mut restorations = Vec::new();
        let mut pending = vec![(ancestor, properties.clone())];
        while let Some((parent, inherited)) = pending.pop() {
            let can_wrap = can_wrap_children(dom.node(parent)?);
            let mut run = Vec::new();
            for child in dom.child_handles(parent) {
                let editable = is_editable(runtime, child);
                let overlap = if editable {
                    selection_overlap(dom, child, bounds)?
                } else {
                    None
                };
                let node = dom.node(child)?;
                if overlap.is_none() && can_wrap && !is_prohibited_paragraph_child(node) {
                    run.push(child);
                    continue;
                }
                if !run.is_empty() {
                    restorations.push(RestoreFormatting::Wrap(
                        std::mem::take(&mut run),
                        inherited.clone(),
                    ));
                }
                let Some(element) = node.as_element() else {
                    continue;
                };
                let overrides = presentational_formatting(element).map(|(name, _)| name);
                let inherited = inherited
                    .iter()
                    .filter(|entry| {
                        overrides != Some(entry.name.as_str())
                            && raw_inline_style_property_value(runtime, child, &entry.name)
                                .is_none_or(|value| value.is_empty())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if inherited.is_empty() {
                    continue;
                }
                match overlap {
                    None => {
                        if !editable {
                            return Some(None);
                        }
                        restorations.push(RestoreFormatting::SetOnElement(child, inherited));
                    }
                    Some(cuts) if cuts.iter().any(Option::is_some) => {
                        pending.push((child, inherited))
                    }
                    Some(_) => {}
                }
            }
            if !run.is_empty() {
                restorations.push(RestoreFormatting::Wrap(run, inherited));
            }
        }
        Some(Some(Self {
            ancestor,
            properties,
            unwrap,
            restorations,
        }))
    }

    pub(super) fn apply(self, edit: &mut RemoveFormatting<'_, '_, '_>) -> Option<()> {
        let css = edit
            .dom()
            .node(edit.document)?
            .as_document()?
            .css_styling_enabled();
        for restoration in self.restorations {
            match restoration {
                RestoreFormatting::Wrap(nodes, properties) => {
                    let first = *nodes.first()?;
                    let parent = edit.dom().parent_node(first)?;
                    let legacy = if css {
                        None
                    } else {
                        legacy_wrapper(&properties)
                    };
                    let runtime = unsafe { &mut *edit.runtime_ptr };
                    let wrapper =
                        create_editing_element(runtime, edit.document, legacy.unwrap_or("span"));
                    runtime
                        .insert_before_appending_to_current_reaction_queue(
                            edit.scope,
                            edit.runtime_ptr,
                            parent,
                            wrapper,
                            Some(first),
                        )
                        .then_some(())?;
                    if legacy.is_none() {
                        write_formatting(edit, wrapper, &properties)?;
                    }
                    move_editing_nodes(edit.scope, edit.runtime_ptr, nodes, wrapper, None)?;
                }
                RestoreFormatting::SetOnElement(element, properties) => {
                    write_formatting(edit, element, &properties)?;
                }
            }
        }
        if self.unwrap {
            unwrap_editing_element(edit.scope, edit.runtime_ptr, self.ancestor, edit.bookmarks)
        } else {
            let properties = self
                .properties
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>();
            edit.clear_style(self.ancestor, &properties)?;
            Some(())
        }
    }
}

fn can_wrap_children(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && !matches!(
            node.local_name(),
            Some(
                "table"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "tr"
                    | "colgroup"
                    | "ul"
                    | "ol"
                    | "dl"
                    | "dir"
                    | "menu"
                    | "select"
                    | "optgroup"
                    | "option"
            )
        )
}

fn legacy_wrapper(properties: &[CssDeclarationEntry]) -> Option<&'static str> {
    let [entry] = properties else {
        return None;
    };
    if entry.priority {
        return None;
    }
    match (entry.name.as_str(), entry.value.as_str()) {
        ("font-weight", "bold" | "700") => Some("b"),
        ("font-style", "italic") => Some("i"),
        _ => None,
    }
}

fn write_formatting(
    edit: &mut RemoveFormatting<'_, '_, '_>,
    element: DomHandle,
    properties: &[CssDeclarationEntry],
) -> Option<()> {
    let style = style_for_element_handle(edit.scope, edit.runtime_ptr, element)?;
    for entry in properties {
        set_style_property_from_object(
            edit.scope,
            style,
            &entry.name,
            &entry.value,
            entry.priority,
        );
    }
    Some(())
}
