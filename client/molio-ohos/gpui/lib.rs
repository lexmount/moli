//! Standalone OHOS surface probe. The desktop modules below are shared with Molio.
extern crate gpui_ohos as gpui;
use chrome::{address_frame, icon, new_tab_page, tab_frame, toolbar_frame};
use gpui::{div, prelude::*, px, ApplicationHandle, Window, WindowOptions};
use icons::Icon;
use openharmony_ability::OpenHarmonyApp;
use palette::Palette;
use std::cell::RefCell;

#[path = "../../molio/src/chrome.rs"]
mod chrome;
#[path = "../../molio/src/icons.rs"]
mod icons;
#[path = "../../molio/src/palette.rs"]
mod palette;

thread_local! {
    static HANDLE: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

#[path = "../../molio/src/address.rs"]
mod address;
mod engine;
#[path = "../../molio/src/edit_command.rs"]
mod text_input;
use address::{Address, AddressEvent};
use engine::Engine;
use gpui::{Entity, MouseButton, RenderImage};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

struct Probe {
    engine: Engine,
    state: Value,
    address: Entity<Address>,
    frame: Option<Arc<RenderImage>>,
    generation: u64,
    size: (u32, u32),
}
impl Probe {
    fn new(engine: Engine, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(Address::new);
        cx.subscribe_in(&address, window, |view, _, event: &AddressEvent, w, cx| {
            w.blur(cx);
            match event {
                AddressEvent::Submit(input) => view
                    .engine
                    .send(json!({"type":"open","tab":view.state["selectedTab"],"input":input})),
                AddressEvent::Cancel => view.sync_address(cx),
            }
            cx.notify();
        })
        .detach();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            executor.timer(Duration::from_millis(33)).await;
            if this
                .update(cx, |view, cx| {
                    let rev = view.state["revision"].as_u64().unwrap_or_default();
                    if let Some(state) = view.engine.state(rev) {
                        let active = view.state["selectedTab"] != state["selectedTab"];
                        let old = view.current()["url"].clone();
                        view.state = state;
                        if active || old != view.current()["url"] {
                            view.sync_address(cx);
                        }
                        cx.notify();
                    }
                    if view.generation != view.engine.generation() {
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
        Self {
            engine,
            state: Value::Null,
            address,
            frame: None,
            generation: 0,
            size: (0, 0),
        }
    }
    fn current(&self) -> &Value {
        self.state["tabs"]
            .as_array()
            .and_then(|tabs| tabs.iter().find(|t| t["id"] == self.state["selectedTab"]))
            .unwrap_or(&Value::Null)
    }
    fn sync_address(&self, cx: &mut Context<Self>) {
        let url = self.current()["url"]
            .as_str()
            .filter(|s| *s != "about:blank")
            .unwrap_or_default();
        self.address.update(cx, |a, cx| a.show(url.into(), cx));
    }
    fn focus_address(&self, w: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |a, cx| a.select_all(w, cx));
    }
    fn scroll(&self, e: &gpui::ScrollWheelEvent) {
        use gpui::TouchPhase::*;
        let d = e.delta.pixel_delta(px(40.));
        let send = |phase: &str, dx: f32, dy: f32| {
            self.engine.send(json!({"type":"scroll","tab":self.state["selectedTab"],"phase":phase,"x":f32::from(e.position.x),"y":f32::from(e.position.y)-85.,"dx":dx,"dy":dy}))
        };
        if e.touch_phase == Started {
            self.touch("cancel", e.position);
            send("begin", 0., 0.);
        }
        if d.x != px(0.) || d.y != px(0.) {
            send("move", -f32::from(d.x), -f32::from(d.y));
        }
        match e.touch_phase {
            Ended => send("end", 0., 0.),
            Cancelled => send("cancel", 0., 0.),
            _ => {}
        }
    }
    fn touch(&self, phase: &str, p: gpui::Point<gpui::Pixels>) {
        self.engine.send(json!({"type":"touch","tab":self.state["selectedTab"],"phase":phase,"x":f32::from(p.x),"y":f32::from(p.y)-85.}));
    }
}
impl Render for Probe {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Palette::for_window(w.appearance());
        let size = w.viewport_size();
        let size = (
            f32::from(size.width) as u32,
            (f32::from(size.height) - 85.).max(1.) as u32,
        );
        if self.size != size {
            self.size = size;
            self.engine
                .send(json!({"type":"resize","width":size.0,"height":size.1,"dpr":1.0}));
        }
        let generation = self.engine.generation();
        if generation != self.generation {
            self.generation = generation;
            if let Some(old) = self.frame.take() {
                let _ = w.drop_image(old);
            }
            self.frame = self
                .engine
                .frame()
                .map(|pixels| Arc::new(RenderImage::new([image::Frame::new(pixels)])));
        }
        let active = self.state["selectedTab"].as_u64().unwrap_or(0);
        let tabs = self.state["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let id = t["id"].as_u64().unwrap_or_default();
                let title = t["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("New tab");
                tab_frame(c, id as usize, active == id)
                    .child(icons::glyph(Icon::Page, c.muted))
                    .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
                    .child(
                        icon(("close", id as usize), Icon::Close, "Close", true, c)
                            .size(px(20.))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                cx.stop_propagation();
                                v.engine.send(json!({"type":"closeTab","id":id}));
                            })),
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        w.blur(cx);
                        v.engine.send(json!({"type":"selectTab","id":id}));
                    }))
            });
        let t = self.current();
        let nav = |name: &'static str, symbol: Icon, enabled: bool| {
            icon(name, symbol, name, enabled, c).on_click(cx.listener(move |v, _, _, _| {
                if enabled {
                    v.engine.send(json!({"type":name,"tab":active}))
                }
            }))
        };
        let focused = self.address.read(cx).focus.is_focused(w);
        let mut surface = div().flex_1().min_h_0().relative().overflow_hidden();
        if let Some(error) = self.state["error"].as_str().or_else(|| t["error"].as_str()) {
            surface = surface.child(error.to_owned());
        } else if t["url"] == "about:blank" && t["pendingUrl"].is_null() {
            surface = surface.child(new_tab_page(
                c,
                cx.listener(|v, _, w, cx| v.focus_address(w, cx)),
            ));
        } else if let Some(image) = &self.frame {
            surface = surface
                .child(gpui::img(image.clone()).size_full())
                .on_scroll_wheel(cx.listener(|v, e: &gpui::ScrollWheelEvent, _, _| v.scroll(e)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, e: &gpui::MouseDownEvent, w, cx| {
                        w.blur(cx);
                        v.touch("down", e.position)
                    }),
                )
                .on_mouse_move(cx.listener(|v, e: &gpui::MouseMoveEvent, _, _| {
                    if e.dragging() {
                        v.touch("move", e.position)
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|v, e: &gpui::MouseUpEvent, _, _| v.touch("up", e.position)),
                );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.frame)
            .text_color(c.text)
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .h(px(40.))
                    .flex_shrink_0()
                    .items_end()
                    .px_2()
                    .gap_1()
                    .child(
                        div()
                            .id("tabs")
                            .flex()
                            .min_w_0()
                            .overflow_x_scroll()
                            .children(tabs),
                    )
                    .child(icon("add", Icon::Add, "New tab", true, c).on_click(
                        cx.listener(|v, _, _, _| v.engine.send(json!({"type":"newTab"}))),
                    )),
            )
            .child(
                toolbar_frame(c)
                    .child(nav("back", Icon::Back, t["canGoBack"] == true))
                    .child(nav("forward", Icon::Forward, t["canGoForward"] == true))
                    .child(if t["loading"] == true {
                        nav("stop", Icon::Stop, true)
                    } else {
                        nav("reload", Icon::Reload, true)
                    })
                    .child(
                        address_frame(c, focused)
                            .child(icons::glyph(Icon::Site, c.muted))
                            .child(self.address.clone()),
                    ),
            )
            .child(surface)
    }
}

#[openharmony_ability_derive::ability]
fn openharmony_app(app: OpenHarmonyApp) {
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_max_level(log::LevelFilter::Info),
    );
    let probe = format!(
        "{}/gpui-ce-test",
        app.base_path().expect("Ability filesDir")
    );
    std::fs::create_dir_all(&probe).unwrap();
    let engine = Engine::open(probe);
    let application = gpui_platform::application(app);
    let handle = application.run(move |cx| {
        cx.open_window(WindowOptions::default(), move |w, cx| {
            cx.new(|cx| Probe::new(engine, w, cx))
        })
        .expect("open Molio");
        cx.activate(true);
    });
    HANDLE.with(|slot| slot.replace(Some(handle)));
}
