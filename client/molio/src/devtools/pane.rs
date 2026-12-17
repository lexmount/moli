use gpui::{AnyWindowHandle, ClipboardItem, Context, Entity, FocusHandle, Window, div, prelude::*};
use tokio::sync::mpsc;

use super::{Action, Event, Frontend, Update};
use crate::{
    browser::{InspectElement, ToggleDevTools, ToggleDevToolsDock},
    host::{TabCommand, TabConnection},
    surface::MoliSurface,
};

pub struct Pane {
    pub focus: FocusHandle,
    surface: Entity<MoliSurface>,
    connection: TabConnection,
    window: Option<AnyWindowHandle>,
    appearance: gpui::Subscription,
    actions: mpsc::Sender<String>,
    _inbox: gpui::Task<()>,
}

impl gpui::EventEmitter<Event> for Pane {}

impl Pane {
    pub fn new(
        connection: TabConnection,
        mut frontend: Frontend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let surface = cx.new(|cx| {
            let mut surface = MoliSurface::new(window, cx);
            surface.select_tab(Some(&connection), 1., None, window, cx);
            surface
        });
        let focus = surface.read(cx).focus.clone();
        let mut frames = connection.viewport.subscribe();
        let mut state = connection.state.clone();
        let actions = frontend.actions.clone();
        // Keep this subscription scoped to the pane, not to the window where
        // it was created. Rendering uses the current window's display clock.
        let inbox = cx.spawn(async move |view, cx| {
            loop {
                let update = tokio::select! {
                    Ok(()) = frames.changed() => None,
                    changed = state.changed() => {
                        if changed.is_err() { break; }
                        if let Some(error) = &state.borrow_and_update().error {
                            eprintln!("DevTools navigation failed: {error:?}");
                            break;
                        }
                        None
                    }
                    message = frontend.updates.recv() => {
                        let Some(update) = message else { break };
                        Some(update)
                    }
                };
                if view
                    .update(cx, |pane, cx| match update {
                        Some(Update::Layout(event)) => cx.emit(event),
                        Some(Update::Copy(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text))
                        }
                        Some(Update::Zoom(zoom)) if (0.5..=3.).contains(&zoom) => {
                            pane.surface
                                .update(cx, |surface, cx| surface.set_zoom(zoom, cx));
                        }
                        _ => cx.notify(),
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |_, cx| cx.emit(Event::Close));
        });
        Self {
            focus,
            surface,
            connection,
            window: Some(window.window_handle()),
            appearance: Self::observe_appearance(window, cx),
            actions,
            _inbox: inbox,
        }
    }

    fn observe_appearance(window: &mut Window, cx: &mut Context<Self>) -> gpui::Subscription {
        cx.observe_window_appearance(window, |pane, window, _| pane.update_appearance(window))
    }

    fn update_appearance(&self, window: &Window) {
        let _ = self
            .connection
            .commands
            .send(TabCommand::DevToolsAppearance(window.appearance()));
    }

    pub fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window = None;
        self.surface
            .update(cx, |surface, cx| surface.suspend(window, cx));
    }

    pub fn shortcut(&self, action: Action) {
        let command = match action {
            Action::InspectElement => "elements.toggle-element-search".into(),
            Action::InspectNode(id) => format!("inspect-node:{id}"),
            Action::ToggleDock => "main.toggle-dock".into(),
            Action::Toggle => return,
        };
        let _ = self.actions.try_send(command);
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = window.window_handle();
        let rebind = self.window.replace(handle) != Some(handle);
        if rebind {
            self.appearance = Self::observe_appearance(window, cx);
            self.update_appearance(window);
        }
        let state = self.connection.state.borrow();
        self.surface.update(cx, |surface, cx| {
            if rebind {
                surface.rebind(window, cx);
            }
            surface.update_editor(
                state.document,
                state.editor.clone(),
                state.editor_ack,
                window,
                cx,
            );
            surface.request_display_tick(window, cx);
        });
        div()
            .id("devtools")
            .key_context("DevTools")
            .relative()
            .size_full()
            .overflow_hidden()
            .on_action(cx.listener(|_, _: &ToggleDevTools, _, cx| cx.emit(Event::Close)))
            .on_action(
                cx.listener(|pane, _: &InspectElement, _, _| pane.shortcut(Action::InspectElement)),
            )
            .on_action(
                cx.listener(|pane, _: &ToggleDevToolsDock, _, _| pane.shortcut(Action::ToggleDock)),
            )
            .child(self.surface.clone())
    }
}
