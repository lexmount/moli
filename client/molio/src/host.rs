mod page_export;

use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    future::pending,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use moli_core::{
    LayoutPolicy, OptionalResourceFetchMask, RendererDocumentLifecycleIdentity,
    RendererOwnerAction, RendererViewportClipboard, RendererViewportClipboardResult,
    RendererViewportClipboardSource as ClipboardSource, RendererViewportContextMenu,
    RendererViewportEdit, RendererViewportEditor, RendererViewportNavigation,
    RendererViewportPinch, RendererViewportPointerInput, RendererViewportPointerSample,
    RendererViewportWheelInput,
    page::{
        BufferedViewportFrames, CompletedPageCommand, Page, PageInputExt, RendererAuxiliaryWindow,
        RendererDraggedFile, RendererPageWindowIdentity, RendererPopupActivationParts,
        ViewportBuffers, ViewportOutput, ViewportState, ViewportUpdate,
    },
    protocol_types::{DocumentActivity, ViewportSurface},
    runtime::{Browser, BrowserConfig},
};
use moli_fetch::LocalFilePolicy;
use moli_protocol_server::protocol_server::desktop::{
    DesktopDevTools, DesktopEvent, DesktopTargets,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, LocalSet},
};

use crate::downloads::{DownloadClient, Downloads};
pub use page_export::PageFormat;

/// Process-wide tasks owned by the application's browser host.
pub struct AppTasks {
    pub quit_on_signal: oneshot::Sender<()>,
    pub cache: Option<moli_v8_init::allocator::Maintenance>,
}

pub struct BrowserHost {
    tabs: mpsc::UnboundedSender<OpenTab>,
    prefers_dark: watch::Sender<bool>,
    frontends: crate::devtools::Frontends,
    follow_display: bool,
    pub downloads: DownloadClient,
    worker: RefCell<Option<(oneshot::Sender<()>, thread::JoinHandle<()>)>>,
}

pub enum BrowserEvent {
    OpenTarget(String, RendererPageWindowIdentity, bool),
    ActivateTarget(String),
    CloseTarget(String),
    Popup(Box<RendererPopupActivationParts>),
    ClosePopup(RendererAuxiliaryWindow),
}

pub struct TabConnection {
    pub commands: mpsc::UnboundedSender<TabCommand>,
    pub state: watch::Receiver<TabState>,
    pub viewport: Arc<ViewportOutput>,
    pub display_ticks: Option<watch::Sender<(u64, Instant)>>,
    pub window_identity: RendererPageWindowIdentity,
}

#[derive(Clone, Default)]
pub struct TabState {
    pub target_id: Option<String>,
    pub navigation: Option<RendererViewportNavigation>,
    pub document: Option<RendererDocumentLifecycleIdentity>,
    pub favicon: Option<Arc<gpui::RenderImage>>,
    pub pending_url: Option<String>,
    pub loading: bool,
    pub error: Option<TabError>,
    pub insecure_tls: bool,
    pub editor: Option<RendererViewportEditor>,
    pub editor_ack: Option<u64>,
}

impl TabState {
    pub fn certificate_error_url(&self) -> Option<&url::Url> {
        match self.error.as_ref() {
            Some(TabError::Certificate(url)) => Some(url),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum TabError {
    Certificate(url::Url),
    Failed(String),
}

/// Bind the hit test to the editor read immediately after pointer dispatch.
/// The editor watch can be delivered before or after this reply.
pub struct PageMenu {
    pub target: Box<RendererViewportContextMenu>,
    pub editor: Option<MenuEditor>,
}

#[derive(Clone, Copy)]
pub struct MenuEditor {
    pub document: RendererDocumentLifecycleIdentity,
    pub target: u32,
    pub revision: u64,
    pub can_copy: bool,
}

impl PageMenu {
    fn capture(
        document: RendererDocumentLifecycleIdentity,
        target: Box<RendererViewportContextMenu>,
        state: &TabState,
    ) -> Option<Self> {
        if state.document != Some(document) || state.error.is_some() {
            return None;
        }
        let editor = if let Some(id) = target.editor_target {
            let editor = state.editor.as_ref().filter(|editor| editor.target == id)?;
            Some(MenuEditor {
                document,
                target: id,
                revision: editor.revision,
                can_copy: !editor.password && editor.has_selection,
            })
        } else {
            None
        };
        Some(Self { target, editor })
    }
}

pub enum TabCommand {
    Navigate(Option<String>),
    OpenResource(url::Url, moli_core::page::RendererNavigationInitiator),
    Download(Box<moli_core::page::RendererPendingDownloadActivation>),
    SavePage {
        document: RendererDocumentLifecycleIdentity,
        format: PageFormat,
    },
    ContinueToSite(url::Url),
    History(i64),
    Stop,
    Viewport {
        surface: ViewportSurface,
        revision: u64,
        pointer_position: Option<(f64, f64)>,
    },
    Activity(DocumentActivity),
    DevToolsAppearance(gpui::WindowAppearance),
    Pointer {
        input: RendererViewportPointerInput,
        sampled_at: Instant,
        context_menu: Option<oneshot::Sender<PageMenu>>,
    },
    PointerPosition {
        viewport_revision: u64,
        position: Option<(f64, f64)>,
    },
    CancelPointer {
        document: RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
    },
    Wheel(RendererViewportWheelInput),
    Pinch {
        document: RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
        pinch: RendererViewportPinch,
    },
    Key(KeyInput),
    InsertText(String),
    Edit(RendererViewportEdit),
    Clipboard {
        input: RendererViewportClipboard,
        reply: Option<oneshot::Sender<Option<String>>>,
    },
    DropFiles {
        document: RendererDocumentLifecycleIdentity,
        position: (f64, f64),
        paths: Vec<PathBuf>,
        modifiers: u8,
    },
}

pub(crate) use moli_core::RendererViewportClipboardAction as ClipboardAction;

impl TabCommand {
    pub fn pointer(input: RendererViewportPointerInput) -> Self {
        Self::Pointer {
            input,
            sampled_at: Instant::now(),
            context_menu: None,
        }
    }

    /// Transfer the moves already waiting before forwarding a display tick.
    /// Include the lookahead, stop at the first other command and leave new
    /// arrivals for the next turn so a continuous drag cannot starve the clock.
    fn drain_mouse_moves(
        queued: &mut Option<Self>,
        commands: &mut mpsc::UnboundedReceiver<Self>,
        mut push: impl FnMut(RendererViewportPointerInput, Instant),
    ) {
        let pending = commands.len() + usize::from(queued.is_some());
        for _ in 0..pending {
            match queued.take().or_else(|| commands.try_recv().ok()) {
                Some(Self::Pointer {
                    input, sampled_at, ..
                }) if input.event == "mousemove" => {
                    push(input, sampled_at);
                }
                next => {
                    *queued = next;
                    break;
                }
            }
        }
    }

    fn coalesce_into(&self, next: &mut Self) -> bool {
        match (self, next) {
            (Self::Viewport { .. }, Self::Viewport { .. }) => true,
            (
                Self::Pinch {
                    document,
                    viewport_revision,
                    pinch: previous,
                },
                Self::Pinch {
                    document: next_document,
                    viewport_revision: next_revision,
                    pinch: next,
                },
            ) if document == next_document && viewport_revision == next_revision => {
                // Preserve the cancelable first sample, direction reversals at
                // scale limits, and changes of focal point.
                let RendererViewportPinch::Update {
                    position,
                    scale_delta,
                    modifiers,
                    first: false,
                } = *previous
                else {
                    return false;
                };
                let RendererViewportPinch::Update {
                    position: point,
                    scale_delta: factor,
                    modifiers: keys,
                    first: false,
                } = next
                else {
                    return false;
                };
                let combined = scale_delta * *factor;
                if position != *point
                    || modifiers != *keys
                    || (scale_delta > 1.) != (*factor > 1.)
                    || !combined.is_finite()
                    || combined <= 0.
                {
                    return false;
                }
                *factor = combined;
                true
            }
            _ => false,
        }
    }
}

pub struct KeyInput {
    pub event: &'static str,
    pub key: String,
    pub code: String,
    pub text: Option<String>,
    pub modifiers: u8,
    pub repeat: bool,
}

impl KeyInput {
    pub fn clipboard_shortcut(self) -> ClipboardSource {
        ClipboardSource::Shortcut {
            key: self.key,
            code: self.code,
            modifiers: self.modifiers,
            repeat: self.repeat,
        }
    }
}

struct OpenTab {
    commands: mpsc::UnboundedReceiver<TabCommand>,
    state: watch::Sender<TabState>,
    viewport: Arc<ViewportOutput>,
    display_ticks: Option<watch::Receiver<(u64, Instant)>>,
    page: TabPage,
}

enum TabPage {
    DevTools(crate::devtools::FrontendPage, gpui::WindowAppearance),
    Target(String, RendererPageWindowIdentity),
    New(RendererPageWindowIdentity),
    Popup(Box<RendererPopupActivationParts>),
}

impl BrowserHost {
    #[cfg(test)]
    pub fn start(
        profile: Option<PathBuf>,
        max_fps: Option<u32>,
        app_tasks: Option<AppTasks>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<BrowserEvent>)> {
        Self::start_with_debugging(
            profile,
            max_fps,
            app_tasks,
            None,
            LocalFilePolicy::default(),
        )
    }

    pub fn start_with_debugging(
        profile: Option<PathBuf>,
        max_fps: Option<u32>,
        app_tasks: Option<AppTasks>,
        debugging_port: Option<u16>,
        local_file_policy: LocalFilePolicy,
    ) -> Result<(Self, mpsc::UnboundedReceiver<BrowserEvent>)> {
        let directory = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
            .or_else(|| profile.as_ref().map(|root| root.join("Downloads")))
            .unwrap_or_else(|| std::env::temp_dir().join("molio-downloads"));
        Self::start_host(
            profile,
            directory,
            max_fps,
            app_tasks,
            debugging_port,
            local_file_policy,
            crate::touch::max_touch_points(),
        )
    }

    #[cfg(test)]
    pub(crate) fn start_with_download_directory(
        profile: Option<PathBuf>,
        directory: PathBuf,
        max_fps: Option<u32>,
        app_tasks: Option<AppTasks>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<BrowserEvent>)> {
        Self::start_host(
            profile,
            directory,
            max_fps,
            app_tasks,
            None,
            LocalFilePolicy::default(),
            0,
        )
    }

    fn start_host(
        profile: Option<PathBuf>,
        directory: PathBuf,
        max_fps: Option<u32>,
        app_tasks: Option<AppTasks>,
        debugging_port: Option<u16>,
        local_file_policy: LocalFilePolicy,
        native_max_touch_points: u32,
    ) -> Result<(Self, mpsc::UnboundedReceiver<BrowserEvent>)> {
        let (sender, mut requests) = mpsc::unbounded_channel::<OpenTab>();
        let (startup, started) = std::sync::mpsc::channel::<Result<watch::Sender<bool>>>();
        let frontends = crate::devtools::Frontends::default();
        let routes = frontends.router();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (client, mut download_commands, download_entries) =
            DownloadClient::channel(directory.clone());
        let (shutdown, mut stopping) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("molio-host".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let runtime = match result {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = startup.send(Err(error.into()));
                        return;
                    }
                };
                let tabs = LocalSet::new();
                tabs.block_on(&runtime, async move {
                    let mut resources =
                        OptionalResourceFetchMask::IMAGE | OptionalResourceFetchMask::FONT;
                    if cfg!(all(any(target_os = "linux", target_os = "macos"), target_pointer_width = "64")) {
                        resources |= OptionalResourceFetchMask::VIDEO;
                    }
                    let mut config = BrowserConfig::default()
                        .with_layout_policy(LayoutPolicy::Realtime)
                        .with_native_max_touch_points(native_max_touch_points)
                        .with_debugger_enabled(true)
                        .with_optional_resource_fetch_mask(resources);
                    config.fetch_mut().set_local_file_policy(local_file_policy);
                    config.fetch_mut().enable_tls_certificate_exceptions();
                    if let Some(max_fps) = max_fps {
                        config.set_realtime_max_fps(max_fps);
                    }
                    let mut inspector = None::<Browser>;
                    config.set_profile_dir(profile.clone());
                    let setup = async {
                        let browser = Browser::new(config)?;
                        let (mut tools, events) = DesktopDevTools::start(&browser, routes)?;
                        let active_port = crate::devtools::ActivePort::listen(
                            &mut tools, debugging_port, profile.as_deref(),
                        ).await?;
                        Ok((browser, tools, events, active_port))
                    }.await;
                    let (browser, mut tools, mut desktop_events, _active_port) = match setup {
                        Ok(state) => state,
                        Err(error) => {
                            let _ = startup.send(Err(error));
                            return;
                        }
                    };
                    let context = browser.viewport_context().runtime();
                    let _ = startup.send(Ok(context.viewport_prefers_dark().clone()));
                    if let Some(AppTasks { quit_on_signal, cache }) = app_tasks {
                        if let Some(cache) = cache {
                            tokio::spawn(cache.run());
                        }
                        let control = tools.control();
                        tokio::task::spawn_local(async move {
                            tokio::select! {
                                result = wait_for_quit_signal() => {
                                    if let Err(error) = result {
                                        eprintln!("Could not listen for quit signals: {error}");
                                        control.shutdown_requested().await;
                                    }
                                }
                                _ = control.shutdown_requested() => {}
                            }
                            let _ = quit_on_signal.send(());
                        });
                    }
                    let targets = tools.targets();
                    // Native tabs already have a UI. Creation events for them only
                    // register the target for subsequent activation and teardown.
                    let native_tabs = Rc::new(RefCell::new(HashSet::new()));
                    let mut opened = HashSet::new();
                    let downloads = Downloads::new(
                        browser.resource_request_client(), download_entries, directory, profile.as_deref(),
                    );
                    loop {
                        tokio::select! {
                            _ = &mut stopping => break,
                            tab = requests.recv() => {
                                let Some(tab) = tab else { break };
                                let (context, url) = if let TabPage::DevTools(page, _) = &tab.page {
                                    match page.prepare(&mut tools, &mut inspector, &browser).await {
                                        Ok((browser, url)) => (browser, Some(url)),
                                        Err(error) => {
                                            tab.state.send_modify(|s| s.error = Some(TabError::Failed(format!("{error:#}"))));
                                            continue;
                                        }
                                    }
                                } else {
                                    (browser.clone(), None)
                                };
                                tokio::task::spawn_local(run_tab(
                                    context, Rc::clone(&downloads), tab, url,
                                    targets.clone(), Rc::clone(&native_tabs),
                                ));
                            }
                            action = download_commands.recv(), if !download_commands.is_closed() => {
                                if let Some(action) = action { downloads.command(action); }
                            }
                            event = desktop_events.recv() => {
                                let Some(event) = event else { break };
                                match event {
                                    DesktopEvent::Action(action) => match *action {
                                        RendererOwnerAction::Download(activation) => downloads.start(activation),
                                        RendererOwnerAction::Popup(activation) => {
                                            let _ = events.send(BrowserEvent::Popup(Box::new(activation.into_parts())));
                                        }
                                        RendererOwnerAction::CloseAuxiliaryWindow(window) => {
                                            let _ = events.send(BrowserEvent::ClosePopup(window));
                                        }
                                        _ => {}
                                    },
                                    DesktopEvent::Created { target_id, activate } => {
                                        opened.insert(target_id.clone());
                                        if !native_tabs.borrow_mut().remove(&target_id)
                                            && let Ok((_, window)) = targets.viewport(&target_id) {
                                            let _ = events.send(BrowserEvent::OpenTarget(target_id, window, activate));
                                        }
                                    }
                                    DesktopEvent::Activated(id) => {
                                        if opened.contains(&id) {
                                            let _ = events.send(BrowserEvent::ActivateTarget(id));
                                        }
                                    }
                                    DesktopEvent::Destroyed(id) => {
                                        if opened.remove(&id) {
                                            let _ = events.send(BrowserEvent::CloseTarget(id));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    tools.shutdown().await;
                    download_commands.close();
                    while let Ok(command) = download_commands.try_recv() {
                        downloads.command(command);
                    }
                    downloads.shutdown().await;
                });
            })
            .context("start browser host thread")?;
        let prefers_dark = started
            .recv()
            .context("browser host stopped during startup")??;
        Ok((
            Self {
                tabs: sender,
                prefers_dark,
                frontends,
                follow_display: max_fps.is_none(),
                downloads: client,
                worker: RefCell::new(Some((shutdown, worker))),
            },
            event_rx,
        ))
    }

    pub fn set_window_appearance(&self, appearance: gpui::WindowAppearance) {
        let dark = crate::palette::is_dark(appearance);
        self.prefers_dark
            .send_if_modified(|current| std::mem::replace(current, dark) != dark);
    }

    pub fn shutdown(&self) {
        let worker = self.worker.borrow_mut().take();
        if let Some((shutdown, worker)) = worker {
            let _ = shutdown.send(());
            if worker.join().is_err() {
                eprintln!("Browser host failed while shutting down");
            }
        }
    }

    pub fn open_devtools(
        &self,
        target: String,
        side: crate::devtools::DockSide,
        appearance: gpui::WindowAppearance,
    ) -> Result<(TabConnection, crate::devtools::Frontend)> {
        let (page, frontend) = self.frontends.register(target, side);
        let connection = self.open_viewport(TabPage::DevTools(page, appearance))?;
        Ok((connection, frontend))
    }

    pub fn attach_target(
        &self,
        id: String,
        window: RendererPageWindowIdentity,
    ) -> Result<TabConnection> {
        self.open_viewport(TabPage::Target(id, window))
    }

    pub fn open_tab(&self) -> Result<TabConnection> {
        self.open_viewport(TabPage::New(RendererPageWindowIdentity::default()))
    }

    pub fn open_popup(&self, popup: Box<RendererPopupActivationParts>) -> Result<TabConnection> {
        self.open_viewport(TabPage::Popup(popup))
    }

    fn open_viewport(&self, page: TabPage) -> Result<TabConnection> {
        let window_identity = match &page {
            TabPage::DevTools(..) => RendererPageWindowIdentity::default(),
            TabPage::New(identity) | TabPage::Target(_, identity) => identity.clone(),
            TabPage::Popup(popup) => popup
                .window_identity()
                .context("popup has no Window identity")?,
        };
        let (commands, request_rx) = mpsc::unbounded_channel();
        let mut initial = TabState::default();
        if let TabPage::Target(id, _) = &page {
            initial.target_id = Some(id.clone());
        }
        let (state_tx, state) = watch::channel(initial);
        let viewport = Arc::new(ViewportOutput::default());
        let (display_ticks, display_rx) = if self.follow_display {
            let (tx, rx) = watch::channel((0, Instant::now()));
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        self.tabs
            .send(OpenTab {
                commands: request_rx,
                state: state_tx,
                viewport: viewport.clone(),
                display_ticks: display_rx,
                page,
            })
            .map_err(|_| anyhow::anyhow!("browser host is unavailable"))?;
        Ok(TabConnection {
            commands,
            state,
            viewport,
            display_ticks,
            window_identity,
        })
    }
}

impl Drop for BrowserHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn wait_for_quit_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

struct ViewportCapture {
    frames: BufferedViewportFrames,
    last_editor_frame: u64,
}

impl ViewportCapture {
    fn latest_state(&mut self) -> Option<ViewportState> {
        // A queued frame can arrive after a newer editor read or edit reply.
        // Frame numbers restart with each viewport subscription.
        self.frames
            .latest_state()
            .filter(|frame| frame.sequence > self.last_editor_frame)
    }
}

async fn next_viewport_update(stream: &mut Option<ViewportCapture>) -> Option<ViewportUpdate> {
    match stream {
        Some(stream) => stream.frames.changed().await.ok(),
        None => pending().await,
    }
}

enum NavigationCompletion {
    Page(Box<CompletedPageCommand>),
    CertificateApproved(url::Url),
}

type PendingNavigation = JoinHandle<Result<NavigationCompletion>>;

async fn navigation_finished(task: &mut Option<PendingNavigation>) -> Result<NavigationCompletion> {
    match task {
        Some(task) => task.await?,
        None => pending().await,
    }
}

fn start_favicon_load(
    browser: &Browser,
    navigation: &RendererViewportNavigation,
) -> Option<JoinHandle<Option<Arc<gpui::RenderImage>>>> {
    if navigation.favicon_urls.is_empty() {
        return None;
    }
    let browser = browser.clone();
    let navigation = navigation.clone();
    Some(tokio::task::spawn_local(async move {
        crate::favicon::load(&browser, &navigation).await
    }))
}

async fn run_tab(
    browser: Browser,
    downloads: Rc<Downloads>,
    mut tab: OpenTab,
    initial_url: Option<String>,
    targets: DesktopTargets,
    native_tabs: Rc<RefCell<HashSet<String>>>,
) {
    let mut prefers_dark = browser
        .viewport_context()
        .runtime()
        .viewport_prefers_dark()
        .subscribe();
    // A target or popup may have a live Document before the UI attaches.
    if matches!(tab.page, TabPage::Target(..) | TabPage::Popup(..)) {
        prefers_dark.mark_changed();
    }
    let initial = tokio::time::timeout(Duration::from_secs(20), async {
        let id = match tab.page {
            TabPage::DevTools(_, appearance) => {
                let mut page = browser
                    .create_viewport_page(RendererPageWindowIdentity::default())
                    .await?;
                page.set_emulated_media_async(&crate::devtools::media(appearance))
                    .await?;
                return Ok((None, page));
            }
            TabPage::Target(id, _) => {
                return targets.viewport(&id).map(|(page, _)| (Some(id), page));
            }
            TabPage::New(identity) => targets.open(identity, None).await?,
            TabPage::Popup(popup) => {
                targets
                    .open(
                        popup.window_identity().context("missing popup window")?,
                        Some(popup),
                    )
                    .await?
            }
        };
        let (viewport, _) = targets.viewport(&id)?;
        native_tabs.borrow_mut().insert(id.clone());
        Ok((Some(id), viewport))
    })
    .await
    .context("opening the tab timed out")
    .and_then(|result| result);
    let (target_id, mut page) = match initial {
        Ok(page) => page,
        Err(error) => {
            tab.state
                .send_modify(|state| state.error = Some(TabError::Failed(format!("{error:#}"))));
            return;
        }
    };
    tab.state
        .send_modify(|state| state.target_id = target_id.clone());
    let mut surface = None;
    let mut capture: Option<ViewportCapture> = None;
    let mut navigation = None;
    let mut favicon_task: Option<JoinHandle<Option<Arc<gpui::RenderImage>>>> = None;
    let mut queued = initial_url.map(|url| TabCommand::Navigate(Some(url)));
    let mut activity = DocumentActivity::new(false, false);
    let _ = page.set_document_activity_async(activity).await;
    let mut navigation_updates = match page.subscribe_navigation_state().await {
        Ok(updates) => updates,
        Err(error) => {
            tab.state
                .send_modify(|state| state.error = Some(TabError::Failed(format!("{error:#}"))));
            if let Some(id) = target_id {
                let _ = targets.close(id).await;
            }
            return;
        }
    };
    navigation_updates.mark_changed();

    loop {
        if let Some(capture) = &capture {
            TabCommand::drain_mouse_moves(&mut queued, &mut tab.commands, |input, sampled_at| {
                capture.frames.queue_mouse_move(input, sampled_at);
            });
        }
        tokio::select! {
            Ok(()) = prefers_dark.changed() => {
                if let Err(error) = page.refresh_viewport_color_scheme().await {
                    eprintln!("Could not update page color scheme: {error:#}");
                }
            }
            changed = navigation_updates.changed() => {
                // A CDP client can destroy the Page before GPUI drops its tab.
                // The renderer owns this sender for the lifetime of the Page.
                if changed.is_err() { break; }
                let Some(next) = navigation_updates.borrow_and_update().clone() else { continue };
                if let Some(id) = &target_id { targets.navigated(id, &next); }
                tab.state.send_modify(|state| {
                    let document_changed = state.document != Some(next.document);
                    if document_changed
                        || state.navigation.as_ref().map(|nav| &nav.favicon_urls)
                            != Some(&next.navigation.favicon_urls)
                    {
                        if let Some(task) = favicon_task.take() {
                            task.abort();
                        }
                        state.favicon = None;
                        if activity.visible {
                            favicon_task = start_favicon_load(&browser, &next.navigation);
                        }
                    }
                    if document_changed {
                        state.editor = capture
                            .as_mut()
                            .and_then(ViewportCapture::latest_state)
                            .filter(|frame| frame.document == next.document && activity.focused)
                            .and_then(|frame| frame.editor);
                    }
                    state.document = Some(next.document);
                    state.insecure_tls = browser.config().fetch().has_tls_certificate_exception(&next.navigation.url);
                    state.navigation = Some(next.navigation);
                });
            }
            result = navigation_finished(&mut navigation) => {
                navigation = None;
                let result = match result {
                    Ok(NavigationCompletion::Page(completion)) => page.finish_viewport_navigation(*completion).map(drop),
                    Ok(NavigationCompletion::CertificateApproved(url)) => {
                        match start_navigation(&page, &tab.state, Some(url.into())) {
                            Ok(task) => {
                                navigation = Some(task);
                                continue;
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                };
                tab.state.send_modify(|state| {
                    state.loading = false;
                    if let Err(error) = result {
                        state.error = Some(moli_fetch::tls_certificate_error_url(&error)
                            .filter(|url| !browser.config().fetch().has_tls_certificate_exception(url))
                            .map_or_else(|| TabError::Failed(format!("{error:#}")), |url| TabError::Certificate(url.clone())));
                    } else {
                        state.pending_url = None;
                    }
                });
            }
            icon = async {
                match favicon_task.as_mut() {
                    Some(task) => task.await.ok().flatten(),
                    None => pending().await,
                }
            } => {
                favicon_task = None;
                if let Some(icon) = icon {
                    tab.state.send_modify(|state| state.favicon = Some(icon));
                }
            }
            tick = async {
                if let Some(clock) = &mut tab.display_ticks
                    && clock.changed().await.is_ok()
                {
                    return *clock.borrow_and_update();
                }
                pending().await
            }, if activity.visible && capture.is_some() => {
                let (revision, time) = tick;
                let _ = page.viewport_display_tick(revision, time).await;
            }
            event = next_viewport_update(&mut capture) => match event {
                Some(ViewportUpdate::StateChanged) => {
                    let Some(frame) = capture.as_mut().and_then(ViewportCapture::latest_state) else { continue };
                    let editor = frame.editor.filter(|_| activity.focused);
                    tab.state.send_if_modified(|state| {
                        if state.document != Some(frame.document) || state.editor == editor {
                            return false;
                        }
                        state.editor = editor;
                        true
                    });
                }
                Some(ViewportUpdate::ResourceChanged) => { let _ = page.wake_viewport_frames().await; }
                None => { capture = None; }
            },
            next = tab.commands.recv(), if queued.is_none() => {
                let Some(next) = next else { break };
                queued = Some(next);
            }
            Some(mut command) = async { queued.take() }, if queued.is_some() => {
                if let Some(capture) = &capture {
                    // Preserve input order even if the next frame is still far away.
                    for (input, samples) in capture.frames.take_mouse_moves() {
                        if let Err(error) = page.dispatch_viewport_pointer_with_samples(input, samples).await {
                            eprintln!("Could not dispatch viewport mouse move: {error:#}");
                        }
                    }
                }
                if matches!(command, TabCommand::Viewport { .. } | TabCommand::Pinch { .. }) {
                    while let Ok(mut next) = tab.commands.try_recv() {
                        if !command.coalesce_into(&mut next) {
                            queued = Some(next);
                            break;
                        }
                        command = next;
                    }
                }
                let result = match command {
                    TabCommand::Navigate(target) => {
                        if let Some(previous) = navigation.take() {
                            previous.abort();
                        }
                        start_navigation(&page, &tab.state, target)
                            .map(|task| navigation = Some(task))
                    }
                    TabCommand::OpenResource(url, initiator) => {
                        let target = url.to_string();
                        page.start_viewport_resource_navigation(url, initiator).map(|pending| {
                            if let Some(previous) = navigation.take() {
                                previous.abort();
                            }
                            navigation = Some(track_navigation(&tab.state, Some(target), pending));
                        })
                    }
                    TabCommand::Download(activation) if activity.visible => {
                        downloads.start(*activation);
                        Ok(())
                    }
                    TabCommand::SavePage { document, format } if activity.visible && tab.state.borrow().error.is_none() => {
                        if let Some(state) = navigation_updates.borrow().as_ref()
                            && state.document == document
                        {
                            format.save(&downloads, &page, state);
                        }
                        Ok(())
                    }
                    TabCommand::ContinueToSite(url)
                        if tab.state.borrow().certificate_error_url() == Some(&url) => {
                        tab.state.send_modify(|state| {
                            state.loading = true;
                            state.error = None;
                            state.pending_url = Some(url.to_string());
                        });
                        let config = browser.config().fetch().clone();
                        navigation = Some(tokio::task::spawn_blocking(move || {
                            config.approve_tls_certificate(&url)?;
                            Ok(NavigationCompletion::CertificateApproved(url))
                        }));
                        Ok(())
                    }
                    TabCommand::History(delta) => {
                        page.start_viewport_history_traversal(delta).map(|pending| {
                            if let Some(previous) = navigation.take() {
                                previous.abort();
                            }
                            navigation = Some(track_navigation(&tab.state, None, pending));
                        })
                    }
                    TabCommand::Stop => {
                        if let Some(navigation) = navigation.take() {
                            navigation.abort();
                        }
                        tab.state.send_modify(|state| {
                            state.loading = false;
                            state.pending_url = None;
                            state.error = None;
                        });
                        page.stop_document_lifecycle_async().await
                    }
                    TabCommand::Viewport { surface: viewport, revision, pointer_position } => {
                        surface = Some((viewport, revision));
                        if activity.visible {
                            refresh_capture(&mut page, &mut capture, surface, pointer_position, &tab.viewport).await
                        } else {
                            Ok(())
                        }
                    }
                    TabCommand::DevToolsAppearance(appearance) => {
                        page.set_emulated_media_async(&crate::devtools::media(appearance)).await
                    }
                    TabCommand::Activity(next) => {
                        let visibility_changed = activity.visible != next.visible;
                        activity = next;
                        if visibility_changed && next.visible && let Some(id) = &target_id {
                            let _ = targets.activate(id.clone()).await;
                        }
                        if !next.visible {
                            capture = None;
                        }
                        if !next.focused {
                            tab.state.send_if_modified(|state| state.editor.take().is_some());
                        }
                        if let Err(error) = page.set_document_activity_async(next).await {
                            Err(error)
                        } else if visibility_changed && next.visible {
                            {
                                let state = tab.state.borrow();
                                if state.favicon.is_none() && favicon_task.is_none() {
                                    favicon_task = state.navigation.as_ref().and_then(|navigation| {
                                        start_favicon_load(&browser, navigation)
                                    });
                                }
                            }
                            refresh_capture(&mut page, &mut capture, surface, None, &tab.viewport).await
                        } else if next.focused {
                            refresh_editor(&mut page, &mut capture, &tab.state).await
                        } else {
                            Ok(())
                        }
                    }
                    TabCommand::Pointer { input, sampled_at, context_menu } if activity.visible => {
                        let samples = vec![RendererViewportPointerSample { position: input.position, sampled_at }];
                        let refresh = activity.focused && input.event != "mousemove";
                        match page.dispatch_viewport_pointer_with_samples(input, samples).await {
                            Ok(Some(outcome)) => {
                                if let Some(activation) = outcome.pending_download {
                                    downloads.start(activation);
                                }
                                if refresh {
                                    let result = refresh_editor(&mut page, &mut capture, &tab.state).await;
                                    if result.is_ok()
                                        && let (Some(reply), Some(target)) = (context_menu, outcome.context_menu)
                                        && let Some(menu) = PageMenu::capture(input.document, target, &tab.state.borrow())
                                    {
                                        let _ = reply.send(menu);
                                    }
                                    result
                                } else {
                                    Ok(())
                                }
                            }
                            Ok(None) => Ok(()),
                            Err(error) => Err(error),
                        }
                    }
                    TabCommand::PointerPosition { viewport_revision, position } if activity.visible => {
                        page.set_viewport_pointer_position(viewport_revision, position).await
                    }
                    TabCommand::CancelPointer { document, viewport_revision } => {
                        page.cancel_viewport_pointer(document, viewport_revision).await
                    }
                    TabCommand::Wheel(input) if activity.visible || input.phase.is_terminal() => {
                        page.enqueue_viewport_wheel(input)
                    }
                    // The private DevTools frontend manages its own zoom.
                    TabCommand::Pinch { document, viewport_revision, pinch }
                        if target_id.is_some() && (activity.visible || pinch == RendererViewportPinch::End) => {
                        page.dispatch_viewport_pinch(document, viewport_revision, pinch).await
                    }
                    TabCommand::Key(input) if activity.focused => {
                        let enter = input.event == "keydown"
                            && input.key == "Enter"
                            && input.modifiers & 0b111 == 0;
                        let text = input.text.as_deref().or(enter.then_some("\r"));
                        let result = page.dispatch_key_event_with_outcome_async(
                            input.event, &input.key, &input.code, text.unwrap_or_default(),
                            input.modifiers, input.repeat, text.is_some(),
                        ).await.map(|outcome| {
                            if let Some(activation) = outcome.pending_download {
                                downloads.start(activation);
                            }
                        });
                        if result.is_ok() && input.event == "keydown" { refresh_editor(&mut page, &mut capture, &tab.state).await } else { result }
                    }
                    TabCommand::InsertText(text) if activity.focused => {
                        match page.insert_text_into_active_control_async(&text).await {
                            Ok(_) => refresh_editor(&mut page, &mut capture, &tab.state).await,
                            Err(error) => Err(error),
                        }
                    }
                    TabCommand::Edit(edit) => {
                        let sequence = edit.sequence;
                        let editor = page.edit_viewport(edit).await.map(|reply| {
                            if let Some(capture) = &mut capture {
                                capture.last_editor_frame = reply.last_frame_sequence;
                            }
                            reply.editor
                        });
                        publish_editor_ack(&tab.state, sequence, editor)
                    }
                    TabCommand::Clipboard { input, reply }
                        if activity.focused && tab.state.borrow().document == Some(input.document) => {
                        let sequence = input.sequence;
                        match page.dispatch_viewport_clipboard(input).await {
                            Ok(result) => {
                                if let Some(download) = result.pending_download {
                                    downloads.start(download);
                                }
                                if let (Some(reply), RendererViewportClipboardResult::Write(text)) =
                                    (reply, result.result)
                                {
                                    let _ = reply.send(text);
                                }
                                publish_viewport_state(&mut capture, &tab.state, result.state, result.sequence);
                                Ok(())
                            }
                            Err(error) => match sequence {
                                Some(sequence) => publish_editor_ack(&tab.state, sequence, Err(error)),
                                None => Err(error),
                            },
                        }
                    }
                    TabCommand::DropFiles { document, position, paths, modifiers } if activity.visible => {
                        drop_files(&mut page, document, position, paths, modifiers).await
                    }
                    _ => Ok(()),
                };
                if let Err(error) = result {
                    if navigation_updates.has_changed().is_err() { break; }
                    eprintln!("Browser command failed: {error:#}");
                }
            }
        }
    }
    if let Some(task) = navigation {
        task.abort();
    }
    if let Some(task) = favicon_task {
        task.abort();
    }
    if let Some(id) = target_id {
        let _ = targets.close(id).await;
    }
}

fn start_navigation(
    page: &Page,
    state: &watch::Sender<TabState>,
    target: Option<String>,
) -> Result<PendingNavigation> {
    let pending = page.start_viewport_navigation(target.clone())?;
    Ok(track_navigation(state, target, pending))
}

fn track_navigation(
    state: &watch::Sender<TabState>,
    target: Option<String>,
    pending: moli_core::page::PendingPageCommand,
) -> PendingNavigation {
    state.send_modify(|state| {
        state.loading = true;
        state.error = None;
        state.pending_url = target;
    });
    tokio::task::spawn_local(async move {
        pending
            .wait()
            .await
            .map(|completion| NavigationCompletion::Page(Box::new(completion)))
    })
}

async fn drop_files(
    page: &mut Page,
    document: RendererDocumentLifecycleIdentity,
    position: (f64, f64),
    paths: Vec<PathBuf>,
    modifiers: u8,
) -> Result<()> {
    let files = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let name = path.file_name().context("drop has no file name")?;
                let name = name.to_string_lossy().into_owned();
                let metadata = fs::metadata(&path).context("read dropped file metadata")?;
                anyhow::ensure!(metadata.is_file(), "the dropped item is not a regular file");
                let mime_type = moli_web_mime::selected_file_mime_type(&name).to_owned();
                let last_modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0., |duration| duration.as_millis() as f64);
                Ok(RendererDraggedFile {
                    name,
                    mime_type,
                    bytes: fs::read(path).context("read dropped file")?,
                    last_modified,
                })
            })
            .collect::<Result<Vec<_>>>()
    })
    .await??;
    page.drop_viewport_files(document, position, files, modifiers)
        .await?;
    Ok(())
}

fn publish_editor_ack(
    state: &watch::Sender<TabState>,
    sequence: u64,
    editor: Result<Option<RendererViewportEditor>>,
) -> Result<()> {
    match editor {
        Ok(editor) => {
            state.send_modify(|state| {
                state.editor_ack = Some(sequence);
                state.editor = editor;
            });
            Ok(())
        }
        Err(error) => {
            state.send_modify(|state| {
                state.editor_ack = Some(sequence);
                state.editor = None;
            });
            Err(error)
        }
    }
}

async fn refresh_editor(
    page: &mut Page,
    capture: &mut Option<ViewportCapture>,
    state: &watch::Sender<TabState>,
) -> Result<()> {
    publish_viewport_state(capture, state, page.viewport_editor_state().await?, None);
    Ok(())
}

fn publish_viewport_state(
    capture: &mut Option<ViewportCapture>,
    state: &watch::Sender<TabState>,
    snapshot: ViewportState,
    ack: Option<u64>,
) {
    state.send_if_modified(|state| {
        if state.document != Some(snapshot.document) {
            return false;
        }
        if let Some(capture) = capture {
            capture.last_editor_frame = snapshot.sequence;
        }
        if let Some(sequence) = ack {
            state.editor_ack = Some(sequence);
        } else if state.editor == snapshot.editor {
            return false;
        }
        state.editor = snapshot.editor;
        true
    });
}

async fn refresh_capture(
    page: &mut Page,
    capture: &mut Option<ViewportCapture>,
    surface: Option<(ViewportSurface, u64)>,
    pointer_position: Option<(f64, f64)>,
    output: &Arc<ViewportOutput>,
) -> Result<()> {
    if let Some((surface, revision)) = surface {
        let layout = ViewportBuffers::layout_for(surface)?;
        let size = gpui::size(layout.width.into(), layout.height.into());
        let storage = [
            gpui::BgraImage::reserve_pixels(size)?,
            gpui::BgraImage::reserve_pixels(size)?,
            gpui::BgraImage::reserve_pixels(size)?,
        ];
        let buffers = ViewportBuffers::new(layout, storage)?;
        *capture = Some(ViewportCapture {
            frames: page
                .subscribe_viewport_buffer_with_pointer(
                    surface,
                    revision,
                    pointer_position,
                    buffers,
                    output.clone(),
                )
                .await?,
            last_editor_frame: 0,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    mod devtools;
    use super::*;
    use crate::downloads::{Download, DownloadCommand, DownloadState};
    use moli_core::RendererViewportCursorKind;
    use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[test]
    fn host_drains_only_the_moves_pending_before_the_next_command() {
        use moli_core::{
            PageId,
            page::{RendererDocumentToken, RendererFrameToken, RendererLifecycleEpoch},
        };
        let page_id = PageId::new_for_testing(1);
        let drag = RendererViewportPointerInput {
            document: RendererDocumentLifecycleIdentity {
                frame: RendererFrameToken { page_id },
                document: RendererDocumentToken::new_for_testing(page_id, 1),
                epoch: RendererLifecycleEpoch(0),
            },
            viewport_revision: 1,
            position: (0., 10.),
            event: "mousemove",
            button: -1,
            buttons: 1,
            click_count: 0,
            modifiers: 0,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut queued = Some(TabCommand::pointer(drag));
        for x in 1..600 {
            tx.send(TabCommand::pointer(RendererViewportPointerInput {
                position: (f64::from(x), 10.),
                ..drag
            }))
            .unwrap();
        }
        let mut seen = 0;
        TabCommand::drain_mouse_moves(&mut queued, &mut rx, |input, _| {
            assert_eq!(input.position.0, f64::from(seen));
            if seen == 0 {
                tx.send(TabCommand::pointer(drag)).unwrap();
            }
            seen += 1;
        });
        assert_eq!(seen, 600);
        assert!(queued.is_none());
        assert_eq!(rx.len(), 1);
        tx.send(TabCommand::pointer(RendererViewportPointerInput {
            event: "mouseup",
            button: 0,
            buttons: 0,
            ..drag
        }))
        .unwrap();
        tx.send(TabCommand::pointer(drag)).unwrap();
        TabCommand::drain_mouse_moves(&mut queued, &mut rx, |_, _| seen += 1);
        assert_eq!(seen, 601);
        assert!(
            matches!(queued, Some(TabCommand::Pointer { input, .. }) if input.event == "mouseup")
        );
        assert_eq!(rx.len(), 1);
    }

    async fn read_http_request(
        socket: &mut BufReader<impl AsyncRead + Unpin>,
    ) -> Result<(String, Option<String>)> {
        let mut line = String::new();
        socket.read_line(&mut line).await?;
        let path = line
            .split_whitespace()
            .nth(1)
            .context("HTTP request target")?
            .to_owned();
        let mut referer = None;
        loop {
            line.clear();
            if socket.read_line(&mut line).await? == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("referer")
            {
                referer = Some(value.trim().to_owned());
            }
        }
        Ok((path, referer))
    }

    async fn download_matching(
        entries: &mut watch::Receiver<Vec<Download>>,
        matches: impl Fn(&Download) -> bool,
    ) -> Result<Download> {
        let entries = tokio::time::timeout(
            Duration::from_secs(10),
            entries.wait_for(|entries| entries.iter().any(&matches)),
        )
        .await??;
        entries
            .iter()
            .find(|entry| matches(entry))
            .cloned()
            .context("download entry")
    }

    fn navigate(tab: &TabConnection, url: impl Into<String>) -> Result<()> {
        tab.commands
            .send(TabCommand::Navigate(Some(url.into())))
            .map_err(|_| anyhow::anyhow!("navigate to download fixture"))
    }

    #[tokio::test]
    async fn address_bar_opens_local_pages_with_relative_resources_reload_and_history() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("本地 page.html");
        fs::write(&path, "<!doctype html><script src='title.js'></script>")?;
        fs::write(
            directory.path().join("title.js"),
            "document.title = 'Local'",
        )?;
        let url = url::Url::from_file_path(&path).unwrap();
        let address = crate::address_target::address_target(url.as_str()).unwrap();

        let (host, _events) = BrowserHost::start(None, None, None)?;
        let tab = host.open_tab()?;
        navigate(&tab, address.as_str())?;
        wait_for_navigation(&tab, url.as_str(), "Local").await?;

        fs::write(&path, "<!doctype html><title>Updated</title>")?;
        tab.commands.send(TabCommand::Navigate(None))?;
        wait_for_navigation(&tab, url.as_str(), "Updated").await?;

        let other = "data:text/html,<title>Other</title>";
        navigate(&tab, other)?;
        wait_for_navigation(&tab, other, "Other").await?;
        tab.commands.send(TabCommand::History(-1))?;
        wait_for_navigation(&tab, url.as_str(), "Updated").await?;
        Ok(())
    }

    #[tokio::test]
    async fn block_host_file_access_applies_to_address_bar_navigation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("page.html");
        fs::write(&path, "<title>Local</title>")?;
        let url = url::Url::from_file_path(path).unwrap();
        let (host, _events) = BrowserHost::start_with_debugging(
            None,
            None,
            None,
            None,
            LocalFilePolicy::BlockHostFileAccess,
        )?;
        let mut tab = host.open_tab()?;
        navigate(&tab, url.as_str())?;
        let state = tokio::time::timeout(
            Duration::from_secs(8),
            tab.state.wait_for(|state| state.error.is_some()),
        )
        .await??;
        assert!(
            matches!(&state.error, Some(TabError::Failed(reason)) if reason.contains("local file URL")),
            "{:?}",
            state.error
        );
        assert!(state.navigation.as_ref().is_none_or(|nav| nav.url != url));
        Ok(())
    }

    #[tokio::test]
    async fn tls_certificate_exception_loads_same_origin_resources_and_is_session_scoped()
    -> Result<()> {
        use tokio_rustls::{
            TlsAcceptor,
            rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
        };

        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(key_pair.serialize_der()).into(),
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let first = TcpListener::bind("127.0.0.1:0").await?;
        let second = TcpListener::bind("127.0.0.1:0").await?;
        let url = url::Url::parse(&format!("https://{}/", first.local_addr()?))?;
        let other_port = url::Url::parse(&format!("https://{}/", second.local_addr()?))?;
        let redirect = Arc::<str>::from(format!(
            "HTTP/1.1 302 Found\r\nLocation: {other_port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let server = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    accepted = first.accept() => accepted,
                    accepted = second.accept() => accepted,
                };
                let Ok((socket, _)) = accepted else { break };
                let acceptor = acceptor.clone();
                let redirect = Arc::clone(&redirect);
                tokio::spawn(async move {
                    let mut stream = BufReader::new(acceptor.accept(socket).await?);
                    let (path, _) = read_http_request(&mut stream).await?;
                    if path == "/redirect" {
                        stream.get_mut().write_all(redirect.as_bytes()).await?;
                        stream.get_mut().shutdown().await?;
                        return Ok(());
                    }
                    let (mime, body) = if path == "/ready.js" {
                        ("text/javascript", "document.title = 'Approved TLS';")
                    } else {
                        (
                            "text/html",
                            "<!doctype html><title>TLS fixture</title><script src=/ready.js></script>",
                        )
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.get_mut().write_all(response.as_bytes()).await?;
                    stream.get_mut().shutdown().await?;
                    Ok::<_, anyhow::Error>(())
                });
            }
        });
        let profile = tempfile::tempdir()?;
        let (host, _) = BrowserHost::start(Some(profile.path().to_owned()), None, None)?;
        let mut tab = host.open_tab()?;
        navigate(&tab, url.as_str())?;
        assert_certificate_challenge(&mut tab, &url).await?;
        tab.commands.send(TabCommand::ContinueToSite(url.clone()))?;
        tokio::time::timeout(
            Duration::from_secs(8),
            tab.state
                .wait_for(|state| state.certificate_error_url().is_none()),
        )
        .await??;
        wait_for_navigation(&tab, url.as_str(), "Approved TLS").await?;
        assert!(tab.state.borrow().insecure_tls);

        navigate(&tab, url.join("redirect")?.as_str())?;
        assert_certificate_challenge(&mut tab, &other_port).await?;
        drop(tab);
        drop(host);

        let (host, _) = BrowserHost::start(Some(profile.path().to_owned()), None, None)?;
        let mut tab = host.open_tab()?;
        navigate(&tab, url.as_str())?;
        assert_certificate_challenge(&mut tab, &url).await?;
        server.abort();
        Ok(())
    }

    async fn assert_certificate_challenge(tab: &mut TabConnection, url: &url::Url) -> Result<()> {
        let state = tokio::time::timeout(
            Duration::from_secs(8),
            tab.state
                .wait_for(|state| !state.loading && state.error.is_some()),
        )
        .await??;
        assert_eq!(
            state.certificate_error_url(),
            Some(url),
            "{:?}",
            state.error
        );
        Ok(())
    }

    #[tokio::test]
    async fn large_data_download_keeps_cross_tab_download_delivery_available() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let mut entries = host.downloads.entries.clone();
        let data_tab = host.open_tab()?;
        navigate(
            &data_tab,
            "data:text/html,<body><script>const link=document.createElement('a');link.download='large.bin';link.href='data:application/octet-stream;base64,'+'A'.repeat(16*1024*1024);document.body.append(link);link.click()</script>",
        )?;
        // The renderer builds and decodes a 16 MiB data URL before the
        // download manager sees it. Time that work separately on debug builds.
        let id = tokio::time::timeout(
            Duration::from_secs(30),
            entries.wait_for(|list| list.first().is_some_and(|entry| entry.name == "large.bin")),
        )
        .await
        .context("waiting for the large data URL to reach the download manager")??[0]
            .id;
        let large = download_matching(&mut entries, |entry| entry.id == id && !entry.is_active())
            .await
            .context("writing the large data download")?;
        assert_eq!(large.name, "large.bin");
        let DownloadState::Complete(path) = large.state else {
            anyhow::bail!("large data download did not complete");
        };
        let contents = fs::read(path)?;
        assert_eq!(contents.len(), 12 * 1024 * 1024);
        assert!(contents.iter().all(|byte| *byte == 0));
        drop(data_tab);

        let blob_tab = host.open_tab()?;
        navigate(
            &blob_tab,
            "data:text/html,<body><script>const link=document.createElement('a');link.download='small.txt';link.href=URL.createObjectURL(new Blob(['small']));document.body.append(link);link.click();URL.revokeObjectURL(link.href)</script>",
        )?;
        let small = download_matching(&mut entries, |entry| {
            entry.name == "small.txt" && !entry.is_active()
        })
        .await
        .context("Blob download in a different tab")?;
        let DownloadState::Complete(path) = small.state else {
            anyhow::bail!("Blob download after large data download did not complete");
        };
        assert_eq!(fs::read(path)?, b"small");
        Ok(())
    }

    #[tokio::test]
    async fn http_downloads_use_the_effective_link_referrer_policy() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let mut entries = host.downloads.entries.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let (requests, mut captures) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            for _ in 0..6 {
                let (socket, _) = listener.accept().await?;
                let mut socket = BufReader::new(socket);
                let (path, referer) = read_http_request(&mut socket).await?;
                let body = match path.as_str() {
                    "/document?token=secret" => {
                        r#"<meta name="referrer" content="no-referrer"><a id="d" download="document.txt" href="/export-document"></a><script>d.click()</script>"#
                    }
                    "/link?token=secret" => {
                        r#"<meta name="referrer" content="unsafe-url"><a id="d" referrerpolicy="origin" download="link.txt" href="/export-link"></a><script>d.click()</script>"#
                    }
                    "/relation?token=secret" => {
                        r#"<meta name="referrer" content="unsafe-url"><a id="d" rel="noreferrer" referrerpolicy="unsafe-url" download="relation.txt" href="/export-relation"></a><script>d.click()</script>"#
                    }
                    _ => {
                        assert!(path.starts_with("/export-"), "{path}");
                        requests.send((path, referer))?;
                        "export"
                    }
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        for (name, expected) in [
            ("document", None),
            ("link", Some(format!("{origin}/"))),
            ("relation", None),
        ] {
            let tab = host.open_tab()?;
            navigate(&tab, format!("{origin}/{name}?token=secret"))?;
            let (path, referer) = tokio::time::timeout(Duration::from_secs(10), captures.recv())
                .await?
                .context("download request")?;
            assert_eq!(path, format!("/export-{name}"));
            assert_eq!(referer, expected, "{name} download");
            let entry = download_matching(&mut entries, |entry| {
                entry.name == format!("{name}.txt") && !entry.is_active()
            })
            .await?;
            assert!(matches!(entry.state, DownloadState::Complete(_)));
        }
        server.await??;
        Ok(())
    }

    #[tokio::test]
    async fn background_navigation_download_works_without_a_viewport_subscription() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let mut tab = host.open_tab()?;
        let mut entries = host.downloads.entries.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/source", listener.local_addr()?);
        let (started, gate_requested) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            assert_eq!(read_http_request(&mut socket).await?.0, "/source");
            let body = b"<script>fetch('/release').then(r=>r.text()).then(()=>location.assign('/attachment'))</script>";
            socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ).as_bytes()).await?;
            socket.write_all(body).await?;
            drop(socket);

            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            assert_eq!(read_http_request(&mut socket).await?.0, "/release");
            started.send(()).expect("notify test of pending fetch");
            gate.await?;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await?;
            drop(socket);

            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            assert_eq!(read_http_request(&mut socket).await?.0, "/attachment");
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=background.txt\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody").await?;
            Ok::<_, anyhow::Error>(())
        });
        navigate(&tab, url)?;
        tokio::time::timeout(Duration::from_secs(5), gate_requested).await??;
        tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| !state.loading),
        )
        .await??;
        release.send(()).expect("release the background navigation");
        let entry = download_matching(&mut entries, |entry| {
            entry.name == "background.txt" && !entry.is_active()
        })
        .await?;
        let DownloadState::Complete(path) = entry.state else {
            anyhow::bail!("background attachment did not complete");
        };
        assert_eq!(fs::read(path)?, b"body");
        server.await??;
        Ok(())
    }

    async fn accept_navigation(
        listener: &TcpListener,
        path: &str,
    ) -> Result<BufReader<tokio::net::TcpStream>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            assert_eq!(read_http_request(&mut socket).await?.0, path);
            Ok(socket)
        })
        .await
        .with_context(|| format!("waiting for the {path} navigation"))?
    }

    async fn finish_navigation(
        mut socket: BufReader<tokio::net::TcpStream>,
        tab: &TabConnection,
        url: &str,
    ) -> Result<()> {
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Loaded</title>")
            .await?;
        socket.shutdown().await?;
        wait_for_navigation(tab, url, "Loaded").await?;
        Ok(())
    }

    async fn wait_for_address_bar_completion(tab: &mut TabConnection) -> Result<()> {
        let state = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| !state.loading),
        )
        .await??;
        assert!(state.error.is_none(), "{:?}", state.error);
        assert!(state.pending_url.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn stop_cancels_history_traversal_while_waiting_for_headers() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let previous = format!("http://{}/previous", listener.local_addr()?);
        navigate(&tab, &previous)?;
        let socket = accept_navigation(&listener, "/previous").await?;
        finish_navigation(socket, &tab, &previous).await?;
        wait_for_address_bar_completion(&mut tab).await?;

        let current = "data:text/html,<title>Current</title>";
        navigate(&tab, current)?;
        let document = wait_for_navigation(&tab, current, "Current").await?;
        wait_for_address_bar_completion(&mut tab).await?;
        tab.commands.send(TabCommand::History(-1))?;
        let mut slow = accept_navigation(&listener, "/previous").await?;
        tab.commands.send(TabCommand::Stop)?;
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), slow.read(&mut byte)).await??,
            0
        );
        wait_for_address_bar_completion(&mut tab).await?;
        assert_eq!(tab.state.borrow().document, Some(document));
        navigate(&tab, "data:text/html,<title>Next</title>")?;
        wait_for_navigation(&tab, "data:text/html,<title>Next</title>", "Next").await?;
        Ok(())
    }

    #[tokio::test]
    async fn slow_address_bar_navigation_keeps_other_tabs_interactive() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, Some(60), None)?;
        let mut active = host.open_tab()?;
        navigate(
            &active,
            concat!(
                "data:text/html,<title>Active</title><style>html{background:red}</style>",
                "<script>addEventListener('click', () => document.documentElement.style.background = 'blue')</script>",
            ),
        )?;
        let document = show_tab(&mut active, "Active", 1, [0, 0, 255, 255]).await?;

        let mut loading = host.open_tab()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/slow", listener.local_addr()?);
        navigate(&loading, &url)?;
        let socket = accept_navigation(&listener, "/slow").await?;

        // Keep the response head withheld until the other Page has handled
        // input and presented the resulting pixels on its existing surface.
        click(&active, 0)?;
        wait_for_color(&active, [255, 0, 0, 255]).await?;
        assert_eq!(active.state.borrow().document, Some(document));
        assert!(loading.state.borrow().loading);

        finish_navigation(socket, &loading, &url).await?;
        wait_for_address_bar_completion(&mut loading).await
    }

    #[tokio::test]
    async fn slow_popup_navigation_keeps_the_opener_interactive() -> Result<()> {
        let (host, mut events) = BrowserHost::start(None, Some(60), None)?;
        let mut opener = host.open_tab()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/popup", listener.local_addr()?);
        navigate(
            &opener,
            format!(
                "data:text/html,<title>Opener</title><style>html{{background:red}}</style>
                 <script>
                 let opened = false;
                 addEventListener('click', () => {{
                     if (opened) document.documentElement.style.background = 'blue';
                     else {{ opened = true; window.open('{url}'); }}
                 }});
                 </script>"
            ),
        )?;
        show_tab(&mut opener, "Opener", 1, [0, 0, 255, 255]).await?;
        click(&opener, 0)?;
        let popup = host.open_popup(next_popup(&mut events).await?)?;
        let socket = accept_navigation(&listener, "/popup").await?;
        click(&opener, 0)?;
        wait_for_color(&opener, [255, 0, 0, 255]).await?;
        finish_navigation(socket, &popup, &url).await
    }

    #[tokio::test]
    async fn click_supersedes_a_slow_address_bar_navigation() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let target = format!("{origin}/clicked");
        navigate(
            &tab,
            format!(
                "data:text/html,<title>Source</title><style>html{{background:red}}</style>
                 <script>addEventListener('click', () => location.assign('{target}'))</script>"
            ),
        )?;
        show_tab(&mut tab, "Source", 1, [0, 0, 255, 255]).await?;
        navigate(&tab, format!("{origin}/slow"))?;
        let mut slow = accept_navigation(&listener, "/slow").await?;
        assert!(tab.state.borrow().loading);

        click(&tab, 0)?;
        let clicked = accept_navigation(&listener, "/clicked").await?;
        // The script navigation has no command observer. The old command must
        // settle independently, without waiting for or consuming its response.
        wait_for_address_bar_completion(&mut tab).await?;
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), slow.read(&mut byte)).await??,
            0
        );

        finish_navigation(clicked, &tab, &target).await
    }

    #[tokio::test]
    async fn background_navigation_waiting_for_headers_keeps_the_tab_interactive() -> Result<()> {
        navigation_waiting_for_headers_keeps_the_tab_interactive(false).await
    }

    #[tokio::test]
    async fn address_bar_navigation_waiting_for_headers_keeps_the_tab_interactive() -> Result<()> {
        navigation_waiting_for_headers_keeps_the_tab_interactive(true).await
    }

    async fn navigation_waiting_for_headers_keeps_the_tab_interactive(
        from_address_bar: bool,
    ) -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let mut tab = host.open_tab()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let (start_navigation, start) = oneshot::channel();
        let (navigation_requested, requested) = oneshot::channel();
        let (click_received, clicked) = oneshot::channel();

        let server = tokio::spawn(async move {
            let mut start = Some(start);
            let mut navigation_requested = Some(navigation_requested);
            let mut click_received = Some(click_received);
            let mut stalled = None;
            let mut source = String::from(
                r#"<title>Source</title><link rel="icon" href="data:,">
                <style>html{background:red}body{margin:0}button{position:absolute;left:8px;top:4px}</style>
                <button onclick="fetch('/clicked')">Click</button>"#,
            );
            if !from_address_bar {
                source.push_str(r#"<script>
                addEventListener('load', () => fetch('/start').then(() => location.assign('/stalled')));
                </script>"#);
            }
            loop {
                let (socket, _) = listener.accept().await?;
                let mut socket = BufReader::new(socket);
                let body = match read_http_request(&mut socket).await?.0.as_str() {
                    "/source" => source.as_str(),
                    "/favicon.ico" => "",
                    "/start" => {
                        start
                            .take()
                            .context("unexpected repeated navigation trigger")?
                            .await?;
                        ""
                    }
                    "/stalled" => {
                        stalled = Some(socket);
                        navigation_requested
                            .take()
                            .context("unexpected repeated navigation")?
                            .send(())
                            .map_err(|_| {
                                anyhow::anyhow!("test stopped waiting for the navigation request")
                            })?;
                        continue;
                    }
                    "/clicked" => {
                        click_received
                            .take()
                            .context("unexpected repeated click")?
                            .send(())
                            .map_err(|_| anyhow::anyhow!("test stopped waiting for the click"))?;
                        ""
                    }
                    "/replacement" => {
                        r#"<title>Replacement</title><link rel="icon" href="data:,">"#
                    }
                    other => anyhow::bail!("unexpected request: {other}"),
                };
                socket.write_all(format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await?;
                if body.contains("<title>Replacement</title>") {
                    let mut stalled =
                        stalled.context("replacement started before the stalled navigation")?;
                    let mut byte = [0];
                    assert_eq!(
                        stalled.read(&mut byte).await?,
                        0,
                        "superseded fetch must close"
                    );
                    return Ok::<_, anyhow::Error>(());
                }
            }
        });
        let result = async {
            navigate(&tab, format!("{origin}/source"))?;
            show_tab(&mut tab, "Source", 1, [0, 0, 255, 255]).await?;
            if from_address_bar {
                navigate(&tab, format!("{origin}/stalled"))?;
            } else {
                start_navigation
                    .send(())
                    .map_err(|_| anyhow::anyhow!("navigation trigger closed"))?;
            }
            tokio::time::timeout(Duration::from_secs(5), requested)
                .await
                .context("waiting for the stalled navigation request")??;

            click(&tab, 0)?;
            tokio::time::timeout(Duration::from_secs(5), clicked)
                .await
                .context("source must handle clicks while navigation waits for headers")??;

            let replacement = format!("{origin}/replacement");
            navigate(&tab, &replacement)?;
            wait_for_navigation(&tab, &replacement, "Replacement").await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if result.is_err() {
            server.abort();
        }
        result?;
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .context("waiting for the superseded fetch to close")???;
        Ok(())
    }

    #[tokio::test]
    async fn attachment_download_survives_tab_close_and_blob_does_not_overwrite_it() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let tab = host.open_tab()?;
        let mut entries = host.downloads.entries.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let target = format!("http://{}/attachment", listener.local_addr()?);
        let (finish, hold) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await?;
            let mut request = [0; 4096];
            let size = client.read(&mut request).await?;
            assert!(request[..size].starts_with(b"GET /attachment "));
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=report.txt\r\nContent-Length: 7\r\nConnection: close\r\n\r\nnet").await?;
            hold.await?;
            client.write_all(b"work").await?;
            Ok::<_, anyhow::Error>(())
        });
        tab.commands
            .send(TabCommand::Navigate(Some(target)))
            .map_err(|_| anyhow::anyhow!("navigate to attachment"))?;
        let entry = download_matching(&mut entries, |entry| {
            entry.name == "report.txt" && entry.total == Some(7) && entry.received == 3
        })
        .await?;
        assert!(entry.is_active());
        drop(tab);
        finish
            .send(())
            .map_err(|_| anyhow::anyhow!("release response body"))?;
        server.await??;
        let entry = download_matching(&mut entries, |current| {
            current.id == entry.id && !current.is_active()
        })
        .await?;
        assert!(matches!(entry.state, DownloadState::Complete(_)));
        assert_eq!(fs::read(directory.path().join("report.txt"))?, b"network");

        let tab = host.open_tab()?;
        let script = "data:text/html,<body><script>const link=document.createElement('a');link.download='report.txt';link.href=URL.createObjectURL(new Blob(['blob']));document.body.append(link);link.click();URL.revokeObjectURL(link.href)</script>";
        tab.commands
            .send(TabCommand::Navigate(Some(script.to_owned())))
            .map_err(|_| anyhow::anyhow!("navigate to Blob fixture"))?;
        let blob = download_matching(&mut entries, |current| {
            current.id != entry.id && !current.is_active()
        })
        .await?;
        assert!(matches!(blob.state, DownloadState::Complete(_)));
        assert_eq!(blob.name, "report (1).txt");
        assert_eq!(fs::read(directory.path().join("report.txt"))?, b"network");
        assert_eq!(fs::read(directory.path().join("report (1).txt"))?, b"blob");
        Ok(())
    }

    #[tokio::test]
    async fn no_content_attachments_cancel_without_creating_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let mut entries = host.downloads.entries.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let app = axum::Router::new().route(
            "/{status}",
            axum::routing::get(
                |axum::extract::Path(status): axum::extract::Path<u16>| async move {
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        [(
                            "content-disposition",
                            format!("attachment; filename={status}.txt"),
                        )],
                    )
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for status in [204, 205] {
            let tab = host.open_tab()?;
            navigate(&tab, format!("http://{address}/{status}"))?;
            let name = format!("{status}.txt");
            let entry = download_matching(&mut entries, |entry| {
                entry.name == name && !entry.is_active()
            })
            .await?;
            assert!(matches!(entry.state, DownloadState::Canceled));
        }
        assert!(fs::read_dir(directory.path())?.next().is_none());
        server.abort();
        Ok(())
    }

    async fn start_stalled_download(
        host: &BrowserHost,
    ) -> Result<(TabConnection, Download, JoinHandle<std::io::Result<usize>>)> {
        let tab = host.open_tab()?;
        let mut entries = host.downloads.entries.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let target = format!("http://{}/slow", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await?;
            let mut request = [0; 4096];
            let _ = client.read(&mut request).await?;
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=slow.dat\r\nContent-Length: 8192\r\nConnection: close\r\n\r\npartial").await?;
            client.read(&mut request).await
        });
        navigate(&tab, target)?;
        let entry = download_matching(&mut entries, |entry| {
            entry.name == "slow.dat" && entry.is_active() && entry.received == 7
        })
        .await?;
        Ok((tab, entry, server))
    }

    #[tokio::test]
    async fn canceling_a_download_removes_the_partial_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (host, _events) = BrowserHost::start_with_download_directory(
            None,
            directory.path().to_owned(),
            None,
            None,
        )?;
        let (_tab, entry, server) = start_stalled_download(&host).await?;
        let mut entries = host.downloads.entries.clone();
        host.downloads.send(DownloadCommand::Cancel(entry.id));
        let entry = download_matching(&mut entries, |current| {
            current.id == entry.id && !current.is_active()
        })
        .await?;
        assert!(matches!(entry.state, DownloadState::Canceled));
        assert!(fs::read_dir(directory.path())?.next().is_none());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), server).await???,
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn quitting_cancels_partial_downloads_and_flushes_the_latest_history() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let directory = root.path().join("downloads");
        let (host, _events) = BrowserHost::start_with_download_directory(
            Some(profile.clone()),
            directory.clone(),
            None,
            None,
        )?;
        let finished_tab = host.open_tab()?;
        let mut entries = host.downloads.entries.clone();
        navigate(
            &finished_tab,
            "data:text/html,<body><script>const link=document.createElement('a');link.download='done.txt';link.href='data:,done';document.body.append(link);link.click()</script>",
        )?;
        let finished = download_matching(&mut entries, |entry| {
            entry.name == "done.txt" && !entry.is_active()
        })
        .await?;
        assert!(matches!(finished.state, DownloadState::Complete(_)));

        let (_tab, _, server) = start_stalled_download(&host).await?;
        host.downloads.send(DownloadCommand::Clear);
        host.shutdown();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), server).await???,
            0
        );
        assert_eq!(fs::read(directory.join("done.txt"))?, b"done");
        assert_eq!(fs::read_dir(&directory)?.count(), 1);
        let (restored, _restored_events) =
            BrowserHost::start_with_download_directory(Some(profile), directory, None, None)?;
        let mut entries = restored.downloads.entries.clone();
        let canceled = download_matching(&mut entries, |entry| entry.name == "slow.dat").await?;
        assert!(matches!(canceled.state, DownloadState::Canceled));
        assert_eq!(entries.borrow().len(), 1);
        Ok(())
    }

    fn click(tab: &TabConnection, modifiers: u8) -> Result<()> {
        let (document, viewport_revision) = tab
            .viewport
            .read(|frame| {
                frame
                    .pixels
                    .map(|_| (frame.document, frame.viewport_revision))
            })
            .flatten()
            .context("no displayed viewport for the click")?;
        for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
            tab.commands
                .send(TabCommand::pointer(RendererViewportPointerInput {
                    document,
                    viewport_revision,
                    event,
                    position: (12., 10.),
                    button: 0,
                    buttons,
                    click_count: 1,
                    modifiers,
                }))
                .map_err(|_| anyhow::anyhow!("dispatch viewport click"))?;
        }
        Ok(())
    }

    async fn next_popup(
        events: &mut mpsc::UnboundedReceiver<BrowserEvent>,
    ) -> Result<Box<RendererPopupActivationParts>> {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .context("waiting for popup activation")?
            .context("browser host closed before the click opened a tab")?;
        let BrowserEvent::Popup(popup) = event else {
            anyhow::bail!("expected a popup action from the click");
        };
        Ok(popup)
    }

    async fn wait_for_navigation(
        tab: &TabConnection,
        url: &str,
        title: &str,
    ) -> Result<RendererDocumentLifecycleIdentity> {
        let mut updates = tab.state.clone();
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            updates.wait_for(|state| {
                state.error.is_some()
                    || state
                        .navigation
                        .as_ref()
                        .is_some_and(|nav| nav.url.as_str() == url && nav.title == title)
            }),
        )
        .await;
        let state = result.with_context(|| {
            format!(
                "waiting for {url} with title {title:?}, saw {:?}",
                tab.state.borrow().navigation
            )
        })??;
        anyhow::ensure!(
            state.error.is_none(),
            "tab failed to navigate: {:?}",
            state.error
        );
        state.document.context("tab has a committed document")
    }

    async fn wait_for_color(tab: &TabConnection, expected: [u8; 4]) -> Result<()> {
        let mut frames = tab.viewport.subscribe();
        // CSS (12, 10) at the 2x scale configured by show_tab.
        let index = 4 * (20 * 80 + 24);
        let sample = || {
            tab.viewport
                .read(|frame| frame.pixels.map(|pixels| pixels[index..index + 4].to_vec()))
                .flatten()
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while sample().as_deref() != Some(&expected) {
                frames.changed().await?;
            }
            Ok::<_, watch::error::RecvError>(())
        })
        .await
        .with_context(|| format!("expected {expected:?}, saw {:?}", sample()))??;
        Ok(())
    }

    async fn show_tab(
        tab: &mut TabConnection,
        title: &str,
        revision: u64,
        color: [u8; 4],
    ) -> Result<RendererDocumentLifecycleIdentity> {
        let mut frames = tab.viewport.subscribe();
        tab.commands
            .send(TabCommand::Activity(DocumentActivity::new(true, true)))
            .map_err(|_| anyhow::anyhow!("show tab"))?;
        tab.commands
            .send(TabCommand::Viewport {
                surface: ViewportSurface {
                    inner_width: 40,
                    inner_height: 30,
                    device_pixel_ratio: 2.,
                    ..ViewportSurface::default()
                },
                revision,
                pointer_position: None,
            })
            .map_err(|_| anyhow::anyhow!("resize tab"))?;
        let state = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| {
                state
                    .navigation
                    .as_ref()
                    .is_some_and(|nav| nav.title == title)
            }),
        )
        .await??;
        let document = state.document.context("tab has a committed document")?;
        drop(state);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(Some(())) = tab.viewport.read(|frame| {
                    if frame.document != document || frame.viewport_revision != revision {
                        return None;
                    }
                    let pixels = frame.pixels?;
                    assert_eq!((frame.layout.width, frame.layout.height), (80, 60));
                    assert_eq!(pixels.len(), 80 * 60 * 4);
                    assert_eq!(pixels[..4], color);
                    Some(())
                }) {
                    break Ok::<_, watch::error::RecvError>(());
                }
                frames.changed().await?;
            }
        })
        .await??;
        Ok(document)
    }

    #[tokio::test]
    async fn mouse_moves_wake_an_idle_tab_and_reach_the_page_before_release() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        navigate(
            &tab,
            "data:text/html,<title>Moves</title><style>html{background:red}</style><script>
             const style = document.documentElement.style;
             let lastDrag;
             document.addEventListener('mousemove', e => {
                 if (e.buttons) lastDrag = e.clientX;
                 else style.background = 'lime';
             });
             document.addEventListener('mouseup', () => {
                 if (lastDrag === 22) style.background = 'blue';
             });
             </script>",
        )?;
        let document = show_tab(&mut tab, "Moves", 1, [0, 0, 255, 255]).await?;
        let send = |event, buttons, x| {
            let moving = event == "mousemove";
            tab.commands
                .send(TabCommand::pointer(RendererViewportPointerInput {
                    document,
                    viewport_revision: 1,
                    event,
                    position: (x, 10.),
                    button: if moving { -1 } else { 0 },
                    buttons,
                    click_count: i32::from(!moving),
                    modifiers: 0,
                }))
                .map_err(|_| anyhow::anyhow!("dispatch viewport pointer"))
        };
        send("mousemove", 0, 10.)?;
        wait_for_color(&tab, [0, 255, 0, 255]).await?;
        send("mousedown", 1, 10.)?;
        send("mousemove", 1, 15.)?;
        send("mousemove", 1, 22.)?;
        send("mouseup", 0, 24.)?;
        wait_for_color(&tab, [255, 0, 0, 255]).await
    }

    #[tokio::test]
    async fn tabs_keep_their_documents_and_present_bgra_at_the_requested_scale() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let (mut red, mut blue) = (host.open_tab()?, host.open_tab()?);
        red.commands
            .send(TabCommand::Navigate(Some(
                "data:text/html,<title>Red</title><style>html{background:red}</style>".into(),
            )))
            .map_err(|_| anyhow::anyhow!("load red tab"))?;
        blue.commands
            .send(TabCommand::Navigate(Some(
                "data:text/html,<title>Blue</title><style>html{background:blue}</style>".into(),
            )))
            .map_err(|_| anyhow::anyhow!("load blue tab"))?;
        let red_document = show_tab(&mut red, "Red", 1, [0, 0, 255, 255]).await?;
        let mut red_frames = red.viewport.subscribe();
        red.commands
            .send(TabCommand::Activity(DocumentActivity::new(false, false)))
            .map_err(|_| anyhow::anyhow!("hide red tab"))?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while red.viewport.read(|_| ()).is_some() {
                red_frames.changed().await?;
            }
            Ok::<_, watch::error::RecvError>(())
        })
        .await??;
        let blue_document = show_tab(&mut blue, "Blue", 2, [255, 0, 0, 255]).await?;
        assert_ne!(red_document, blue_document);
        drop(blue);
        assert_eq!(
            show_tab(&mut red, "Red", 3, [0, 0, 255, 255]).await?,
            red_document
        );
        Ok(())
    }

    #[tokio::test]
    async fn clipboard_shortcut_respects_canceled_keydown() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        navigate(
            &tab,
            concat!(
                "data:text/html,<title>Clipboard</title><script>",
                "document.addEventListener('keydown', event => event.preventDefault(), {once:true});",
                "document.addEventListener('copy', event => {",
                "event.clipboardData.setData('text/plain','from copy');event.preventDefault()",
                "})</script>",
            ),
        )?;
        let document = show_tab(&mut tab, "Clipboard", 1, [255; 4]).await?;
        for allowed in [false, true] {
            let (reply, result) = oneshot::channel();
            tab.commands
                .send(TabCommand::Clipboard {
                    input: RendererViewportClipboard {
                        document,
                        source: ClipboardSource::Shortcut {
                            key: "c".into(),
                            code: "KeyC".into(),
                            modifiers: if cfg!(target_os = "macos") { 4 } else { 2 },
                            repeat: false,
                        },
                        action: ClipboardAction::Copy,
                        sequence: None,
                    },
                    reply: Some(reply),
                })
                .map_err(|_| anyhow::anyhow!("dispatch copy shortcut"))?;
            let text = tokio::time::timeout(Duration::from_secs(5), result).await?;
            if allowed {
                assert_eq!(text?.as_deref(), Some("from copy"));
            } else {
                assert!(text.is_err());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn cut_shortcut_keeps_the_next_edit() -> Result<()> {
        use crate::text_input::MoliTextInputBridge;
        use moli_core::RendererViewportEditAction;

        let (host, _events) = BrowserHost::start(None, None, None)?;
        for (case, handlers, clipboard_text, final_value) in [
            ("default cut", "", Some("B"), "A!C"),
            (
                "keydown canceled",
                "editor.addEventListener('keydown', event => { event.preventDefault(); reselect() });
                 editor.addEventListener('cut', () => editor.value = 'unexpected');",
                None,
                "AB!D",
            ),
            (
                "cut canceled",
                "editor.addEventListener('cut', event => {
                   event.clipboardData.setData('text/plain', 'custom');
                   event.preventDefault(); reselect();
                 });",
                Some("custom"),
                "AB!D",
            ),
            (
                "deleteByCut canceled",
                "editor.addEventListener('beforeinput', event => {
                   if (event.inputType === 'deleteByCut') { event.preventDefault(); reselect() }
                 });",
                Some("B"),
                "AB!D",
            ),
            (
                "input listener microtask",
                "editor.addEventListener('input', reselect, { once: true });",
                Some("B"),
                "AB!D",
            ),
        ] {
            let mut tab = host.open_tab()?;
            navigate(
                &tab,
                format!(
                    "data:text/html,<title>Cut</title><input id=editor value=ABC><script>
                     editor.focus(); editor.setSelectionRange(1,2);
                     function reselect() {{
                       queueMicrotask(() => {{ editor.value = 'ABCD'; editor.setSelectionRange(2,3) }});
                     }}
                     {handlers}</script>",
                ),
            )?;
            let document = show_tab(&mut tab, "Cut", 1, [255; 4]).await?;
            let editor = tokio::time::timeout(
                Duration::from_secs(5),
                tab.state.wait_for(|state| {
                    state
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.selection == (1..2))
                }),
            )
            .await??
            .editor
            .clone();
            let mut input = MoliTextInputBridge::default();
            input.refresh(Some(document), editor, None);
            let cut_sequence = input.clipboard(&ClipboardAction::Cut).context("editor before cut")?;
            let predicted = input.editor().context("predicted cut")?;
            assert_eq!(predicted.text, "AC", "{case}");
            assert_eq!(predicted.selection, 1..1, "{case}");
            let edit = input
                .edit(RendererViewportEditAction::Commit {
                    range: None,
                    text: "!".into(),
                })
                .context("editor before typing")?;
            assert_eq!(edit.previous, Some(cut_sequence));
            let sequence = edit.sequence;
            let (reply, clipboard) = oneshot::channel();
            for command in [
                TabCommand::Clipboard {
                    input: RendererViewportClipboard {
                    document,
                    source: ClipboardSource::Shortcut {
                        key: "x".into(),
                        code: "KeyX".into(),
                        modifiers: if cfg!(target_os = "macos") { 4 } else { 2 },
                        repeat: false,
                    },
                    action: ClipboardAction::Cut,
                    sequence: Some(cut_sequence),
                    },
                    reply: Some(reply),
                },
                TabCommand::Edit(edit),
            ] {
                tab.commands
                    .send(command)
                    .map_err(|_| anyhow::anyhow!("queue cut followed by typing"))?;
            }
            let text = tokio::time::timeout(Duration::from_secs(5), clipboard).await?;
            if let Some(expected) = clipboard_text {
                assert_eq!(text?.as_deref(), Some(expected), "{case}");
            } else {
                assert!(text.is_err(), "{case}");
            }
            let state = tokio::time::timeout(
                Duration::from_secs(5),
                tab.state.wait_for(|state| state.editor_ack == Some(sequence)),
            )
            .await??;
            assert_eq!(
                state.editor.as_ref().context("editor after typing")?.text,
                final_value,
                "{case}",
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn copy_shortcut_keeps_the_next_edit_after_script_changes_the_editor() -> Result<()> {
        for event in ["keydown", "copy"] {
            check_clipboard_followed_by_typing(
                ClipboardAction::Copy,
                &format!(
                    "editor.addEventListener('{event}',e=>{{
                    e.preventDefault();
                    queueMicrotask(()=>{{editor.value='ABCD';editor.setSelectionRange(2,3)}});
                }});"
                ),
                "AB!D",
            )
            .await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn canceled_paste_keydown_keeps_the_next_edit() -> Result<()> {
        check_clipboard_followed_by_typing(
            ClipboardAction::Paste(Some("X".into())),
            "editor.addEventListener('keydown',e=>e.preventDefault(),{once:true});
             editor.addEventListener('paste',()=>editor.value='unexpected');",
            "A!C",
        )
        .await
    }

    #[tokio::test]
    async fn empty_paste_listener_retargets_the_next_edit() -> Result<()> {
        for text in [Some(""), None] {
            check_clipboard_followed_by_typing(
                ClipboardAction::Paste(text.map(str::to_owned)),
                "editor.addEventListener('paste',e=>{
                    e.preventDefault();
                    editor.value='ABCD';
                    editor.setSelectionRange(2,3);
                });",
                "AB!D",
            )
            .await?;
        }
        Ok(())
    }

    async fn check_clipboard_followed_by_typing(
        action: ClipboardAction,
        handlers: &str,
        expected: &str,
    ) -> Result<()> {
        use crate::text_input::MoliTextInputBridge;
        use moli_core::RendererViewportEditAction;

        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        navigate(
            &tab,
            format!(
                "data:text/html,<title>Clipboard barrier</title><input id=editor value=ABC><script>
                 editor.focus();editor.setSelectionRange(1,2);{handlers}</script>",
            ),
        )?;
        let document = show_tab(&mut tab, "Clipboard barrier", 1, [255; 4]).await?;
        let editor = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| {
                state
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.selection == (1..2))
            }),
        )
        .await??
        .editor
        .clone()
        .context("editor before clipboard shortcut")?;
        let mut input = MoliTextInputBridge::default();
        input.refresh(Some(document), Some(editor.clone()), None);
        let sequence = input.clipboard(&action).context("clipboard sequence")?;
        let key = match &action {
            ClipboardAction::Copy => "c",
            ClipboardAction::Paste(_) => "v",
            ClipboardAction::Cut => unreachable!(),
        };
        if !matches!(&action, ClipboardAction::Paste(Some(text)) if !text.is_empty()) {
            assert_eq!(input.editor(), Some(&editor));
        }
        let edit = input
            .edit(RendererViewportEditAction::Commit {
                range: None,
                text: "!".into(),
            })
            .context("editor before typing")?;
        assert_eq!(edit.previous, Some(sequence));
        let ack = edit.sequence;
        for command in [
            TabCommand::Clipboard {
                input: RendererViewportClipboard {
                    document,
                    source: ClipboardSource::Shortcut {
                        key: key.into(),
                        code: format!("Key{}", key.to_uppercase()),
                        modifiers: if cfg!(target_os = "macos") { 4 } else { 2 },
                        repeat: false,
                    },
                    action,
                    sequence: Some(sequence),
                },
                reply: None,
            },
            TabCommand::Edit(edit),
        ] {
            tab.commands
                .send(command)
                .map_err(|_| anyhow::anyhow!("queue paste followed by typing"))?;
        }
        let state = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| state.editor_ack == Some(ack)),
        )
        .await??;
        assert_eq!(
            state.editor.as_ref().context("editor after typing")?.text,
            expected,
            "shortcut {key}, {handlers}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn script_closes_auxiliary_window_through_browser_host_without_protocol() -> Result<()> {
        let (host, mut events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        let page = concat!(
            "data:text/html,<title>Auxiliary close</title>",
            r#"<a href='about:blank' onclick='const child = window.open("about:blank");"#,
            "child.close(); return false'>Open and close</a>",
        );
        navigate(&tab, page)?;
        show_tab(&mut tab, "Auxiliary close", 1, [255; 4]).await?;
        click(&tab, 0)?;
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Some(BrowserEvent::ClosePopup(window)) => break Ok(window),
                    Some(_) => {}
                    None => {
                        break Err(anyhow::anyhow!(
                            "browser host closed before the script's close request"
                        ));
                    }
                }
            }
        })
        .await??;
        assert!(closed.is_closed());
        Ok(())
    }

    #[tokio::test]
    async fn viewport_resize_uses_the_pointer_position_for_its_revision() -> Result<()> {
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;
        let html = concat!(
            "data:text/html,<title>Cursor</title><style>",
            "body{margin:0}div{display:inline-block;width:40px;height:40px;cursor:crosshair}",
            "div+div{cursor:text}</style><div></div><div></div>"
        );
        tab.commands
            .send(TabCommand::Navigate(Some(html.into())))
            .map_err(|_| anyhow::anyhow!("load cursor tab"))?;
        let document = show_tab(&mut tab, "Cursor", 1, [255; 4]).await?;
        let mut updates = tab.viewport.subscribe();

        for (revision, width, x) in [(2, 84, 16.), (3, 88, 60.)] {
            tab.commands
                .send(TabCommand::Viewport {
                    surface: ViewportSurface {
                        inner_width: width,
                        inner_height: 60,
                        ..ViewportSurface::default()
                    },
                    revision,
                    pointer_position: Some((x, 16.)),
                })
                .map_err(|_| anyhow::anyhow!("resize cursor tab"))?;
        }

        let cursor = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(cursor) = tab
                    .viewport
                    .cursor()
                    .filter(|cursor| cursor.viewport_revision == 3)
                {
                    break Ok::<_, watch::error::RecvError>(cursor);
                }
                updates.changed().await?;
            }
        })
        .await??;
        assert_eq!(cursor.document, document);
        assert_eq!(cursor.kind, RendererViewportCursorKind::Text);
        Ok(())
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    #[tokio::test]
    async fn default_host_loads_h264_video_from_http() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut request = BufReader::new(socket);
                let Ok((path, _)) = read_http_request(&mut request).await else {
                    continue;
                };
                let (mime, body): (&str, &[u8]) = if path == "/clip.mp4" {
                    (
                        "video/mp4",
                        include_bytes!(
                            "../../../multi-media/moli-video/tests/fixtures/primary-colors.mp4"
                        ),
                    )
                } else {
                    (
                        "text/html",
                        br#"<video src="/clip.mp4" onloadeddata="document.title = String(this.videoWidth)"></video>"#,
                    )
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut socket = request.into_inner();
                if socket.write_all(response.as_bytes()).await.is_ok() {
                    let _ = socket.write_all(body).await;
                }
            }
        });
        let (host, _events) = BrowserHost::start(None, None, None)?;
        let tab = host.open_tab()?;
        navigate(&tab, &url)?;
        let result = wait_for_navigation(&tab, &url, "48").await;
        server.abort();
        result?;
        Ok(())
    }

    #[tokio::test]
    async fn tabs_update_navigation_and_favicons_without_a_viewport() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut ico = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(16, 16, image::Rgba([225, 40, 19, 255]))
            .write_to(&mut ico, image::ImageFormat::Ico)?;
        let ico = ico.into_inner();
        tokio::spawn(async move {
            while let Ok((connection, _)) = listener.accept().await {
                let mut connection = BufReader::new(connection);
                let mut request_line = String::new();
                if connection.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                    continue;
                }
                let mut header = String::new();
                while connection.read_line(&mut header).await.unwrap_or(0) > 0 && header != "\r\n" {
                    header.clear();
                }
                let (mime, body): (&str, &[u8]) = match request_line.split_whitespace().nth(1) {
                    Some("/page") => (
                        "text/html",
                        br#"<title>Declared</title><base href="/assets/">
                        <link rel="shortcut ICON" href="logo.svg">
                        <link rel="icon" href="broken.svg">"#,
                    ),
                    Some("/assets/logo.svg") => (
                        "image/svg+xml",
                        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
                        <rect width="16" height="16" fill="#12a0e0"/></svg>"##,
                    ),
                    Some("/next") => ("text/html", b"<title>Default</title>"),
                    Some("/favicon.ico") => ("image/x-icon", &ico),
                    _ => ("text/html", b"<p>Invalid icon</p>"),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                );
                let connection = connection.get_mut();
                if connection.write_all(head.as_bytes()).await.is_ok() {
                    let _ = connection.write_all(body).await;
                }
            }
        });

        let (host, _events) = BrowserHost::start(None, None, None)?;
        let mut tab = host.open_tab()?;

        for (path, title, pixel) in [
            ("/page", "Declared", [224, 160, 18, 255]),
            ("/next", "Default", [19, 40, 225, 255]),
        ] {
            tab.commands
                .send(TabCommand::Navigate(Some(format!(
                    "http://{address}{path}"
                ))))
                .map_err(|_| anyhow::anyhow!("navigate to {path}"))?;
            if path == "/page" {
                let hidden = tokio::time::timeout(
                    Duration::from_secs(5),
                    tab.state.wait_for(|state| {
                        state
                            .navigation
                            .as_ref()
                            .is_some_and(|nav| nav.title == title)
                    }),
                )
                .await??;
                assert!(hidden.favicon.is_none());
                tab.commands.send(TabCommand::Activity(DocumentActivity {
                    focused: false,
                    visible: true,
                }))?;
            }
            let state = tokio::time::timeout(
                Duration::from_secs(10),
                tab.state.wait_for(|state| {
                    state
                        .navigation
                        .as_ref()
                        .is_some_and(|nav| nav.title == title)
                        && state.favicon.is_some()
                }),
            )
            .await
            .with_context(|| format!("wait for {title} favicon"))??;
            let navigation = state.navigation.as_ref().context("tab navigation state")?;
            assert_eq!(navigation.url.path(), path);
            if path == "/next" {
                assert!(navigation.can_go_back);
            }
            assert!(!navigation.can_go_forward);
            assert_eq!(
                &state.favicon.as_ref().unwrap().as_bytes(0).unwrap()[..4],
                &pixel
            );
        }

        tab.commands
            .send(TabCommand::Activity(DocumentActivity::new(false, false)))?;
        tab.commands
            .send(TabCommand::History(-1))
            .map_err(|_| anyhow::anyhow!("go back to the declared icon page"))?;
        let back = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| {
                state.navigation.as_ref().is_some_and(|navigation| {
                    navigation.url.path() == "/page" && navigation.can_go_forward
                })
            }),
        )
        .await??;
        assert!(back.favicon.is_none());
        assert!(tab.viewport.read(|_| ()).is_none());
        drop(back);

        tab.commands
            .send(TabCommand::Navigate(Some(
                "data:text/html,<title>Iconless</title>".to_owned(),
            )))
            .map_err(|_| anyhow::anyhow!("navigate to iconless page"))?;
        let state = tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| {
                state
                    .navigation
                    .as_ref()
                    .is_some_and(|nav| nav.title == "Iconless")
            }),
        )
        .await??;
        assert!(state.favicon.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn blank_target_click_adopts_a_separate_tab() -> Result<()> {
        let (host, mut events) = BrowserHost::start(None, None, None)?;
        let mut opener = host.open_tab()?;
        opener.commands.send(TabCommand::Navigate(Some(
            "data:text/html,<title>Videos</title><style>html{background:red}body{margin:0}a{display:block;width:36px;height:24px}</style><a target=_blank href='about:blank%23video'>Video</a>".into(),
        ))).map_err(|_| anyhow::anyhow!("load opener"))?;
        let original = show_tab(&mut opener, "Videos", 1, [0, 0, 255, 255]).await?;

        click(&opener, 0)?;
        let popup = next_popup(&mut events).await?;
        assert_eq!(popup.url, "about:blank#video");
        assert!(matches!(
            popup.source,
            moli_core::page::RendererPopupActivationSource::Window {
                exposes_opener: false,
                ..
            }
        ));
        let staged_page = popup
            .pending_auxiliary_page
            .as_ref()
            .context("renderer staged the auxiliary Page")?
            .page_reservation()
            .page_id();
        let name = popup
            .browsing_context_name
            .clone()
            .context("popup name cell")?;
        let window = popup.auxiliary_window.clone().context("auxiliary window")?;
        let mut child = host.open_popup(popup)?;
        assert_eq!(child.window_identity.name(), &name);
        assert_eq!(child.window_identity.auxiliary_window(), Some(&window));
        let child_document = show_tab(&mut child, "", 2, [255, 255, 255, 255]).await?;
        assert_eq!(child_document.document.page_id, staged_page);
        assert_eq!(
            child
                .state
                .borrow()
                .navigation
                .as_ref()
                .unwrap()
                .url
                .as_str(),
            "about:blank#video"
        );
        assert_eq!(opener.state.borrow().document, Some(original));
        Ok(())
    }

    #[tokio::test]
    async fn popup_adoption_keeps_the_fragment_set_by_the_opening_script() -> Result<()> {
        let (base, _requests) = popup_fixture().await?;
        let (host, mut events) = BrowserHost::start(None, None, None)?;
        let mut opener = host.open_tab()?;
        opener
            .commands
            .send(TabCommand::Navigate(Some(format!(
                "{base}/fragment-source"
            ))))
            .map_err(|_| anyhow::anyhow!("load opener"))?;
        show_tab(&mut opener, "Source", 1, [0, 0, 255, 255]).await?;
        click(&opener, 0)?;
        let popup = next_popup(&mut events).await?;
        assert_eq!(popup.url, "about:blank#first");
        let mut child = host.open_popup(popup)?;
        show_tab(&mut child, "", 2, [255, 255, 255, 255]).await?;
        assert_eq!(
            child
                .state
                .borrow()
                .navigation
                .as_ref()
                .unwrap()
                .url
                .as_str(),
            "about:blank#second"
        );
        Ok(())
    }

    const SOURCE_PAGE: &str = r#"<!doctype html><title>Source</title><base href="/base/">
        <style>html{background:red}body{margin:0}a{display:block;width:36px;height:24px}</style>
        <a id="open" href="/redirect" target="_blank" referrerpolicy="origin">Open</a>
        <script>
        if (location.pathname === "/background-source") {
            fetch("/background-cookies").then(() => document.title = "Cookies ready");
        } else if (location.pathname === "/fragment-source") {
            document.getElementById("open").onclick = event => {
                event.preventDefault();
                const child = window.open("about:blank#first", "child");
                child.location.hash = "second";
            };
        } else if (location.pathname === "/event-source") {
            let step = 0;
            let report;
            const link = document.getElementById("open");
            link.target = "report";
            link.rel = "opener";
            link.onclick = event => {
                switch (step++) {
                    case 0:
                        event.preventDefault();
                        report = window.open("/navigation-events", "report");
                        break;
                    case 1:
                        event.preventDefault();
                        window.open("/cancel", "report");
                        break;
                    case 2:
                        link.href = "/navigation-events#details";
                        break;
                    default:
                        link.href = "/intercept";
                        if (report.location.hash) {
                            event.preventDefault();
                            document.title = "Fragment unexpectedly committed";
                        }
                }
            };
        } else if (location.pathname === "/source") {
            let step = 0;
            let report;
            document.getElementById("open").onclick = event => {
                event.preventDefault();
                if (step++ === 0) {
                    report = window.open("/obsolete", "report");
                    report.bootstrapToken = "retained";
                    report.location.href = "/report";
                } else if (step === 2) {
                    const url = new URL("/reused", location.href);
                    url.hostname = "localhost";
                    window.open(url.href, "report");
                } else {
                    window.open("about:blank", "report");
                    const timer = setInterval(() => {
                        try {
                            if (report.location.href === "about:blank") {
                                document.title = report.document.baseURI;
                                clearInterval(timer);
                            }
                        } catch (error) {
                            document.title = String(error);
                        }
                    }, 10);
                }
            };
        }
        </script>"#;

    const POPUP_NAVIGATION_EVENTS: &str = r##"<!doctype html><title>Navigation events</title>
        <script>
        navigation.addEventListener("navigate", event => {
            const { pathname: path, hash } = new URL(event.destination.url);
            if (path === "/cancel") {
                event.preventDefault();
                opener.document.title = event.defaultPrevented && event.sourceElement === null
                    ? "Popup navigation canceled" : "Unexpected window.open event";
            } else if (hash === "#details") {
                if (event.userInitiated && event.destination.sameDocument && event.hashChange
                    && event.sourceElement === opener.document.getElementById("open")) {
                    event.preventDefault();
                }
                opener.document.title = event.defaultPrevented
                    ? "Popup fragment navigation canceled" : "Unexpected fragment event";
            } else if (path === "/intercept") {
                event.intercept({handler() {
                    document.title = event.sourceElement === opener.document.getElementById("open")
                        && event.userInitiated ? "Popup navigation intercepted" : "Unexpected link event";
                    opener.document.title = document.title;
                }});
            }
        });
        </script>"##;

    struct PopupFixtureRequest {
        path: String,
        referrer: Option<String>,
        cookie: Option<String>,
    }

    async fn popup_fixture() -> Result<(String, mpsc::UnboundedReceiver<PopupFixtureRequest>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let (requests_tx, requests_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let requests = requests_tx.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).await?;
                    let path = line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let mut referrer = None;
                    let mut cookie = None;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).await? == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            if name.eq_ignore_ascii_case("referer") {
                                referrer = Some(value.trim().to_owned());
                            } else if name.eq_ignore_ascii_case("cookie") {
                                cookie = Some(value.trim().to_owned());
                            }
                        }
                    }
                    let (status, headers, body) = match path.as_str() {
                        "/source" | "/fragment-source" | "/event-source" | "/background-source" => {
                            ("200 OK", "", SOURCE_PAGE)
                        }
                        "/background-cookies" => (
                            "200 OK",
                            concat!(
                                "Set-Cookie: strict=fixture; Path=/; HttpOnly; SameSite=Strict\r\n",
                                "Set-Cookie: lax=fixture; Path=/; HttpOnly; SameSite=Lax\r\n",
                                "Set-Cookie: partitioned=fixture; Path=/; Secure; SameSite=None; Partitioned\r\n",
                            ),
                            "",
                        ),
                        "/navigation-events" => ("200 OK", "", POPUP_NAVIGATION_EVENTS),
                        "/report" => (
                            "200 OK",
                            "",
                            r#"<script>
                            window.addEventListener("load", () => {
                                document.title = (window.bootstrapToken ?? "missing") + "|" + document.referrer;
                            }, {once: true});
                            </script>"#,
                        ),
                        "/reused" => (
                            "200 OK",
                            "",
                            "<script>document.title = 'Reused report|' + document.referrer; navigation.addEventListener('navigate', event => event.preventDefault());</script>",
                        ),
                        "/redirect" => (
                            "302 Found",
                            "Location: /background-report\r\nReferrer-Policy: no-referrer\r\n",
                            "",
                        ),
                        "/background-report" => (
                            "200 OK",
                            "",
                            "<title>Background report</title><script>setTimeout(() => {location.hash = 'done'; document.title = 'Background ready|' + document.referrer;}, 0);</script>",
                        ),
                        _ => ("404 Not Found", "", ""),
                    };
                    let _ = requests.send(PopupFixtureRequest {
                        path,
                        referrer,
                        cookie,
                    });
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                        body.len()
                    );
                    reader.into_inner().write_all(response.as_bytes()).await
                });
            }
        });
        Ok((base, requests_rx))
    }

    #[tokio::test]
    async fn popup_navigations_preserve_source_and_initial_window() -> Result<()> {
        let (base, mut requests) = popup_fixture().await?;
        let (host, mut events) = BrowserHost::start(None, None, None)?;
        let source = format!("{base}/source");
        let mut opener = host.open_tab()?;
        opener
            .commands
            .send(TabCommand::Navigate(Some(source.clone())))
            .map_err(|_| anyhow::anyhow!("load popup source"))?;
        show_tab(&mut opener, "Source", 1, [0, 0, 255, 255]).await?;
        click(&opener, 0)?;
        let popup = next_popup(&mut events).await?;
        assert_eq!(popup.url, format!("{base}/obsolete"));
        let report = host.open_popup(popup)?;
        let first_document = wait_for_navigation(
            &report,
            &format!("{base}/report"),
            &format!("retained|{source}"),
        )
        .await?;
        click(&opener, 0)?;
        let reuse = next_popup(&mut events).await?;
        assert!(reuse.pending_auxiliary_page.is_none());
        assert_eq!(
            reuse.browsing_context_name.as_ref(),
            Some(report.window_identity.name())
        );
        let reused_url = format!("{}/reused", base.replace("127.0.0.1", "localhost"));
        let reused_document =
            wait_for_navigation(&report, &reused_url, &format!("Reused report|{base}/")).await?;
        assert_ne!(first_document, reused_document);
        click(&opener, 0)?;
        let blank = next_popup(&mut events).await?;
        assert!(blank.pending_auxiliary_page.is_none());
        assert_eq!(blank.url, "about:blank");
        let blank_document = wait_for_navigation(&report, "about:blank", "").await?;
        assert_ne!(blank_document, reused_document);
        wait_for_navigation(&opener, &source, &format!("{base}/base/")).await?;
        let mut visited = Vec::new();
        while let Ok(PopupFixtureRequest { path, referrer, .. }) = requests.try_recv() {
            assert_ne!(
                path, "/obsolete",
                "a newer Location assignment superseded this URL"
            );
            let expected_referrer = match path.as_str() {
                "/report" => source.clone(),
                "/reused" => format!("{base}/"),
                _ => continue,
            };
            assert_eq!(referrer.as_deref(), Some(expected_referrer.as_str()));
            visited.push(path);
        }
        assert_eq!(visited, ["/report", "/reused"]);
        Ok(())
    }

    #[tokio::test]
    async fn reused_popup_applies_navigation_event_cancellation_and_interception() -> Result<()> {
        let (base, mut requests) = popup_fixture().await?;
        let (host, mut events) = BrowserHost::start(None, None, None)?;
        let source = format!("{base}/event-source");
        let mut opener = host.open_tab()?;
        opener
            .commands
            .send(TabCommand::Navigate(Some(source.clone())))
            .map_err(|_| anyhow::anyhow!("load popup navigation event source"))?;
        show_tab(&mut opener, "Source", 1, [0, 0, 255, 255]).await?;
        click(&opener, 0)?;
        let report = host.open_popup(next_popup(&mut events).await?)?;
        let report_url = format!("{base}/navigation-events");
        let document = wait_for_navigation(&report, &report_url, "Navigation events").await?;

        click(&opener, 0)?;
        let canceled = next_popup(&mut events).await?;
        assert_eq!(canceled.url, format!("{base}/cancel"));
        assert!(canceled.pending_auxiliary_page.is_none());
        wait_for_navigation(&opener, &source, "Popup navigation canceled").await?;
        assert_eq!(
            wait_for_navigation(&report, &report_url, "Navigation events").await?,
            document,
        );

        click(&opener, 0)?;
        let fragment = next_popup(&mut events).await?;
        assert_eq!(fragment.url, format!("{report_url}#details"));
        assert!(fragment.pending_auxiliary_page.is_none());
        wait_for_navigation(&opener, &source, "Popup fragment navigation canceled").await?;
        assert_eq!(
            wait_for_navigation(&report, &report_url, "Navigation events").await?,
            document,
        );

        click(&opener, 0)?;
        let intercepted = next_popup(&mut events).await?;
        assert_eq!(intercepted.url, format!("{base}/intercept"));
        assert!(intercepted.pending_auxiliary_page.is_none());
        assert_eq!(
            intercepted.disposition,
            moli_core::page::RendererPopupDisposition::Foreground,
        );
        wait_for_navigation(&opener, &source, "Popup navigation intercepted").await?;
        // The browser selects the reused tab after a foreground activation.
        report
            .commands
            .send(TabCommand::Activity(DocumentActivity::new(true, true)))
            .map_err(|_| anyhow::anyhow!("activate the reused popup"))?;
        assert_eq!(
            wait_for_navigation(&report, &intercepted.url, "Popup navigation intercepted").await?,
            document,
        );
        while let Ok(PopupFixtureRequest { path, .. }) = requests.try_recv() {
            assert!(!matches!(path.as_str(), "/cancel" | "/intercept"), "{path}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn first_address_bar_navigation_sends_restored_session_cookies() -> Result<()> {
        let (base, mut requests) = popup_fixture().await?;
        let profile = tempfile::tempdir()?;
        let profile_path = profile.path().to_path_buf();
        let (host, _) = BrowserHost::start(Some(profile_path.clone()), None, None)?;
        let mut tab = host.open_tab()?;
        navigate(&tab, format!("{base}/background-source"))?;
        show_tab(&mut tab, "Cookies ready", 1, [0, 0, 255, 255]).await?;
        host.shutdown();

        let saved = moli_core::runtime::storage_partition::StoragePartitionState::open(Some(
            &profile_path,
        ))?;
        let cookies = saved.cookies()?;
        assert!(
            cookies
                .iter()
                .any(|cookie| cookie.name == "lax" && cookie.value == "fixture")
        );
        drop(saved);
        let (reopened, _) = BrowserHost::start(Some(profile_path), None, None)?;
        let tab = reopened.open_tab()?;
        navigate(&tab, format!("{base}/source"))?;
        let request = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(request) = requests.recv().await {
                if request.path == "/source" {
                    return Some(request);
                }
            }
            None
        })
        .await?
        .context("reopened profile did not request the page")?;
        let cookie = request
            .cookie
            .context("navigation did not send any Cookie")?;
        assert!(cookie.split("; ").any(|pair| pair == "lax=fixture"));
        assert!(cookie.split("; ").any(|pair| pair == "strict=fixture"));
        assert_eq!(request.referrer, None);
        Ok(())
    }

    #[tokio::test]
    async fn background_popup_updates_metadata_through_redirect_and_script() -> Result<()> {
        let (base, mut requests) = popup_fixture().await?;
        let profile = tempfile::tempdir()?;
        let (host, mut events) =
            BrowserHost::start(Some(profile.path().to_path_buf()), None, None)?;
        let mut opener = host.open_tab()?;
        opener
            .commands
            .send(TabCommand::Navigate(Some(format!(
                "{base}/background-source"
            ))))
            .map_err(|_| anyhow::anyhow!("load background popup source"))?;
        show_tab(&mut opener, "Cookies ready", 1, [0, 0, 255, 255]).await?;
        let new_tab_modifier = if cfg!(target_os = "macos") {
            0b100
        } else {
            0b010
        };
        click(&opener, new_tab_modifier)?;
        let popup = next_popup(&mut events).await?;
        assert_eq!(
            popup.disposition,
            moli_core::page::RendererPopupDisposition::Background
        );
        let report = host.open_popup(popup)?;
        wait_for_navigation(
            &report,
            &format!("{base}/background-report#done"),
            "Background ready|",
        )
        .await?;
        assert!(report.viewport.read(|_| ()).is_none());
        let mut visited = Vec::new();
        let expected_referrer = format!("{base}/");
        while let Ok(PopupFixtureRequest {
            path,
            referrer,
            cookie,
        }) = requests.try_recv()
        {
            let expected = match path.as_str() {
                "/redirect" => Some(expected_referrer.as_str()),
                "/background-report" => None,
                _ => continue,
            };
            assert_eq!(referrer.as_deref(), expected, "{path}");
            let mut cookies = cookie
                .as_deref()
                .unwrap_or_default()
                .split(';')
                .map(str::trim)
                .collect::<Vec<_>>();
            cookies.sort_unstable();
            assert_eq!(
                cookies,
                ["lax=fixture", "partitioned=fixture", "strict=fixture"],
                "{path}",
            );
            visited.push(path);
        }
        assert_eq!(visited, ["/redirect", "/background-report"]);
        Ok(())
    }
}
