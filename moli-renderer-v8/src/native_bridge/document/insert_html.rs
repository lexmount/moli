use super::PageScriptHost;
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, NativeDom, Node, NodeData},
    parser::HtmlParser,
    style_engine::{
        ComputedDisplayKind, FullStyleWorldSnapshot, MoliStyleEngine,
        OwnedStyleSourceDocumentContext, StyleViewport, StyloStylesheetSource,
    },
};

pub(super) fn text_control_text_from_html(
    runtime: &PageScriptHost,
    target: DomHandle,
    markup: &str,
) -> (String, bool) {
    let parsed =
        HtmlParser::with_scripting_enabled(runtime.node_document_scripting_enabled(target))
            .parse_fragment_without_declarative_shadow_roots(
                runtime.document_url().clone(),
                "http://www.w3.org/1999/xhtml",
                "body",
                markup.to_owned(),
            );
    let root = parsed
        .body_node_id()
        .or_else(|| parsed.document_element_node_id())
        .unwrap_or_else(|| parsed.document_node_id());
    // A single text node is inserted directly, including any final newline.
    if let Some(child) = parsed.first_child(root)
        && parsed.last_child(root) == Some(child)
        && let Some(text) = parsed.node(child).and_then(Node::as_text)
    {
        return (text.data().to_owned(), true);
    }
    let multiline = runtime
        .dom_host()
        .node(target)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_textarea());
    if multiline {
        (textarea_fragment_text(parsed, root), false)
    } else {
        (input_fragment_text(&parsed, root), false)
    }
}

fn input_fragment_text(dom: &NativeDom, root: DomHandle) -> String {
    // Blink's input path uses textContent with br-to-newline conversion. Hidden
    // elements and script/style source therefore remain part of the text.
    let mut text = String::new();
    let mut pending = dom.child_ids_reversed(root).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        let Some(node) = dom.node(handle) else {
            continue;
        };
        if node.is_html_element_named("br") {
            text.push('\n');
            continue;
        }
        match node.data() {
            NodeData::Text(value) => text.push_str(value.data()),
            NodeData::CDataSection(value) => text.push_str(value.data()),
            _ => pending.extend(dom.child_ids_reversed(handle)),
        }
    }
    text
}

fn textarea_fragment_text(dom: NativeDom, root: DomHandle) -> String {
    // Resolve styles in an inert DOM: no resource loading, script execution,
    // custom-element reactions, or mutations visible in the caller's document.
    let host = DomHost::from_dom(dom);
    let document = host.document_handle();
    let context = OwnedStyleSourceDocumentContext::new(document);
    let url = host.dom().final_url().expect("parsed fragment URL");
    let engine = MoliStyleEngine::new();
    let inputs = FullStyleWorldSnapshot {
        document_stylesheet_sources: host
            .dom()
            .nodes()
            .iter()
            .filter(|node| node.is_connected() && node.is_html_element_named("style"))
            .map(|node| StyloStylesheetSource::new(node.text_content(host.dom()), url.clone()))
            .collect(),
        ..FullStyleWorldSnapshot::default()
    };
    let mut writer = TextareaFragmentText::default();
    let mut pending = host
        .child_handles_reversed(root)
        .map(FragmentTextTask::Node)
        .collect::<Vec<_>>();
    while let Some(task) = pending.pop() {
        let handle = match task {
            FragmentTextTask::Node(handle) => handle,
            FragmentTextTask::EndBlock { breaks, joined_at } => {
                writer.end_block(breaks, joined_at);
                continue;
            }
            FragmentTextTask::EndCell => {
                writer.pending_tab = true;
                continue;
            }
        };
        let Some(node) = host.node(handle) else {
            continue;
        };
        if let Some(text) = node.as_text() {
            writer.push_text(text.data());
            continue;
        }
        let Some(element) = node.as_element() else {
            continue;
        };
        let Some(style) = engine.computed_style_snapshot_after_style_update_with_document_context(
            &host,
            url,
            handle,
            &inputs,
            context.as_ref(),
            document,
            StyleViewport::default(),
        ) else {
            continue;
        };
        let style = style.rendered_style_facts();
        if style.display == ComputedDisplayKind::None || style.hides_contents {
            continue;
        }
        if element.is_html_element("br") {
            writer.push_br();
            continue;
        }
        // Controls with rendered children enter the text stream at their
        // current position. Only their trailing block boundary adds a break.
        let mut leading_break = true;
        if element.namespace() == "http://www.w3.org/1999/xhtml" {
            match element.local_name() {
                "hr" if style.display == ComputedDisplayKind::Block => {
                    writer.require_breaks(1);
                    writer.flush_boundaries();
                    writer.end = FragmentTextEnd::Boundary;
                    continue;
                }
                "img" | "input" | "textarea" | "select" | "meter" | "progress" | "iframe"
                | "object" => {
                    writer.push_replaced();
                    continue;
                }
                "button" | "fieldset" => {
                    writer.push_replaced();
                    leading_break = false;
                }
                "legend" => leading_break = false,
                _ => {}
            }
        }
        let breaks = match style.display {
            ComputedDisplayKind::Block if element.is_html_element("p") => 2,
            ComputedDisplayKind::Block
            | ComputedDisplayKind::ListItem
            | ComputedDisplayKind::Table
            | ComputedDisplayKind::TableRow => 1,
            _ => 0,
        };
        if breaks != 0 {
            let joined_at = if leading_break {
                writer.require_breaks(1);
                None
            } else {
                Some(writer.text.len())
            };
            if host.first_child(handle).is_some() {
                pending.push(FragmentTextTask::EndBlock { breaks, joined_at });
            }
        } else if style.display == ComputedDisplayKind::TableCell {
            pending.push(FragmentTextTask::EndCell);
        }
        pending.extend(
            host.child_handles_reversed(handle)
                .map(FragmentTextTask::Node),
        );
    }
    writer.finish()
}

enum FragmentTextTask {
    Node(DomHandle),
    EndBlock {
        breaks: usize,
        joined_at: Option<usize>,
    },
    EndCell,
}

#[derive(Default, PartialEq)]
enum FragmentTextEnd {
    #[default]
    Text,
    Br,
    Boundary,
    Replaced,
}

#[derive(Default)]
struct TextareaFragmentText {
    text: String,
    pending_breaks: usize,
    pending_tab: bool,
    has_text: bool,
    end: FragmentTextEnd,
}

impl TextareaFragmentText {
    fn end_block(&mut self, breaks: usize, joined_at: Option<usize>) {
        // Without an opening separator, the only break in a blank control
        // is the line boundary itself. Keep it even at the end of the fragment.
        if let Some(start) = joined_at
            && &self.text[start..] == "\n"
        {
            self.end = FragmentTextEnd::Boundary;
        }
        if self.has_text {
            self.require_breaks(1);
            // Paragraph spacing is added on exit, even after an authored break.
            if breaks == 2 {
                self.pending_breaks += 1;
            }
        }
    }

    fn require_breaks(&mut self, count: usize) {
        let trailing = if self.end == FragmentTextEnd::Replaced {
            0
        } else {
            self.text
                .bytes()
                .rev()
                .take(count)
                .take_while(|&b| b == b'\n')
                .count()
        };
        self.pending_breaks = self.pending_breaks.max(count - trailing);
        self.pending_tab = false;
    }

    fn flush_boundaries(&mut self) {
        if !self.text.is_empty() || self.end == FragmentTextEnd::Replaced {
            self.text
                .extend(std::iter::repeat_n('\n', self.pending_breaks));
            if self.pending_tab {
                self.text.push('\t');
            }
        }
        self.pending_breaks = 0;
        self.pending_tab = false;
    }

    fn push_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.flush_boundaries();
            self.text.push_str(text);
            self.has_text = true;
            self.end = FragmentTextEnd::Text;
        }
    }

    fn push_replaced(&mut self) {
        // A replaced element occupies a position without contributing text.
        // Keep the preceding newline even if no more text follows.
        self.flush_boundaries();
        self.end = FragmentTextEnd::Replaced;
    }

    fn push_br(&mut self) {
        self.flush_boundaries();
        self.text.push('\n');
        self.end = FragmentTextEnd::Br;
    }

    fn finish(mut self) -> String {
        if self.end == FragmentTextEnd::Br
            || (self.end == FragmentTextEnd::Text && self.text.ends_with('\n'))
        {
            self.text.pop();
        }
        self.text
    }
}
