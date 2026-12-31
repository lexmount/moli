use crate::{
    icons::{Icon, glyph},
    palette::Palette,
};
use gpui::{Context, FontWeight, Window, div, prelude::*, px};

pub(crate) fn icon(
    id: impl Into<gpui::ElementId>,
    symbol: Icon,
    label: &'static str,
    enabled: bool,
    colors: Palette,
) -> gpui::Stateful<gpui::Div> {
    button(id, label, enabled, colors).child(glyph(
        symbol,
        if enabled { colors.text } else { colors.muted },
    ))
}

struct Tooltip(&'static str);

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window.appearance());
        div()
            .bg(colors.toolbar)
            .text_color(colors.text)
            .border_1()
            .border_color(colors.border)
            .rounded_md()
            .text_xs()
            .px_2()
            .py_1()
            .shadow_sm()
            .child(self.0)
    }
}

pub(crate) fn button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    enabled: bool,
    colors: Palette,
) -> gpui::Stateful<gpui::Div> {
    let button = div()
        .id(id)
        .size(px(32.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_color(if enabled { colors.text } else { colors.muted })
        .tooltip(move |_, cx| cx.new(|_| Tooltip(label)).into());
    if enabled {
        button
            .cursor_pointer()
            .hover_style(move |style| style.bg(colors.hover))
    } else {
        button.opacity(0.45)
    }
}

pub(crate) fn menu_row(
    id: &'static str,
    label: &'static str,
    colors: Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .rounded_md()
        .px_2()
        .py_2()
        .text_size(px(13.))
        .cursor_pointer()
        .hover_style(move |style| style.bg(colors.hover))
        .child(label)
}

pub(crate) fn tab_frame(colors: Palette, id: usize, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("tab", id))
        .debug_selector(|| format!("tab-{id}"))
        .h(px(34.))
        .max_w(px(208.))
        .min_w(px(108.))
        .w(px(160.))
        .flex_shrink_1()
        .flex()
        .gap_2()
        .items_center()
        .px_2()
        .rounded_t_md()
        .border_t_2()
        .border_color(if active { colors.accent } else { colors.frame })
        .bg(if active { colors.toolbar } else { colors.frame })
        .hover_style(move |style| style.bg(if active { colors.toolbar } else { colors.hover }))
}
pub(crate) fn toolbar_frame(colors: Palette) -> gpui::Div {
    div()
        .h(px(45.))
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .bg(colors.toolbar)
        .border_b_1()
        .border_color(colors.border)
        .flex_shrink_0()
}
pub(crate) fn address_frame(colors: Palette, focused: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id("address-field")
        .debug_selector(|| "address-field".into())
        .ml_1()
        .flex_1()
        .flex()
        .gap_1()
        .items_center()
        .h(px(32.))
        .min_w_0()
        .rounded_md()
        .border_1()
        .border_color(if focused {
            colors.accent
        } else {
            colors.border
        })
        .bg(colors.field)
        .pr_2()
}
pub(crate) fn new_tab_page(
    colors: Palette,
    on_start: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    div()
        .debug_selector(|| "new-tab-page".into())
        .absolute()
        .inset_0()
        .bg(colors.toolbar)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .child(
            div()
                .text_color(colors.accent)
                .font_weight(FontWeight::BOLD)
                .text_size(px(54.))
                .child("molio"),
        )
        .child(
            menu_row("start-browsing", "Search or enter an address", colors)
                .px_5()
                .mx_4()
                .bg(colors.field)
                .border_1()
                .border_color(colors.border)
                .on_click(on_start),
        )
}
