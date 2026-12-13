use std::rc::Rc;

use gpui::{
    Bounds, EntityInputHandler, Keystroke, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent,
    TestAppContext, TouchPhase, VisualTestContext, point, prelude::*, px, size,
};
use serde_json::json;

use super::{DockSide, Pane, Result, pane::key_event};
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
    let scroll = ScrollWheelEvent {
        position: target,
        delta: ScrollDelta::Pixels(point(px(15.), px(-40.))),
        modifiers,
        touch_phase: TouchPhase::Moved,
    };
    cx.simulate_event(scroll.clone());
    let zoomed = input();
    for kind in ["mouseMoved", "mousePressed", "mouseReleased", "mouseWheel"] {
        assert!(
            zoomed
                .iter()
                .any(|e| e["type"] == kind && e["x"] == 240.0 && e["y"] == 64.0),
            "missing {kind} in {zoomed:?}"
        );
    }
    let wheel = zoomed.iter().find(|e| e["type"] == "mouseWheel").unwrap();
    assert_eq!(wheel["deltaX"], -12.0);
    assert_eq!(wheel["deltaY"], 32.0);

    // Older Chromium still needs CSS coordinates but unscaled deltas.
    frontend
        .updates
        .try_send(super::Update::WheelDeltasInDips)?;
    cx.run_until_parked();
    cx.simulate_event(scroll);
    let wheel = input()
        .into_iter()
        .find(|e| e["type"] == "mouseWheel")
        .unwrap();
    assert_eq!(wheel["x"], 240.0);
    assert_eq!(wheel["y"], 64.0);
    assert_eq!(wheel["deltaX"], -15.0);
    assert_eq!(wheel["deltaY"], 40.0);

    // Test dispatch with BrowserWindow's real bindings and action handlers.
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!(
        "{primary}-- {primary}-0 {primary}-= {primary}-l a"
    ));
    let keys = input();
    assert_eq!(
        keys.iter()
            .filter(|e| e["type"] == "rawKeyDown" || e["type"] == "keyDown")
            .map(|e| e["windowsVirtualKeyCode"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [189, 48, 187, 76, 65]
    );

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

#[test]
fn macos_shortcuts_keep_option_text_and_send_edit_commands_only_on_key_down() {
    let mut stroke = Keystroke {
        key: "l".into(),
        key_char: Some("@".into()),
        modifiers: Modifiers::alt(),
    };
    let event = key_event(&stroke, true, false, true);
    assert_eq!(event["type"], "keyDown");
    assert_eq!(event["text"], "@");
    assert_eq!(event["modifiers"], 1);
    assert_eq!(key_event(&stroke, false, false, true)["text"], "");
    assert_eq!(key_event(&stroke, true, false, false)["text"], "");
    stroke.modifiers.shift = true;
    stroke.key_char = Some("ﬁ".into());
    assert_eq!(key_event(&stroke, true, false, true)["text"], "ﬁ");
    stroke.key_char = None;
    for (key, mods, command) in [
        ("a", Modifiers::command(), "SelectAll"),
        ("c", Modifiers::command(), "Copy"),
        ("x", Modifiers::command(), "Cut"),
        ("z", Modifiers::command(), "Undo"),
        ("z", Modifiers::command_shift(), "Redo"),
    ] {
        stroke.key = key.into();
        stroke.modifiers = mods;
        let down = key_event(&stroke, true, false, true);
        assert_eq!(down["commands"], json!([command]));
        assert_eq!(down["type"], "rawKeyDown");
        assert!(
            key_event(&stroke, false, false, true)
                .get("commands")
                .is_none()
        );
        assert!(
            key_event(&stroke, true, false, false)
                .get("commands")
                .is_none()
        );
    }
    for (key, mods) in [
        ("x", Modifiers::command_shift()),
        ("z", Modifiers::command() | Modifiers::alt()),
        ("z", Modifiers::shift()),
    ] {
        stroke.key = key.into();
        stroke.modifiers = mods;
        assert!(
            key_event(&stroke, true, false, true)
                .get("commands")
                .is_none()
        );
    }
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

/// Check the real frontend with the same ancestor actions and bindings as a
/// docked tab. The macOS event payloads can also be exercised on Linux.
#[cfg(unix)]
#[test]
#[ignore = "requires an installed Chrome or Chromium"]
fn chromium_docked_shortcuts_and_native_editing() -> Result<()> {
    use gpui::ClipboardItem;
    use std::time::{Duration, Instant};

    let (host, events) = BrowserHost::start(None, None, None)?;
    let mut app = TestAppContext::single();
    app.update(browser::bind_keys);
    let (created, panes) = std::sync::mpsc::channel();
    let _observe =
        app.update(|cx| cx.observe_new::<Pane>(move |_, _, cx| created.send(cx.entity()).unwrap()));
    let browser = app.open_window(size(px(1200.), px(800.)), |window, cx| {
        BrowserWindow::new(
            Rc::new(host),
            events,
            Some("data:text/html,<title>Editing</title><p>Hello</p>".into()),
            DockSide::Right,
            window,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(browser.into(), &app);
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.window_title().as_deref() != Some("Editing · molio") {
        cx.run_until_parked();
        anyhow::ensure!(Instant::now() < deadline, "inspected tab did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.simulate_keystrokes("f12");
    let pane = panes.try_recv()?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(pane.update_in(&mut cx, |pane, window, _| pane.focus.is_focused(window)));
    let evaluate = |cx: &mut VisualTestContext, expression: &str| {
        pane.update(cx, |view, _| {
            view.input
                .send(("Runtime.evaluate", json!({"expression":expression})))
        })
        .map_err(anyhow::Error::from)
    };
    let wait = |cx: &mut VisualTestContext,
                name: &str,
                check: &dyn Fn(&mut Pane, &mut gpui::Window, &mut gpui::Context<Pane>) -> bool|
     -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if pane.update_in(cx, check) {
                return Ok(());
            }
            anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let wait_for_clipboard = |cx: &mut VisualTestContext, expected: &str| {
        wait(cx, &format!("clipboard text {expected:?}"), &|_, _, cx| {
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some(expected)
        })
    };
    evaluate(&mut cx, "InspectorFrontendAPI.showPanel('console')")?;
    wait(&mut cx, "Console editor", &|view, _, _| {
        view.editor.is_some()
    })?;
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("{modifier}--"));
    wait(&mut cx, "frontend zoom out", &|view, _, _| view.zoom < 1.)?;
    cx.simulate_keystrokes(&format!("{modifier}-0"));
    wait(&mut cx, "frontend zoom reset", &|view, _, _| {
        view.zoom == 1.
    })?;
    cx.simulate_keystrokes(&format!("{modifier}-="));
    wait(&mut cx, "frontend zoom in", &|view, _, _| view.zoom > 1.)?;
    evaluate(
        &mut cx,
        "import('./ui/legacy/legacy.js').then(({ContextMenu}) => InspectorFrontendHost.copyText(String(ContextMenu.ContextMenu.useSoftMenu)))",
    )?;
    wait_for_clipboard(&mut cx, "true")?;

    // Measure rendered displacement rather than WheelEvent.deltaY, whose
    // units also depend on device scale in some Chromium versions.
    evaluate(
        &mut cx,
        r#"
        (() => {
            const box = document.body.appendChild(document.createElement('div'));
            box.style.cssText = 'position:fixed;inset:0;overflow:auto;z-index:2147483647';
            box.appendChild(document.createElement('div')).style.height = '3000px';
            box.addEventListener('scrollend', () => {
                const distance = box.scrollTop * InspectorFrontendHost.zoomFactor();
                box.remove();
                InspectorFrontendHost.copyText(String(Math.round(distance)));
            }, {once: true});
            requestAnimationFrame(() => InspectorFrontendHost.copyText('scroll ready'));
        })()
    "#,
    )?;
    wait_for_clipboard(&mut cx, "scroll ready")?;
    // Hit the right pane beyond the default headless window's width.
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(1050.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-110.))),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    });
    wait_for_clipboard(&mut cx, "110")?;

    pane.update_in(&mut cx, |view, window, cx| {
        view.replace_text_in_range(None, "abc", window, cx);
        view.replace_and_mark_text_in_range(Some(0..3), "ni", None, window, cx);
        view.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
        view.replace_text_in_range(None, "你好", window, cx);
        view.replace_and_mark_text_in_range(None, "x", None, window, cx);
        view.replace_and_mark_text_in_range(None, "", None, window, cx);
    });
    for key in ["c", "x", "c"] {
        cx.write_to_clipboard(ClipboardItem::new_string("old clipboard".to_owned()));
        cx.simulate_keystrokes(&format!("{modifier}-a {modifier}-{key}"));
        wait_for_clipboard(&mut cx, "你好")?;
        if key == "x" {
            cx.simulate_keystrokes(&format!("{modifier}-v"));
        }
    }

    // CodeMirror uses block elements for lines and a placeholder BR for
    // empty lines. Reconvert the last 'f' using the actual reported range.
    for (before, after) in [("abc\ndef", "abc\ndeX"), ("🙂\n\ndef", "🙂\n\ndeX")] {
        pane.update_in(&mut cx, |view, window, cx| {
            view.replace_text_in_range(None, before, window, cx);
        });
        cx.simulate_keystrokes("shift-left");
        wait(&mut cx, "last-line selection", &|view, window, cx| {
            view.selected_text_range(false, window, cx)
                .is_some_and(|s| s.range == (6..7) && s.reversed)
        })?;
        pane.update_in(&mut cx, |view, window, cx| {
            assert_eq!(
                view.text_for_range(0..7, &mut None, window, cx).as_deref(),
                Some(before)
            );
            let replacement = view.selected_text_range(false, window, cx).unwrap().range;
            view.replace_and_mark_text_in_range(Some(replacement), "x", None, window, cx);
            view.replace_text_in_range(None, "X", window, cx);
        });
        cx.simulate_keystrokes(&format!("{modifier}-a {modifier}-c"));
        wait_for_clipboard(&mut cx, after)?;
    }

    // Elements find uses a native search input, without CodeMirror bindings.
    // Elements cancels any current search when its initial DOM arrives.
    // Wait for the default node selection before opening the find field.
    evaluate(
        &mut cx,
        r#"
        (async () => {
            const {InspectorView} = await import('./ui/legacy/legacy.js');
            await InspectorView.InspectorView.instance().showPanel('elements');
            const {ElementsPanel} = await import('./panels/elements/elements.js');
            const panel = ElementsPanel.ElementsPanel.instance();
            while (!panel.selectedDOMNode()) await new Promise(requestAnimationFrame);
            InspectorFrontendHost.copyText('tree ready');
        })()
    "#,
    )?;
    wait_for_clipboard(&mut cx, "tree ready")?;
    cx.simulate_keystrokes(&format!("{modifier}-f"));
    wait(&mut cx, "Elements search", &|view, _, _| {
        view.editor.is_some()
    })?;
    let mac_key = |cx: &mut VisualTestContext, key: &str, modifiers, text: Option<&str>| {
        let stroke = Keystroke {
            key: key.to_owned(),
            modifiers,
            key_char: text.map(str::to_owned),
        };
        pane.update(cx, |view, _| {
            for down in [true, false] {
                view.input
                    .send((
                        "Input.dispatchKeyEvent",
                        key_event(&stroke, down, false, true),
                    ))
                    .unwrap();
            }
        });
    };
    cx.simulate_keystrokes("a b c");
    mac_key(&mut cx, "l", Modifiers::alt(), Some("@"));
    mac_key(&mut cx, "a", Modifiers::command(), None);
    for key in ["c", "x"] {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        mac_key(&mut cx, key, Modifiers::command(), None);
        wait_for_clipboard(&mut cx, "abc@")?;
    }
    wait(&mut cx, "search cleared by cut", &|view, window, cx| {
        view.text_for_range(0..4, &mut None, window, cx).as_deref() == Some("")
    })?;
    mac_key(&mut cx, "z", Modifiers::command(), None);
    wait(&mut cx, "undo search cut", &|view, window, cx| {
        view.text_for_range(0..4, &mut None, window, cx).as_deref() == Some("abc@")
    })?;
    mac_key(&mut cx, "z", Modifiers::command_shift(), None);
    wait(&mut cx, "redo search cut", &|view, window, cx| {
        view.text_for_range(0..4, &mut None, window, cx).as_deref() == Some("")
    })?;
    Ok(())
}
