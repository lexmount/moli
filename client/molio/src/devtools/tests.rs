use std::rc::Rc;

use gpui::{
    Bounds, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, prelude::*, px, size,
};
use serde_json::json;

use super::{DockSide, Pane, Result};
use crate::{
    browser::{self, BrowserWindow},
    host::BrowserHost,
};

fn page(cx: &mut VisualTestContext) -> Bounds<gpui::Pixels> {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds("new-tab-page").unwrap()
}

/// Feed the same host messages that DockController sends without requiring
/// a Chromium installation or depending on the user's display settings.
#[test]
fn docked_tools_share_the_window_but_not_page_input() -> Result<()> {
    let (host, events) = BrowserHost::start(None, None, None)?;
    let mut app = TestAppContext::single();
    app.update(browser::bind_keys);
    let browser = app.open_window(size(px(960.), px(700.)), |window, cx| {
        BrowserWindow::new(Rc::new(host), events, None, DockSide::Left, window, cx)
    });
    let mut cx = VisualTestContext::from_window(browser.into(), &app);
    let full = page(&mut cx);
    let mut receiver = None;
    browser.update(&mut cx, |browser, window, cx| {
        let pane = cx.new(|cx| {
            let (pane, frontend) = Pane::new(DockSide::Left, cx);
            receiver = Some(frontend);
            pane
        });
        browser.attach_tools(pane, window, cx);
    })?;
    let mut frontend = receiver.unwrap();
    let send = |value| {
        frontend
            .updates
            .try_send(serde_json::from_value(value).unwrap())
            .unwrap();
    };
    assert_eq!(page(&mut cx), full);
    send(json!({"dock":"left"}));
    send(json!({"bounds":{"x":320,"y":0,"width":640,"height":480}}));
    let split = page(&mut cx);
    assert_eq!(split.origin, full.origin + point(px(320.), px(0.)));
    assert_eq!(split.size, size(px(640.), px(480.)));
    assert_eq!(frontend.viewport.borrow().width, 960);

    let tools = full.origin + point(px(316.), px(80.));
    let inside = full.origin + point(px(410.), px(80.));
    let modifiers = Modifiers::default();
    cx.simulate_mouse_move(tools, None, modifiers);
    cx.simulate_mouse_move(inside, None, modifiers);
    let mut input = || {
        std::iter::from_fn(|| frontend.input.try_recv().ok())
            .map(|(_, p)| p)
            .collect::<Vec<_>>()
    };
    let hover = input();
    assert!(hover.iter().any(|e| e["x"] == 316.0 && e["y"] == 80.0));
    assert!(hover.iter().any(|e| e["x"] == -1 && e["y"] == -1));
    cx.simulate_click(inside, modifiers);
    assert!(!input().iter().any(|e| e["type"] == "mousePressed"));

    cx.simulate_mouse_move(tools, None, modifiers);
    cx.simulate_mouse_down(tools, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(inside, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(inside, MouseButton::Left, modifiers);
    let drag = input();
    assert!(
        drag.iter()
            .any(|e| e["type"] == "mouseMoved" && e["buttons"] == 1 && e["x"] == 410.0)
    );
    assert!(
        drag.iter()
            .any(|e| e["type"] == "mouseReleased" && e["buttons"] == 0)
    );

    send(json!({"dock":"bottom"}));
    send(json!({"bounds":{"x":0,"y":0,"width":960,"height":300}}));
    let bottom = page(&mut cx);
    assert_eq!(bottom.size, size(px(960.), px(300.)));
    cx.dispatch_action(browser::ShowDownloads);
    cx.run_until_parked();
    assert!(!frontend.viewport.borrow().visible);
    cx.dispatch_action(browser::PreviousTab);
    assert_eq!(page(&mut cx), bottom);
    assert!(frontend.viewport.borrow().visible);
    cx.simulate_keystrokes("a . ' f8");
    let keys = input();
    assert!(
        keys.iter()
            .any(|e| e["type"] == "keyDown" && e["text"] == "a")
    );
    // The ASCII values for period and quote are Delete and ArrowRight in CDP.
    for (key, code) in [(".", 190), ("'", 222), ("F8", 119)] {
        assert!(
            keys.iter()
                .any(|e| e["key"] == key && e["windowsVirtualKeyCode"] == code)
        );
    }

    send(json!({"dock":"undocked"}));
    assert_eq!(page(&mut cx), full);
    send(json!({"dock":"right"}));
    send(json!({"bounds":{"x":0,"y":0,"width":505,"height":500}}));
    assert_eq!(page(&mut cx).size, size(px(505.), px(500.)));
    cx.simulate_keystrokes("f12");
    assert_eq!(page(&mut cx), full);
    cx.run_until_parked();
    assert!(frontend.updates.is_closed());
    Ok(())
}

/// Exercise the bundled frontend and its real DockController over the pipe.
/// No graphical desktop or public debugging port is needed.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an installed Chrome or Chromium"]
async fn chromium_docks_and_resizes_the_live_frontend() -> Result<()> {
    use super::{Event, Frontend, Update, Viewport, mpsc, pane, watch};
    use anyhow::Context;
    use std::time::Duration;

    let (host, _events) = BrowserHost::start(None, None, None)?;
    let mut tab = host.open_tab()?;
    tokio::time::timeout(Duration::from_secs(20), async {
        let target = tab
            .state
            .wait_for(|s| s.target_id.is_some())
            .await?
            .target_id
            .clone()
            .unwrap();
        let (size, viewport) = watch::channel(Viewport {
            width: 1100,
            height: 700,
            scale: 1.,
            visible: true,
        });
        let (keys, input) = mpsc::unbounded_channel();
        let (updates, mut inbox) = mpsc::channel(4);
        host.open_devtools(
            target,
            Frontend {
                initial_side: DockSide::Undocked,
                viewport,
                input,
                updates,
            },
        );
        let mut docked = false;
        let mut resized = false;
        while let Some(message) = inbox.recv().await {
            match message {
                Update::Layout(Event::Dock(DockSide::Undocked)) => {
                    for command in pane::shortcut('D') {
                        keys.send(command)?;
                    }
                }
                Update::Layout(Event::Dock(_)) => docked = true,
                Update::Layout(Event::Bounds(bounds)) if docked && !resized => {
                    if (1..1100).contains(&bounds.width) || (1..700).contains(&bounds.height) {
                        size.send_modify(|view| view.width = 960);
                        resized = true;
                    }
                }
                Update::Frame(frame) if resized && frame.size(0).width.0 == 960 => return Ok(()),
                _ => {}
            }
        }
        anyhow::bail!("Chromium exited before painting the docked frontend")
    })
    .await
    .context("waiting for Chromium to dock and resize")?
}
