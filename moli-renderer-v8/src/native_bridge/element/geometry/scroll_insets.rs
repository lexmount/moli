//! `scroll-margin` of a target and `scroll-padding` of a scroller.

use moli_layout::LayoutSize;
use style::{
    properties::ComputedValues,
    servo_arc::Arc,
    values::{
        computed::{Length, NonNegativeLengthPercentageOrAuto},
        generics::length::GenericLengthPercentageOrAuto,
    },
};

use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::ComputedStyleRead},
};

/// Distances from the edges of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ScrollInsets {
    pub(super) top: f64,
    pub(super) right: f64,
    pub(super) bottom: f64,
    pub(super) left: f64,
}

impl ScrollInsets {
    /// Computed lengths include the CSS `zoom`. The metrics of a scroller do not.
    pub(super) fn without_zoom(self, zoom: f64) -> Self {
        Self {
            top: self.top / zoom,
            right: self.right / zoom,
            bottom: self.bottom / zoom,
            left: self.left / zoom,
        }
    }
}

pub(super) fn effective_zoom(runtime: &PageScriptHost, element: DomHandle) -> f64 {
    element_style(runtime, element).map_or(1.0, |style| style.effective_zoom.value().into())
}

/// How much room the target wants around it when it is scrolled into view, in
/// zoomed pixels. A text has the style of its parent.
pub(super) fn scroll_margin(runtime: &PageScriptHost, target: DomHandle) -> ScrollInsets {
    let host = runtime.dom_host();
    let styled = if host.element(target).is_some() {
        Some(target)
    } else {
        host.flat_tree_parent(target)
    };
    let Some(style) = styled.and_then(|element| element_style(runtime, element)) else {
        return ScrollInsets::default();
    };

    ScrollInsets {
        top: style.clone_scroll_margin_top().px().into(),
        right: style.clone_scroll_margin_right().px().into(),
        bottom: style.clone_scroll_margin_bottom().px().into(),
        left: style.clone_scroll_margin_left().px().into(),
    }
}

/// The part of the scrollport that the page keeps free, for example below a
/// fixed header. The viewport takes it from the root element. `zoom` is what the
/// computed lengths include, but `scrollport_size` and the result do not.
pub(super) fn scroll_padding(
    runtime: &PageScriptHost,
    scroller: DomHandle,
    scrollport_size: LayoutSize,
    zoom: f64,
) -> ScrollInsets {
    let Some(style) = element_style(runtime, scroller) else {
        return ScrollInsets::default();
    };

    let zoomed_width = f64::from(scrollport_size.width) * zoom;
    let zoomed_height = f64::from(scrollport_size.height) * zoom;
    let padding = ScrollInsets {
        top: used_padding(&style.clone_scroll_padding_top(), zoomed_height),
        right: used_padding(&style.clone_scroll_padding_right(), zoomed_width),
        bottom: used_padding(&style.clone_scroll_padding_bottom(), zoomed_height),
        left: used_padding(&style.clone_scroll_padding_left(), zoomed_width),
    };

    padding.without_zoom(zoom)
}

fn element_style(runtime: &PageScriptHost, node: DomHandle) -> Option<Arc<ComputedValues>> {
    runtime.dom_host().element(node)?;
    ComputedStyleRead::new(runtime, node).computed_values()
}

fn used_padding(padding: &NonNegativeLengthPercentageOrAuto, scrollport_extent: f64) -> f64 {
    match padding {
        GenericLengthPercentageOrAuto::LengthPercentage(padding) => {
            let basis = Length::new(scrollport_extent as f32);
            padding.0.resolve(basis).px().into()
        }
        GenericLengthPercentageOrAuto::Auto => 0.0,
    }
}
