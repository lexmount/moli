use gpui::{
    App, Bounds, Context, Entity, Subscription, Window, WindowBounds, WindowHandle, WindowOptions,
    div, prelude::*, px, size,
};

use super::{BrowserWindow, TabId};
use crate::devtools::{Action, DockSide, Event, PageBounds, Pane, UNDOCKED_SIZE};

pub(super) struct Tools {
    pane: Entity<Pane>,
    page: Option<PageBounds>,
    detached: Option<WindowHandle<Pane>>,
    _subscription: Subscription,
}

impl Tools {
    pub(super) fn docked(&self) -> bool {
        self.detached.is_none()
    }

    pub(super) fn docked_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        self.docked().then(|| self.pane.read(cx).focus.clone())
    }

    pub(super) fn hide(&self, window: &mut Window, cx: &mut App) {
        if self.docked() {
            self.pane.update(cx, |pane, cx| pane.hide(window, cx));
        }
    }

    pub(super) fn close_window(&mut self, cx: &mut App) {
        if let Some(handle) = self.detached.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn undock(&mut self, cx: &mut App) -> anyhow::Result<()> {
        if self.detached.is_some() {
            return Ok(());
        }
        let pane = self.pane.clone();
        let bounds = Bounds::centered(None, UNDOCKED_SIZE, cx);
        self.detached = Some(cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(320.), px(230.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("DevTools · molio");
                let weak = pane.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.emit(Event::Close));
                    true
                });
                pane.read(cx).focus.clone().focus(window, cx);
                pane
            },
        )?);
        Ok(())
    }

    pub(super) fn layout(&self, page: gpui::Div) -> gpui::Div {
        // Chromium's own split widget supplies the page slot. Only this
        // rectangle receives page input, layout and hit testing.
        let content = div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(self.pane.clone());
        let slot = div()
            .absolute()
            .flex()
            .flex_col()
            .overflow_hidden()
            .occlude();
        let slot = match self.page {
            Some(bounds) => slot
                .left(px(bounds.x as f32))
                .top(px(bounds.y as f32))
                .w(px(bounds.width as f32))
                .h(px(bounds.height as f32)),
            // Keep the page visible until the frontend reports its first layout.
            None => slot.inset_0(),
        };
        content.child(slot.child(page))
    }
}

impl BrowserWindow {
    pub(super) fn devtools(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = None;
        cx.notify();
        let Some(tab) = self.current() else { return };
        let id = tab.id;
        if let Some(tools) = &tab.tools {
            if matches!(action, Action::InspectNode(_))
                && let Some(focus) = tools.docked_focus(cx)
            {
                focus.focus(window, cx);
            }
            match action {
                Action::Toggle => self.close_tools(id, window, cx),
                _ => tools.pane.read(cx).shortcut(action),
            }
            return;
        }
        if action == Action::ToggleDock {
            cx.propagate();
            return;
        }
        let Some(target) = tab
            .connection
            .as_ref()
            .and_then(|connection| connection.state.borrow().target_id.clone())
        else {
            return;
        };
        let (connection, frontend) =
            match self
                .host
                .open_devtools(target, self.devtools_side, window.appearance())
            {
                Ok(pair) => pair,
                Err(error) => {
                    eprintln!("Could not open Developer Tools: {error:#}");
                    return;
                }
            };
        let pane = cx.new(|cx| Pane::new(connection, frontend, window, cx));
        if matches!(action, Action::InspectElement | Action::InspectNode(_)) {
            pane.read(cx).shortcut(action);
        }
        if action != Action::InspectElement && self.devtools_side != DockSide::Undocked {
            pane.read(cx).focus.clone().focus(window, cx);
        }
        self.attach_tools(pane, window, cx);
    }

    pub(crate) fn attach_tools(
        &mut self,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let subscription =
            cx.subscribe_in(&pane, window, move |browser, pane, event, window, cx| {
                let Some(tools) = browser
                    .tabs
                    .iter_mut()
                    .find(|tab| tab.id == id)
                    .and_then(|tab| tab.tools.as_mut())
                    .filter(|tools| tools.pane == *pane)
                else {
                    return;
                };
                match event {
                    Event::Bounds(bounds) => {
                        if !tools.docked() || tools.page == Some(*bounds) {
                            return;
                        }
                        tools.page = Some(*bounds);
                    }
                    Event::Dock(side) => {
                        browser.devtools_side = *side;
                        if *side == DockSide::Undocked {
                            tools.hide(window, cx);
                            if let Err(error) = tools.undock(cx) {
                                eprintln!("Could not undock DevTools: {error:#}");
                                browser.close_tools(id, window, cx);
                            } else if browser.active == id {
                                browser.focus_page(window, cx);
                            }
                        } else if !tools.docked() {
                            tools.close_window(cx);
                            if browser.active == id {
                                tools.pane.read(cx).focus.clone().focus(window, cx);
                            } else {
                                tools.hide(window, cx);
                            }
                        }
                    }
                    Event::Close => browser.close_tools(id, window, cx),
                    Event::Open(url) => {
                        if let Ok(url) = url::Url::parse(url)
                            && matches!(url.scheme(), "http" | "https")
                        {
                            browser.add_tab(Some(url.into()), window, cx);
                        }
                    }
                }
                cx.notify();
            });
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.tools = Some(Tools {
                pane,
                page: None,
                detached: None,
                _subscription: subscription,
            });
            cx.notify();
        }
    }

    fn close_tools(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut tools) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.tools.take())
        {
            tools.close_window(cx);
            if self.active == id {
                self.focus_page(window, cx);
            }
            cx.notify();
        }
    }
}
