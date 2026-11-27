use crate::context_bootstrap::selection::{selection_dispatch_change, selection_store};
use crate::document_runtime::DomHandle;
use crate::dom::native::DomHost;
use crate::native_bridge::SelectionBoundarySnapshot as Boundary;
use crate::util::node_wrapper_from_handle;

#[derive(Clone, Copy)]
pub(super) enum SelectionBookmark {
    Point(Boundary),
    Beside { child: DomHandle, after: bool },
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
        if let Self::Point(point) = self
            && point.container == node
            && point.offset as usize >= from
        {
            point.container = selected;
            point.offset -= from as u32;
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
    selection_dispatch_change(scope);
    Some(())
}
