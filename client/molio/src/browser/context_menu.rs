use gpui::{
    App, ClipboardItem, Context, KeyDownEvent, KeyUpEvent, Pixels, Point, ScrollHandle,
    SharedString, Window, anchored, div, prelude::*, px,
};
use moli_core::{
    RendererDocumentLifecycleIdentity, RendererViewportMenuResource,
    page::{RendererPendingDownloadActivation, RendererPopupDisposition},
};

use super::{BrowserWindow, Popup, Tab, TabCommand, TabId};
use crate::{
    address_target::search_url,
    devtools::Action,
    host::PageFormat,
    icons::{Icon, glyph},
    palette::Palette,
    surface::ContextMenuRequest,
    text_input::EditCommand,
};

#[derive(Clone, PartialEq)]
enum EditTarget {
    Page {
        document: RendererDocumentLifecycleIdentity,
        target: u32,
        revision: u64,
    },
    Address,
}

impl EditTarget {
    fn page(state: &crate::host::TabState) -> Option<Self> {
        let editor = state.editor.as_ref()?;
        Some(Self::Page {
            document: state.document?,
            target: editor.target,
            revision: editor.revision,
        })
    }
}

enum Command {
    History(i64),
    Reload(TabId),
    OpenBackground(url::Url, moli_core::page::RendererNavigationInitiator),
    Download(Box<RendererPendingDownloadActivation>),
    SavePage(RendererDocumentLifecycleIdentity, PageFormat),
    CopyAddress(String),
    CopySelection(moli_core::RendererViewportCopyTarget),
    Search(String),
    Edit(EditTarget, EditCommand),
    Inspect(u32),
    NewTab,
    Duplicate(url::Url),
    Close(TabId),
    Reopen,
}

struct Item {
    label: SharedString,
    command: Option<Command>,
    shortcut: Option<String>,
    icon: Option<Icon>,
    divider: bool,
}

pub(super) struct ContextMenu {
    tab: TabId,
    position: Point<Pixels>,
    items: Vec<Item>,
    selected: Option<usize>,
    scroll: ScrollHandle,
}

fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

impl ContextMenu {
    fn new(tab: TabId, position: Point<Pixels>) -> Self {
        Self {
            tab,
            position,
            items: Vec::new(),
            selected: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn item(
        &mut self,
        label: impl Into<SharedString>,
        command: impl Into<Option<Command>>,
    ) -> &mut Item {
        self.items.push(Item {
            label: label.into(),
            command: command.into(),
            shortcut: None,
            icon: None,
            divider: false,
        });
        self.items.last_mut().unwrap()
    }

    fn separate(&mut self) {
        if let Some(item) = self.items.last_mut() {
            item.divider = true;
        }
    }

    fn edit_items(&mut self, target: EditTarget, can_copy: bool, cx: &App) {
        let can_paste = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| !text.is_empty());
        for (label, key, edit, enabled) in [
            ("Cut", "X", EditCommand::Cut, can_copy),
            ("Copy", "C", EditCommand::Copy, can_copy),
            ("Paste", "V", EditCommand::Paste, can_paste),
            ("Select all", "A", EditCommand::SelectAll, true),
        ] {
            self.item(label, enabled.then(|| Command::Edit(target.clone(), edit)))
                .shortcut = Some(shortcut(key));
        }
    }

    fn resource(
        &mut self,
        resource: &RendererViewportMenuResource,
        image: bool,
        allows_downloads: bool,
    ) {
        let url = &resource.url;
        // A page-supplied address must not acquire address-bar privileges.
        let can_open = match url.scheme() {
            "http" | "https" => true,
            "file" => resource
                .initiator
                .as_ref()
                .is_some_and(|source| source.allows_local_file_navigation()),
            _ => false,
        };
        self.separate();
        // A raster response cannot be opened as an HTML document.
        if !image
            && can_open
            && let Some(source) = &resource.initiator
        {
            self.item(
                "Open link in new tab",
                Command::OpenBackground(url.clone(), source.clone()),
            );
        }
        let copy = if image {
            "Copy image address"
        } else {
            "Copy link address"
        };
        self.item(copy, Command::CopyAddress(url.to_string()));
        if allows_downloads
            && (!image || resource.image_request.is_some())
            && matches!(url.scheme(), "http" | "https")
            && let Some(source) = &resource.initiator
        {
            let mut download = RendererPendingDownloadActivation::new(
                url.to_string(),
                None,
                resource.suggested_filename.clone(),
                None,
            );
            download.navigation_initiator = Some(source.clone());
            download.image_request = resource.image_request.clone();
            self.item(
                if image { "Save image" } else { "Save link" },
                Command::Download(Box::new(download)),
            );
        }
    }

    fn navigation(&mut self, tab: &Tab) {
        let nav = tab.state.navigation.as_ref();
        for (label, icon, key, step, enabled) in [
            (
                "Back",
                Icon::Back,
                "Alt+←",
                -1,
                nav.is_some_and(|n| n.can_go_back),
            ),
            (
                "Forward",
                Icon::Forward,
                "Alt+→",
                1,
                nav.is_some_and(|n| n.can_go_forward),
            ),
        ] {
            let row = self.item(label, enabled.then_some(Command::History(step)));
            row.icon = Some(icon);
            row.shortcut = Some(key.into());
        }
        let reload = self.item("Reload", Command::Reload(tab.id));
        reload.icon = Some(Icon::Reload);
        reload.shortcut = Some(shortcut("R"));
        self.separate();
        self.item(
            "Copy page address",
            Command::CopyAddress(tab.url().to_owned()),
        );
        if let Some(document) = tab.state.document {
            self.separate();
            self.item(
                "Save as Markdown",
                Command::SavePage(document, PageFormat::Markdown),
            );
            self.item("Save as PDF", Command::SavePage(document, PageFormat::Pdf));
        }
    }

    fn move_selection(&mut self, reverse: bool) {
        let count = self.items.len();
        let mut next = self.selected.unwrap_or(if reverse { 0 } else { count - 1 });
        for _ in 0..count {
            next = (next + if reverse { count - 1 } else { 1 }) % count;
            if self.items[next].command.is_some() {
                self.selected = Some(next);
                self.scroll.scroll_to_item(next);
                return;
            }
        }
    }
}

impl BrowserWindow {
    pub(super) fn show_page_menu(&mut self, request: &ContextMenuRequest, cx: &mut Context<Self>) {
        let Some(tab) = self.current().filter(|tab| tab.state.error.is_none()) else {
            return;
        };
        let target = &request.target;
        let mut menu = ContextMenu::new(tab.id, request.position);
        if let Some(link) = &target.link {
            menu.resource(link, false, target.allows_downloads);
        }
        if let Some(image) = &target.image {
            menu.resource(image, true, target.allows_downloads);
        }
        if let Some(id) = target.editor_target {
            // The pointer reply follows the editor refresh. Its watch notification
            // may still be queued on the UI thread.
            let Some(connection) = &tab.connection else {
                return;
            };
            let state = connection.state.borrow();
            let Some(editor) = state.editor.as_ref().filter(|editor| editor.target == id) else {
                return;
            };
            let Some(target) = EditTarget::page(&state) else {
                return;
            };
            menu.separate();
            menu.edit_items(target, !editor.password && editor.has_selection, cx);
        } else if let Some(text) = &target.selected_text {
            menu.separate();
            menu.item("Copy", Command::CopySelection(target.copy_target))
                .shortcut = Some(shortcut("C"));
            let query = text.trim();
            if !query.is_empty() && query.len() <= 2048 {
                let mut chars = query.chars();
                let mut preview: String = chars.by_ref().take(18).collect();
                if chars.next().is_some() {
                    preview.push('…');
                }
                let preview = preview.split_whitespace().collect::<Vec<_>>().join(" ");
                menu.item(
                    format!("Search DuckDuckGo for “{preview}”"),
                    Command::Search(query.to_owned()),
                );
            }
        }
        if menu.items.is_empty() {
            menu.navigation(tab);
        }
        if let Some(id) = target.backend_node_id {
            menu.separate();
            menu.item("Inspect", Command::Inspect(id));
        }
        self.popup = Some(Popup::Context(menu));
        cx.notify();
    }

    pub(super) fn show_tab_menu(
        &mut self,
        id: TabId,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let mut menu = ContextMenu::new(id, position);
        menu.item("New tab", Command::NewTab).shortcut = Some(shortcut("T"));
        menu.separate();
        if tab.connection.is_some() {
            menu.item("Reload", Command::Reload(id));
            let duplicate = if tab.state.error.is_some() {
                // The committed navigation still belongs to the previous page.
                None
            } else if tab.show_new_tab_page {
                Some(Command::NewTab)
            } else {
                tab.state.navigation.as_ref().and_then(|nav| {
                    let url = &nav.url;
                    (matches!(url.scheme(), "http" | "https" | "file" | "data" | "blob")
                        || url.as_str() == "about:blank")
                        .then(|| Command::Duplicate(url.clone()))
                })
            };
            menu.item("Duplicate", duplicate);
            menu.separate();
        }
        menu.item("Close tab", Command::Close(id));
        menu.item(
            "Reopen closed tab",
            (!self.closed.is_empty()).then_some(Command::Reopen),
        );
        self.popup = Some(Popup::Context(menu));
        cx.notify();
    }

    pub(super) fn show_address_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.address.read(cx).focus.is_focused(window) {
            self.focus_address(window, cx);
        }
        let mut menu = ContextMenu::new(self.active, position);
        menu.edit_items(
            EditTarget::Address,
            !self.address.read(cx).selection().is_empty(),
            cx,
        );
        self.popup = Some(Popup::Context(menu));
        cx.notify();
    }

    pub(super) fn dismiss_context_menu_for_tab(&mut self, id: TabId, cx: &mut Context<Self>) {
        if matches!(&self.popup, Some(Popup::Context(menu)) if menu.tab == id) {
            self.dismiss_context_menu(cx);
        }
    }

    pub(super) fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if matches!(self.popup, Some(Popup::Context(_))) {
            self.popup = None;
            cx.notify();
        }
    }

    fn activate_item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Popup::Context(menu)) = &mut self.popup else {
            return;
        };
        let Some(command) = menu
            .items
            .get_mut(index)
            .and_then(|item| item.command.take())
        else {
            return;
        };
        self.popup = None;
        cx.notify();
        match command {
            Command::History(step) => self.send(TabCommand::History(step)),
            Command::Reload(id) => {
                if let Some(tab) = self.tabs.iter().find(|tab| tab.id == id)
                    && let Some(connection) = &tab.connection
                {
                    let _ = connection
                        .commands
                        .send(TabCommand::Navigate(tab.state.pending_url.clone()));
                }
            }
            Command::OpenBackground(url, initiator) => match self.host.open_tab() {
                Ok(connection) => {
                    let _ = connection
                        .commands
                        .send(TabCommand::OpenResource(url, initiator));
                    self.attach_tab(
                        connection,
                        RendererPopupDisposition::Background,
                        false,
                        window,
                        cx,
                    );
                }
                Err(error) => eprintln!("Could not open tab: {error}"),
            },
            Command::CopyAddress(url) => cx.write_to_clipboard(ClipboardItem::new_string(url)),
            Command::CopySelection(target) => self
                .surface
                .update(cx, |surface, cx| surface.copy_selection(target, window, cx)),
            Command::Download(activation) => self.send(TabCommand::Download(activation)),
            Command::SavePage(document, format) => {
                self.send(TabCommand::SavePage { document, format })
            }
            Command::Search(text) => self.add_tab(Some(search_url(&text)), window, cx),
            Command::Edit(expected @ EditTarget::Page { .. }, edit) => {
                let Some(connection) = self.current().and_then(|tab| tab.connection.as_ref())
                else {
                    return;
                };
                let state = connection.state.borrow();
                if EditTarget::page(&state) == Some(expected) {
                    self.surface.update(cx, |surface, cx| {
                        surface.update_editor(
                            state.document,
                            state.editor.clone(),
                            state.editor_ack,
                            window,
                            cx,
                        );
                        surface.edit_command(edit, window, cx);
                    });
                }
            }
            Command::Edit(EditTarget::Address, edit) => {
                self.address
                    .update(cx, |address, cx| address.edit_command(edit, window, cx));
            }
            Command::Inspect(id) => self.devtools(Action::InspectNode(id), window, cx),
            Command::NewTab => self.add_tab(None, window, cx),
            Command::Duplicate(url) => self.add_tab(Some(url), window, cx),
            Command::Close(id) => self.close_tab(id, window, cx),
            Command::Reopen => self.reopen(window, cx),
        }
    }

    pub(super) fn context_menu_key_up(
        &mut self,
        event: &KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A command can close the menu or switch tabs before the key is released.
        if self.menu_keys.remove(&event.keystroke.key) {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn context_menu_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke.key;
        let Some(Popup::Context(menu)) = &mut self.popup else {
            if !event.is_held {
                // A release can be lost when the window loses focus.
                self.menu_keys.remove(key);
            } else if self.menu_keys.contains(key) {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        };
        window.prevent_default();
        cx.stop_propagation();
        // Ignore repeats of keys already held by the page. It still owns the release.
        if !event.is_held {
            self.menu_keys.insert(key.clone());
        } else if !self.menu_keys.contains(key) {
            return;
        }
        let modifiers = event.keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        if primary && !modifiers.alt && !modifiers.shift {
            let key = shortcut(&event.keystroke.key.to_ascii_uppercase());
            if let Some(index) = menu
                .items
                .iter()
                .position(|row| row.shortcut.as_ref() == Some(&key))
            {
                self.activate_item(index, window, cx);
            }
            return;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" => menu.move_selection(event.keystroke.key == "up"),
            "enter" | "space" => {
                if let Some(index) = menu.selected {
                    self.activate_item(index, window, cx);
                }
            }
            "escape" | "tab" => self.dismiss_context_menu(cx),
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn context_menu(
        &self,
        colors: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let Some(Popup::Context(menu)) = &self.popup else {
            return None;
        };
        let bounds = window.viewport_size();
        let show_icons = menu.items.iter().any(|item| item.icon.is_some());
        let rows = menu
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let enabled = item.command.is_some();
                let selected = menu.selected == Some(index);
                let tint = if enabled { colors.text } else { colors.muted };
                let row = div()
                    .id(("context-item", index))
                    .debug_selector(|| format!("context-item-{index}"))
                    .h(px(29.))
                    .px_2()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.))
                    .text_color(tint)
                    .when(!enabled, |row| row.opacity(0.55))
                    .when(selected, |row| row.bg(colors.selection))
                    .when(enabled, |row| {
                        row.hover_style(move |style| style.bg(colors.hover))
                            .on_mouse_move(cx.listener(move |view, _, _, cx| {
                                if let Some(Popup::Context(menu)) = &mut view.popup
                                    && menu.selected.take().is_some()
                                {
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.activate_item(index, window, cx);
                            }))
                    })
                    .when(show_icons, |row| {
                        row.child(
                            div()
                                .size(px(16.))
                                .flex_shrink_0()
                                .children(item.icon.map(|icon| glyph(icon, tint))),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(item.label.clone()),
                    )
                    .children(item.shortcut.as_ref().map(|key| {
                        div()
                            .text_size(px(12.))
                            .text_color(colors.muted)
                            .child(key.clone())
                    }));
                div()
                    .flex_shrink_0()
                    .child(row)
                    .when(item.divider, |group| {
                        group.child(div().mx_2().my_1().h(px(1.)).bg(colors.border))
                    })
            })
            .collect::<Vec<_>>();
        let panel = div()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .w(px(272.).min(bounds.width))
            .max_h(bounds.height)
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .p(px(5.))
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.toolbar)
            .shadow_lg()
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(rows);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor_default()
                .on_any_mouse_down(cx.listener(|view, _, _, cx| {
                    view.dismiss_context_menu(cx);
                    cx.stop_propagation();
                }))
                .child(anchored().position(menu.position).child(panel)),
        )
    }
}

#[cfg(test)]
mod tests;
