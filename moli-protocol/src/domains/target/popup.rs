use crate::conn::{
    CdpSessionRoute, CommandOwnerScope, PageTargetIdentity, PopupTargetActivationAction,
    PopupTargetNavigationKind, PopupTargetNavigationOwnerAction, PreparedTargetAttach,
    TargetAttachSessionCommit,
};
use anyhow::Result;

use super::creation::{
    push_target_created_events, top_level_page_auto_attach_owner_sessions,
    top_level_tab_auto_attach_owner_sessions,
};
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PopupTargetOpenerIdentity {
    target_id: String,
    frame_id: String,
}

impl PopupTargetOpenerIdentity {
    pub(crate) fn new(target_id: impl Into<String>, frame_id: impl Into<String>) -> Self {
        Self {
            target_id: target_id.into(),
            frame_id: frame_id.into(),
        }
    }
}

/// A renderer-accepted auxiliary browsing-context action whose destination
/// browser context, DevTools opener identity, and DOM opener access were
/// frozen before protocol emission.
///
/// Unlike a protocol Target.createTarget command, this action must not select
/// the browser context or opener from whichever session happens to drain it.
#[derive(Clone, Debug)]
pub(crate) struct PopupTargetCreation {
    browser_context_id: String,
    activation: moli_core::page::RendererPendingPopupActivation,
    opener: Option<PopupTargetOpenerIdentity>,
}

impl PopupTargetCreation {
    pub(crate) fn new(
        browser_context_id: String,
        activation: moli_core::page::RendererPendingPopupActivation,
        opener: Option<PopupTargetOpenerIdentity>,
    ) -> Self {
        Self {
            browser_context_id,
            activation,
            opener,
        }
    }
}

pub(crate) enum PreparedPopupTarget {
    Existing(String),
    New(NewPopupTarget),
}

pub(crate) struct NewPopupTarget {
    browser_context_id: String,
    target_id: String,
    tab_target_id: String,
    auto_attached_tab_sessions: Vec<(Option<String>, String, CdpSessionRoute)>,
    auto_attached_page_sessions: Vec<(Option<String>, String, CdpSessionRoute)>,
    disposition: moli_core::page::RendererPopupDisposition,
}

impl PreparedPopupTarget {
    /// A browser-side commit. Native initialization is supervised separately;
    /// it never retains this publication's projection context or completion.
    pub(crate) fn commit(
        self,
        conn: &mut CdpConnection,
        predecessor: Option<moli_core::RendererOutputCursor>,
        out: &mut Vec<BackgroundProtocolEvent>,
    ) -> Option<String> {
        let Self::New(mut prepared) = self else {
            let Self::Existing(id) = self else {
                unreachable!()
            };
            return Some(id);
        };
        let target_id = prepared.target_id.clone();
        let target = PageTargetIdentity::new(&prepared.browser_context_id, &target_id);
        let host = {
            let page = conn.page_target_mut_for_identity(&target)?;
            page.creation_output_predecessor = predecessor;
            page.host_identity()
        };
        // Routes and debugger-start policy are browser-side state. Commit
        // them before collecting Native build inputs, without awaiting agents.
        let mut attached = Vec::new();
        commit_popup_attachments(conn, &mut attached, &mut prepared)
            .expect("staged popup owns its Page and Tab routes");
        let created = popup_target_created_events(conn, &prepared.browser_context_id, &target_id)
            .expect("staged popup owns its creation snapshot");
        if prepared.disposition != moli_core::page::RendererPopupDisposition::Background
            && let Some(activation) =
                PopupTargetActivationAction::capture(conn, &prepared.browser_context_id, &target_id)
        {
            crate::conn::PendingProtocolSchedulerWork::publish_popup_activation(conn, activation);
        }
        let pending = conn.start_initial_document_page_ensure_for_target(&target);
        let page_owner = conn
            .pending_target_page_residence_identity(&target)
            .or_else(|| conn.target_page_residence_identity(&target));
        out.extend(created);
        out.extend(attached);
        let access = conn.protocol_state_access();
        let workflow_access = access.clone();
        let initialization = async move {
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(workflow_access);
            let initialized = match pending {
                Ok(Some(pending)) => match pending.wait().await {
                    Ok(completed) => match completed.install_using(&mut driver).await {
                        Ok(_) => true,
                        Err(error) => {
                            tracing::debug!(%error, "popup initialization failed during install");
                            false
                        }
                    },
                    Err(failed) => {
                        let _ = driver
                            .with_state(move |state| state.fail_popup_initial_document(failed));
                        false
                    }
                },
                Ok(None) => true,
                Err(error) => {
                    tracing::debug!(%error, "popup initialization failed to start");
                    false
                }
            };
            let _ = driver.with_state(move |state| {
                state.finish_popup_initialization(
                    target,
                    host,
                    page_owner,
                    initialized,
                    predecessor,
                )
            });
        };
        let pending = crate::conn::PendingProtocolSchedulerWork::for_popup_initialization(
            Box::pin(initialization),
            access,
        );
        conn.push_scheduler_event(crate::conn::CdpSchedulerEvent::ProtocolTaskPrepared { pending });
        Some(target_id)
    }
}

pub(crate) fn prepare_popup_target(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    creation: PopupTargetCreation,
) -> Option<PreparedPopupTarget> {
    let PopupTargetCreation {
        browser_context_id,
        activation,
        opener,
    } = creation;
    let moli_core::page::RendererPopupActivationParts {
        source,
        disposition,
        navigation_requested,
        navigation_generation,
        navigation_initiator,
        same_origin_with_target,
        popup_id,
        browsing_context_name,
        auxiliary_window,
        document_response,
        initial_document_environment,
        pending_auxiliary_page,
        url,
        blob_resource,
        target_name,
        session_storage_store,
        initial_empty_document_storage_key,
    } = activation.into_parts();
    // An auxiliary target created by renderer code is a document navigation,
    // even when its initial document is later materialized by the Browser.
    if url::Url::parse(&url).is_ok_and(|url| url.scheme() == "file")
        && (conn.local_file_policy().blocks_host_file_access()
            || !navigation_initiator
                .as_ref()
                .is_some_and(|source| source.allows_local_file_navigation()))
    {
        return None;
    }
    let exposes_opener = matches!(
        source,
        moli_core::page::RendererPopupActivationSource::Window {
            exposes_opener: true,
            ..
        }
    );
    let navigation_cancelled = navigation_generation.is_some_and(|generation| {
        auxiliary_window
            .as_ref()
            .is_none_or(|window| !window.accepts_pending_navigation(generation))
    });
    let navigation_requested = navigation_requested && !navigation_cancelled;
    let initial_document_url = pending_auxiliary_page
        .as_ref()
        .map(|page| page.initial_document_url().as_str().to_owned())
        .unwrap_or_else(|| "about:blank".to_owned());
    // The Window already exists in script. Adopt that exact initial Page,
    // while discarding the request revoked before its browser target existed.
    let (url, document_response, blob_resource) = if navigation_cancelled {
        (initial_document_url.clone(), None, None)
    } else {
        (url, document_response, blob_resource)
    };
    let Some(browser_context) = conn
        .browser_context_by_id(&browser_context_id)
        .filter(|context| !context.closing)
    else {
        tracing::debug!(
            browser_context_id,
            ?popup_id,
            ?target_name,
            "dropping accepted popup action after its browser context started closing or was removed"
        );
        return None;
    };

    // The renderer has already chosen a browsing context. Its name may have
    // changed before this accepted action is consumed, so only actions that
    // lack a concrete identity may perform name resolution here.
    let popup_id = auxiliary_window
        .as_ref()
        .map(|window| window.id())
        .or(popup_id);
    let existing_target_id = match (browsing_context_name.as_ref(), popup_id) {
        (Some(name), _) => browser_context.target_id_for_browsing_context_name(name),
        (None, Some(popup_id)) => browser_context.target_id_for_popup_id(popup_id),
        (None, None) if exposes_opener => browser_context.target_id_for_window_name(&target_name),
        (None, None) => None,
    }
    .map(str::to_owned);
    if let Some(existing_target_id) = existing_target_id {
        if !navigation_requested {
            // Resolving an existing named Window without a URL does not make
            // another foreground-selection request (also verified on Chrome).
            return Some(PreparedPopupTarget::Existing(existing_target_id));
        }
        // Compare the current Document before publishing the requested URL.
        // A same-origin caller navigating a named Window to its current URL
        // replaces the entry; a cross-origin caller must not learn that URL
        // through a change in history.length (Chromium crbug.com/1208614).
        let replace_current = browser_context
            .page_target(&existing_target_id)
            .zip(navigation_initiator.as_ref())
            .is_some_and(|(target, initiator)| {
                target
                    .loaded_page()
                    .is_some_and(|page| page.final_url().as_str() == url)
                    && same_origin_with_target.unwrap_or_else(|| {
                        moli_url::WebOrigin::from_serialized(
                            target.document.security.security_origin(),
                        )
                        .same_origin(&initiator.origin())
                    })
            });
        let target = browser_context.page_target(&existing_target_id)?;
        let has_loaded_page = target.has_loaded_page();
        let activation = (disposition != moli_core::page::RendererPopupDisposition::Background)
            .then(|| {
                PopupTargetActivationAction::capture(conn, &browser_context_id, &existing_target_id)
            })
            .flatten();

        if !has_loaded_page {
            let target = conn
                .browser_context_by_id_mut(&browser_context_id)?
                .page_target_mut(&existing_target_id)?;
            target.set_pending_initial_navigation(Some(crate::conn::PendingInitialNavigation {
                url,
                auxiliary: Some(crate::conn::InitialAuxiliaryNavigation {
                    response: document_response,
                    environment: initial_document_environment,
                    initiator: navigation_initiator,
                    blob_resource,
                }),
            }));
            emit_target_info_changed_for_target_background_event(
                conn,
                out,
                &browser_context_id,
                &existing_target_id,
            );
        } else if let Some(action) = PopupTargetNavigationOwnerAction::capture(
            conn,
            &browser_context_id,
            &existing_target_id,
            Some(url),
            PopupTargetNavigationKind::NamedTargetReuse { replace_current },
        ) {
            conn.publish_popup_target_navigation_owner_action(
                action
                    .with_document_response(document_response)
                    .with_initial_document_environment(initial_document_environment)
                    .with_navigation_initiator(navigation_initiator)
                    .with_blob_resource(blob_resource),
            );
        }
        if let Some(activation) = activation {
            crate::conn::PendingProtocolSchedulerWork::publish_popup_activation(conn, activation);
        }
        return Some(PreparedPopupTarget::Existing(existing_target_id));
    }

    if browsing_context_name.is_some() && auxiliary_window.is_none() {
        // An ordinary related Page was selected, then retired before projection.
        // It must never be recreated as a new auxiliary target.
        return None;
    }

    // The renderer has already accepted an auxiliary-context action. Even when
    // noopener blocks script access, Chromium preserves the creator target and
    // frame as DevTools attribution for the new popup Page target.
    let opener = opener.filter(|opener| {
        conn.browser_context_by_id(&browser_context_id)
            .and_then(|browser_context| browser_context.devtools_target_info(&opener.target_id))
            .is_some()
    });
    let can_access_opener = exposes_opener && opener.is_some();
    let popup_creator = if can_access_opener || pending_auxiliary_page.is_some() {
        opener.as_ref().and_then(|opener| {
            conn.browser_context_by_id(&browser_context_id)
                .and_then(|browser_context| {
                    browser_context.initial_empty_document_creator_for_target(&opener.target_id)
                })
        })
    } else {
        None
    };
    let target_id = conn.gen_target_id();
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
    let auto_attached_background_session_id = auto_attached_page_sessions
        .first()
        .map(|(_, session_id)| session_id.clone());
    let requested_url = url.clone();
    let needs_initial_navigation = requested_url != initial_document_url;

    {
        let browser_context = conn.browser_context_by_id_mut(&browser_context_id)?;
        if let Some(page) = pending_auxiliary_page.as_ref() {
            assert_eq!(
                Some(page.popup_id()),
                popup_id,
                "popup adoption must preserve its accepted identity"
            );
        }
        let initial_empty = pending_auxiliary_page.is_some() && exposes_opener;
        let window_id = if disposition == moli_core::page::RendererPopupDisposition::NewWindow {
            browser_context.page_targets.allocate_window_id()
        } else {
            opener
                .as_ref()
                .and_then(|opener| browser_context.page_target(&opener.target_id))
                .map(|target| target.window_id)
                .unwrap_or_else(|| browser_context.page_targets.default_window_id())
        };
        let name = browsing_context_name.unwrap_or_else(|| {
            let name = moli_core::page::RendererBrowsingContextName::default();
            name.set(
                BrowserContext::reusable_window_open_target_name(&target_name).unwrap_or_default(),
            );
            name
        });
        let window_identity =
            moli_core::page::RendererPageWindowIdentity::new(name, auxiliary_window);
        browser_context.stage_popup_background_target(
            target_id.clone(),
            auto_attached_background_session_id.clone(),
            url,
            Some(initial_document_url.clone()),
            popup_creator,
            session_storage_store,
            initial_empty_document_storage_key,
            pending_auxiliary_page,
            window_id,
            window_identity,
        );
        let history = &mut browser_context
            .page_target_mut(&target_id)
            .expect("staged popup target")
            .navigation_history;
        history.mark_auxiliary_document_entry(initial_empty);
        if needs_initial_navigation {
            history.mark_replace_initial_empty_document("link");
        }
        if let Some(opener) = opener {
            browser_context.remember_target_opener(
                &target_id,
                opener.target_id,
                opener.frame_id,
                can_access_opener,
            );
        }
        browser_context.remember_target_popup_id(popup_id, &target_id);
        browser_context
            .page_target_mut(&target_id)?
            .set_pending_initial_navigation(needs_initial_navigation.then_some(
                crate::conn::PendingInitialNavigation {
                    url: requested_url,
                    auxiliary: Some(crate::conn::InitialAuxiliaryNavigation {
                        response: document_response,
                        environment: initial_document_environment,
                        initiator: navigation_initiator,
                        blob_resource,
                    }),
                },
            ));
    }

    let tab_target_id = conn.register_top_level_page_target(&target_id);
    let auto_attached_tab_sessions = auto_attached_tab_sessions
        .into_iter()
        .map(|(owner_session_id, session_id)| {
            let route = conn.prepare_auto_attached_tab_session_binding(
                &tab_target_id,
                session_id.clone(),
                owner_session_id.as_deref(),
            );
            let route = route.expect("created popup tab target must remain addressable");
            (owner_session_id, session_id, route)
        })
        .collect::<Vec<_>>();
    let auto_attached_page_sessions = auto_attached_page_sessions
        .into_iter()
        .enumerate()
        .map(|(index, (owner_session_id, session_id))| {
            let route = if index == 0 && auto_attached_background_session_id.is_some() {
                CdpSessionRoute::PageTarget {
                    browser_context_id: browser_context_id.clone(),
                    target_id: target_id.clone(),
                    session_key: moli_page_types::DevToolsSessionKey::Primary,
                }
            } else {
                conn.prepare_auto_attached_page_session_binding_in_browser_context(
                    &browser_context_id,
                    &target_id,
                    session_id.clone(),
                )
                .expect("newly created popup target must remain addressable")
            };
            (owner_session_id, session_id, route)
        })
        .collect::<Vec<_>>();

    Some(PreparedPopupTarget::New(NewPopupTarget {
        browser_context_id,
        target_id,
        tab_target_id,
        auto_attached_tab_sessions,
        auto_attached_page_sessions,
        disposition,
    }))
}

pub(crate) fn popup_target_created_events(
    conn: &mut CdpConnection,
    browser_context_id: &str,
    target_id: &str,
) -> Option<Vec<BackgroundProtocolEvent>> {
    conn.browser_context_by_id(browser_context_id)?
        .devtools_target_info(target_id)?;
    let mut out = Vec::new();
    push_target_created_events(conn, &mut out, target_id);
    Some(out)
}

fn commit_popup_attachments(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    prepared: &mut NewPopupTarget,
) -> Option<()> {
    let target_info = conn
        .browser_context_by_id(&prepared.browser_context_id)?
        .devtools_target_info(&prepared.target_id)?;
    let tab_info = conn.tab_target_info(&prepared.tab_target_id)?;
    push_committed_auto_attached_session_events(
        conn,
        out,
        &std::mem::take(&mut prepared.auto_attached_tab_sessions),
        &prepared.tab_target_id,
        tab_info,
    );
    push_committed_auto_attached_session_events(
        conn,
        out,
        &std::mem::take(&mut prepared.auto_attached_page_sessions),
        &prepared.target_id,
        target_info,
    );
    Some(())
}

fn push_committed_auto_attached_session_events(
    conn: &mut CdpConnection,
    out: &mut impl events::CdpTargetAutomationEventSink,
    sessions: &[(Option<String>, String, CdpSessionRoute)],
    target_id: &str,
    target_info: DevToolsTargetInfo,
) {
    let sessions = sessions
        .iter()
        .map(|(owner_session_id, session_id, route)| {
            TargetAttachSessionCommit::auto_attached(
                session_id.clone(),
                owner_session_id.clone(),
                route.clone(),
                conn.auto_attach_owner_waits_for_debugger_on_start(owner_session_id.as_deref()),
            )
        })
        .collect::<Vec<_>>();
    let event_plan = conn.commit_prepared_attach_event_plan(PreparedTargetAttach::new(
        target_id,
        target_info,
        sessions,
    ));
    for event in event_plan {
        out.push_target_background_event(event);
    }
}

pub(crate) fn prepare_initial_target_url_navigation(
    conn: &mut CdpConnection,
    target_id: &str,
) -> Option<PreparedPopupNavigation> {
    if conn.target_has_waiting_for_debugger_session(target_id) {
        return None;
    }
    let route = conn.target_session_route_for_target_id(target_id)?;
    let browser_context_id = route.browser_context_id()?.to_owned();
    let browser_context = conn.browser_context_by_id(&browser_context_id)?;
    if !browser_context.target_needs_initial_document_navigation(target_id) {
        return None;
    }
    let action = PopupTargetNavigationOwnerAction::capture(
        conn,
        &browser_context_id,
        target_id,
        None,
        PopupTargetNavigationKind::InitialDocument,
    )?;
    PreparedPopupNavigation::prepare(conn, action)
}

pub(crate) fn schedule_initial_document_target_url_navigation_after_debugger_resume(
    conn: &mut CdpConnection,
    session_id: Option<&str>,
    response_flush: &crate::conn::CommandResponseFlushContext,
) -> bool {
    let Some((_, Some(target_id))) = conn.target_owner_identity_for_session(session_id) else {
        return false;
    };
    schedule_initial_document_target_url_navigation_after_debugger_barrier_release_for_target(
        conn,
        &target_id,
        response_flush,
    )
}

pub(crate) fn schedule_initial_document_target_url_navigation_after_debugger_barrier_release_for_target(
    conn: &mut CdpConnection,
    target_id: &str,
    response_flush: &crate::conn::CommandResponseFlushContext,
) -> bool {
    if conn.target_has_waiting_for_debugger_session(target_id) {
        return false;
    }
    let Some(route) = conn.target_session_route_for_target_id(target_id) else {
        return false;
    };
    if !matches!(&route, crate::conn::CdpSessionRoute::PageTarget { .. }) {
        return false;
    }
    let Some(browser_context_id) = route.browser_context_id().map(str::to_owned) else {
        return false;
    };
    let Some(browser_context) = conn.browser_context_by_id(&browser_context_id) else {
        return false;
    };
    if !browser_context.target_needs_initial_document_navigation(target_id) {
        return false;
    }
    let Some(action) = PopupTargetNavigationOwnerAction::capture(
        conn,
        &browser_context_id,
        target_id,
        None,
        PopupTargetNavigationKind::InitialDocumentAfterDebuggerResume,
    ) else {
        return false;
    };
    conn.publish_popup_target_navigation_after_command_output(action, response_flush.clone());
    true
}

fn popup_target_has_loaded_page(
    conn: &CdpConnection,
    browser_context_id: &str,
    target_id: &str,
) -> bool {
    let Some(browser_context) = conn.browser_context_by_id(browser_context_id) else {
        return false;
    };
    if browser_context.is_active_target(target_id) {
        return browser_context.has_loaded_page();
    }
    browser_context
        .background_target(target_id)
        .is_some_and(|target| target.has_loaded_page())
}

pub(crate) struct PreparedPopupNavigation {
    navigation: crate::domains::page::PreparedRendererNavigation,
    completion: Option<(CommandOwnerScope, crate::conn::PageTargetHostIdentity)>,
}

impl PreparedPopupNavigation {
    pub(crate) fn prepare(
        conn: &mut CdpConnection,
        action: PopupTargetNavigationOwnerAction,
    ) -> Option<Self> {
        let (
            owner_scope,
            browser_context_id,
            target_id,
            url,
            kind,
            document_response,
            initial_document_environment,
            navigation_initiator,
            blob_resource,
        ) = action.into_parts(conn)?;
        if !popup_target_has_loaded_page(conn, &browser_context_id, &target_id) {
            tracing::debug!(
                browser_context_id,
                target_id,
                ?url,
                ?kind,
                "dropping popup navigation after its exact target owner retired"
            );
            return None;
        }

        match kind {
            PopupTargetNavigationKind::InitialDocument
            | PopupTargetNavigationKind::InitialDocumentAfterDebuggerResume => {
                // Revalidate the barrier when the queued owner action actually
                // runs. Another inspector session can attach after this action is
                // scheduled; that new session must be able to pause the initial
                // document before any target-URL request starts.
                if conn.target_has_waiting_for_debugger_session(&target_id)
                    || !conn.browser_context_by_id(&browser_context_id).is_some_and(
                        |browser_context| {
                            browser_context.target_needs_initial_document_navigation(&target_id)
                        },
                    )
                {
                    return None;
                }
            }
            PopupTargetNavigationKind::NamedTargetReuse { .. }
            | PopupTargetNavigationKind::WindowReference(_) => {}
        }
        let staged = url.is_none();
        let (
            url,
            document_response,
            initial_document_environment,
            navigation_initiator,
            blob_resource,
        ) = match url {
            Some(url) => (
                url,
                document_response,
                initial_document_environment,
                navigation_initiator,
                blob_resource,
            ),
            None => {
                let pending = conn
                    .target_host_for_owner(&owner_scope)?
                    .pending_initial_navigation()
                    .cloned()?;
                let (response, environment, initiator, blob_resource) = pending
                    .auxiliary
                    .map(|auxiliary| {
                        (
                            auxiliary.response,
                            auxiliary.environment,
                            auxiliary.initiator,
                            auxiliary.blob_resource,
                        )
                    })
                    .unwrap_or_default();
                (pending.url, response, environment, initiator, blob_resource)
            }
        };
        let auxiliary_navigation = match kind {
            PopupTargetNavigationKind::WindowReference(kind) => Some(kind),
            PopupTargetNavigationKind::NamedTargetReuse { replace_current } => {
                Some(if replace_current {
                    moli_core::page::RendererAuxiliaryNavigationKind::Replace
                } else {
                    moli_core::page::RendererAuxiliaryNavigationKind::Assign
                })
            }
            _ => None,
        };
        let request_kind = if matches!(
            kind,
            PopupTargetNavigationKind::WindowReference(
                moli_core::page::RendererAuxiliaryNavigationKind::Reload
            )
        ) {
            moli_fetch::BrowserNavigationRequestKind::Reload
        } else {
            moli_fetch::BrowserNavigationRequestKind::Navigate
        };
        let completion = matches!(
            kind,
            PopupTargetNavigationKind::InitialDocument
                | PopupTargetNavigationKind::InitialDocumentAfterDebuggerResume
        )
        .then(|| {
            conn.page_target_host_identity_for_owner(&owner_scope)
                .map(|host| (owner_scope.clone(), host))
        })
        .flatten();
        let mut navigation = crate::domains::page::prepare_renderer_navigation_request(
            conn,
            owner_scope.clone(),
            &url,
            "GET",
            None,
            &[],
            request_kind,
            None,
            None,
            auxiliary_navigation,
            document_response,
            initial_document_environment,
            navigation_initiator,
            blob_resource,
        );
        if staged {
            navigation
                .extend_prefix_events(conn.clear_staged_initial_navigation_for_owner(&owner_scope));
        }
        Some(Self {
            navigation,
            completion,
        })
    }

    pub(crate) async fn run(
        self,
        driver: &mut crate::conn::ProtocolWorkflowDriver,
        context: &mut crate::conn::CommandWorkflowContext,
    ) -> Result<()> {
        self.navigation.run(driver, context).await?;
        if let Some((owner, host)) = self.completion {
            let events =
                driver.with_state(move |state| state.finish_popup_navigation(owner, host))?;
            context.context_mut().protocol_events_mut().extend(events);
        }
        Ok(())
    }
}

pub(crate) fn prepare_popup_target_activation(
    conn: &mut CdpConnection,
    action: &PopupTargetActivationAction,
) -> Result<Option<super::activation::PreparedTargetActivation>, crate::automation::DevToolsError> {
    // A renderer action from an inactive BrowserContext must not steal the
    // frontend's selected context. Explicit Target.activateTarget is separate.
    if !action.is_current(conn)
        || conn
            .browser_context
            .as_ref()
            .is_none_or(|context| context.id != action.browser_context_id())
    {
        return Ok(None);
    }
    super::activation::prepare_target_activation_for_target(conn, action.target_id())
}

pub(crate) fn emit_target_info_changed_for_owner_background_event(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
) {
    out.extend(conn.target_info_changed_event_plan_for_owner(owner));
}

fn emit_target_info_changed_for_target_background_event(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    browser_context_id: &str,
    target_id: &str,
) {
    out.extend(
        conn.target_info_changed_event_plan_for_observable_target(browser_context_id, target_id),
    );
}

#[cfg(test)]
mod initialization_tests {
    use super::*;
    use crate::conn::{BrowserContext, CommandOwnerScope, ProtocolStateOwner};
    use futures_util::FutureExt as _;

    #[tokio::test]
    async fn queued_initial_navigation_takes_latest_input_for_its_host() {
        let mut ctx = crate::testing::TestContext::new();
        let owner = ctx.with_fixture(|conn| {
            let mut browser = BrowserContext::new("BID-initial-navigation".into());
            browser.stage_foreground_target(
                "TID-initial-navigation".into(),
                Some("SID-initial-navigation".into()),
                "data:text/html,first".into(),
                Some("about:blank".into()),
            );
            conn.install_browser_context_fixture_for_test(browser);
            CommandOwnerScope::for_route(
                conn.target_session_route_for_target_id("TID-initial-navigation")
                    .unwrap(),
            )
        });
        let pending = ctx.with_fixture(|conn| {
            conn.start_initial_document_page_ensure_for_owner(&owner)
                .unwrap()
                .unwrap()
        });
        let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        let complete = ctx.drive_owned_wait(pending.wait()).await.unwrap();
        ctx.drive_owned_wait(complete.install_using(&mut installer))
            .await
            .unwrap();

        let expected_url = "data:text/html,latest";
        let prepared = ctx.with_fixture(|conn| {
            let action = PopupTargetNavigationOwnerAction::capture(
                conn,
                "BID-initial-navigation",
                "TID-initial-navigation",
                None,
                PopupTargetNavigationKind::InitialDocumentAfterDebuggerResume,
            )
            .unwrap();
            let target = conn
                .browser_context
                .as_mut()
                .unwrap()
                .page_target_mut("TID-initial-navigation")
                .unwrap();
            let mut pending = target.pending_initial_navigation().unwrap().clone();
            pending.url = expected_url.to_owned();
            target.set_pending_initial_navigation(Some(pending));
            PreparedPopupNavigation::prepare(conn, action).unwrap()
        });
        let mut command = crate::conn::CommandDispatchContext::default();
        ctx.run_fixture_projection(&mut command, move |driver, context| {
            Box::pin(prepared.run(driver, context))
        })
        .await
        .unwrap();
        assert_eq!(
            ctx.evaluate_fixture_page_expression(
                Some("SID-initial-navigation"),
                "location.href",
                false,
            )
            .await
            .unwrap(),
            serde_json::json!({ "type": "string", "value": expected_url }),
        );
    }

    #[tokio::test]
    async fn creation_finishes_while_initialization_is_held_and_close_revokes_the_waiter() {
        for close_before_ready in [false, true] {
            let mut conn = CdpConnection::new();
            let mut browser = BrowserContext::new("BID-held-popup".into());
            browser.set_active_target_id("TID-opener");
            browser.stage_background_target(
                "TID-held-popup".into(),
                None,
                "about:blank".into(),
                Some("about:blank".into()),
                None,
            );
            conn.browser_context = Some(browser);
            let tab_target_id = conn.register_top_level_page_target("TID-held-popup");
            let route = conn
                .target_session_route_for_target_id("TID-held-popup")
                .unwrap();
            let owner = CommandOwnerScope::for_route(route);
            // A real initial-build join receipt is the deterministic adoption
            // barrier. No renderer task or timer can make it ready by chance.
            conn.runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap()
                .start_initial_document_page_build();
            let state = ProtocolStateOwner::new(conn);
            let target_owner = owner.clone();
            let (target, events, pending) = state
                .with_state(move |state| {
                    state.fixture(|conn| {
                        let mut events = Vec::new();
                        let target = PreparedPopupTarget::New(NewPopupTarget {
                            browser_context_id: "BID-held-popup".into(),
                            target_id: "TID-held-popup".into(),
                            tab_target_id,
                            auto_attached_tab_sessions: Vec::new(),
                            auto_attached_page_sessions: Vec::new(),
                            disposition: moli_core::page::RendererPopupDisposition::Background,
                        })
                        .commit(conn, None, &mut events);
                        let mut tasks = conn.take_scheduler_events().into_iter().filter_map(
                            |event| match event {
                                crate::conn::CdpSchedulerEvent::ProtocolTaskPrepared {
                                    pending,
                                } => Some(pending),
                                _ => None,
                            },
                        );
                        let pending = tasks.next().expect("one supervised initialization");
                        assert!(tasks.next().is_none());
                        (target, events, pending)
                    })
                })
                .unwrap();
            assert_eq!(target.as_deref(), Some("TID-held-popup"));
            assert!(events.into_iter().any(|event| matches!(event.into_parts().1,
                Some(crate::automation::AutomationEvent::TargetCreated(event)) if event.target_id.as_str() == "TID-held-popup")));
            assert!(
                pending.clone().wait().now_or_never().is_none(),
                "creation does not await adoption"
            );
            let terminate = state
                .with_state(move |state| {
                    state.fixture(|conn| {
                        conn.browser_context_by_id_mut("BID-held-popup")
                            .unwrap()
                            .remember_target_window_name("held-window", "TID-held-popup");
                        let page = moli_core::PageId::new_for_testing(131);
                        let document = moli_core::page::RendererDocumentLifecycleIdentity {
                            frame: moli_core::page::RendererFrameToken { page_id: page },
                            document: moli_core::page::RendererDocumentToken::new_for_testing(
                                page, 1,
                            ),
                            epoch: moli_core::page::RendererLifecycleEpoch(1),
                        };
                        let activation = moli_core::page::RendererPendingPopupActivation::window(
                            document,
                            moli_core::page::RendererWindowDocumentSource::RootFrame,
                            true,
                            None,
                            "https://example.test/latest".into(),
                            "held-window".into(),
                            moli_core::page::RendererPopupDisposition::Background,
                        );
                        assert!(matches!(
                            prepare_popup_target(
                                conn,
                                &mut Vec::new(),
                                PopupTargetCreation::new("BID-held-popup".into(), activation, None)
                            ),
                            Some(PreparedPopupTarget::Existing(_))
                        ));
                        assert_eq!(
                            conn.browser_context_by_id("BID-held-popup")
                                .unwrap()
                                .page_target("TID-held-popup")
                                .unwrap()
                                .pending_initial_navigation()
                                .unwrap()
                                .url,
                            "https://example.test/latest"
                        );
                        if close_before_ready {
                            let action =
                                crate::domains::page::PageTargetTerminationOwnerAction::new(
                                    conn,
                                    target_owner,
                                    "TID-held-popup".into(),
                                );
                            crate::domains::page::TargetTermination::prepare(conn, action)
                        } else {
                            conn.runtime_session_owner_slot_mut_for_owner(&target_owner)
                                .unwrap()
                                .fail_initial_document_page_build(
                                    "injected adoption failure".into(),
                                );
                            None
                        }
                    })
                })
                .unwrap();
            let completed = pending.wait().await;
            state
                .with_state(move |state| state.complete_owned_protocol_scheduler_work(completed))
                .unwrap();
            if let Some(terminate) = terminate {
                let completed = terminate
                    .run(&mut crate::conn::ProtocolWorkflowDriver::new(
                        state.handle(),
                    ))
                    .await;
                state
                    .with_state(move |state| state.fixture(|conn| completed.finish(conn)))
                    .unwrap();
            }
            state
                .with_state(|state| {
                    state.fixture(|conn| {
                        assert!(
                            conn.browser_context_by_id("BID-held-popup")
                                .unwrap()
                                .page_target("TID-held-popup")
                                .is_none(),
                            "a failed or closed initialization never resurrects the target"
                        );
                    })
                })
                .unwrap();
        }
    }
}
