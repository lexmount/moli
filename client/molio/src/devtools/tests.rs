use std::rc::Rc;

use gpui::{
    Bounds, EntityInputHandler, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent,
    TestAppContext, TouchPhase, VisualTestContext, point, prelude::*, px, size,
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

    // The host reports the page slot in DIPs even after DevTools zooms.
    // CDP input is in CSS pixels relative to the frontend, below the toolbar.
    send(json!({"zoom":1.25}));
    assert_eq!(page(&mut cx), split);
    let target = full.origin + point(px(300.), px(80.));
    cx.simulate_mouse_move(target, None, modifiers);
    cx.simulate_click(target, modifiers);
    cx.simulate_event(ScrollWheelEvent {
        position: target,
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        modifiers,
        touch_phase: TouchPhase::Moved,
    });
    let zoomed = input();
    for kind in ["mouseMoved", "mousePressed", "mouseReleased", "mouseWheel"] {
        assert!(
            zoomed
                .iter()
                .any(|e| e["type"] == kind && e["x"] == 240.0 && e["y"] == 64.0),
            "missing {kind} in {zoomed:?}"
        );
    }

    cx.simulate_mouse_move(tools, None, modifiers);
    cx.simulate_mouse_down(tools, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(inside, MouseButton::Left, modifiers);
    cx.simulate_mouse_up(inside, MouseButton::Left, modifiers);
    let drag = input();
    assert!(
        drag.iter()
            .any(|e| e["type"] == "mouseMoved" && e["buttons"] == 1 && e["x"] == 328.0)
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

#[test]
fn native_input_tracks_utf16_preedit_and_zoomed_candidate_bounds() -> Result<()> {
    let mut app = TestAppContext::single();
    let mut receiver = None;
    let pane = app.open_window(size(px(960.), px(700.)), |window, cx| {
        let (pane, frontend) = Pane::new(DockSide::Undocked, cx);
        receiver = Some(frontend);
        pane.focus.focus(window, cx);
        pane
    });
    let mut frontend = receiver.unwrap();
    let mut cx = VisualTestContext::from_window(pane.into(), &app);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let editor = json!({"editor":{
        "text":"🙂abc", "offset":40, "selection":{"start":42,"end":45},
        "reversed":false,"caret":[80,40,0,16]
    }});
    for value in [json!({"zoom":1.25}), editor.clone()] {
        frontend.updates.try_send(serde_json::from_value(value)?)?;
    }
    cx.run_until_parked();
    pane.update(&mut cx, |view, window, cx| {
        view.origin = point(px(7.), px(85.));
        assert!(view.accepts_text_input(window, cx));
        let bounds = view
            .bounds_for_range(42..42, Bounds::default(), window, cx)
            .unwrap();
        assert_eq!(bounds.origin, point(px(107.), px(135.)));
        assert_eq!(bounds.size, size(px(1.), px(20.)));
        assert_eq!(
            view.character_index_for_point(bounds.origin, window, cx),
            Some(45)
        );

        view.replace_and_mark_text_in_range(Some(42..45), "ni", Some(2..2), window, cx);
        view.replace_and_mark_text_in_range(None, "にほん", Some(1..3), window, cx);
        // An older asynchronous selection must not overwrite the preedit.
        view.update_editor(serde_json::from_value(editor["editor"].clone()).unwrap());
        assert_eq!(view.marked_text_range(window, cx), Some(42..45));
        assert_eq!(
            view.selected_text_range(false, window, cx).unwrap().range,
            43..45
        );
        assert_eq!(
            view.text_for_range(40..45, &mut None, window, cx)
                .as_deref(),
            Some("🙂にほん")
        );
        view.replace_text_in_range(None, "日本", window, cx);
        assert_eq!(view.marked_text_range(window, cx), None);
        assert_eq!(
            view.selected_text_range(false, window, cx).unwrap().range,
            44..44
        );
        view.replace_and_mark_text_in_range(None, "a", None, window, cx);
        view.replace_and_mark_text_in_range(None, "", None, window, cx);
        assert!(!view.composing());
        view.replace_and_mark_text_in_range(None, "中文", None, window, cx);
        view.unmark_text(window, cx);
        view.unmark_text(window, cx);
        assert_eq!(
            view.text_for_range(40..46, &mut None, window, cx)
                .as_deref(),
            Some("🙂日本中文")
        );
    })?;
    let commands = std::iter::from_fn(|| frontend.input.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        commands[0],
        (
            "Input.imeSetComposition",
            json!({
                "text":"ni","selectionStart":2,"selectionEnd":2,"replacementStart":42,"replacementEnd":45,
            })
        )
    );
    assert_eq!(
        commands[1].1,
        json!({"text":"にほん","selectionStart":1,"selectionEnd":3})
    );
    assert_eq!(commands[2], ("Input.insertText", json!({"text":"日本"})));
    assert_eq!(
        commands[4],
        (
            "Input.imeSetComposition",
            json!({"text":"","selectionStart":0,"selectionEnd":0})
        )
    );
    assert_eq!(commands[6], ("Input.insertText", json!({"text":"中文"})));
    assert_eq!(commands.len(), 7);
    Ok(())
}

/// Send GPUI's native callbacks to a real Console editor and read the
/// result back via CodeMirror's copy/cut events, independent of OS locale.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an installed Chrome or Chromium"]
async fn chromium_console_edits_and_copies_native_input() -> Result<()> {
    use gpui::ClipboardItem;
    use std::time::{Duration, Instant};

    let (host, _events) = BrowserHost::start(None, None, None)?;
    let mut tab = host.open_tab()?;
    let target = tokio::time::timeout(
        Duration::from_secs(8),
        tab.state.wait_for(|s| s.target_id.is_some()),
    )
    .await??
    .target_id
    .clone()
    .unwrap();
    let mut app = TestAppContext::single();
    let pane = app.open_window(size(px(1200.), px(715.)), |window, cx| {
        let (pane, frontend) = Pane::new(DockSide::Right, cx);
        host.open_devtools(target, frontend);
        pane.focus.focus(window, cx);
        pane
    });
    let mut cx = VisualTestContext::from_window(pane.into(), &app);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let evaluate = |cx: &mut VisualTestContext, expression: &str| {
        pane.update(cx, |view, _, _| {
            view.input
                .send(("Runtime.evaluate", json!({"expression":expression})))
        })?
        .map_err(anyhow::Error::from)
    };
    let wait = |cx: &mut VisualTestContext,
                name: &str,
                check: fn(&Pane, &gpui::App) -> bool|
     -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if pane.update(cx, |view, _, cx| check(view, cx))? {
                return Ok(());
            }
            anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    evaluate(&mut cx, "InspectorFrontendAPI.showPanel('console')")?;
    wait(&mut cx, "Console editor", |view, _| view.editor.is_some())?;
    evaluate(&mut cx, "InspectorFrontendHost.zoomIn()")?;
    wait(&mut cx, "frontend zoom", |view, _| view.zoom > 1.)?;
    evaluate(
        &mut cx,
        "import('./ui/legacy/legacy.js').then(({ContextMenu}) => InspectorFrontendHost.copyText(String(ContextMenu.ContextMenu.useSoftMenu)))",
    )?;
    wait(&mut cx, "soft menus", |_, cx| {
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some("true")
    })?;

    pane.update(&mut cx, |view, window, cx| {
        view.replace_text_in_range(None, "abc", window, cx);
        view.replace_and_mark_text_in_range(Some(0..3), "ni", None, window, cx);
        view.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        view.replace_text_in_range(None, "你好", window, cx);
        view.replace_and_mark_text_in_range(None, "x", None, window, cx);
        view.replace_and_mark_text_in_range(None, "", None, window, cx);
    })?;
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    for key in ["c", "x", "c"] {
        cx.write_to_clipboard(ClipboardItem::new_string("old clipboard".to_owned()));
        cx.simulate_keystrokes(&format!("{modifier}-a {modifier}-{key}"));
        wait(&mut cx, "Console clipboard", |_, cx| {
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some("你好")
        })?;
        if key == "x" {
            cx.simulate_keystrokes(&format!("{modifier}-v"));
        }
    }
    Ok(())
}
