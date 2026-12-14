use crate::context_bootstrap::selection::{selection_dispatch_change, selection_store};
use crate::document_runtime::DomHandle;
use crate::dom::native::DomHost;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::util::node_wrapper_from_handle;

use super::block_selection::node_edges;
use super::{move_editing_nodes, preserve_editing_style_overrides};

#[derive(Clone, Copy)]
pub(super) enum SelectionBookmark {
    Point(Boundary),
    Beside { child: DomHandle, after: bool },
}

pub(super) fn split_bookmarked_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    point: Boundary,
    end: bool,
    bookmarks: &mut [SelectionBookmark; 2],
) -> Option<Boundary> {
    let units = unsafe { &*runtime_ptr }.character_data_utf16_units(point.container)?;
    let offset = point.offset as usize;
    let trailing = unsafe { &mut *runtime_ptr }.split_text(
        scope,
        runtime_ptr,
        point.container,
        offset,
        &units,
    )?;
    if !end {
        for bookmark in bookmarks {
            bookmark.follow_split_text(point.container, offset, trailing);
        }
    }
    Some(node_edges(unsafe { &*runtime_ptr }.dom_host(), trailing)?.0)
}

pub(super) fn split_bookmarked_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    point: Boundary,
    bookmarks: &mut [SelectionBookmark; 2],
) -> Option<Boundary> {
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let (before, after) = node_edges(dom, point.container)?;
    if point.offset == 0 {
        return Some(before);
    }
    let children = dom
        .child_handles(point.container)
        .skip(point.offset as usize)
        .collect::<Vec<_>>();
    if children.is_empty() {
        return Some(after);
    }
    let next = dom.next_sibling(point.container);
    let runtime = unsafe { &mut *runtime_ptr };
    let trailing = runtime.clone_node(scope, runtime_ptr, point.container, false)?;
    runtime
        .dom_host_mut()
        .remove_attribute_ns(trailing, None, "id");
    runtime
        .insert_before_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            before.container,
            trailing,
            next,
        )
        .then_some(())?;
    move_children_preserving_ranges(
        scope,
        runtime_ptr,
        point.container,
        (trailing, None),
        &children,
        false,
    )?;
    for bookmark in bookmarks {
        bookmark.follow_split_element(point.container, trailing);
    }
    Some(after)
}

// Bookmarks restore the selection, but other live ranges can also point
// into the moved run. Include its outer edges when the source goes away.
pub(super) fn move_children_preserving_ranges(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source: DomHandle,
    (parent, before): (DomHandle, Option<DomHandle>),
    children: &[DomHandle],
    remove_source: bool,
) -> Option<()> {
    PageScriptHost::preserve_ranges_when_moving_editing_children(
        scope,
        runtime_ptr,
        source,
        (parent, before),
        children,
        remove_source,
        |scope| move_editing_nodes(scope, runtime_ptr, children.iter().copied(), parent, before),
    )
}

impl SelectionBookmark {
    pub(super) fn new(dom: &DomHost, point: Boundary, after: bool) -> Self {
        if let Some(index) = (point.offset as usize).checked_sub(usize::from(after))
            && let Some(child) = dom.child_handles(point.container).nth(index)
        {
            return Self::Beside { child, after };
        }
        let adjacent = if after {
            dom.first_child(point.container)
        } else {
            dom.child_handles(point.container).last()
        };
        if let Some(child) = adjacent {
            return Self::Beside {
                child,
                after: !after,
            };
        }
        Self::Point(point)
    }

    pub(super) fn follow_split_text(&mut self, node: DomHandle, from: usize, selected: DomHandle) {
        match self {
            Self::Point(point) if point.container == node && point.offset as usize >= from => {
                point.container = selected;
                point.offset -= from as u32;
            }
            Self::Beside { child, after: true } if *child == node => *child = selected,
            _ => {}
        }
    }

    pub(super) fn follow_split_element(&mut self, original: DomHandle, trailing: DomHandle) {
        if let Self::Beside { child, after: true } = self
            && *child == original
        {
            *child = trailing;
        }
    }

    pub(super) fn follow_removed_container(
        &mut self,
        dom: &DomHost,
        removed: DomHandle,
        destination: Boundary,
        count: u32,
        after: bool,
    ) {
        let (offset, after) = match *self {
            Self::Point(point) if point.container == removed => (point.offset, after),
            Self::Beside { child, after } if child == removed => {
                (if after { count } else { 0 }, after)
            }
            _ => return,
        };
        *self = Self::new(
            dom,
            Boundary {
                container: destination.container,
                offset: destination.offset + offset,
            },
            after,
        );
    }

    pub(super) fn follow_replaced_node(&mut self, original: DomHandle, replacement: DomHandle) {
        match self {
            Self::Point(point) if point.container == original => point.container = replacement,
            Self::Beside { child, .. } if *child == original => *child = replacement,
            _ => {}
        }
    }

    pub(super) fn resolve(&self, dom: &DomHost) -> Option<Boundary> {
        match *self {
            Self::Point(point) => Some(point),
            Self::Beside { child, after } => {
                let container = dom.parent_node(child)?;
                let index = dom.child_index(container, child)?;
                Some(Boundary {
                    container,
                    offset: index as u32 + u32::from(after),
                })
            }
        }
    }
}

pub(super) fn restore_editing_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dom: &DomHost,
    selection: v8::Local<'s, v8::Object>,
    range: v8::Local<'s, v8::Object>,
    bookmarks: &[SelectionBookmark; 2],
    backward: bool,
) -> Option<()> {
    let start = bookmarks[0].resolve(dom)?;
    let end = bookmarks[1].resolve(dom)?;
    let (anchor, focus, direction) = if start == end {
        (start, end, "none")
    } else if backward {
        (end, start, "backward")
    } else {
        (start, end, "forward")
    };
    let anchor_node = node_wrapper_from_handle(scope, anchor.container)?;
    let focus_node = node_wrapper_from_handle(scope, focus.container)?;
    preserve_editing_style_overrides(scope, anchor.container, |scope| {
        selection_store(
            scope,
            selection,
            range,
            anchor_node,
            anchor.offset,
            focus_node,
            focus.offset,
            direction,
        );
    });
    selection_dispatch_change(scope);
    Some(())
}
