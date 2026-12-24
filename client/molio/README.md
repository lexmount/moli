# molio desktop browser

From the workspace root, run the desktop app with a URL or leave the URL out to open a blank tab.

```sh
cargo run --locked -p molio -- https://example.org
```

Run `cargo run --locked -p molio -- --help` to see all startup options. By default, molio follows the display refresh rate. Use `--max-fps 60` to cap it at 60 FPS or `--max-fps 0` to remove the cap.

Molio enables `audio-ext` by default. Web Audio and media tracks share one stereo output device. Web Audio can decode mono or stereo AAC in M4A and PCM in WAV, then play looping or one-shot buffer sources through gain, compressor and convolver nodes. The `media-ext` feature handles video decoding and keeps media tracks synchronized with the video clock.

Use `cargo run --locked -p molio --no-default-features` to disable sound output while retaining video decoding. Add `--features audio-ext` to turn sound back on.

Web pages see the window's light or dark appearance through CSS `prefers-color-scheme` and JavaScript `matchMedia()`. Changes take effect without reloading. A color scheme set in DevTools takes precedence for that tab until you clear it.

Use `--profile-dir DIRECTORY` to persist your molio profile. The address field opens URLs and submits search terms to DuckDuckGo. Address suggestions use visits from the current session.

Open local pages by passing a `file://` URL at startup or entering it in the address bar. For example, run `cargo run --locked -p molio -- file:///tmp/example.html`. This keeps the usual restrictions on web pages accessing local files.

Use `--block-host-file-access` or set `MOLI_BLOCK_HOST_FILE_ACCESS=1` to block file URLs and host paths supplied through automation, as in `moli`.

Files save to your system's Downloads folder. Open the Downloads tab from the toolbar, the browser menu, or with Ctrl+J (Cmd+J on macOS). Search by file name or source, cancel a transfer, open a finished file, or reveal it in its folder. With `--profile-dir`, Molio restores download history on startup.

Right-click a page, link, image, selection, text field, tab or the address bar for relevant commands. Use ↑ and ↓ to move between commands, Enter to choose one and Esc to dismiss the menu. **Inspect** selects the clicked element in DevTools. **Save link** downloads an HTTP or HTTPS resource. **Save image** writes the original bytes of a successfully loaded HTTP or HTTPS image to Downloads without fetching it again. Pages can provide their own menu by canceling the `contextmenu` event.

Molio's clipboard supports plain text. If a selection includes an image or another embedded object, **Cut** leaves both the selection and the clipboard intact unless the page handles the cut itself. Select just the text to cut it.

Spread two fingers on the trackpad to magnify the page around the pointer up to 4×. Pinch inward to return to the original view. Scroll with two fingers to pan while magnified. This keeps the page layout and the menu's zoom level unchanged. Press Ctrl+0 (Cmd+0 on macOS) to reset both kinds of zoom. Interactive pages can handle the gesture themselves by canceling the Ctrl+wheel event.

Right-click a blank area of the page and choose **Save as Markdown** or **Save as PDF** to export the current document to Downloads. Markdown includes live page content. PDF uses the page's print styles, backgrounds and CSS page size. Molio names the file after the page title and adds a number if the name is already in use.

The GPUI-CE window displays software frames from Moli's Realtime renderer. The raster worker writes into GPUI-allocated BGRA buffers, and the window uploads each completed frame by borrowing its pixels. The UI and platform crates are pinned to the same Git revision. Tabs have independent navigation history, zoom, and focus state. The page surface accepts keyboard, mouse, composition input, text clipboard shortcuts, and dropped files.

macOS uses GPUI-CE's Metal backend. Debian and Ubuntu workspace builds need `pkg-config`, `libfontconfig1-dev`, `libwayland-dev`, `libxcb1-dev`, `libxkbcommon-dev`, and `libxkbcommon-x11-dev` in addition to the workspace's regular build dependencies.

## Developer Tools

Press **F12** or choose **Developer Tools** from the browser menu. DevTools opens on the right of the current tab by default. In DevTools, open **⋮ → Dock side** to move the panel to the left, bottom, right or a separate window. Drag the divider to resize the page. Changing sides keeps the same DevTools session, including the selected element and Console history. Press **F12** again to close it.

Use `--devtools-dock` to choose the initial placement (`right`, `bottom`, `left` or `undocked`). This option does not open DevTools on startup. New panels use the last placement selected in this molio session.

```sh
cargo run --locked --release -p molio -- --devtools-dock=bottom https://example.org
```

| Action | Linux | macOS |
| --- | --- | --- |
| Toggle Developer Tools | Ctrl+Shift+I | Cmd+Option+I |
| Inspect an element | Ctrl+Shift+C | Cmd+Shift+C |
| Switch to the previous dock side | Ctrl+Shift+D | Cmd+Shift+D |

Hover over a node in Elements to see its box highlighted in molio. Use the picker to select an element on the page, then try `$0` in Console. Press Escape to cancel picking.

molio bundles a [pinned DevTools frontend](vendor/devtools/README.md). Building and running molio requires no Chromium installation. Each inspector runs on its own Moli surface in a separate, in-memory browser context. DevTools stays responsive when a breakpoint pauses the inspected page. The inspector is private to the tab and does not appear in CDP target discovery.

The inspector uses the bundled DevTools styles. Its automatic theme follows the window appearance, including when you undock it. You can also choose a theme in DevTools settings. On macOS, the generic monospace family prefers Menlo when system fonts are enabled and Menlo is available.

The frontend connects to the inspected tab over a loopback page WebSocket. The upstream split view supplies the rectangle for the inspected page. Both surfaces use native molio painting and input. Background tabs suspend their docked panels. Local inspection works without an explicit debugging port.

The available panels and commands depend on Moli's CDP support. Use **Computed** and **Show all** to inspect resolved styles. The Styles pane can display inline styles, but Moli does not yet report the full list of matching stylesheet rules. To record the main document request in Network, reload through DevTools. Navigation from the desktop address bar uses the native loading path.

If you open DevTools after navigating from the address bar, **Sources** looks up the original response in the HTTP cache. Opening a source never resends the request. If the response was not cached or has been evicted, reload the page in DevTools to inspect it. When DevTools is already inspecting a tab, molio can retain up to 4 MiB of decoded HTML for a native navigation. It releases that copy when the last inspecting frontend disconnects or the document is replaced.

To exercise the bundled frontend and check the resource archive, run these commands from the repository root.

```sh
cargo nextest run --locked --release -p molio devtools::
python3 client/molio/vendor/devtools/update.py --verify
```

## Remote debugging

To connect a CDP client directly to the running desktop browser, start molio with an explicit loopback port. This does not require Chrome.

```sh
cargo run --locked --release -p molio -- --remote-debugging-port=9222 https://example.org
```

In another terminal, query the browser endpoint and the list of open tabs.

```sh
curl http://127.0.0.1:9222/json/version
curl http://127.0.0.1:9222/json/list
```

Use the browser's `webSocketDebuggerUrl` for target management or a tab's URL for a direct page session. Local and remote clients share the same live tabs. Use `--remote-debugging-port=0` to choose a free port and read the WebSocket URL from stderr. With `--profile-dir DIRECTORY` and port zero, `DIRECTORY/DevToolsActivePort` also contains the port and browser WebSocket path on separate lines.

To open the bundled frontend in a browser, follow a tab's `devtoolsFrontendUrl` from `/json/list`. The URL uses the bound loopback address even when you request the list through `localhost`.

Enable the server only for trusted local clients. CDP can run JavaScript in your tabs and close the browser. Without the flag, opening Developer Tools starts a loopback listener for page connections only, with browser and discovery endpoints disabled.

## Implementation

At startup molio checks for direct screen input to set `navigator.maxTouchPoints`. Windows and X11 report a contact count. X11 falls back to one if a direct device has no known limit. Wayland reports ten when a seat supports touch, following [Chromium's Wayland policy](https://chromium.googlesource.com/chromium/src.git/+/dac5b7bd76acdd1dc3cca7d324dce38561aa75f2/ui/ozone/platform/wayland/host/wayland_connection.cc). On macOS 27 and later, molio uses five when [AppKit reports Multi-Touch on a display](https://developer.apple.com/documentation/technotes/tn3212-adopting-gesture-recognizers-for-sidecar-touch-support). Trackpad gestures alone leave the count at zero.

Disabling DevTools touch emulation restores the startup value. The `moli` CLI keeps its desktop default of zero regardless of the host hardware.

The desktop app currently runs the renderer on a dedicated thread in the same process. Process isolation and native input validation across macOS, Windows, X11, and Wayland are open.
