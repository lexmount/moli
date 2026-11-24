use moli_layout::LayoutPseudo;
use style::selector_parser::PseudoElement;
use style::values::{computed::UserSelect, specified::ui::CursorKind};

use super::{CurrentInputEvent, CurrentInputEventScope, HoverSample, Rc, ScriptVm};
use crate::document_runtime::DomHandle;
use crate::native_bridge::element::{
    InputSurfaceHit, StyleObservation, contenteditable_editing_host, is_text_control_user_editable,
};

impl ScriptVm {
    pub(crate) fn refresh_viewport_pointer(
        &self,
        (x, y): (f64, f64),
    ) -> anyhow::Result<(CursorKind, bool)> {
        let hit = self.mouse_input_surface_hit(x, y, "mousemove")?;
        let hover_changed = self
            ._context_host
            .borrow_mut()
            .set_hovered_element_for_input(hit.hover_source());
        Ok((self.cursor_for_viewport_hit(hit), hover_changed))
    }

    pub(crate) fn clear_viewport_hover(&self) -> Option<HoverSample> {
        let mut host = self._context_host.borrow_mut();
        let last = host.uncaptured_hover_sample().cloned();
        host.set_hover_sample(None);
        host.set_hovered_element_for_input(None);
        last
    }

    pub(crate) fn dispatch_viewport_leave(&mut self, sample: HoverSample) -> anyhow::Result<()> {
        let _current_input_event = CurrentInputEventScope::enter(
            Rc::clone(&self._context_host),
            CurrentInputEvent::mouse("mouseleave", -1, sample.modifiers),
        );
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            Self::dispatch_hover_boundaries(scope, runtime_ptr, &sample, None);
            Ok(())
        });
        self.finish_input_event_dispatch_turn(result)
    }

    fn cursor_for_viewport_hit(&self, hit: InputSurfaceHit) -> CursorKind {
        let Some(target) = hit.input.map(|input| input.handle) else {
            // Native scrollbars and the viewport outside the document use the arrow.
            return CursorKind::Default;
        };
        let host = self._context_host.borrow();
        let dom = host.dom_host();
        let (source, pseudo) = hit
            .painted_source
            .map_or((target, None), |source| (source.node, source.pseudo));
        let style_owner = if dom.element(source).is_some() {
            source
        } else {
            dom.flat_tree_parent(source).unwrap_or(target)
        };
        let mut styles = StyleObservation::new(&host);
        let read = styles.read(style_owner);
        let Some(style) = pseudo
            .and_then(|pseudo| {
                read.pseudo_computed_values(match pseudo {
                    LayoutPseudo::Marker => &PseudoElement::Marker,
                    LayoutPseudo::Before => &PseudoElement::Before,
                    LayoutPseudo::After => &PseudoElement::After,
                    LayoutPseudo::DetailsContent => &PseudoElement::DetailsContent,
                })
            })
            .or_else(|| read.computed_values())
        else {
            return CursorKind::Default;
        };
        let text_cursor = if style.writing_mode.is_vertical() {
            CursorKind::VerticalText
        } else {
            CursorKind::Text
        };
        match style.get_inherited_ui().cursor.keyword {
            CursorKind::Text => text_cursor,
            CursorKind::Auto
                if auto_cursor_uses_text(
                    hit,
                    style_owner,
                    style.get_ui().user_select,
                    &mut styles,
                ) =>
            {
                text_cursor
            }
            CursorKind::Auto => CursorKind::Default,
            keyword => keyword,
        }
    }
}

fn auto_cursor_uses_text(
    hit: InputSurfaceHit,
    style_owner: DomHandle,
    select: UserSelect,
    styles: &mut StyleObservation<'_>,
) -> bool {
    let host = styles.runtime();
    let dom = host.dom_host();
    let selectable_text = hit.painted_source.is_some_and(|source| {
        // Generated ::before and ::after text resolves user-select:auto to none.
        if !source.is_text
            || (select == UserSelect::Auto
                && matches!(
                    source.pseudo,
                    Some(LayoutPseudo::Before | LayoutPseudo::After)
                ))
        {
            return false;
        }
        let parent = if source.pseudo.is_some() {
            Some(style_owner)
        } else {
            dom.flat_tree_parent(style_owner)
        };
        styles.allows_text_selection(parent, select)
    });
    selectable_text
        || hit.input.is_some_and(|input| {
            is_text_control_user_editable(host, input.handle)
                || contenteditable_editing_host(host, input.handle).is_some()
        })
}
