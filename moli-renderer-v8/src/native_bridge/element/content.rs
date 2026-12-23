use icu_casemap::{
    CaseMapper, TitlecaseMapper,
    options::{TitlecaseOptions, TrailingCase},
};
use icu_locale_core::{LanguageIdentifier, subtags::Language};
use icu_segmenter::{WordSegmenter, options::WordBreakInvariantOptions};
use moli_webapi::dom_options::GetHtmlOptions;

use std::{borrow::Cow, cell::LazyCell, collections::HashSet};

use crate::{
    context_bootstrap::{self, UnsafeHtmlFragmentArgs, sanitizer::SetHtmlOptions},
    custom_elements,
    document_runtime::{DomHandle, HtmlInsertionAction, HtmlInsertionTarget},
    dom::native::{DomHost, Element, Node, NodeType},
    style_engine::{ComputedDisplayKind, ComputedTextWrapModeKind, ComputedWhiteSpaceCollapseKind},
    util::{v8_string, v8_string_from_utf16_units},
    webidl,
};

use super::super::node::set_text_content_in_reaction_scope;
use super::super::{
    PageScriptHost, document::set_detached_text_replacement_value,
    node::node_runtime_and_handle_from_object_or_detached, throw_dom_exception,
};
use super::geometry::read_client_rects;
use super::{
    html_element_getter_receiver, html_element_setter_receiver, property_string_value,
    rendered_state::{
        ElementBoxState, ElementRenderedState, ElementRenderedStyle,
        rendered_child_participates_in_flat_tree, rendered_dom_ancestors,
        rendered_element_ignores_dom_children, rendered_text_sources,
    },
    styles::StyleObservation,
    trusted_types::{TrustedHtmlSink, trusted_html_sink_dom_string},
};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "getHTML")]
struct GetHtmlArgs<'scope> {
    #[webidl(dictionary)]
    options: GetHtmlOptions<'scope>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTML insertion")]
struct SafeHtmlArgs<'s> {
    #[webidl(required, converter = "dom_string16")]
    html: Vec<u16>,
    #[webidl(dictionary)]
    options: SetHtmlOptions<'s>,
}

pub(in crate::native_bridge) fn node_direct_text_content(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<String> {
    let dom = runtime.dom_host().dom();
    dom.node(handle).map(|node| node.direct_text_content(dom))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InnerTextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

fn casing_language(tag: &str) -> Language {
    LanguageIdentifier::try_from_locale_bytes(tag.as_bytes())
        .map_or(Language::UNKNOWN, |id| id.language)
}

fn inherited_casing_language(dom: &DomHost, root: DomHandle) -> Language {
    // The getter may start below the element that set the language. Follow DOM
    // parents and shadow hosts, independently of which boxes generated text.
    let parent = |node| dom.parent_node(node).or_else(|| dom.shadow_root_host(node));
    std::iter::successors(parent(root), |&node| parent(node))
        .find_map(|node| dom.element(node)?.language_attribute())
        .map(casing_language)
        .or_else(|| {
            dom.document_default_language_for_node(root)
                .as_deref()
                .map(casing_language)
        })
        .unwrap_or(Language::UNKNOWN)
}

struct InnerTextRun<'a> {
    text: Cow<'a, str>,
    transform: InnerTextTransform,
    language: Language,
    white_space: InnerTextWhiteSpace,
}

impl InnerTextRun<'_> {
    fn write(self, writer: &mut InnerTextWriter<'_>) {
        let language = LanguageIdentifier::from(self.language);
        let text = &self.text;
        let mapped = match self.transform {
            InnerTextTransform::None => Cow::Borrowed(text.as_ref()),
            InnerTextTransform::Uppercase => CaseMapper::new().uppercase_to_string(text, &language),
            InnerTextTransform::Lowercase => CaseMapper::new().lowercase_to_string(text, &language),
            InnerTextTransform::Capitalize => {
                let words = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
                let mapper = TitlecaseMapper::new();
                let mut options = TitlecaseOptions::default();
                options.trailing_case = Some(TrailingCase::Unchanged);
                let mut start = 0;
                for end in words.segment_str(text).skip(1) {
                    let word =
                        mapper.titlecase_segment_to_string(&text[start..end], &language, options);
                    writer.push_text(&word, self.white_space);
                    start = end;
                }
                return;
            }
        };
        writer.push_text(&mapped, self.white_space);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InnerTextWhiteSpace {
    Collapse,
    Preserve,
    PreserveBreaks,
}

#[derive(Default)]
struct InnerTextWriter<'a> {
    pending_run: Option<InnerTextRun<'a>>,
    output: String,
    pending_space: bool,
    segment_has_text: bool,
    inline_context_has_content: bool,
    pending_required_line_breaks: u8,
    pending_table_cell_boundary: bool,
    pending_table_row_boundary: bool,
    suppress_lf_after_cr: bool,
}

impl<'a> InnerTextWriter<'a> {
    fn push_styled_text(
        &mut self,
        text: &'a str,
        transform: InnerTextTransform,
        language: Language,
        white_space: InnerTextWhiteSpace,
    ) {
        // Word boundaries and contextual case mappings can cross text nodes
        // and inline wrappers. Borrow single-node runs until a second part arrives.
        if let Some(run) = &mut self.pending_run
            && (run.transform, run.language, run.white_space) == (transform, language, white_space)
        {
            run.text.to_mut().push_str(text);
            return;
        }
        self.flush_run();
        if transform == InnerTextTransform::None {
            self.push_text(text, white_space);
        } else {
            self.pending_run = Some(InnerTextRun {
                text: Cow::Borrowed(text),
                transform,
                language,
                white_space,
            });
        }
    }

    fn flush_run(&mut self) {
        if let Some(run) = self.pending_run.take() {
            run.write(self);
        }
    }

    fn push_text(&mut self, text: &str, white_space: InnerTextWhiteSpace) {
        match white_space {
            InnerTextWhiteSpace::Collapse => self.push_collapsed_text(text),
            InnerTextWhiteSpace::Preserve => {
                for ch in text.chars() {
                    self.push_preserved_char(ch);
                }
            }
            InnerTextWhiteSpace::PreserveBreaks => {
                for ch in text.chars() {
                    self.push_preserve_breaks_char(ch);
                }
            }
        }
    }

    fn push_collapsed_text(&mut self, text: &str) {
        let mut chunk_start = 0;
        for (index, byte) in text.bytes().enumerate() {
            if !byte.is_ascii_whitespace() {
                continue;
            }
            self.push_non_whitespace(&text[chunk_start..index]);
            self.pending_space = true;
            chunk_start = index + 1;
        }
        self.push_non_whitespace(&text[chunk_start..]);
    }

    fn push_non_whitespace(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.pending_table_row_boundary = false;
        self.flush_required_line_breaks();
        if self.pending_space && self.segment_has_text {
            self.output.push(' ');
        }
        self.pending_space = false;
        self.output.push_str(text);
        self.segment_has_text = true;
        self.inline_context_has_content = true;
    }

    fn push_collapsed_char(&mut self, ch: char) {
        if ch.is_ascii_whitespace() {
            self.pending_space = true;
            return;
        }
        self.pending_table_row_boundary = false;
        self.flush_required_line_breaks();
        if self.pending_space && self.segment_has_text {
            self.output.push(' ');
        }
        self.pending_space = false;
        self.output.push(ch);
        self.segment_has_text = true;
        self.inline_context_has_content = true;
    }

    fn push_preserved_char(&mut self, ch: char) {
        if self.suppress_lf_after_cr {
            self.suppress_lf_after_cr = false;
            if ch == '\n' {
                return;
            }
        }
        if ch == '\r' {
            self.suppress_lf_after_cr = true;
            self.push_preserved_line_break();
            return;
        }
        if ch == '\n' {
            self.push_preserved_line_break();
            return;
        }
        self.pending_table_row_boundary = false;
        self.flush_required_line_breaks();
        if self.pending_space && self.segment_has_text {
            self.output.push(' ');
        }
        self.pending_space = false;
        self.output.push(ch);
        self.segment_has_text = true;
        self.inline_context_has_content = true;
    }

    fn push_preserve_breaks_char(&mut self, ch: char) {
        if self.suppress_lf_after_cr {
            self.suppress_lf_after_cr = false;
            if ch == '\n' {
                return;
            }
        }
        if ch == '\r' {
            self.suppress_lf_after_cr = true;
            self.push_preserved_line_break();
        } else if ch == '\n' {
            self.push_preserved_line_break();
        } else {
            self.push_collapsed_char(ch);
        }
    }

    fn push_preserved_line_break(&mut self) {
        self.pending_table_row_boundary = false;
        self.flush_required_line_breaks();
        self.pending_space = false;
        self.output.push('\n');
        self.segment_has_text = false;
        self.inline_context_has_content = false;
    }

    fn push_break(&mut self) {
        self.flush_run();
        self.pending_table_row_boundary = false;
        self.flush_required_line_breaks();
        self.pending_space = false;
        self.output.push('\n');
        self.segment_has_text = false;
        self.inline_context_has_content = false;
    }

    fn push_required_line_breaks(&mut self, count: u8) {
        self.flush_run();
        debug_assert!((1..=2).contains(&count));
        self.pending_table_row_boundary = false;
        self.pending_space = false;
        if self.output.is_empty() {
            return;
        }
        self.pending_required_line_breaks = self.pending_required_line_breaks.max(count);
        self.inline_context_has_content = false;
    }

    fn flush_required_line_breaks(&mut self) {
        if self.pending_required_line_breaks == 0 {
            return;
        }
        self.pending_space = false;
        for _ in 0..self.pending_required_line_breaks {
            self.output.push('\n');
        }
        self.pending_required_line_breaks = 0;
        self.segment_has_text = false;
    }

    fn begin_table_row(&mut self) {
        self.flush_run();
        self.pending_table_cell_boundary = false;
        if self.pending_table_row_boundary {
            self.flush_required_line_breaks();
            self.pending_space = false;
            self.output.push('\n');
            self.segment_has_text = false;
            self.inline_context_has_content = false;
            self.pending_table_row_boundary = false;
        }
    }

    fn begin_table_cell(&mut self) {
        self.flush_run();
        if !self.pending_table_cell_boundary {
            return;
        }
        self.flush_required_line_breaks();
        self.pending_space = false;
        self.output.push('\t');
        self.segment_has_text = false;
        self.inline_context_has_content = false;
        self.pending_table_cell_boundary = false;
    }

    fn end_table_cell(&mut self) {
        self.flush_run();
        self.pending_space = false;
        self.inline_context_has_content = false;
        self.pending_table_cell_boundary = true;
    }

    fn end_table_row(&mut self) {
        self.flush_run();
        self.pending_table_cell_boundary = false;
        self.pending_space = false;
        self.inline_context_has_content = false;
        self.pending_table_row_boundary = true;
    }

    fn begin_table(&mut self) {
        self.flush_run();
        self.pending_table_row_boundary = false;
        self.inline_context_has_content = false;
    }

    fn end_table(&mut self, required_line_breaks: u8) {
        self.flush_run();
        self.pending_table_cell_boundary = false;
        self.pending_table_row_boundary = false;
        self.pending_space = false;
        self.inline_context_has_content = false;
        if required_line_breaks != 0 {
            self.push_required_line_breaks(required_line_breaks);
        }
    }

    fn begin_inline_atomic(&mut self) {
        self.flush_run();
        self.pending_table_row_boundary = false;
        let has_intervening_text_box = self.pending_space && self.inline_context_has_content;
        if has_intervening_text_box {
            // A collapsible text box between two inline-level atomic boxes is
            // observable. If the previous atomic contains a block boundary,
            // that boundary precedes the intervening space in Chromium's
            // layout-derived text stream.
            self.flush_required_line_breaks();
            self.output.push(' ');
        }
        self.pending_space = false;
        self.segment_has_text = false;
        self.inline_context_has_content = false;
    }

    fn end_inline_atomic(&mut self) {
        self.flush_run();
        self.pending_space = false;
        // Even an empty atomic inline box separates collapsible whitespace on
        // its two sides. No placeholder byte is emitted; this flag only keeps
        // the two whitespace runs independent.
        self.segment_has_text = true;
        self.inline_context_has_content = true;
    }

    fn finish(mut self) -> String {
        self.flush_run();
        self.output
    }
}

fn computed_inner_text_white_space(
    collapse: ComputedWhiteSpaceCollapseKind,
    _wrap_mode: ComputedTextWrapModeKind,
) -> InnerTextWhiteSpace {
    // Soft wrapping needs line boxes and remains outside the lightweight
    // collector. Both wrap modes have the same observable output here; the
    // collapse axis still determines authored spaces and segment breaks.
    match collapse {
        ComputedWhiteSpaceCollapseKind::Preserve | ComputedWhiteSpaceCollapseKind::BreakSpaces => {
            InnerTextWhiteSpace::Preserve
        }
        ComputedWhiteSpaceCollapseKind::PreserveBreaks => InnerTextWhiteSpace::PreserveBreaks,
        ComputedWhiteSpaceCollapseKind::Collapse | ComputedWhiteSpaceCollapseKind::Other => {
            InnerTextWhiteSpace::Collapse
        }
    }
}

fn computed_inner_text_transform(
    value: crate::style_engine::ComputedTextTransformKind,
) -> Option<InnerTextTransform> {
    match value {
        crate::style_engine::ComputedTextTransformKind::None => Some(InnerTextTransform::None),
        crate::style_engine::ComputedTextTransformKind::Uppercase => {
            Some(InnerTextTransform::Uppercase)
        }
        crate::style_engine::ComputedTextTransformKind::Lowercase => {
            Some(InnerTextTransform::Lowercase)
        }
        crate::style_engine::ComputedTextTransformKind::Capitalize => {
            Some(InnerTextTransform::Capitalize)
        }
        crate::style_engine::ComputedTextTransformKind::Other => None,
    }
}

// Native selects can omit their author children's text boxes. For innerText,
// only options and groups participate under the select, but each option
// contributes its ordinary block contents, including the styles of its children.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InnerTextContext {
    Normal,
    Select,
    OptGroup,
    Option,
}

#[derive(Clone, Copy)]
struct PendingInnerTextNode {
    handle: DomHandle,
    include_root_text: bool,
    language: Option<Language>,
    transform: InnerTextTransform,
    white_space: InnerTextWhiteSpace,
    visible: bool,
    text_participates: bool,
    context: InnerTextContext,
    parent_groups_table_cells: bool,
    prepared_style: Option<ElementRenderedStyle>,
}

#[derive(Clone, Copy)]
enum PendingInnerTextTask {
    Node(PendingInnerTextNode),
    RequiredLineBreaks(u8),
    EndTableCell,
    EndTableRow,
    EndTable(u8),
    EndInlineAtomic,
}

fn element_has_intrinsic_atomic_inline_box(element: &Element) -> bool {
    element.is_html_element("button")
        || element.is_html_element("input")
        || element.is_html_element("textarea")
        || element.is_html_element("select")
        || element.is_html_element("iframe")
        || element.is_html_element("audio")
        || element.is_html_element("video")
        || element.is_html_element("canvas")
        || element.is_html_element("object")
        || element.is_html_element("img")
        || element.is_html_element("embed")
}

fn append_inner_text<'a>(
    runtime: &'a PageScriptHost,
    style_scope: &mut StyleObservation<'_>,
    root: DomHandle,
    root_style: Option<ElementRenderedStyle>,
    rendered_text_sources: &HashSet<DomHandle>,
    writer: &mut InnerTextWriter<'a>,
) {
    let inherited_language = LazyCell::new(|| inherited_casing_language(runtime.dom_host(), root));
    let mut pending = vec![PendingInnerTextTask::Node(PendingInnerTextNode {
        handle: root,
        include_root_text: true,
        language: None,
        transform: InnerTextTransform::None,
        white_space: InnerTextWhiteSpace::Collapse,
        visible: true,
        text_participates: true,
        context: InnerTextContext::Normal,
        parent_groups_table_cells: false,
        prepared_style: root_style,
    })];

    while let Some(pending_task) = pending.pop() {
        let task = match pending_task {
            PendingInnerTextTask::RequiredLineBreaks(count) => {
                writer.push_required_line_breaks(count);
                continue;
            }
            PendingInnerTextTask::EndTableCell => {
                writer.end_table_cell();
                continue;
            }
            PendingInnerTextTask::EndTableRow => {
                writer.end_table_row();
                continue;
            }
            PendingInnerTextTask::EndTable(required_line_breaks) => {
                writer.end_table(required_line_breaks);
                continue;
            }
            PendingInnerTextTask::EndInlineAtomic => {
                writer.end_inline_atomic();
                continue;
            }
            PendingInnerTextTask::Node(task) => task,
        };
        let Some(node) = runtime.dom_host().node(task.handle) else {
            continue;
        };

        if let Some(text) = node.as_text() {
            let has_rendered_text = match task.context {
                InnerTextContext::Normal => {
                    rendered_text_sources.contains(&task.handle)
                        || text.data().chars().all(char::is_whitespace)
                }
                InnerTextContext::Select | InnerTextContext::OptGroup => false,
                InnerTextContext::Option => true,
            };
            if task.visible && task.text_participates && has_rendered_text {
                let language = if task.transform == InnerTextTransform::None {
                    Language::UNKNOWN
                } else {
                    task.language.unwrap_or_else(|| *inherited_language)
                };
                writer.push_styled_text(text.data(), task.transform, language, task.white_space);
            }
            continue;
        }

        let Some(element) = node.as_element() else {
            continue;
        };
        let ignores_dom_children = rendered_element_ignores_dom_children(element);
        if ignores_dom_children && element.namespace() == "http://www.w3.org/2000/svg" {
            continue;
        }
        let mut style = task
            .prepared_style
            .unwrap_or_else(|| ElementRenderedStyle::read_in_scope(style_scope, task.handle));
        if style.display == ComputedDisplayKind::None || style.hides_contents {
            continue;
        }

        // These containers do not expose normal rendered children. A direct
        // read of a non-rendered root has already taken the textContent
        // fallback in node_inner_text(). Script and style are intentionally
        // absent: author CSS can make either one rendered.
        if !task.include_root_text
            && (element.is_html_element("head")
                || element.is_html_element("noscript")
                || element.is_html_element("template"))
        {
            continue;
        }
        // An empty lang explicitly resets the language to unknown.
        let language = element
            .language_attribute()
            .map(casing_language)
            .or(task.language);
        let context = if element.is_html_option() {
            style.display = ComputedDisplayKind::Block;
            InnerTextContext::Option
        } else if task.context == InnerTextContext::Select && element.is_html_element("optgroup") {
            style.display = ComputedDisplayKind::Block;
            InnerTextContext::OptGroup
        } else if matches!(
            task.context,
            InnerTextContext::Select | InnerTextContext::OptGroup
        ) {
            // Look through intermediate elements without emitting their text
            // or block boundaries. Nested optgroups don't form a second group.
            pending.extend(
                runtime
                    .dom_host()
                    .child_handles_reversed(task.handle)
                    .map(|handle| {
                        PendingInnerTextTask::Node(PendingInnerTextNode {
                            handle,
                            language,
                            ..task
                        })
                    }),
            );
            continue;
        } else if element.is_html_select() {
            style.display = ComputedDisplayKind::Inline;
            InnerTextContext::Select
        } else {
            task.context
        };
        let visible = style.visibility_visible;
        if !task.include_root_text && element.is_html_element("br") {
            if visible {
                writer.push_break();
            }
            continue;
        }

        let transform =
            computed_inner_text_transform(style.text_transform).unwrap_or(task.transform);
        let white_space =
            computed_inner_text_white_space(style.white_space_collapse, style.text_wrap_mode);
        let inline_atomic = visible
            && (matches!(
                style.display,
                ComputedDisplayKind::InlineAtomic | ComputedDisplayKind::InlineTable
            ) || (style.display == ComputedDisplayKind::Inline
                && element_has_intrinsic_atomic_inline_box(element)));
        if inline_atomic {
            writer.begin_inline_atomic();
            pending.push(PendingInnerTextTask::EndInlineAtomic);
        }
        let boundary = if visible && style.display == ComputedDisplayKind::Table {
            Some(PendingInnerTextTask::EndTable(1))
        } else if visible && style.display == ComputedDisplayKind::InlineTable {
            Some(PendingInnerTextTask::EndTable(0))
        } else if style.display == ComputedDisplayKind::TableRow {
            writer.begin_table_row();
            visible.then_some(PendingInnerTextTask::EndTableRow)
        } else if task.parent_groups_table_cells && style.display == ComputedDisplayKind::TableCell
        {
            writer.begin_table_cell();
            visible.then_some(PendingInnerTextTask::EndTableCell)
        } else if visible
            && style.display != ComputedDisplayKind::Contents
            && element.is_html_element("p")
        {
            Some(PendingInnerTextTask::RequiredLineBreaks(2))
        } else if visible
            && matches!(
                style.display,
                ComputedDisplayKind::Block | ComputedDisplayKind::ListItem
            )
        {
            Some(PendingInnerTextTask::RequiredLineBreaks(1))
        } else {
            None
        };
        match boundary {
            Some(PendingInnerTextTask::EndTable(required_line_breaks)) => {
                writer.begin_table();
                if required_line_breaks != 0 {
                    writer.push_required_line_breaks(required_line_breaks);
                }
                pending.push(PendingInnerTextTask::EndTable(required_line_breaks));
            }
            Some(PendingInnerTextTask::EndTableRow) => {
                pending.push(PendingInnerTextTask::EndTableRow);
            }
            Some(PendingInnerTextTask::EndTableCell) => {
                pending.push(PendingInnerTextTask::EndTableCell);
            }
            Some(PendingInnerTextTask::RequiredLineBreaks(count)) => {
                writer.push_required_line_breaks(count);
                pending.push(PendingInnerTextTask::RequiredLineBreaks(count));
            }
            Some(PendingInnerTextTask::Node(_))
            | Some(PendingInnerTextTask::EndInlineAtomic)
            | None => {}
        }
        let parent_groups_table_cells = matches!(
            style.display,
            ComputedDisplayKind::Table
                | ComputedDisplayKind::InlineTable
                | ComputedDisplayKind::TableInternal
                | ComputedDisplayKind::TableRow
        );
        let text_participates = !matches!(
            style.display,
            ComputedDisplayKind::Table
                | ComputedDisplayKind::InlineTable
                | ComputedDisplayKind::TableInternal
                | ComputedDisplayKind::TableRow
        );
        if !ignores_dom_children {
            pending.extend(
                runtime
                    .dom_host()
                    .child_handles_reversed(task.handle)
                    .filter(|child| {
                        rendered_child_participates_in_flat_tree(style_scope, task.handle, *child)
                    })
                    .map(|child| {
                        PendingInnerTextTask::Node(PendingInnerTextNode {
                            handle: child,
                            include_root_text: false,
                            language,
                            transform,
                            white_space,
                            visible,
                            text_participates,
                            context,
                            parent_groups_table_cells,
                            prepared_style: None,
                        })
                    }),
            );
        }
    }
}

fn inner_text_source_handles(runtime: &PageScriptHost, root: DomHandle) -> Vec<DomHandle> {
    let mut sources = Vec::new();
    let mut pending = vec![root];
    while let Some(handle) = pending.pop() {
        if runtime.dom_host().node(handle).is_some_and(Node::is_text) {
            sources.push(handle);
        }
        pending.extend(runtime.dom_host().child_handles_reversed(handle));
    }
    sources
}

fn node_inner_text(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Result<String, moli_layout::LayoutError> {
    let Some(node) = runtime.dom_host().node(handle) else {
        return Ok(String::new());
    };
    if !runtime.dom_host().is_connected(handle) {
        return Ok(node.text_content(runtime.dom_host().dom()));
    }
    let mut style_scope = StyleObservation::new(runtime);
    let rendered_text_sources = if let Some(document) = runtime.layout_document_for_source(handle) {
        let sources = inner_text_source_handles(runtime, handle);
        rendered_text_sources(&mut style_scope, document, &sources)?
    } else {
        HashSet::new()
    };
    let rendered_state = ElementRenderedState::read_in_scope(&mut style_scope, handle);
    if rendered_state.has_content_visibility_lock() {
        return Ok(String::new());
    }
    if rendered_state.box_state() == ElementBoxState::NoBox
        || rendered_dom_ancestors(runtime, handle).any(rendered_element_ignores_dom_children)
    {
        return Ok(node.text_content(runtime.dom_host().dom()));
    }
    // The lightweight rendered-state path derives box presence from computed
    // display values. A selectedcontent element can still have no box when
    // its native select ancestor suppresses author children. Consult the
    // actual layout surface for this control-specific boundary so innerText
    // follows its required textContent fallback. Once a customizable select
    // produces real child boxes, its non-empty rect list keeps it on the
    // normal rendered-text path.
    if runtime
        .dom_host()
        .selectedcontent_nearest_ancestor_select(handle)
        .is_some()
        && rendered_state
            .target_style()
            .is_some_and(|style| style.display != ComputedDisplayKind::Contents)
        && read_client_rects(runtime, handle)?.next().is_none()
    {
        return Ok(node.text_content(runtime.dom_host().dom()));
    }

    let mut writer = InnerTextWriter::default();
    append_inner_text(
        runtime,
        &mut style_scope,
        handle,
        rendered_state.target_style().copied(),
        &rendered_text_sources,
        &mut writer,
    );
    Ok(writer.finish())
}

fn node_inner_html(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Result<Option<Vec<u16>>, crate::xml_serializer::XmlSerializationError> {
    let dom_host = runtime.dom_host();
    if dom_host
        .node_document_is_html_document(handle)
        .unwrap_or(true)
    {
        let scripting_enabled_for_node = |node| runtime.node_document_scripting_enabled(node);
        Ok(dom_host.get_html_utf16(
            handle,
            &scripting_enabled_for_node,
            false,
            &[],
            None,
            Some(&|node| runtime.should_serialize_element_registry_attribute(node)),
        ))
    } else {
        crate::xml_serializer::serialize_native_inner_html(runtime, handle)
    }
}

fn is_element_or_shadow_root_receiver(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_element)
        || runtime.dom_host().is_shadow_root(handle)
}

pub(in crate::native_bridge) fn node_inner_html_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        crate::webidl::throw_type_error(scope, "innerHTML getter called on incompatible receiver.");
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !is_element_or_shadow_root_receiver(runtime, handle) {
        crate::webidl::throw_type_error(scope, "innerHTML getter called on incompatible receiver.");
        rv.set_undefined();
        return;
    }
    let value = match node_inner_html(runtime, handle) {
        Ok(Some(value)) => value,
        Ok(None) => {
            rv.set_undefined();
            return;
        }
        Err(_) => {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The node cannot be serialized as well-formed XML.",
            );
            return;
        }
    };
    let Some(value) = v8_string_from_utf16_units(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn node_outer_html_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        crate::webidl::throw_type_error(scope, "outerHTML getter called on incompatible receiver.");
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_element)
    {
        crate::webidl::throw_type_error(scope, "outerHTML getter called on incompatible receiver.");
        rv.set_undefined();
        return;
    }
    let value = if runtime
        .dom_host()
        .node_document_is_html_document(handle)
        .unwrap_or(true)
    {
        let scripting_enabled_for_node = |node| runtime.node_document_scripting_enabled(node);
        runtime
            .dom_host()
            .outer_html_utf16_with_shadow_roots(
                handle,
                &scripting_enabled_for_node,
                crate::dom::native::ShadowRootInclusion::None,
                None,
                Some(&|node| runtime.should_serialize_element_registry_attribute(node)),
            )
            .unwrap_or_default()
    } else {
        match crate::xml_serializer::serialize_native_handle_well_formed(
            runtime.dom_host(),
            handle,
            Some(runtime),
        ) {
            Ok(value) => value,
            Err(_) => {
                throw_dom_exception(
                    scope,
                    "InvalidStateError",
                    11,
                    "The node cannot be serialized as well-formed XML.",
                );
                return;
            }
        }
    };
    let Some(value) = v8_string_from_utf16_units(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn node_outer_html_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        crate::webidl::throw_type_error(scope, "outerHTML setter called on incompatible receiver.");
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_element)
    {
        crate::webidl::throw_type_error(scope, "outerHTML setter called on incompatible receiver.");
        return;
    }
    let value = args.get(0);
    let Some(html) =
        trusted_html_sink_dom_string(scope, runtime_ptr, value, TrustedHtmlSink::ElementOuterHtml)
    else {
        return;
    };
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::parent_node)
        .and_then(|parent| runtime.dom_host().node(parent))
        .is_some_and(Node::is_document)
    {
        throw_dom_exception(
            scope,
            "NoModificationAllowedError",
            7,
            "Cannot set outerHTML when the parent is a document.",
        );
        return;
    }
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        if let Err(error) = runtime.set_outer_html(scope, runtime_ptr, handle, &html) {
            throw_dom_exception(scope, "SyntaxError", 12, &error.to_string());
        }
    });
}

pub(in crate::native_bridge) fn node_inner_html_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        crate::webidl::throw_type_error(scope, "innerHTML setter called on incompatible receiver.");
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !is_element_or_shadow_root_receiver(runtime, handle) {
        crate::webidl::throw_type_error(scope, "innerHTML setter called on incompatible receiver.");
        return;
    }
    let value = args.get(0);
    let sink = if runtime.dom_host().is_shadow_root(handle) {
        TrustedHtmlSink::ShadowRootInnerHtml
    } else {
        TrustedHtmlSink::ElementInnerHtml
    };
    let Some(html) = trusted_html_sink_dom_string(scope, runtime_ptr, value, sink) else {
        return;
    };
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        if let Err(error) = runtime.set_inner_html(scope, runtime_ptr, handle, &html) {
            throw_dom_exception(scope, "SyntaxError", 12, &error.to_string());
        }
    });
}

pub(super) enum HtmlInsertionPosition {
    Set,
    Append,
    Prepend,
    Before,
    After,
    Replace,
}

impl HtmlInsertionPosition {
    fn unsafe_sink(&self, shadow_root: bool) -> (&'static str, &'static str) {
        match (self, shadow_root) {
            (Self::Set, true) => ("ShadowRoot setHTMLUnsafe", "setHTMLUnsafe"),
            (Self::Set, false) => ("Element setHTMLUnsafe", "setHTMLUnsafe"),
            (Self::Append, true) => ("ShadowRoot appendHTMLUnsafe", "appendHTMLUnsafe"),
            (Self::Append, false) => ("Element appendHTMLUnsafe", "appendHTMLUnsafe"),
            (Self::Prepend, true) => ("ShadowRoot prependHTMLUnsafe", "prependHTMLUnsafe"),
            (Self::Prepend, false) => ("Element prependHTMLUnsafe", "prependHTMLUnsafe"),
            (Self::Before, _) => ("Node beforeHTMLUnsafe", "beforeHTMLUnsafe"),
            (Self::After, _) => ("Node afterHTMLUnsafe", "afterHTMLUnsafe"),
            (Self::Replace, _) => ("Node replaceWithHTMLUnsafe", "replaceWithHTMLUnsafe"),
        }
    }

    fn target_or_throw(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host: &DomHost,
        handle: DomHandle,
    ) -> Option<HtmlInsertionTarget> {
        match self.target(host, handle) {
            Ok(target) => target,
            Err(()) => {
                throw_dom_exception(
                    scope,
                    "HierarchyRequestError",
                    3,
                    "The target cannot accept HTML insertion.",
                );
                None
            }
        }
    }

    pub(super) fn target(
        self,
        host: &DomHost,
        handle: DomHandle,
    ) -> Result<Option<HtmlInsertionTarget>, ()> {
        if matches!(self, Self::Set | Self::Append | Self::Prepend) {
            let mut target = HtmlInsertionTarget::for_children(host, handle);
            if !matches!(self, Self::Set)
                && host
                    .node(target.parent)
                    .is_some_and(|node| node.is_html_element_named("html"))
            {
                return Err(());
            }
            target.action = match self {
                Self::Set => HtmlInsertionAction::ReplaceAll,
                Self::Prepend => HtmlInsertionAction::InsertBefore(host.first_child(target.parent)),
                _ => HtmlInsertionAction::InsertBefore(None),
            };
            return Ok(Some(target));
        }
        let Some(parent) = host.parent_node(handle) else {
            return Ok(None);
        };
        let node = host.node(parent).ok_or(())?;
        let context = if host.is_shadow_root(parent)
            || node.is_element()
                && !node.is_html_element_named("template")
                && !node.is_html_element_named("html")
        {
            parent
        } else {
            node.as_document_fragment()
                .and_then(|fragment| fragment.host())
                .ok_or(())?
        };
        let action = match self {
            Self::Before => HtmlInsertionAction::InsertBefore(Some(handle)),
            Self::After => HtmlInsertionAction::InsertBefore(host.next_sibling(handle)),
            _ => HtmlInsertionAction::Replace(handle),
        };
        Ok(Some(HtmlInsertionTarget {
            parent,
            context,
            action,
        }))
    }
}

fn insert_safe_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    position: HtmlInsertionPosition,
) {
    let Some(parsed) = webidl::parse_args::<SafeHtmlArgs>(scope, &args) else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let host = unsafe { &*runtime_ptr }.dom_host();
    let Some(target) = position.target_or_throw(scope, host, handle) else {
        return;
    };
    let context = host
        .shadow_root_host(target.context)
        .unwrap_or(target.context);
    if host.node(context).is_some_and(|node| {
        matches!(
            (node.namespace(), node.local_name()),
            (
                Some("http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"),
                Some("script")
            )
        )
    }) {
        return;
    }
    let Some(sanitizer) = parsed.options.prepare(scope) else {
        return;
    };
    let html = String::from_utf16_lossy(&parsed.html);
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let _ =
            runtime.insert_parsed_html(scope, runtime_ptr, target, &html, Some(sanitizer), false);
    });
}

fn insert_unsafe_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    position: HtmlInsertionPosition,
) {
    let Some(parsed) = webidl::parse_args::<UnsafeHtmlFragmentArgs>(scope, &args) else {
        return;
    };
    let receiver = args.this();
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let (sink, api_name) = position.unsafe_sink(runtime.dom_host().is_shadow_root(handle));
    let context = receiver
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let global = context.global(scope);
    let requirements = runtime.trusted_types_for_script_requirements_for_global(scope, global);
    let Some(parsed) = parsed.prepare(scope, global, requirements, sink, api_name) else {
        return;
    };

    // A default policy may move the receiver before the insertion target is resolved.
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return;
    };
    let host = unsafe { &*runtime_ptr }.dom_host();
    let Some(target) = position.target_or_throw(scope, host, handle) else {
        return;
    };
    let Some((html, sanitizer, run_scripts)) = parsed.into_parser_input(scope) else {
        return;
    };
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let _ =
            runtime.insert_parsed_html(scope, runtime_ptr, target, &html, sanitizer, run_scripts);
    });
}

macro_rules! html_insertion_callback {
    ($name:ident, $insert:ident, $position:ident) => {
        pub(in crate::native_bridge) fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            $insert(scope, args, HtmlInsertionPosition::$position);
        }
    };
}

html_insertion_callback!(node_set_html_callback, insert_safe_html, Set);
html_insertion_callback!(node_append_html_callback, insert_safe_html, Append);
html_insertion_callback!(node_prepend_html_callback, insert_safe_html, Prepend);
html_insertion_callback!(node_before_html_callback, insert_safe_html, Before);
html_insertion_callback!(node_after_html_callback, insert_safe_html, After);
html_insertion_callback!(node_replace_with_html_callback, insert_safe_html, Replace);
html_insertion_callback!(node_set_html_unsafe_callback, insert_unsafe_html, Set);
html_insertion_callback!(node_append_html_unsafe_callback, insert_unsafe_html, Append);
html_insertion_callback!(
    node_prepend_html_unsafe_callback,
    insert_unsafe_html,
    Prepend
);
html_insertion_callback!(node_before_html_unsafe_callback, insert_unsafe_html, Before);
html_insertion_callback!(node_after_html_unsafe_callback, insert_unsafe_html, After);
html_insertion_callback!(
    node_replace_with_html_unsafe_callback,
    insert_unsafe_html,
    Replace
);

pub(in crate::native_bridge) fn node_get_html_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        crate::webidl::throw_type_error(
            scope,
            "Failed to execute 'getHTML' on 'Element': Illegal invocation.",
        );
        rv.set_undefined();
        return;
    };
    if !is_element_or_shadow_root_receiver(unsafe { &*runtime_ptr }, handle) {
        crate::webidl::throw_type_error(
            scope,
            "Failed to execute 'getHTML' on 'Element': Illegal invocation.",
        );
        rv.set_undefined();
        return;
    }
    // Dictionary getters and sequence iterators may mutate the DOM. Borrow
    // native state only after their conversion has completed.
    let Some(parsed) = webidl::parse_args::<GetHtmlArgs>(scope, &args) else {
        return;
    };
    let GetHtmlOptions {
        serializable_shadow_roots,
        shadow_roots,
    } = parsed.options;
    let mut explicit_shadow_roots = Vec::with_capacity(shadow_roots.len());
    for object in shadow_roots {
        let Ok((candidate_runtime_ptr, shadow_root)) =
            node_runtime_and_handle_from_object_or_detached(scope, object)
        else {
            continue;
        };
        if candidate_runtime_ptr == runtime_ptr
            && unsafe { &*runtime_ptr }
                .dom_host()
                .is_shadow_root(shadow_root)
        {
            explicit_shadow_roots.push(shadow_root);
        }
    }
    let runtime = unsafe { &*runtime_ptr };
    let should_serialize_registry_attribute = runtime.shadow_root_registry_attribute_policy();
    let scripting_enabled_for_node = |node| runtime.node_document_scripting_enabled(node);
    let Some(html) = runtime.dom_host().get_html_utf16(
        handle,
        &scripting_enabled_for_node,
        serializable_shadow_roots,
        &explicit_shadow_roots,
        Some(&should_serialize_registry_attribute),
        Some(&|node| runtime.should_serialize_element_registry_attribute(node)),
    ) else {
        rv.set_undefined();
        return;
    };
    let Some(value) = v8_string_from_utf16_units(scope, &html) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn node_inner_text_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set_null();
        return;
    };
    let value = match node_inner_text(unsafe { &*runtime_ptr }, handle) {
        Ok(value) => value,
        Err(error) => {
            let Some(message) = v8_string(
                scope,
                &format!("Layout failed while reading innerText: {error}"),
            ) else {
                rv.set_undefined();
                return;
            };
            let exception = v8::Exception::error(scope, message);
            scope.throw_exception(exception);
            rv.set_undefined();
            return;
        }
    };
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

fn rendered_text_setter_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    member: &'static str,
) -> Option<Vec<u16>> {
    let options = crate::webidl::StringOptions {
        treat_null_as_empty_string: true,
    };
    match crate::webidl::convert_with_options::<crate::webidl::DomString16>(
        scope,
        value,
        crate::webidl::Context::member("HTMLElement", member),
        &options,
    ) {
        Ok(value) => Some(value.0),
        Err(error) => {
            crate::webidl::throw_error(scope, &error);
            None
        }
    }
}

fn append_rendered_text_node(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    fragment: DomHandle,
    value: &[u16],
) -> bool {
    let text = runtime.create_text_node_for_document(
        document,
        moli_dom::native::DomStringValue::from_utf16(value),
    );
    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(fragment, text)
}

fn append_rendered_break_node(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    fragment: DomHandle,
) -> bool {
    let line_break = runtime.create_element("br");
    if runtime.dom_host().owner_document_handle(line_break) != Some(document)
        && runtime
            .initialize_new_native_node_owner_document(document, line_break)
            .is_none()
    {
        return false;
    }
    runtime
        .dom_host_mut()
        .append_child_without_mutation_effects(fragment, line_break)
}

pub(in crate::native_bridge) fn rendered_text_fragment(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    value: &[u16],
) -> Option<DomHandle> {
    let fragment = runtime.create_document_fragment_for_document(document);
    let mut text_start = 0;
    let mut position = 0;
    while position < value.len() {
        let unit = value[position];
        if unit != u16::from(b'\r') && unit != u16::from(b'\n') {
            position += 1;
            continue;
        }
        if text_start < position
            && !append_rendered_text_node(runtime, document, fragment, &value[text_start..position])
        {
            return None;
        }
        if !append_rendered_break_node(runtime, document, fragment) {
            return None;
        }
        position += 1;
        if unit == u16::from(b'\r') && value.get(position) == Some(&u16::from(b'\n')) {
            position += 1;
        }
        text_start = position;
    }
    if text_start < value.len()
        && !append_rendered_text_node(runtime, document, fragment, &value[text_start..])
    {
        return None;
    }
    Some(fragment)
}

pub(in crate::native_bridge) fn set_inner_text_in_reaction_scope(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    value: &[u16],
) -> bool {
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
            return false;
        };
        let Some(fragment) = rendered_text_fragment(runtime, document, value) else {
            return false;
        };
        runtime.replace_all_children_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            handle,
            Some(fragment),
        )
    })
}

pub(in crate::native_bridge) fn node_inner_text_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let Some(value) = rendered_text_setter_value(scope, args.get(0), "innerText") else {
        return;
    };
    let _ = set_inner_text_in_reaction_scope(scope, runtime_ptr, handle, &value);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn title_text_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_element_getter_receiver(scope, args.this(), "HTMLTitleElement", "text", "title")
    else {
        rv.set_empty_string();
        return;
    };
    let value = node_direct_text_content(unsafe { &*runtime_ptr }, handle).unwrap_or_default();
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn title_text_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_element_setter_receiver(scope, args.this(), "HTMLTitleElement", "text", "title")
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = property_string_value(scope, args.get(0)) else {
        return;
    };
    if set_detached_text_replacement_value(scope, args.this(), &value).is_some() {
        rv.set_undefined();
        return;
    }
    let _ = set_text_content_in_reaction_scope(scope, runtime_ptr, handle, &value);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn node_outer_text_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    node_inner_text_getter_function(scope, args, rv);
}

fn is_text_node(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| node.node_type() == NodeType::Text)
}

fn merge_with_next_text_node(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let Some(next) = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::next_sibling)
        .filter(|next| is_text_node(runtime, *next))
    else {
        return;
    };
    let Some(parent) = runtime.dom_host().node(handle).and_then(Node::parent_node) else {
        return;
    };
    let Some(mut value) = runtime.character_data_utf16_units(handle) else {
        return;
    };
    let Some(next_value) = runtime.character_data_utf16_units(next) else {
        return;
    };
    let insertion_offset = value.len() as u32;
    let inserted_count = next_value.len() as u32;
    value.extend_from_slice(&next_value);
    let _ = runtime.set_character_data_utf16_units_for_edit(scope, runtime_ptr, handle, &value);
    context_bootstrap::live_ranges_character_data_edit(
        scope,
        handle,
        insertion_offset,
        0,
        inserted_count,
    );
    let _ =
        runtime.remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, next);
}

pub(in crate::native_bridge) fn node_outer_text_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let Some(value) = rendered_text_setter_value(scope, args.get(0), "outerText") else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(parent) = runtime.dom_host().node(handle).and_then(Node::parent_node) else {
        throw_dom_exception(
            scope,
            "NoModificationAllowedError",
            7,
            "Cannot set outerText on a detached element.",
        );
        return;
    };
    let previous = runtime.dom_host().node(handle).and_then(Node::prev_sibling);
    let next = runtime.dom_host().node(handle).and_then(Node::next_sibling);
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
            return;
        };
        let Some(fragment) = rendered_text_fragment(runtime, document, &value) else {
            return;
        };
        if runtime.dom_host().child_handles(fragment).next().is_none()
            && !append_rendered_text_node(runtime, document, fragment, &[])
        {
            return;
        }
        if !runtime.replace_child_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            parent,
            fragment,
            handle,
        ) {
            return;
        }
        if let Some(next) = next
            && let Some(previous_to_next) = runtime
                .dom_host()
                .node(next)
                .and_then(Node::prev_sibling)
                .filter(|previous| is_text_node(runtime, *previous))
        {
            merge_with_next_text_node(scope, runtime, runtime_ptr, previous_to_next);
        }
        if let Some(previous) = previous.filter(|previous| is_text_node(runtime, *previous)) {
            merge_with_next_text_node(scope, runtime, runtime_ptr, previous);
        }
    });
    rv.set_undefined();
}

#[cfg(test)]
mod tests {
    use super::{InnerTextTransform, InnerTextWhiteSpace, InnerTextWriter, Language};

    #[test]
    fn inner_text_writer_collapses_segments_without_treating_private_use_text_as_a_break() {
        let mut writer = InnerTextWriter::default();
        writer.push_styled_text(
            " \talpha ",
            InnerTextTransform::None,
            Language::UNKNOWN,
            InnerTextWhiteSpace::Collapse,
        );
        writer.push_styled_text(
            " betaß\n",
            InnerTextTransform::Uppercase,
            Language::UNKNOWN,
            InnerTextWhiteSpace::Collapse,
        );
        writer.push_break();
        writer.push_styled_text(
            "  \r\n",
            InnerTextTransform::None,
            Language::UNKNOWN,
            InnerTextWhiteSpace::Collapse,
        );
        writer.push_break();
        writer.push_styled_text(
            " \u{E000} end ",
            InnerTextTransform::None,
            Language::UNKNOWN,
            InnerTextWhiteSpace::Collapse,
        );

        assert_eq!(writer.finish(), "alpha BETASS\n\n\u{E000} end");
    }

    #[test]
    fn inner_text_writer_capitalizes_words_while_collapsing_ascii_whitespace() {
        let mut writer = InnerTextWriter::default();
        writer.push_styled_text(
            " hello\tworld\nnext ",
            InnerTextTransform::Capitalize,
            Language::UNKNOWN,
            InnerTextWhiteSpace::Collapse,
        );

        assert_eq!(writer.finish(), "Hello World Next");
    }

    #[test]
    fn inner_text_writer_merges_required_breaks_and_discards_edge_breaks() {
        let mut writer = InnerTextWriter::default();
        writer.push_required_line_breaks(2);
        writer.push_text("a", InnerTextWhiteSpace::Collapse);
        writer.push_required_line_breaks(1);
        writer.push_required_line_breaks(2);
        writer.push_text("b", InnerTextWhiteSpace::Collapse);
        writer.push_required_line_breaks(2);

        assert_eq!(writer.finish(), "a\n\nb");
    }

    #[test]
    fn inner_text_writer_preserves_authored_spaces_and_segment_breaks_by_mode() {
        let mut preserve = InnerTextWriter::default();
        preserve.push_text("  a \t b\r\n c  ", InnerTextWhiteSpace::Preserve);
        assert_eq!(preserve.finish(), "  a \t b\n c  ");

        let mut preserve_breaks = InnerTextWriter::default();
        preserve_breaks.push_text("  a \t b\r\n c  ", InnerTextWhiteSpace::PreserveBreaks);
        assert_eq!(preserve_breaks.finish(), "a b\nc");
    }
}
