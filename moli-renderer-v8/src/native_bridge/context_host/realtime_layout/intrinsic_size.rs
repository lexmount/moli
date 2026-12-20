//! CSS Sizing 4, last remembered sizes. Track elements across box tree rebuilds.
use super::{DomHandle, PageScriptHost};
use moli_layout::{LayoutDisplay, ResolvedLayoutStyle};
use style::{
    computed_values::content_visibility::T as ContentVisibility,
    values::computed::ContainIntrinsicSize,
};

pub(super) struct IntrinsicSize {
    pub(super) document: DomHandle,
    horizontal: bool,
    skipping: bool,
    // Both arrays are in logical order, including across writing-mode changes.
    auto: [bool; 2],
    remembered: [Option<f32>; 2],
}

impl PageScriptHost {
    pub(crate) fn apply_remembered_intrinsic_size(
        &self,
        document: DomHandle,
        node: DomHandle,
        style: &mut ResolvedLayoutStyle,
    ) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        let Some(values) = style.stylo_computed_values() else {
            return;
        };
        let mut auto = [
            values.clone_contain_intrinsic_width(),
            values.clone_contain_intrinsic_height(),
        ]
        .map(|size| {
            matches!(
                size,
                ContainIntrinsicSize::AutoNone | ContainIntrinsicSize::AutoLength(_)
            )
        });
        let mut sizes = state.intrinsic_sizes.borrow_mut();
        if auto == [false; 2] {
            sizes.remove(&node);
            return;
        }
        let horizontal = values.writing_mode.is_horizontal();
        if !horizontal {
            auto.reverse();
        }
        let skipping = values.clone_content_visibility() == ContentVisibility::Hidden;
        let entry = sizes.entry(node).or_insert(IntrinsicSize {
            document,
            horizontal,
            skipping,
            auto,
            remembered: [None; 2],
        });
        entry.document = document;
        entry.auto = auto;
        entry.horizontal = horizontal;
        entry.skipping = skipping;
        for (size, enabled) in entry.remembered.iter_mut().zip(auto) {
            if !enabled {
                *size = None;
            }
        }
        if skipping && entry.remembered != [None; 2] {
            let mut size = entry.remembered;
            if !horizontal {
                size.reverse();
            }
            style.set_remembered_intrinsic_size(size);
        }
    }

    // Sample at the ResizeObserver phase even if no script observer is installed.
    // A synchronous offsetHeight read alone must never update this state.
    pub(in crate::native_bridge::context_host) fn remember_intrinsic_sizes(&self) {
        let Some(state) = &self.realtime_layout_state else {
            return;
        };
        state.intrinsic_sizes.borrow_mut().retain(|&node, entry| {
            if !self.dom_host().is_connected(node)
                || self.dom_host().owner_document_handle(node) != Some(entry.document)
            {
                return false;
            }
            if entry.skipping {
                return true;
            }
            self.with_latest_layout_tree_for_document(entry.document, |tree| {
                let Some((_, principal)) = tree.principal_box_for_source(node) else {
                    return;
                };
                if principal.display == LayoutDisplay::Inline {
                    return;
                }
                let content = principal.geometry.content_box;
                let mut size = [content.width, content.height];
                if !entry.horizontal {
                    size.reverse();
                }
                for ((remembered, auto), length) in
                    entry.remembered.iter_mut().zip(entry.auto).zip(size)
                {
                    *remembered = auto.then_some(length);
                }
            });
            true
        });
    }
}
