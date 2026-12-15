use super::block_selection::is_table_row_container;
use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::move_editing_nodes;
use crate::context_bootstrap::selection::selection_range;
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::DomHost;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};

mod mutation;
mod selection;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditingListKind {
    Ordered,
    Unordered,
}

impl EditingListKind {
    fn opposite(self) -> Self {
        match self {
            Self::Ordered => Self::Unordered,
            Self::Unordered => Self::Ordered,
        }
    }

    pub(super) fn tag_name(self) -> &'static str {
        match self {
            Self::Ordered => "ol",
            Self::Unordered => "ul",
        }
    }

    pub(super) fn at(dom: &DomHost, node: DomHandle) -> Option<Self> {
        if dom.is_html_element_named(node, "ol") {
            Some(Self::Ordered)
        } else if dom.is_html_element_named(node, "ul") {
            Some(Self::Unordered)
        } else {
            None
        }
    }
}

pub(super) fn matching_following_list(
    runtime: &PageScriptHost,
    left: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let kind = EditingListKind::at(dom, left)?;
    let right = dom.next_sibling(left)?;
    (EditingListKind::at(dom, right) == Some(kind)
        && is_editable(runtime, left)
        && is_editable(runtime, right)
        && is_editable(runtime, dom.parent_node(left)?))
    .then_some(right)
}

pub(super) fn merge_adjacent_lists(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    lists: &[DomHandle],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        for &left in lists {
            while let Some(right) =
                matching_following_list(unsafe { &*runtime_ptr }, left, is_editable)
            {
                let dom = unsafe { &*runtime_ptr }.dom_host();
                let parent = dom.parent_node(right)?;
                let children = dom.child_handles(right).collect::<Vec<_>>();
                PageScriptHost::preserve_ranges_when_moving_editing_children(
                    scope,
                    runtime_ptr,
                    right,
                    (left, None),
                    &children,
                    true,
                    |scope| {
                        move_editing_nodes(scope, runtime_ptr, children.iter().copied(), left, None)
                    },
                )?;
                unsafe { &mut *runtime_ptr }
                    .remove_child_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        parent,
                        right,
                    )
                    .then_some(())?;
            }
        }
        Some(())
    })
}

#[derive(Default)]
pub(crate) struct EditingListState {
    ordered: bool,
    unordered: bool,
    plain: bool,
    unselected_ordered: bool,
    unselected_unordered: bool,
}

impl EditingListState {
    fn record(&mut self, kind: Option<EditingListKind>) {
        match kind {
            Some(EditingListKind::Ordered) => self.ordered = true,
            Some(EditingListKind::Unordered) => self.unordered = true,
            None => self.plain = true,
        }
    }

    fn record_sublist(&mut self, kind: EditingListKind, selected: bool) {
        if selected {
            self.record(Some(kind));
        } else {
            match kind {
                EditingListKind::Ordered => self.unselected_ordered = true,
                EditingListKind::Unordered => self.unselected_unordered = true,
            }
        }
    }

    fn contains(&self, kind: EditingListKind) -> bool {
        match kind {
            EditingListKind::Ordered => self.ordered,
            EditingListKind::Unordered => self.unordered,
        }
    }

    pub(crate) fn is_active(&self, kind: EditingListKind) -> bool {
        let unselected_opposite = match kind {
            EditingListKind::Ordered => self.unselected_unordered,
            EditingListKind::Unordered => self.unselected_ordered,
        };
        self.contains(kind) && !self.is_indeterminate(kind) && !unselected_opposite
    }

    pub(crate) fn is_indeterminate(&self, kind: EditingListKind) -> bool {
        self.contains(kind) && (self.plain || (self.ordered && self.unordered))
    }
}

pub(crate) fn editable_selection_list_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<EditingListState> {
    let points = selection::list_selection(runtime, document, host, &is_editable)?;
    // A range expressed as table row or section boundaries selects cells.
    // Lists inside those cells are editable independently of the query state.
    if points.iter().any(|point| {
        runtime
            .dom_host()
            .node(point.container)
            .is_some_and(is_table_row_container)
    }) {
        return Some(EditingListState::default());
    }
    let nodes = selection::selected_list_nodes(runtime, host, points, &is_editable)?;
    Some(selection::list_state(
        runtime,
        host,
        points,
        &nodes,
        &is_editable,
    ))
}

pub(crate) fn toggle_editable_selection_list(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    kind: EditingListKind,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let [start, end] = selection::list_selection(runtime, document, host, &is_editable)?;
    let collapsed = start == end;
    let mut nodes = selection::selected_list_nodes(runtime, host, [start, end], &is_editable)?;
    let state = selection::list_state(runtime, host, [start, end], &nodes, &is_editable);
    let backward = runtime.document_selection_is_backward(document);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let mut bookmarks = [
        SelectionBookmark::new(dom, start, false),
        SelectionBookmark::new(dom, end, true),
    ];
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut edit = mutation::ListEdit::new(
            scope,
            runtime_ptr,
            document,
            host,
            kind,
            &is_editable,
            &mut bookmarks,
        );
        // The caret owns an empty line inside a div. Use the same paths
        // as an empty editor or a line containing just its placeholder.
        if collapsed && state.plain && edit.keep_empty_container(start.container) {
            nodes = dom.child_handles(start.container).collect();
        }
        if nodes.is_empty() {
            if !collapsed {
                return Some(false);
            }
            let item = edit.insert_empty_item(start)?;
            let dom = unsafe { &*runtime_ptr }.dom_host();
            bookmarks[0] = SelectionBookmark::new(
                dom,
                Boundary {
                    container: item,
                    offset: 0,
                },
                false,
            );
        } else if !edit.apply(nodes, [start, end], state.is_active(kind))? {
            return Some(false);
        }
        if collapsed {
            bookmarks[1] = bookmarks[0];
        }
        restore_editing_selection(
            scope,
            unsafe { &*runtime_ptr }.dom_host(),
            selection,
            range,
            &bookmarks,
            backward,
        )?;
        Some(true)
    })
}
