use std::sync::Arc;

use gpui::{
    Context, CursorStyle, DispatchPhase, FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    Render, RenderImage, ScrollWheelEvent, Window, canvas, div, img, prelude::*, px,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::{DockSide, Event, Frontend, Update, Viewport, ime::Editor};
use crate::surface::{dom_key, modifiers, mouse_button};

/// The same entity can be hosted in the tab or a separate GPUI window.
/// Its input pipe and the inspected target stay attached across reparenting.
pub struct Pane {
    pub focus: FocusHandle,
    pub(super) input: mpsc::UnboundedSender<(&'static str, Value)>,
    viewport: watch::Sender<Viewport>,
    image: Option<Arc<RenderImage>>,
    pub(super) origin: Point<Pixels>,
    pub(super) zoom: f32,
    wheel_deltas_in_dips: bool,
    pub(super) editor: Option<Editor>,
    last_caret: Option<gpui::Bounds<Pixels>>,
    buttons: i32,
    cursor: CursorStyle,
    _inbox: gpui::Task<()>,
}

impl gpui::EventEmitter<Event> for Pane {}

impl Pane {
    pub fn new(side: DockSide, cx: &mut Context<Self>) -> (Self, Frontend) {
        let (input, commands) = mpsc::unbounded_channel();
        let (viewport, geometry) = watch::channel(Viewport {
            width: 0,
            height: 0,
            scale: 1.,
            visible: false,
        });
        let (updates, mut messages) = mpsc::channel(4);
        cx.on_release(|pane, cx| {
            if let Some(image) = pane.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let inbox = cx.spawn(async move |view, cx| {
            while let Some(message) = messages.recv().await {
                if view
                    .update(cx, |pane, cx| match message {
                        Update::Frame(frame) => {
                            if let Some(old) = pane.image.replace(frame) {
                                cx.drop_image(old, None);
                            }
                            cx.notify();
                        }
                        Update::Layout(event) => cx.emit(event),
                        Update::WheelDeltasInDips => pane.wheel_deltas_in_dips = true,
                        Update::Editor(editor) => {
                            pane.update_editor(editor);
                            cx.notify();
                        }
                        Update::Zoom(zoom) => {
                            if zoom.is_finite() && zoom > 0. {
                                pane.zoom = zoom;
                                cx.notify();
                            }
                        }
                        Update::Cursor(cursor) => {
                            pane.cursor = match cursor.as_str() {
                                "pointer" => CursorStyle::PointingHand,
                                "text" => CursorStyle::IBeam,
                                "col-resize" | "ew-resize" => CursorStyle::ResizeLeftRight,
                                "row-resize" | "ns-resize" => CursorStyle::ResizeUpDown,
                                _ => CursorStyle::Arrow,
                            };
                            cx.notify();
                        }
                        Update::Copy(text) => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text))
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |_, cx| cx.emit(Event::Close));
        });
        (
            Self {
                focus: cx.focus_handle(),
                input,
                viewport,
                image: None,
                origin: Point::default(),
                zoom: 1.,
                wheel_deltas_in_dips: false,
                editor: None,
                last_caret: None,
                buttons: 0,
                cursor: CursorStyle::Arrow,
                _inbox: inbox,
            },
            Frontend {
                initial_side: side,
                viewport: geometry,
                input: commands,
                updates,
            },
        )
    }

    fn leave(&self) {
        // The native page occludes Chromium's placeholder. Moving into the page
        // must still clear Elements' hover highlight on the inspected target.
        let _ = self.input.send((
            "Input.dispatchMouseEvent",
            json!({"type":"mouseMoved","x":-1,"y":-1}),
        ));
    }

    pub fn hide(&mut self) {
        self.last_caret = None;
        self.finish_composition();
        self.leave();
        self.viewport.send_modify(|v| v.visible = false);
        self.buttons = 0;
    }

    pub fn shortcut(&self, key: char) {
        for command in shortcut(key) {
            let _ = self.input.send(command);
        }
    }

    // GPUI supplies logical pixels. Only the frontend's browser zoom
    // changes their relationship to CDP's CSS pixel coordinates.
    fn css_pixels(&self, logical: Point<Pixels>) -> Point<Pixels> {
        logical / self.zoom
    }

    fn mouse(
        &self,
        kind: &str,
        position: Point<Pixels>,
        keys: Modifiers,
        button: Option<MouseButton>,
        clicks: usize,
    ) {
        let pos = self.css_pixels(position - self.origin);
        let button = match button {
            Some(MouseButton::Left) => "left",
            Some(MouseButton::Middle) => "middle",
            Some(MouseButton::Right) => "right",
            _ => "none",
        };
        let _ = self.input.send(("Input.dispatchMouseEvent", json!({
            "type":kind, "x":f32::from(pos.x), "y":f32::from(pos.y), "modifiers":modifiers(keys),
            "button":button, "buttons":self.buttons, "clickCount":clicks,
        })));
    }

    fn key(&self, stroke: &Keystroke, down: bool, repeat: bool) {
        let _ = self.input.send((
            "Input.dispatchKeyEvent",
            key_event(stroke, down, repeat, cfg!(target_os = "macos")),
        ));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if self.composing() {
            // Return unhandled keys to the platform input context. Sending
            // printable key events here would duplicate the IME's commit.
            if stroke.key == "escape" {
                self.compose(None, "", None);
                cx.stop_propagation();
            }
            return;
        }
        let primary = if cfg!(target_os = "macos") {
            stroke.modifiers.platform
        } else {
            stroke.modifiers.control
        };
        if primary && stroke.key == "v" && !stroke.modifiers.alt {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let _ = self.input.send(("Input.insertText", json!({"text":text})));
            }
        } else {
            self.key(stroke, true, event.is_held);
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

pub(super) fn key_event(stroke: &Keystroke, down: bool, repeat: bool, macos: bool) -> Value {
    let virtual_key = virtual_key(&stroke.key);
    let (key, code) = match virtual_key {
        112..=123 => {
            let key = stroke.key.to_ascii_uppercase();
            (key.clone(), key)
        }
        187 | 189 => (
            stroke.key_char.as_ref().unwrap_or(&stroke.key).clone(),
            if virtual_key == 187 { "Equal" } else { "Minus" }.into(),
        ),
        _ => dom_key(stroke),
    };
    let mods = stroke.modifiers;
    let text = if !down {
        ""
    } else if mods.is_subset_of(&Modifiers::shift()) {
        match stroke.key.as_str() {
            "enter" => "\r",
            "space" => " ",
            _ => stroke.key_char.as_deref().unwrap_or_default(),
        }
    } else if macos && mods.alt && !mods.platform && !mods.control && !mods.function {
        // Option and Option+Shift can produce text on a non-IME keyboard.
        stroke
            .key_char
            .as_deref()
            .filter(|s| !s.contains(char::is_control))
            .unwrap_or_default()
    } else {
        ""
    };
    let kind = if !down {
        "keyUp"
    } else if text.is_empty() {
        "rawKeyDown"
    } else {
        "keyDown"
    };
    let mut event = json!({
        "type":kind, "key":key, "code":code, "windowsVirtualKeyCode":virtual_key,
        "autoRepeat":repeat, "modifiers":modifiers(mods), "text":text,
    });
    // Injected events have no Cocoa responder to perform default editing.
    // Blink runs these commands only if the editor didn't handle the key.
    if macos && down && mods.platform && mods.is_subset_of(&Modifiers::command_shift()) {
        let command = match (stroke.key.as_str(), mods.shift) {
            ("a", false) => "SelectAll",
            ("c", false) => "Copy",
            ("x", false) => "Cut",
            ("z", false) => "Undo",
            ("z", true) => "Redo",
            _ => return event,
        };
        event["commands"] = json!([command]);
    }
    event
}

pub(super) fn shortcut(key: char) -> [(&'static str, Value); 2] {
    ["rawKeyDown", "keyUp"].map(|kind| ("Input.dispatchKeyEvent", json!({
        "type":kind, "key":key, "code":format!("Key{key}"), "windowsVirtualKeyCode":u32::from(key),
        "modifiers":if cfg!(target_os="macos") {12} else {10}
    })))
}

fn virtual_key(key: &str) -> u8 {
    match key {
        "backspace" => 8,
        "tab" => 9,
        "enter" => 13,
        "escape" => 27,
        "space" => 32,
        "pageup" => 33,
        "pagedown" => 34,
        "end" => 35,
        "home" => 36,
        "left" => 37,
        "up" => 38,
        "right" => 39,
        "down" => 40,
        "delete" => 46,
        ";" => 186,
        "=" | "+" => 187,
        "," => 188,
        "-" | "_" => 189,
        "." => 190,
        "/" => 191,
        "`" => 192,
        "[" => 219,
        "\\" => 220,
        "]" => 221,
        "'" => 222,
        _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
            key.as_bytes()[0].to_ascii_uppercase()
        }
        _ if let Some(number) = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
            && (1..=12).contains(&number) =>
        {
            111 + number
        }
        _ => 0,
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.composing() && (!self.focus.is_focused(window) || !window.is_window_active()) {
            self.finish_composition();
        }
        let view = cx.entity();
        let focus = self.focus.clone();
        let moving = view.clone();
        let releasing = view.clone();
        let mut pane = div()
            .id("devtools")
            .key_context("DevTools")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(self.cursor)
            .on_hover(cx.listener(|pane, &over: &bool, _, _| {
                if !over && pane.buttons == 0 {
                    pane.leave();
                }
            }))
            .on_mouse_exit(cx.listener(|pane, _, _, _| pane.leave()))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(|pane, e: &KeyUpEvent, _, cx| {
                pane.key(&e.keystroke, false, false);
                cx.stop_propagation();
            }))
            .on_action(
                cx.listener(|_, _: &crate::browser::ToggleDevTools, _, cx| cx.emit(Event::Close)),
            )
            .on_action(
                cx.listener(|pane, _: &crate::browser::InspectElement, _, _| pane.shortcut('C')),
            )
            .on_scroll_wheel(cx.listener(|pane, e: &ScrollWheelEvent, _, cx| {
                let pos = pane.css_pixels(e.position - pane.origin);
                let mut delta = e.delta.pixel_delta(px(40.));
                if !pane.wheel_deltas_in_dips {
                    delta = pane.css_pixels(delta);
                }
                let _ = pane.input.send((
                    "Input.dispatchMouseEvent",
                    json!({
                        "type":"mouseWheel","x":f32::from(pos.x),"y":f32::from(pos.y),
                        "deltaX":-f32::from(delta.x),"deltaY":-f32::from(delta.y),
                        "modifiers":modifiers(e.modifiers),
                    }),
                ));
                cx.stop_propagation();
            }))
            // Capture drags from the DevTools splitter even when the pointer
            // crosses the inspected page between consecutive frames.
            .on_mouse_move_all(move |e: &MouseMoveEvent, phase, hitbox, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let pane = moving.read(cx);
                if pane.buttons != 0 || hitbox.is_hovered(window) {
                    pane.mouse("mouseMoved", e.position, e.modifiers, e.pressed_button, 0);
                    if pane.buttons != 0 {
                        cx.stop_propagation()
                    }
                }
            })
            .on_mouse_up_all(move |e: &MouseUpEvent, phase, _, _, cx| {
                if phase == DispatchPhase::Capture {
                    releasing.update(cx, |pane, cx| {
                        let (_, mask) = mouse_button(e.button);
                        if pane.buttons & mask != 0 {
                            pane.buttons &= !mask;
                            pane.mouse(
                                "mouseReleased",
                                e.position,
                                e.modifiers,
                                Some(e.button),
                                e.click_count,
                            );
                            cx.stop_propagation();
                        }
                    })
                }
            });
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            pane = pane.on_mouse_down(
                button,
                cx.listener(|pane, e: &MouseDownEvent, window, cx| {
                    pane.finish_composition();
                    pane.focus.focus(window, cx);
                    pane.buttons |= mouse_button(e.button).1;
                    pane.mouse(
                        "mousePressed",
                        e.position,
                        e.modifiers,
                        Some(e.button),
                        e.click_count,
                    );
                    cx.stop_propagation();
                }),
            );
        }
        pane.when_some(self.image.clone(), |pane, image| {
            pane.child(
                img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        })
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(
                        &focus,
                        gpui::ElementInputHandler::new(bounds, view.clone()),
                        cx,
                    );
                    view.update(cx, |pane, _| {
                        pane.origin = bounds.origin;
                        // IMEs can position the candidate window before sending
                        // any preedit. Refresh the spot only when it moves.
                        let caret = pane.caret_bounds().filter(|_| focus.is_focused(window));
                        if pane.last_caret != caret {
                            pane.last_caret = caret;
                            window.invalidate_character_coordinates();
                        }
                        let view = Viewport {
                            width: f32::from(bounds.size.width).round().max(1.) as u32,
                            height: f32::from(bounds.size.height).round().max(1.) as u32,
                            scale: window.scale_factor(),
                            visible: true,
                        };
                        pane.viewport.send_if_modified(|old| {
                            let changed = *old != view;
                            *old = view;
                            changed
                        });
                    });
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
    }
}
