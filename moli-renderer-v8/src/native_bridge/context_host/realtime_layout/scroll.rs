//! Realtime scroll positions are live inputs to screen layout. A successful
//! publication can narrow their range without a script or input command.
use super::{DomHandle, PageScriptHost};
use moli_layout::LayoutPoint;

// A temporarily missing scroll box keeps its requested offset for layout.
// Only an active scroll box exposes that offset to CSSOM or accepts writes.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ScrollPosition {
    offset: (f64, f64),
    active: bool,
}

impl PageScriptHost {
    // The viewport belongs to the Document. document.open() replaces the
    // documentElement while keeping the Window and queued scroll events.
    fn scroll_position_key(&self, node: DomHandle) -> DomHandle {
        let host = self.dom_host();
        host.parent_node(node)
            .filter(|&parent| host.node(parent).is_some_and(|node| node.is_document()))
            .unwrap_or(node)
    }

    pub(crate) fn scroll_position(&self, node: DomHandle) -> (f64, f64) {
        if let Some(state) = &self.realtime_layout_state {
            return state
                .scroll_positions
                .borrow()
                .get(&self.scroll_position_key(node))
                .map(|position| position.offset)
                .unwrap_or_default();
        }
        self.dom_host()
            .node(node)
            .and_then(|node| node.as_element())
            .map_or((0., 0.), |element| {
                (element.scroll_left(), element.scroll_top())
            })
    }

    // CSSOM must observe a range change even when no other geometry getter
    // ran first. Zero is always in range. Input dispatch and layout itself
    // sample scroll_position directly, without forcing a layout here.
    pub(crate) fn observable_scroll_position(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        node: DomHandle,
    ) -> (f64, f64) {
        let Some(state) = &self.realtime_layout_state else {
            return self.scroll_position(node);
        };
        let key = self.scroll_position_key(node);
        let Some(mut position) = state.scroll_positions.borrow().get(&key).copied() else {
            return (0., 0.);
        };
        if self.layout_policy().is_realtime()
            && let Some(document) = self.layout_document_for_source(node)
            && (document != self.document_handle() || !self.realtime_main_layout_is_current())
        {
            if let Err(error) = self.ensure_observable_document_layout(document) {
                crate::native_bridge::element::throw_scroll_layout_error(
                    scope,
                    "scroll position read",
                    error,
                );
                return (0., 0.);
            }
            let Some(current) = state.scroll_positions.borrow().get(&key).copied() else {
                return (0., 0.);
            };
            position = current;
        }
        if position.active {
            return position.offset;
        }
        // A scroll getter can be the first query inside a foreignObject
        // since the outer document was published. Resolve its CSS tree
        // before deciding that the scroll box is still absent.
        if let Some(document) = self.layout_document_for_source(node)
            && let Err(error) = self.prepare_svg_query_geometry(
                document,
                &[moli_layout::LayoutQuery::ElementMetrics { source: node }],
                None,
            )
        {
            crate::native_bridge::element::throw_scroll_layout_error(
                scope,
                "scroll position read",
                error,
            );
            return (0., 0.);
        }
        state
            .scroll_positions
            .borrow()
            .get(&key)
            .filter(|position| position.active)
            .map_or((0., 0.), |position| position.offset)
    }

    pub(crate) fn layout_scroll_offset(&self, node: DomHandle) -> LayoutPoint {
        let (x, y) = self.scroll_position(node);
        LayoutPoint::new(x as f32, y as f32)
    }

    pub(crate) fn set_scroll_position(&mut self, node: DomHandle, x: f64, y: f64) -> bool {
        if let Some(state) = &self.realtime_layout_state {
            let node = self.scroll_position_key(node);
            let mut offsets = state.scroll_positions.borrow_mut();
            if offsets.get(&node).is_some_and(|p| !p.active) {
                return false;
            }
            if (x, y) == (0., 0.) {
                return offsets.remove(&node).is_some();
            }
            let position = ScrollPosition {
                offset: (x, y),
                active: true,
            };
            return offsets.insert(node, position) != Some(position);
        }
        self.dom_host_mut()
            .node_mut(node)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_scroll_left(x) | element.set_scroll_top(y))
    }

    // Only accepted screen geometry may commit a clamp. The published tree
    // already applies it, so queuing another projection would be redundant.
    pub(in crate::native_bridge::context_host) fn clamp_screen_scroll_positions(
        &self,
        document: DomHandle,
    ) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        if state.scroll_positions.borrow().is_empty() {
            return;
        }
        let mut changed = smallvec::SmallVec::<[_; 2]>::new();
        {
            let layout = self.document_layout_state.borrow();
            let Some(member) = layout.latest_layout.member(document) else {
                return;
            };
            let mut offsets = state.scroll_positions.borrow_mut();
            // The new projection cannot enumerate scrollers that disappeared.
            // Invalidate only saved element offsets owned by this document.
            let mut embedded = smallvec::SmallVec::<[_; 2]>::new();
            for (&key, position) in offsets.iter_mut() {
                if key == document || self.layout_document_for_source(key) != Some(document) {
                    continue;
                }
                position.active = false;
                // A foreignObject shares the Document but owns a separate
                // CSS tree outside the screen projection's scroll index.
                if member.tree.contains_embedded_svg_css_source(key)
                    && let Some(input) = member.tree.scroll_input_for_source(key)
                    && !input.is_viewport
                {
                    embedded.push(input);
                }
            }
            for input in member.tree.projected_scroll_inputs().chain(embedded) {
                let key = if input.is_viewport {
                    document
                } else {
                    input.source
                };
                let Some(position) = offsets.get_mut(&key) else {
                    continue;
                };
                // Keep in-range fractional values at native precision. Layout
                // reports both limits in CSS pixels, including negative RTL ranges.
                position.active = true;
                let clamped = input.clamp_offset(position.offset);
                if clamped != position.offset {
                    position.offset = clamped;
                    if clamped == (0., 0.) {
                        offsets.remove(&key);
                    }
                    changed.push((input.source, input.is_viewport));
                }
            }
        }
        if changed.is_empty() {
            return;
        }
        let Some(target) = self
            .owner_dispatch_scope_for_node(document)
            .and_then(|scope| self.current_window_document_task_target_for_dispatch_scope(scope))
        else {
            return;
        };
        for (node, viewport) in changed {
            if viewport {
                self.queue_document_scroll_events_for_target(target);
            } else {
                self.queue_element_scroll_events_for_target(target, node);
            }
        }
    }
}
