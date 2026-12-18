use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use gpui::{Keystroke, TestAppContext, VisualTestContext, WindowAppearance, px, size};
use moli_core::{
    RendererViewportClipboard, RendererViewportEditAction,
    protocol_types::{DocumentActivity, ViewportSurface},
};
use tokio::sync::oneshot;

use super::{DockSide, Event, Pane, Result, Update};
use crate::{
    browser::{self, BrowserWindow},
    host::{BrowserHost, ClipboardAction, KeyInput, TabCommand, TabConnection},
    surface::{dom_key, modifiers, viewport_key_input},
    text_input::MoliTextInputBridge,
};

const FRONTEND_FRAME_TIMEOUT: Duration = Duration::from_secs(30);

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    check: impl Fn(&mut VisualTestContext) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if check(cx) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

// Exercise the shipping bytes, loopback listener, window bindings and split
// widget. No installed browser, test-only script injection or fixed sleeps.
#[test]
fn docked_frontend_runs_on_a_private_moli_surface() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, events) = BrowserHost::start(Some(profile.path().to_owned()), Some(60), None)?;
    let partitions = || {
        std::fs::read_dir(profile.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with("moli-storage-"))
            .count()
    };
    let mut app = TestAppContext::single();
    app.update(browser::bind_keys);
    let (created, panes) = std::sync::mpsc::channel();
    let _observe =
        app.update(|cx| cx.observe_new::<Pane>(move |_, _, cx| created.send(cx.entity()).unwrap()));
    let browser = app.open_window(size(px(1200.), px(800.)), |window, cx| {
        BrowserWindow::new(
            Rc::new(host),
            events,
            Some("data:text/html,<title>Inspect</title><p>Hello</p>".into()),
            DockSide::Right,
            window,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(browser.into(), &app);
    wait_for(&mut cx, "inspected tab", |cx| {
        cx.window_title().as_deref() == Some("Inspect · molio")
    })?;
    let before = partitions();
    cx.simulate_keystrokes("f12");
    let pane = panes.try_recv()?;
    let events = Rc::new(RefCell::new((None, None)));
    let capture = events.clone();
    let _events = app.update(|cx| {
        cx.subscribe(&pane, move |_, event, _| match event {
            Event::Dock(side) => capture.borrow_mut().0 = Some(*side),
            Event::Bounds(bounds) => capture.borrow_mut().1 = Some(*bounds),
            _ => {}
        })
    });
    wait_for(&mut cx, "right dock", |_| {
        let (dock, slot) = *events.borrow();
        dock == Some(DockSide::Right)
            && slot.is_some_and(|s| s.x == 0 && s.width > 0 && s.width < 1200)
    })?;
    assert_eq!(
        partitions(),
        before + 1,
        "the inspector owns a private partition under the profile"
    );
    assert!(pane.update_in(&mut cx, |view, window, _| view.focus.is_focused(window)));
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("{modifier}-shift-d"));
    wait_for(&mut cx, "bottom dock", |_| {
        let (dock, slot) = *events.borrow();
        dock == Some(DockSide::Bottom) && slot.is_some_and(|s| s.width == 1200 && s.height < 700)
    })?;
    assert!(
        panes.try_recv().is_err(),
        "dock switch recreated the frontend"
    );
    cx.dispatch_action(browser::ShowDownloads);
    cx.dispatch_action(browser::PreviousTab);
    wait_for(&mut cx, "restored focus", |cx| {
        pane.update_in(cx, |view, window, _| view.focus.is_focused(window))
    })?;
    let weak = pane.downgrade();
    drop(pane);
    cx.simulate_keystrokes("f12");
    wait_for(&mut cx, "released frontend", |_| weak.upgrade().is_none())?;
    Ok(())
}

async fn open_undocked(
    host: &BrowserHost,
    appearance: WindowAppearance,
) -> Result<(TabConnection, TabConnection, super::Frontend)> {
    let mut tab = host.open_tab()?;
    tab.commands
        .send(TabCommand::Navigate(Some(
            "data:text/html,<title>Inspect</title>".into(),
        )))
        .map_err(|_| anyhow::anyhow!("lost inspected tab"))?;
    let target = tokio::time::timeout(
        Duration::from_secs(10),
        tab.state.wait_for(|s| {
            s.navigation
                .as_ref()
                .is_some_and(|nav| nav.title == "Inspect")
        }),
    )
    .await??
    .target_id
    .clone()
    .unwrap();
    let (pane, frontend) = host.open_devtools(target, DockSide::Undocked, appearance)?;
    let size = super::UNDOCKED_SIZE.map(u32::from);
    for command in [
        TabCommand::Activity(DocumentActivity::new(true, true)),
        TabCommand::Viewport {
            surface: ViewportSurface {
                inner_width: size.width,
                inner_height: size.height,
                outer_width: size.width,
                outer_height: size.height,
                ..ViewportSurface::default()
            },
            revision: 1,
            pointer_position: None,
        },
    ] {
        pane.commands
            .send(command)
            .map_err(|_| anyhow::anyhow!("lost inspector"))?;
    }
    Ok((tab, pane, frontend))
}

#[tokio::test]
async fn frontend_follows_window_appearance_at_startup_and_while_open() -> Result<()> {
    let (host, _events) = BrowserHost::start(None, Some(60), None)?;
    let (_tab, pane, _frontend) = open_undocked(&host, WindowAppearance::Dark).await?;
    let mut frames = pane.viewport.subscribe();
    // Read the empty area of the Elements panel in the actual BGRA surface.
    // These are the pinned theme's container colors, distinct from the initial
    // startup background, so a blank frame cannot satisfy the check.
    let sample = || {
        pane.viewport
            .read(|frame| {
                let middle = frame.layout.height / 2 * frame.layout.width + frame.layout.width / 4;
                let offset = 4 * middle as usize;
                frame
                    .pixels
                    .map(|pixels| pixels[offset..offset + 4].to_vec())
            })
            .flatten()
    };
    for (change, expected) in [
        (None, [40, 40, 40, 255]),
        (Some(WindowAppearance::VibrantLight), [251, 252, 253, 255]),
        (Some(WindowAppearance::VibrantDark), [40, 40, 40, 255]),
    ] {
        if let Some(appearance) = change {
            pane.commands
                .send(TabCommand::DevToolsAppearance(appearance))
                .map_err(|_| anyhow::anyhow!("lost inspector"))?;
        }
        tokio::time::timeout(FRONTEND_FRAME_TIMEOUT, async {
            while sample().as_deref() != Some(&expected) {
                frames.changed().await?;
            }
            Ok::<_, tokio::sync::watch::error::RecvError>(())
        })
        .await
        .with_context(|| format!("expected {expected:?}, saw {:?}", sample()))??;
    }
    Ok(())
}

#[tokio::test]
async fn console_keeps_its_selection_across_undock_and_redock() -> Result<()> {
    let (host, _events) = BrowserHost::start(None, Some(60), None)?;
    let (_tab, mut pane, mut frontend) = open_undocked(&host, WindowAppearance::Light).await?;
    // The pinned frontend alternates between the current and previous side.
    // Opening its own device-mode popup here would split the editor's
    // ShadowRoot selection from the selection used for keyboard input.
    for (i, undocked) in [true, false, true, false].into_iter().enumerate() {
        if i > 0 {
            frontend.actions.send("main.toggle-dock".into()).await?;
        }
        let side = tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(update) = frontend.updates.recv().await {
                if let Update::Layout(Event::Dock(side)) = update {
                    return Some(side);
                }
            }
            None
        })
        .await?
        .expect("inspector closed before docking");
        assert_eq!(side == DockSide::Undocked, undocked);
    }

    let press = |name: &str| -> Result<()> {
        let stroke = Keystroke::parse(name)?;
        for event in ["keydown", "keyup"] {
            let (key, code) = dom_key(&stroke);
            pane.commands
                .send(TabCommand::Key(KeyInput {
                    event,
                    key,
                    code,
                    text: (event == "keydown" && name.len() == 1).then(|| name.to_owned()),
                    modifiers: modifiers(stroke.modifiers),
                    repeat: false,
                }))
                .map_err(|_| anyhow::anyhow!("lost inspector"))?;
        }
        Ok(())
    };
    // In hosted mode zoom belongs to the embedder. Check the bridge after
    // redocking, when the inspector and the page share a window.
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    for (command, expected) in [
        ("=", 1.1),
        ("0", 1.0),
        ("-", 0.9),
        ("0", 1.0),
        ("main.zoom-in", 1.1),
        ("main.zoom-reset", 1.0),
        ("main.zoom-out", 0.9),
        ("main.zoom-reset", 1.0),
    ] {
        if command.starts_with("main.") {
            // Invoke the same registered actions as the Command Menu,
            // independently of keyboard bindings and its async search UI.
            frontend.actions.send(command.into()).await?;
        } else {
            press(&format!("{modifier}-{command}"))?;
        }
        let zoom = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(update) = frontend.updates.recv().await {
                if let Update::Zoom(zoom) = update {
                    return Some(zoom);
                }
            }
            None
        })
        .await
        .with_context(|| format!("waiting for inspector zoom via {command}"))?;
        assert_eq!(zoom, Some(expected));
    }
    press("escape")?;
    tokio::time::timeout(
        Duration::from_secs(15),
        pane.state.wait_for(|s| s.editor.is_some()),
    )
    .await
    .context("waiting for the Console drawer")??;
    // Each token boundary can replace text nodes as CodeMirror highlights it.
    let command = "document.title";
    for (i, ch) in command.char_indices() {
        press(&ch.to_string())?;
        let editor = tokio::time::timeout(
            Duration::from_secs(5),
            pane.state
                .wait_for(|s| s.editor.as_ref().is_some_and(|e| e.text.len() > i)),
        )
        .await
        .with_context(|| format!("waiting for character {ch}"))??;
        let editor = editor.editor.as_ref().unwrap();
        assert_eq!(editor.text, &command[..=i]);
        assert_eq!(editor.selection, i + 1..i + 1, "caret after {ch}");
    }

    // CodeMirror renders one element per line. Its own clipboard handlers
    // serialize the logical document, including blank lines and whitespace.
    let document = pane.state.borrow().document.context("frontend document")?;
    let mut updates = pane.state.clone();
    let mut send = async |command, sequence| -> Result<_> {
        pane.commands
            .send(command)
            .map_err(|_| anyhow::anyhow!("lost inspector"))?;
        let state = tokio::time::timeout(
            Duration::from_secs(5),
            updates.wait_for(|s| s.editor_ack == Some(sequence)),
        )
        .await??;
        state.editor.clone().context("editor after edit")
    };
    let mut input = MoliTextInputBridge::default();
    let refresh = |input: &mut MoliTextInputBridge| {
        let state = pane.state.borrow();
        input.refresh(state.document, state.editor.clone(), state.editor_ack);
    };
    let suffix = "\n\n\"two  spaces\"\n'😀'";
    let expected = format!("{command}{suffix}");
    refresh(&mut input);
    let edit = input
        .edit(RendererViewportEditAction::Commit {
            range: None,
            text: suffix.into(),
        })
        .context("Console editor")?;
    let sequence = edit.sequence;
    let edited = send(TabCommand::Edit(edit), sequence).await?;
    let mut frames = pane.viewport.subscribe();
    let before = pane.viewport.read(|frame| frame.sequence);
    press(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    })?;
    let mut selection = pane.state.clone();
    let revision = tokio::time::timeout(
        Duration::from_secs(5),
        selection.wait_for(|s| {
            s.document == Some(document)
                && s.editor.as_ref().is_some_and(|e| {
                    e.target == edited.target
                        && e.text == edited.text
                        && !e.text.is_empty()
                        && e.selection == (0..e.text.encode_utf16().count())
                })
        }),
    )
    .await
    .context("selecting the Console text")??
    .editor
    .as_ref()
    .expect("selected Console editor")
    .revision;

    // Key dispatch publishes the native range before CodeMirror receives
    // selectionchange. Rasterization can still be finishing a pre-selection
    // frame, so wait for the selected revision with the frontend paint budget.
    tokio::time::timeout(
        FRONTEND_FRAME_TIMEOUT,
        frames.wait_for(|_| {
            pane.viewport
                .read(|frame| {
                    frame.document == document
                        && Some(frame.sequence) > before
                        && frame.editor_revision == Some(revision)
                })
                == Some(true)
        }),
    )
    .await
    .with_context(|| {
        let latest = pane.viewport.read(|frame| (frame.sequence, frame.editor_revision));
        format!("presenting the Console selection at revision {revision} after {before:?}, saw {latest:?}")
    })??;
    let mut clipboard = async |key: &str, action| -> Result<_> {
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let stroke = Keystroke::parse(&format!("{modifier}-{key}"))?;
        refresh(&mut input);
        let sequence = input.clipboard(&action).context("clipboard sequence")?;
        let (reply, text) = oneshot::channel();
        let editor = send(
            TabCommand::Clipboard {
                input: RendererViewportClipboard {
                    document,
                    source: viewport_key_input("keydown", &stroke, false, None)
                        .clipboard_shortcut(),
                    action,
                    sequence: Some(sequence),
                },
                reply: Some(reply),
            },
            sequence,
        )
        .await?;
        Ok((editor, text.await.ok().flatten()))
    };
    let (_, copied) = clipboard("c", ClipboardAction::Copy).await?;
    assert_eq!(copied.as_ref(), Some(&expected));
    let (empty, cut) = clipboard("x", ClipboardAction::Cut).await?;
    assert_eq!(cut.as_ref(), Some(&expected));
    assert!(empty.text.is_empty());
    // In a fresh profile DevTools cancels the first paste to display its
    // warning. The browser must respect that cancellation in an empty editor.
    let (after, _) = clipboard("v", ClipboardAction::Paste(cut)).await?;
    assert!(after.text.is_empty());
    Ok(())
}
