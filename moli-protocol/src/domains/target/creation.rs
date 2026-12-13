use serde::Deserialize;

use crate::automation::{DevToolsBrowserContextId, DevToolsCreateTargetResult, DevToolsTargetId};
use crate::conn::{
    CdpSessionRoute, PreparedTargetAttach, TargetActivationTransition, TargetAttachSessionCommit,
};

use super::*;

#[cfg(feature = "molio")]
mod desktop;
#[cfg(feature = "molio")]
pub(crate) use desktop::create_viewport_target;

enum TargetWindow {
    Current,
    New,
    #[cfg(feature = "molio")]
    Popup(
        moli_core::page::RendererPageWindowIdentity,
        Box<moli_core::page::RendererPopupActivationParts>,
    ),
}

pub(super) struct DevToolsCreateTargetExecution {
    pub(super) result: DevToolsCreateTargetResult,
    pub(super) commit: TargetCreationCommit,
}

pub(crate) struct TargetCreationCommit {
    page_target_id: String,
    tab_target_id: String,
    activation: Option<TargetActivationTransition>,
    attached_tab_sessions: Vec<TargetAttachSessionCommit>,
    attached_sessions: Vec<TargetAttachSessionCommit>,
}

impl TargetCreationCommit {
    pub(crate) fn emit_automation_creation(
        self,
        conn: &mut CdpConnection,
        out: &mut Vec<BackgroundProtocolEvent>,
    ) -> Result<(), DevToolsError> {
        emit_target_creation_protocol_events(conn, self, out)
    }

    pub(super) fn page_target_id(&self) -> &str {
        &self.page_target_id
    }

    pub(super) fn activation(&self) -> Option<&TargetActivationTransition> {
        self.activation.as_ref()
    }
}

#[derive(Clone, Copy)]
enum CreateTargetResultHost {
    Page,
    Tab,
}

pub(super) fn emit_target_creation_protocol_events(
    conn: &mut CdpConnection,
    events: TargetCreationCommit,
    out: &mut impl events::CdpTargetAutomationEventSink,
) -> Result<(), DevToolsError> {
    #[cfg(feature = "molio")]
    if let Some(desktop) = &conn.desktop {
        let _ = desktop.send(crate::conn::DesktopEvent::Created {
            target_id: events.page_target_id.clone(),
            activate: events.activation.is_some(),
        });
    }
    let bc = conn
        .browser_contexts()
        .find(|browser_context| {
            browser_context
                .devtools_target_info(&events.page_target_id)
                .is_some()
        })
        .ok_or_else(|| DevToolsError::new(DevToolsErrorKind::NoSuchTarget, "UnknownTargetId"))?;
    let target_info = bc
        .devtools_target_info(&events.page_target_id)
        .ok_or_else(|| DevToolsError::new(DevToolsErrorKind::NoSuchTarget, "UnknownTargetId"))?;
    if let Some(message) = super::transient_no_page_devtools_target_info_error(conn, &target_info) {
        return Err(DevToolsError::new(DevToolsErrorKind::Internal, message));
    }
    for event in conn.target_created_event_plan(&events.page_target_id) {
        out.push_target_background_event(event);
    }
    if let Some(tab_target_info) = conn.tab_target_info_for_page_target_info(&target_info) {
        let tab_target_id = tab_target_info
            .target_id
            .as_ref()
            .map(|target_id| target_id.as_str().to_owned())
            .ok_or_else(|| DevToolsError::new(DevToolsErrorKind::Internal, "MissingTabTargetId"))?;
        let event_plan = conn.commit_prepared_attach_event_plan(PreparedTargetAttach::new(
            tab_target_id,
            tab_target_info,
            events.attached_tab_sessions,
        ));
        for event in event_plan {
            out.push_target_background_event(event);
        }
    }
    let page_session_ids = events
        .attached_sessions
        .iter()
        .map(|session| session.session_id().to_owned())
        .collect::<Vec<_>>();
    let event_plan = conn.commit_prepared_attach_event_plan(PreparedTargetAttach::new(
        events.page_target_id,
        target_info,
        events.attached_sessions,
    ));
    for event in event_plan {
        out.push_target_background_event(event);
    }
    // Direct browser creation does not install the renderer startup pause
    // used by window.open(). Chromium still reports the requested waiting
    // flag in attachedToTarget. Tab-level browser throttles are independent.
    for session_id in page_session_ids {
        conn.release_waiting_for_debugger_session(Some(&session_id));
    }
    Ok(())
}

pub(super) fn push_target_created_events(
    conn: &mut CdpConnection,
    out: &mut impl events::CdpTargetAutomationEventSink,
    page_target_id: &str,
) {
    for event in conn.target_created_event_plan(page_target_id) {
        out.push_target_background_event(event);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreateTargetParams {
    #[serde(default = "default_blank")]
    pub(super) url: String,
    pub(super) browser_context_id: Option<String>,
    pub(super) for_tab: Option<bool>,
    pub(super) background: Option<bool>,
    pub(super) focus: Option<bool>,
    pub(super) new_window: Option<bool>,
}

fn default_blank() -> String {
    "about:blank".into()
}

pub(super) fn start_create_target_command(
    conn: &mut CdpConnection,
    cmd: &Cmd<'_>,
) -> TargetCommandTaskStep {
    if let Some(session_id) = cmd.session_id
        && matches!(
            conn.session_route(Some(session_id)),
            Some(
                crate::conn::CdpSessionRoute::SharedWorkerTarget { .. }
                    | crate::conn::CdpSessionRoute::DedicatedWorkerTarget { .. }
            )
        )
    {
        return super::target_command_error(-31998, "DirectSessionRouteRequired");
    }

    let params: CreateTargetParams = match cmd.get_params() {
        Ok(Some(p)) => p,
        Ok(None) => CreateTargetParams {
            url: "about:blank".into(),
            browser_context_id: None,
            for_tab: None,
            background: None,
            focus: None,
            new_window: None,
        },
        Err(e) => {
            return super::target_command_error(-32602, e);
        }
    };
    let result_host = if params.for_tab.unwrap_or(false) {
        CreateTargetResultHost::Tab
    } else {
        CreateTargetResultHost::Page
    };
    let destination = if params.new_window.unwrap_or(false) {
        TargetWindow::New
    } else {
        TargetWindow::Current
    };
    let command = match build_cdp_create_target_command(cmd, params) {
        Ok(command) => command,
        Err(message) => return super::target_command_error(-32602, message),
    };
    start_devtools_create_target_command_with_result_host(conn, command, result_host, destination)
}

pub(super) fn build_cdp_create_target_command(
    cmd: &Cmd<'_>,
    params: CreateTargetParams,
) -> Result<DevToolsCreateTargetCommand, &'static str> {
    let should_focus = params.focus.unwrap_or(!params.background.unwrap_or(false));
    let create_in_background = params.background.unwrap_or(false) || params.focus == Some(false);
    if should_focus && create_in_background {
        return Err("Can't focus a target in the background. Use background=false instead.");
    }
    Ok(DevToolsCreateTargetCommand {
        context: cmd.automation_context(None::<&str>, params.browser_context_id.as_deref()),
        // CDP defines the empty string as about:blank. Normalize before target
        // creation so URL metadata and the initial history entry agree.
        url: if params.url.is_empty() {
            default_blank()
        } else {
            params.url
        },
        browser_context_id: params
            .browser_context_id
            .map(DevToolsBrowserContextId::from),
        activate: !create_in_background,
    })
}

pub(super) fn start_devtools_create_target_command(
    conn: &mut CdpConnection,
    command: DevToolsCreateTargetCommand,
) -> TargetCommandTaskStep {
    start_devtools_create_target_command_with_result_host(
        conn,
        command,
        CreateTargetResultHost::Page,
        TargetWindow::Current,
    )
}

fn start_devtools_create_target_command_with_result_host(
    conn: &mut CdpConnection,
    command: DevToolsCreateTargetCommand,
    result_host: CreateTargetResultHost,
    destination: TargetWindow,
) -> TargetCommandTaskStep {
    let mut plan = CommandOutputPlan::default();
    let execution = execute_devtools_create_target_command_in_window(conn, command, destination);
    let (created_target_id, creation_commit) = match execution {
        Ok(execution) => {
            let target_id = execution.result.target_id.clone();
            let response_target_id = match result_host {
                CreateTargetResultHost::Page => execution.result.target_id,
                CreateTargetResultHost::Tab => {
                    DevToolsTargetId::from(execution.commit.tab_target_id.as_str())
                }
            };
            plan.extend(CommandOutputPlan::from_devtools_result(
                AutomationResult::CreateTarget(DevToolsCreateTargetResult {
                    target_id: response_target_id,
                }),
            ));
            (target_id, execution.commit)
        }
        Err(error) => {
            plan.extend(CommandOutputPlan::from_devtools_error(error));
            return TargetCommandTaskStep::Complete(plan);
        }
    };
    let pending_initial_document = if let Some(context_id) =
        conn.browser_context_id_for_target(created_target_id.as_str())
    {
        let target = crate::conn::PageTargetIdentity::new(context_id, created_target_id.as_str());
        conn.start_initial_document_page_ensure_for_target(&target)
    } else {
        Ok(None)
    };
    match pending_initial_document {
        Ok(Some(initial_document)) => {
            let access = conn.protocol_state_access();
            TargetCommandTaskStep::Workflow(crate::conn::PreparedCommandWorkflow::new(
                move |mut context| async move {
                    let document = Box::pin(initial_document.wait()).await;
                    let result = Box::pin(super::opening::complete_creation(
                        &mut crate::conn::ProtocolWorkflowDriver::new(access),
                        plan,
                        creation_commit,
                        document,
                        &mut context,
                    ))
                    .await;
                    match result {
                        Ok(plan) => context.complete(plan),
                        Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
                    }
                },
            ))
        }
        Ok(None) => {
            let mut output_plan = CommandOutputPlan::default();
            let mut protocol_events = Vec::new();
            if let Err(error) =
                emit_target_creation_protocol_events(conn, creation_commit, &mut protocol_events)
            {
                return TargetCommandTaskStep::Complete(CommandOutputPlan::from_devtools_error(
                    error,
                ));
            }
            for event in protocol_events {
                output_plan.push_background_event(event);
            }
            output_plan.extend(plan);
            TargetCommandTaskStep::Complete(output_plan)
        }
        Err(message) => TargetCommandTaskStep::Complete(CommandOutputPlan::error(-32000, message)),
    }
}

pub(super) fn execute_devtools_create_target_command(
    conn: &mut CdpConnection,
    command: DevToolsCreateTargetCommand,
) -> Result<DevToolsCreateTargetExecution, DevToolsError> {
    execute_devtools_create_target_command_in_window(conn, command, TargetWindow::Current)
}

fn execute_devtools_create_target_command_in_window(
    conn: &mut CdpConnection,
    command: DevToolsCreateTargetCommand,
    destination: TargetWindow,
) -> Result<DevToolsCreateTargetExecution, DevToolsError> {
    let restore_browser_context_id = previously_active_browser_context_id(conn);
    if let Err(error) = activate_browser_context_for_create_target(conn, &command) {
        restore_previously_active_browser_context(conn, restore_browser_context_id.as_deref());
        return Err(error);
    }
    conn.ensure_browser_context_for_implicit_target_creation();
    if conn
        .browser_context
        .as_ref()
        .is_some_and(|context| context.closing)
    {
        restore_previously_active_browser_context(conn, restore_browser_context_id.as_deref());
        return Err(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            "Browser context is closing",
        ));
    }
    let browser_context_id = conn
        .browser_context
        .as_ref()
        .expect("browser context must exist before target creation")
        .id
        .clone();

    let target_id = conn.gen_target_id();
    let default_target_id = conn.default_target_id();
    let (has_active_target, previous_active_target_id) = {
        let browser_context = conn
            .browser_context
            .as_ref()
            .expect("browser context must exist before target creation");
        (
            browser_context.active_target_identity().is_some()
                && !browser_context
                    .active_target_is_unclaimed_default_placeholder(default_target_id),
            browser_context.active_target_id_owned(),
        )
    };
    let claims_default_placeholder =
        !has_active_target && previous_active_target_id.as_deref() == Some(default_target_id);
    let auto_attach_page_owners = top_level_page_auto_attach_owner_sessions(conn);
    let auto_attach_tab_owners = top_level_tab_auto_attach_owner_sessions(conn);
    let auto_attached_page_sessions = auto_attach_page_owners
        .iter()
        .map(|owner_session_id| (owner_session_id.clone(), conn.gen_session_id()))
        .collect::<Vec<_>>();
    let auto_attached_tab_sessions = auto_attach_tab_owners
        .iter()
        .map(|owner_session_id| (owner_session_id.clone(), conn.gen_session_id()))
        .collect::<Vec<_>>();
    let creating_background_target = has_active_target && !command.activate;
    let auto_attached_background_session_id = if creating_background_target {
        auto_attached_page_sessions
            .first()
            .map(|(_, session_id)| session_id.clone())
    } else {
        None
    };
    let activating_created_target = has_active_target && command.activate;
    let activation = command.activate.then(|| {
        TargetActivationTransition::new(target_id.clone(), previous_active_target_id.clone())
    });
    let initial_empty_document_url = create_target_initial_empty_document_url(&command.url);
    {
        let bc = conn.browser_context.as_mut().unwrap();
        let new_window = matches!(destination, TargetWindow::New);
        let window_id = if new_window {
            bc.page_targets.allocate_window_id()
        } else {
            bc.page_targets.default_window_id()
        };
        if claims_default_placeholder && bc.page_targets.rekey_active(target_id.clone(), window_id)
        {
            bc.begin_active_target_initial_empty_document(initial_empty_document_url.clone());
            let target = bc
                .page_target_mut(&target_id)
                .expect("newly selected target must exist");
            target.target_crash_state.clear();
            target.set_pending_initial_navigation(
                (command.url != initial_empty_document_url).then(|| {
                    crate::conn::PendingInitialNavigation {
                        url: command.url.clone(),
                        auxiliary: None,
                    }
                }),
            );
        } else {
            match destination {
                #[cfg(feature = "molio")]
                TargetWindow::Popup(window, popup) => {
                    bc.stage_popup_background_target(
                        target_id.clone(),
                        auto_attached_background_session_id,
                        command.url.clone(),
                        Some(initial_empty_document_url.clone()),
                        None,
                        popup.session_storage_store,
                        popup.initial_empty_document_storage_key,
                        popup.pending_auxiliary_page,
                        window_id,
                        window,
                    );
                }
                TargetWindow::Current | TargetWindow::New => {
                    bc.stage_background_target_in_window(
                        target_id.clone(),
                        auto_attached_background_session_id,
                        command.url.clone(),
                        Some(initial_empty_document_url.clone()),
                        None,
                        window_id,
                    );
                }
            }
            if !creating_background_target {
                bc.set_active_target_id(target_id.clone());
            }
        }
        if new_window && creating_background_target {
            // Select the first tab without changing browser focus for a
            // background window.
            let selected = bc.page_targets.select_tab(&target_id);
            debug_assert!(selected, "new window target must be registered");
        }
        if command.url != initial_empty_document_url {
            // Chromium gives Target.createTarget(url) one initial
            // auto_toplevel history entry for url. The implementation still
            // materializes an internal about:blank document for target setup,
            // so replace that bookkeeping entry when the requested URL commits.
            bc.mark_target_initial_url_replaces_empty_document(&target_id);
        }
    }
    let tab_target_id = conn.register_top_level_page_target(&target_id);
    if command.activate {
        conn.select_browser_focus_for_target(&target_id);
    } else if !has_active_target {
        let another_window_exists = conn
            .inactive_browser_contexts
            .iter()
            .any(|context| !context.page_targets.is_empty());
        conn.browser_context.as_mut().unwrap().window_is_focused = !another_window_exists;
    }
    if !creating_background_target {
        conn.notify_target_host_activated(&target_id);
    }
    let created_target_id = target_id.clone();

    let mut attached_tab_sessions = Vec::new();
    for (owner_session_id, session_id) in &auto_attached_tab_sessions {
        let waiting_for_debugger =
            conn.auto_attach_owner_waits_for_debugger_on_start(owner_session_id.as_deref());
        let route = conn.prepare_auto_attached_tab_session_binding(
            &tab_target_id,
            session_id.clone(),
            owner_session_id.as_deref(),
        );
        let route = route.expect("created tab target must remain addressable");
        attached_tab_sessions.push(TargetAttachSessionCommit::auto_attached(
            session_id.clone(),
            owner_session_id.clone(),
            route,
            waiting_for_debugger,
        ));
    }

    let mut attached_sessions = Vec::new();
    for (index, (owner_session_id, session_id)) in auto_attached_page_sessions.iter().enumerate() {
        let waiting_for_debugger =
            conn.auto_attach_owner_waits_for_debugger_on_start(owner_session_id.as_deref());
        let route = if creating_background_target && index == 0 {
            CdpSessionRoute::PageTarget {
                browser_context_id: browser_context_id.clone(),
                target_id: target_id.clone(),
                session_key: moli_page_types::DevToolsSessionKey::Primary,
            }
        } else {
            conn.prepare_auto_attached_page_session_binding(&target_id, session_id.clone())
                .expect("newly created target must remain addressable for auto attach")
        };
        attached_sessions.push(TargetAttachSessionCommit::auto_attached(
            session_id.clone(),
            owner_session_id.clone(),
            route,
            waiting_for_debugger,
        ));
    }
    if activating_created_target {
        conn.apply_active_engine_fetch_overrides();
        conn.invalidate_resource_runtime();
    }

    // Chromium parity: Target.createTarget acks from target lifecycle, while
    // the initial document page build remains target-owned pending work. CDP
    // observation commands must only see an already-installed Page or a real
    // no-document state; they do not create the initial document themselves.
    // See content/browser/devtools/protocol/target_handler.cc:1291.
    restore_previously_active_browser_context(conn, restore_browser_context_id.as_deref());

    Ok(DevToolsCreateTargetExecution {
        result: DevToolsCreateTargetResult {
            target_id: DevToolsTargetId::from(created_target_id),
        },
        commit: TargetCreationCommit {
            page_target_id: target_id,
            tab_target_id,
            activation,
            attached_tab_sessions,
            attached_sessions,
        },
    })
}

fn create_target_initial_empty_document_url(target_url: &str) -> String {
    if url::Url::parse(target_url)
        .ok()
        .as_ref()
        .is_some_and(moli_url::is_about_blank)
    {
        target_url.to_owned()
    } else {
        "about:blank".to_owned()
    }
}

pub(super) fn top_level_page_auto_attach_owner_sessions(
    conn: &CdpConnection,
) -> Vec<Option<String>> {
    conn.auto_attach_owner_sessions_for_target_type("page")
        .into_iter()
        .filter(|owner_session_id| {
            super::browser_level_auto_attach_owner_session_allowed(
                conn,
                owner_session_id.as_deref(),
            )
        })
        .collect()
}

pub(super) fn top_level_tab_auto_attach_owner_sessions(
    conn: &CdpConnection,
) -> Vec<Option<String>> {
    conn.auto_attach_owner_sessions_for_target_type("tab")
        .into_iter()
        .filter(|owner_session_id| {
            super::browser_level_auto_attach_owner_session_allowed(
                conn,
                owner_session_id.as_deref(),
            )
        })
        .collect()
}

fn activate_browser_context_for_create_target(
    conn: &mut CdpConnection,
    command: &DevToolsCreateTargetCommand,
) -> Result<(), DevToolsError> {
    if let Some(wanted_id) = command.browser_context_id.as_ref() {
        if wanted_id.as_str() == conn.default_browser_context_id()
            && !conn.has_browser_context_id(wanted_id.as_str())
        {
            conn.insert_browser_context(conn.new_browser_context(wanted_id.as_str().to_owned()));
        }
        if conn.activate_browser_context_by_id(wanted_id.as_str()) {
            return Ok(());
        }
        return Err(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            "UnknownBrowserContextId",
        ));
    }

    let Some(reference_target_id) = command.context.target_id.as_ref() else {
        return Ok(());
    };
    let Some(route) = conn.target_session_route_for_target_id(reference_target_id.as_str()) else {
        if conn
            .target_session_route_for_child_frame_id(reference_target_id.as_str())
            .is_some()
        {
            return Err(DevToolsError::new(
                DevToolsErrorKind::InvalidArgument,
                "ReferenceContextNotTopLevel",
            ));
        }
        return Err(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            "NoSuchTarget",
        ));
    };
    let Some(browser_context_id) = route.browser_context_id() else {
        return Err(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            "NoSuchTarget",
        ));
    };
    if conn.activate_browser_context_by_id(browser_context_id) {
        Ok(())
    } else {
        Err(DevToolsError::new(
            DevToolsErrorKind::NoSuchTarget,
            "NoSuchTarget",
        ))
    }
}
