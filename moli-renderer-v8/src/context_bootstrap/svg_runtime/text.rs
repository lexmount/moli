use moli_layout::{TextCharacter, TextWhiteSpaceCollapse, classify_text_character};

use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

pub(super) fn number_of_characters(runtime: &PageScriptHost, target: DomHandle) -> u32 {
    let host = runtime.dom_host();
    if !host.is_connected(target) {
        return 0;
    }
    let mut root = target;
    loop {
        let Some(node) = host
            .node(root)
            .filter(|node| node.namespace() == Some(SVG_NS))
        else {
            return 0;
        };
        match node.local_name() {
            Some("text") => break,
            Some("tspan" | "textPath" | "a") => match node.parent_node() {
                Some(parent) => root = parent,
                None => return 0,
            },
            _ => return 0,
        }
    }

    let mut observation = StyleObservation::new(runtime);
    let mut characters = CharacterCount::default();
    let mut stack = vec![(root, false, TextWhiteSpaceCollapse::Collapse, false)];
    while let Some((handle, selected, whitespace, preserve_xml_space)) = stack.pop() {
        let Some(node) = host.node(handle) else {
            continue;
        };
        let selected = selected || handle == target;
        if let Some(text) = node
            .as_text()
            .map(|text| text.data())
            .or_else(|| node.as_cdata_section().map(|text| text.data()))
        {
            characters.push(text, whitespace, selected);
            continue;
        }
        if node.namespace() != Some(SVG_NS)
            || !matches!(node.local_name(), Some("text" | "tspan" | "textPath" | "a"))
        {
            continue;
        }
        let style = observation.read(handle).computed_values();
        if style
            .as_ref()
            .is_some_and(|style| style.clone_display().is_none())
        {
            continue;
        }
        let preserve_xml_space = host
            .get_attribute_ns(handle, Some(XML_NS), "space")
            .map_or(preserve_xml_space, |value| value == "preserve");
        let mut whitespace = style.map_or(whitespace, |style| {
            style.clone_white_space_collapse().into()
        });
        if preserve_xml_space && whitespace == TextWhiteSpaceCollapse::Collapse {
            whitespace = TextWhiteSpaceCollapse::Preserve;
        }
        stack.extend(
            host.child_handles_reversed(handle)
                .map(|child| (child, selected, whitespace, preserve_xml_space)),
        );
    }
    u32::try_from(characters.count).unwrap_or(u32::MAX)
}

#[derive(Default)]
struct CharacterCount {
    count: usize,
    seen_content: bool,
    line_has_content: bool,
    pending_space: Option<bool>,
    pending_breaks: usize,
    carriage_return: bool,
}

impl CharacterCount {
    fn push(&mut self, text: &str, whitespace: TextWhiteSpaceCollapse, selected: bool) {
        for character in text.chars() {
            if std::mem::take(&mut self.carriage_return) && character == '\n' {
                continue;
            }
            self.carriage_return = character == '\r';
            match classify_text_character(character, whitespace) {
                TextCharacter::Collapsible { .. } => {
                    // Attribute the collapsed space to the first source run.
                    if self.line_has_content {
                        self.pending_space.get_or_insert(selected);
                    }
                }
                TextCharacter::ForcedBreak {
                    preserve_pending: false,
                } => {
                    self.pending_space = None;
                    self.pending_breaks += usize::from(self.seen_content && selected);
                    self.line_has_content = false;
                }
                TextCharacter::ForcedBreak {
                    preserve_pending: true,
                } => {
                    self.emit(1, selected);
                    self.line_has_content = false;
                }
                TextCharacter::Preserved { character, .. } => {
                    self.emit(character.len_utf16(), selected);
                    self.line_has_content = true;
                }
            }
        }
    }

    fn emit(&mut self, length: usize, selected: bool) {
        self.count += std::mem::take(&mut self.pending_breaks);
        self.count += usize::from(self.pending_space.take() == Some(true));
        if selected {
            self.count += length;
        }
        self.seen_content = true;
    }
}
