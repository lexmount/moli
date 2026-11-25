use super::block_selection::{
    block_bounds, is_table_row_container, ordered_selection, selection_overlap, visible_content,
};
use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::lift_editing_boundary;
use crate::context_bootstrap::selection::selection_range;
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::Node;
use crate::native_bridge::element::StyleObservation;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::ComputedDisplayKind;
use style::properties::generated::longhands::direction::computed_value::T as Direction;
use style::values::specified::TextAlignKeyword;

mod mutation;
use mutation::AlignmentEdit;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EditingAlignment {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

impl EditingAlignment {
    pub(crate) const fn css_value(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "justify",
        }
    }
}

#[derive(Default)]
pub(crate) struct EditingAlignmentState {
    first: Option<EditingAlignment>,
    alignments: [bool; 4],
}

impl EditingAlignmentState {
    pub(crate) fn value(&self) -> EditingAlignment {
        self.first.unwrap_or_default()
    }

    pub(crate) fn is_active(&self, alignment: EditingAlignment) -> bool {
        self.first == Some(alignment) && !self.is_indeterminate(alignment)
    }

    pub(crate) fn is_indeterminate(&self, alignment: EditingAlignment) -> bool {
        self.alignments[alignment as usize]
            && self
                .alignments
                .iter()
                .enumerate()
                .any(|(index, present)| index != alignment as usize && *present)
    }

    fn record(&mut self, alignment: EditingAlignment) {
        self.first.get_or_insert(alignment);
        self.alignments[alignment as usize] = true;
    }
}

pub(crate) fn editable_selection_alignment_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<EditingAlignmentState> {
    let bounds = alignment_bounds(runtime, host, ordered_selection(runtime, document)?)?;
    let dom = runtime.dom_host();
    let mut state = EditingAlignmentState::default();
    let mut styles = StyleObservation::new(runtime);
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        let Some(cuts) = selection_overlap(dom, handle, bounds)? else {
            continue;
        };
        if !is_editable(runtime, handle) || !visible_content(runtime, handle, dom.node(handle)?) {
            continue;
        }
        if dom.first_child(handle).is_some() {
            pending.extend(dom.child_handles_reversed(handle));
        } else if cuts.iter().all(Option::is_none) {
            state.record(alignment_at(&mut styles, handle));
        }
    }
    Some(state)
}

pub(crate) fn align_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    alignment: EditingAlignment,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let [start, end] = ordered_selection(runtime, document)?;
    let bounds = alignment_bounds(runtime, host, [start, end])?;
    let backward = runtime.document_selection_is_backward(document);
    let dom = runtime.dom_host();
    let start_bookmark = SelectionBookmark::new(dom, start, false);
    let mut bookmarks = [
        start_bookmark,
        if start == end {
            start_bookmark
        } else {
            SelectionBookmark::new(dom, end, true)
        },
    ];
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut edit = AlignmentEdit::new(scope, runtime_ptr, document, &mut bookmarks);
        if edit.apply(host, bounds, alignment, &is_editable)? {
            restore_editing_selection(
                scope,
                unsafe { &*runtime_ptr }.dom_host(),
                selection,
                range,
                &bookmarks,
                backward,
            )?;
        }
        Some(())
    })
}

fn alignment_bounds(
    runtime: &PageScriptHost,
    host: DomHandle,
    selection: [Boundary; 2],
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let mut bounds = block_bounds(runtime, host, selection)?;
    for (point, (original, after)) in bounds
        .iter_mut()
        .zip(selection.into_iter().zip([false, true]))
    {
        // A range spanning an entire row group can cover the entire table.
        // A caret inside a cell remains limited to that cell.
        if dom
            .node(original.container)
            .is_some_and(is_table_row_container)
        {
            *point = lift_editing_boundary(dom, host, *point, after);
        }
    }
    Some(bounds)
}

fn alignment_at(styles: &mut StyleObservation<'_>, handle: DomHandle) -> EditingAlignment {
    let dom = styles.runtime().dom_host();
    for node in std::iter::successors(Some(handle), |&node| dom.parent_node(node)) {
        if !dom.node(node).is_some_and(Node::is_element) {
            continue;
        }
        let read = styles.read(node);
        if read.rendered_style_facts().is_some_and(|style| {
            matches!(
                style.display,
                ComputedDisplayKind::Inline | ComputedDisplayKind::None
            )
        }) {
            continue;
        }
        if let Some(computed) = read.computed_values() {
            return match computed.clone_text_align() {
                TextAlignKeyword::Left | TextAlignKeyword::MozLeft => EditingAlignment::Left,
                TextAlignKeyword::Center | TextAlignKeyword::MozCenter => EditingAlignment::Center,
                TextAlignKeyword::Right | TextAlignKeyword::MozRight => EditingAlignment::Right,
                TextAlignKeyword::Justify => EditingAlignment::Justify,
                keyword @ (TextAlignKeyword::Start | TextAlignKeyword::End) => {
                    let rtl = computed.clone_direction() == Direction::Rtl;
                    if (keyword == TextAlignKeyword::Start) == rtl {
                        EditingAlignment::Right
                    } else {
                        EditingAlignment::Left
                    }
                }
            };
        }
    }
    EditingAlignment::default()
}
