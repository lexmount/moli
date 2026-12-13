mod address;
mod address_target;
mod browser;
mod devtools;
mod download_page;
mod downloads;
mod favicon;
mod host;
mod icons;
mod palette;
mod surface;
mod text_input;
mod viewport_edit_sequence;

use std::{future, path::PathBuf, rc::Rc};

use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use tokio::sync::oneshot;

use crate::{browser::BrowserWindow, host::BrowserHost};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut profile = None;
    let mut initial = None;
    let mut max_fps = None;
    let mut debugging_port = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: molio [--profile-dir DIRECTORY] [--max-fps HZ] [--remote-debugging-port PORT] [URL]\n\n--max-fps HZ                 Set the maximum realtime frame rate (0 for unlimited).\n                             Omit to follow the window display clock.\n--remote-debugging-port PORT Expose CDP on 127.0.0.1 (0 chooses a free port).\n\nPress F12 to open Developer Tools for the selected tab."
                );
                return Ok(());
            }
            "--profile-dir" => {
                profile =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        anyhow::anyhow!("missing --profile-dir value")
                    })?));
            }
            "--max-fps" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing --max-fps value"))?;
                max_fps = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| anyhow::anyhow!("--max-fps must be a nonnegative integer"))?,
                );
            }
            "--remote-debugging-port" => {
                let port = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing --remote-debugging-port value"))?;
                debugging_port = Some(devtools::parse_port(&port)?);
            }
            _ if argument.starts_with("--remote-debugging-port=") => {
                debugging_port = Some(devtools::parse_port(
                    argument.trim_start_matches("--remote-debugging-port="),
                )?);
            }
            _ if initial.is_none() => initial = Some(argument),
            _ => anyhow::bail!("unexpected argument {argument}"),
        }
    }
    let (quit_on_signal, quit_requested) = oneshot::channel();
    let (host, host_events) =
        BrowserHost::start_with_debugging(profile, max_fps, Some(quit_on_signal), debugging_port)?;
    let host = Rc::new(host);
    gpui_platform::application().run(move |cx: &mut App| {
        browser::bind_keys(cx);
        let quitting_host = Rc::clone(&host);
        cx.on_app_quit(move |_| {
            quitting_host.shutdown();
            future::ready(())
        })
        .detach();
        cx.spawn(async move |cx| {
            if quit_requested.await.is_ok() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("molio".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: Some(point(px(12.), px(12.))),
                }),
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(480.), px(300.))),
                app_id: Some("org.lexmount.molio".into()),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| BrowserWindow::new(host, host_events, initial, window, cx))
            },
        )
        .expect("open browser window");
        cx.activate(true);
    });
    Ok(())
}
