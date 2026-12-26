use super::super::NATIVE_DOM_NODE_CHUNK_CAPACITY as CHUNK;
use super::{DomHandle, DomHost, Element, Node};
use crate::forms::InputType;
use icu_properties::{CodePointMapData, props::BidiClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CssDirection {
    Ltr,
    Rtl,
}

impl CssDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }
}

pub fn first_strong_text_direction(value: &str) -> Option<CssDirection> {
    let bidi_classes = CodePointMapData::<BidiClass>::new();
    value.chars().find_map(|ch| match bidi_classes.get(ch) {
        BidiClass::LeftToRight => Some(CssDirection::Ltr),
        BidiClass::RightToLeft | BidiClass::ArabicLetter => Some(CssDirection::Rtl),
        _ => None,
    })
}

// These are inherited HTML values, not CSS computed values. In particular
// direction follows the DOM parent (including a shadow host), never a slot.
#[derive(Clone, Copy, Debug, Default)]
struct Values {
    direction: Option<CssDirection>,
    editable: Option<bool>,
}

#[derive(Debug)]
struct Chunk {
    revision: (u64, u64, u64),
    values: [Values; CHUNK],
}

/// Resolve only requested values, filling the path up to the nearest known
/// ancestor. Invalidate lazily by arena chunk so a write never walks a subtree
/// and a sparse lookup doesn't allocate values for every node in the document.
#[derive(Debug, Default)]
pub(super) struct InheritedHtml {
    slot_revision: u64,
    chunks: Vec<Option<Box<Chunk>>>,
    path: Vec<DomHandle>,
}

impl Clone for InheritedHtml {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl InheritedHtml {
    // Manual assignments can change a slot's auto direction and its
    // descendants' inherited direction without writing any DOM nodes.
    pub(super) fn note_slot_assignment_change(&mut self) {
        self.slot_revision = self.slot_revision.wrapping_add(1);
    }

    fn entry(&mut self, handle: DomHandle, revision: (u64, u64, u64)) -> &mut Values {
        let index = handle.index() / CHUNK;
        if index >= self.chunks.len() {
            self.chunks.resize_with(index + 1, || None);
        }
        let chunk = self.chunks[index].get_or_insert_with(|| {
            Box::new(Chunk {
                revision,
                values: [Values::default(); CHUNK],
            })
        });
        if chunk.revision != revision {
            chunk.revision = revision;
            chunk.values.fill(Values::default());
        }
        &mut chunk.values[handle.index() % CHUNK]
    }
}

impl DomHost {
    fn inherited_value<T: Copy>(
        &self,
        start: DomHandle,
        fallback: T,
        slot: fn(&mut Values) -> &mut Option<T>,
        specified: impl Fn(DomHandle, &Node) -> Option<T>,
        parent: impl Fn(DomHandle, &Node) -> Option<DomHandle>,
    ) -> T {
        let mut html = self.inherited_html.borrow_mut();
        let revision = (
            self.dom.nodes.write_revision,
            self.shadow_root_binding_version(),
            html.slot_revision,
        );
        let path_start = html.path.len();
        let mut current = Some(start);
        let value = loop {
            let Some(handle) = current else {
                break fallback;
            };
            let Some(node) = self.node(handle) else {
                break fallback;
            };
            if let Some(value) = *slot(html.entry(handle, revision)) {
                break value;
            }
            html.path.push(handle);
            // An auto-direction scan can ask for a slot's shadow host direction.
            // Nested lookups share the cache but fill only their own path.
            drop(html);
            let resolved = specified(handle, node);
            html = self.inherited_html.borrow_mut();
            if let Some(value) = resolved {
                break value;
            }
            current = parent(handle, node);
        };
        while html.path.len() > path_start {
            let handle = html.path.pop().expect("nonempty inherited value path");
            *slot(html.entry(handle, revision)) = Some(value);
        }
        value
    }

    pub fn html_directionality(&self, handle: DomHandle) -> CssDirection {
        self.inherited_value(
            handle,
            CssDirection::Ltr,
            |v| &mut v.direction,
            |id, node| directionality_hint(self, id, node.as_element()?),
            |id, node| node.parent_node().or_else(|| self.shadow_root_host(id)),
        )
    }

    pub fn directionality_hint(&self, handle: DomHandle) -> Option<CssDirection> {
        directionality_hint(self, handle, self.node(handle)?.as_element()?)
    }

    pub fn is_content_editable(&self, handle: DomHandle) -> bool {
        self.inherited_value(
            handle,
            false,
            |v| &mut v.editable,
            |_, node| node.specified_editability(true),
            |_, node| node.parent_node_id(),
        )
    }
}

#[derive(PartialEq, Eq)]
enum SpecifiedDirectionality {
    Fixed(CssDirection),
    Auto,
    Inherited,
}

fn specified_directionality(element: &Element) -> SpecifiedDirectionality {
    match element.attribute("dir") {
        Some(dir) if dir.eq_ignore_ascii_case("ltr") => {
            SpecifiedDirectionality::Fixed(CssDirection::Ltr)
        }
        Some(dir) if dir.eq_ignore_ascii_case("rtl") => {
            SpecifiedDirectionality::Fixed(CssDirection::Rtl)
        }
        Some(dir) if dir.eq_ignore_ascii_case("auto") => SpecifiedDirectionality::Auto,
        _ if element.is_html_element("bdi") => SpecifiedDirectionality::Auto,
        _ => SpecifiedDirectionality::Inherited,
    }
}

fn directionality_hint(
    host: &DomHost,
    handle: DomHandle,
    element: &Element,
) -> Option<CssDirection> {
    match specified_directionality(element) {
        SpecifiedDirectionality::Fixed(direction) => Some(direction),
        SpecifiedDirectionality::Auto => {
            Some(auto_direction_for_element(host, handle).unwrap_or(CssDirection::Ltr))
        }
        SpecifiedDirectionality::Inherited
            if element.is_html_input() && element.input_type() == InputType::Tel =>
        {
            Some(CssDirection::Ltr)
        }
        SpecifiedDirectionality::Inherited => None,
    }
}

/// Finds the closest auto-direction element whose text scan can include
/// content inside `start`, including `start` itself.
pub fn html_auto_directionality_root(host: &DomHost, start: DomHandle) -> Option<DomHandle> {
    let mut current = Some(start);
    while let Some(handle) = current {
        let node = host.node(handle)?;
        if let Some(element) = node.as_element() {
            let directionality = specified_directionality(element);
            if directionality == SpecifiedDirectionality::Auto {
                return Some(handle);
            }
            if descendant_is_directionally_isolated_for_auto(element, directionality) {
                return None;
            }
        }
        current = node.parent_node();
    }
    None
}

fn auto_direction_for_element(host: &DomHost, root: DomHandle) -> Option<CssDirection> {
    if let Some(element) = host.node(root).and_then(Node::as_element) {
        if element.is_html_textarea() {
            let value = if element.input_value_dirty() {
                element.input_value()
            } else {
                host.direct_text_content(root).unwrap_or_default()
            };
            return first_strong_text_direction(&value);
        }
        if element.is_html_input() {
            return input_auto_direction(element);
        }
    }

    if host.is_html_element_named(root, "slot") {
        let assigned = host.assigned_nodes_for_slot_with_options(root, false);
        if !assigned.is_empty() {
            for handle in assigned {
                let Some(node) = host.node(handle) else {
                    continue;
                };
                if let Some(direction) = first_strong_text_node_direction(node) {
                    return Some(direction);
                }
                let Some(element) = node.as_element() else {
                    continue;
                };
                if descendant_is_directionally_isolated_for_auto(
                    element,
                    specified_directionality(element),
                ) {
                    continue;
                }
                if let Some(direction) = contained_text_auto_directionality(host, handle) {
                    return Some(direction);
                }
            }
            return None;
        }
    }

    contained_text_auto_directionality(host, root)
}

fn contained_text_auto_directionality(host: &DomHost, root: DomHandle) -> Option<CssDirection> {
    let mut stack = host.child_handles(root).collect::<Vec<_>>();
    stack.reverse();
    while let Some(handle) = stack.pop() {
        let Some(node) = host.node(handle) else {
            continue;
        };
        if let Some(direction) = first_strong_text_node_direction(node) {
            return Some(direction);
        }
        let Some(element) = node.as_element() else {
            continue;
        };
        if descendant_is_directionally_isolated_for_auto(element, specified_directionality(element))
        {
            continue;
        }
        if element.is_html_element("slot")
            && let Some(shadow_host) = host
                .containing_shadow_root(handle)
                .and_then(|root| host.shadow_root_host(root))
        {
            return Some(host.html_directionality(shadow_host));
        }
        let mut children = host.child_handles(handle).collect::<Vec<_>>();
        children.reverse();
        stack.extend(children);
    }
    None
}

fn first_strong_text_node_direction(node: &Node) -> Option<CssDirection> {
    node.as_text()
        .map(|text| text.data())
        .or_else(|| node.as_cdata_section().map(|section| section.data()))
        .and_then(first_strong_text_direction)
}

fn descendant_is_directionally_isolated_for_auto(
    element: &Element,
    directionality: SpecifiedDirectionality,
) -> bool {
    directionality != SpecifiedDirectionality::Inherited
        || (matches!(element.local_name(), "script" | "style" | "textarea")
            && element.namespace() == "http://www.w3.org/1999/xhtml")
}

fn input_auto_direction(element: &Element) -> Option<CssDirection> {
    element
        .input_type()
        .uses_value_for_auto_direction()
        .then(|| first_strong_text_direction(&element.input_value()))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn html() -> DomHost {
        let url = url::Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(crate::native::NativeDom::new_html(url));
        host.reset_html_document_shell();
        host
    }

    #[test]
    fn child_first_reads_follow_parent_changes_and_design_mode() {
        let mut host = html();
        let body = host.document_body_handle().unwrap();
        let parent = host.create_element("section");
        let leaf = host.create_element("span");
        assert!(host.set_attribute(parent, "dir", "rtl"));
        assert!(host.set_attribute(parent, "contenteditable", "plaintext-only"));
        assert!(host.append_child(body, parent));
        assert!(host.append_child(parent, leaf));
        assert_eq!(host.html_directionality(leaf), CssDirection::Rtl);
        assert!(host.is_content_editable(leaf));

        let clone = host.clone();
        assert!(host.append_child(body, leaf));
        assert_eq!(host.html_directionality(leaf), CssDirection::Ltr);
        assert!(!host.is_content_editable(leaf));
        assert!(host.set_document_design_mode_enabled_for_handle(host.document_handle(), true));
        assert!(host.is_content_editable(leaf));
        assert!(host.set_attribute(body, "contenteditable", "false"));
        assert!(!host.is_content_editable(leaf));
        assert!(host.remove_attribute(body, "contenteditable"));
        assert!(host.is_content_editable(leaf));
        assert_eq!(clone.html_directionality(leaf), CssDirection::Rtl);
        assert!(clone.is_content_editable(leaf));
    }

    #[test]
    fn auto_direction_tracks_raw_text_writes_and_live_input_values() {
        let mut host = html();
        let parent = host.create_element("bdi");
        let text = host.create_text_node("hello");
        let child = host.create_element("span");
        assert!(host.append_child(parent, child));
        assert!(host.append_child(parent, text));
        assert_eq!(host.html_directionality(child), CssDirection::Ltr);
        host.node_mut(text)
            .unwrap()
            .data_mut()
            .as_text_mut()
            .unwrap()
            .set_data("שלום");
        assert_eq!(host.html_directionality(child), CssDirection::Rtl);

        let input = host.create_element("input");
        assert!(host.set_attribute(input, "dir", "auto"));
        assert!(host.set_input_value(input, "مرحبا"));
        assert_eq!(host.html_directionality(input), CssDirection::Rtl);
        assert!(host.set_input_value(input, "hello"));
        assert_eq!(host.html_directionality(input), CssDirection::Ltr);
    }

    #[test]
    fn direction_crosses_a_shadow_root_but_editability_stops_there() {
        let mut host = html();
        let outer = host.create_element("div");
        let shadow = host.attach_shadow_root(outer, "open").unwrap();
        let inner = host.create_element("span");
        assert!(host.append_child(shadow, inner));
        assert!(host.set_attribute(outer, "dir", "rtl"));
        assert!(host.set_attribute(outer, "contenteditable", "true"));
        assert_eq!(host.html_directionality(inner), CssDirection::Rtl);
        assert!(!host.is_content_editable(inner));
        assert_eq!(
            host.is_content_editable(inner),
            host.dom().is_content_editable(inner)
        );
        assert!(host.set_attribute(outer, "dir", "ltr"));
        assert_eq!(host.html_directionality(inner), CssDirection::Ltr);
    }

    #[test]
    fn auto_direction_tracks_manual_slot_moves_and_fallback() {
        let mut host = html();
        let parent = host.document_body_handle().unwrap();
        let mut init = crate::native::ShadowRootInit::new("open");
        init.set_slot_assignment("manual");
        let shadow = host.attach_shadow_root_with_init(parent, init).unwrap();
        let first = host.create_element("slot");
        let second = host.create_element("slot");
        for slot in [first, second] {
            assert!(host.set_attribute(slot, "dir", "auto"));
            assert!(host.append_child(shadow, slot));
        }
        let fallback = host.create_element("span");
        let ltr = host.create_text_node("hello");
        let rtl = host.create_text_node("שלום");
        assert!(host.append_child(first, fallback));
        assert!(host.append_child(fallback, ltr));
        assert!(host.append_child(parent, rtl));

        assert_eq!(host.html_directionality(fallback), CssDirection::Ltr);
        assert_eq!(host.html_directionality(second), CssDirection::Ltr);
        host.assign_nodes_to_slot(first, vec![rtl]);
        assert_eq!(host.html_directionality(fallback), CssDirection::Rtl);
        host.assign_nodes_to_slot(second, vec![rtl]);
        assert_eq!(host.html_directionality(fallback), CssDirection::Ltr);
        assert_eq!(host.html_directionality(second), CssDirection::Rtl);
        host.assign_nodes_to_slot(second, Vec::new());
        assert_eq!(host.html_directionality(second), CssDirection::Ltr);
    }

    #[test]
    fn repeated_reads_reuse_the_resolved_ancestor_path_until_a_write() {
        let mut host = html();
        let root = host.create_element("div");
        let mut leaf = root;
        for _ in 0..CHUNK + 1 {
            let child = host.create_element("span");
            assert!(host.append_child(leaf, child));
            leaf = child;
        }
        let visits = std::cell::Cell::new(0);
        let resolve = |host: &DomHost, id| {
            host.inherited_value(
                id,
                false,
                |v| &mut v.editable,
                |_, node| {
                    visits.set(visits.get() + 1);
                    node.specified_editability(true)
                },
                |_, node| node.parent_node_id(),
            )
        };
        assert!(!resolve(&host, leaf));
        assert_eq!(visits.get(), CHUNK + 2);
        visits.set(0);
        assert!(!resolve(&host, root));
        assert!(!resolve(&host, leaf));
        assert_eq!(visits.get(), 0);
        assert!(host.set_attribute(root, "contenteditable", "true"));
        assert!(resolve(&host, leaf));
        assert_eq!(visits.get(), CHUNK + 2);
    }

    #[test]
    fn first_strong_text_direction_uses_unicode_bidi_classes() {
        for (text, expected) in [
            ("١٢٣ abc", Some(CssDirection::Ltr)),
            ("،abc", Some(CssDirection::Ltr)),
            ("\u{05b0}abc", Some(CssDirection::Ltr)),
            ("תabc", Some(CssDirection::Rtl)),
            ("عabc", Some(CssDirection::Rtl)),
            ("\u{200e}ת", Some(CssDirection::Ltr)),
            ("١٢٣،\u{05b0}", None),
        ] {
            assert_eq!(first_strong_text_direction(text), expected, "{text:?}");
        }
    }
}
