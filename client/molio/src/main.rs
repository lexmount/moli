mod address;
mod address_target;
mod browser;
mod chrome;
mod cli;
mod devtools;
mod download_page;
mod downloads;
mod edit_command;
mod favicon;
mod host;
mod icons;
mod palette;
mod surface;
mod text_input;
mod touch;
mod viewport_edit_sequence;

use std::{future, rc::Rc};

use clap::Parser;
use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use tokio::sync::oneshot;

use crate::{browser::BrowserWindow, cli::Cli, host::BrowserHost};

#[cfg(windows)]
#[global_allocator]
static ALLOCATOR: moli_v8_init::allocator::Allocator = moli_v8_init::allocator::Allocator;

fn main() -> anyhow::Result<()> {
    // SAFETY: the app owns startup, before WebGL, GPUI or any engine worker.
    let cache = unsafe { moli_v8_init::allocator::acquire_at_startup()? };
    moli_webgl::enable();
    let cli = Cli::parse();
    if moli_trace::cpu_profile_enabled() {
        use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};
        tracing_subscriber::registry()
            .with(Targets::new().with_target("moli_cpu_profile", tracing::Level::INFO))
            .with(
                tracing_subscriber::fmt::layer()
                    .with_timer(tracing_subscriber::fmt::time::uptime())
                    .with_ansi(false)
                    .with_writer(std::io::stderr),
            )
            .try_init()?;
    }
    #[cfg(feature = "audio-ext")]
    moli_audio::output::install_system_output(moli_audio::output::OutputMode::MediaAndWebAudio);
    let local_file_policy = cli.local_file_policy()?;
    let (quit_on_signal, quit_requested) = oneshot::channel();
    let (host, host_events) = BrowserHost::start_with_debugging(
        cli.profile_dir,
        cli.max_fps,
        Some(host::AppTasks {
            quit_on_signal,
            cache,
        }),
        cli.remote_debugging_port,
        local_file_policy,
    )?;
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
                cx.new(|cx| {
                    BrowserWindow::new(host, host_events, cli.url, cli.devtools_dock, window, cx)
                })
            },
        )
        .expect("open browser window");
        cx.activate(true);
    });
    Ok(())
}
