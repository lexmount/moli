use super::*;
use crate::conn::{
    CommandWorkflowContext, PreparedRuntimePageQuery, ProtocolWorkflowDriver, ProtocolWorkflowState,
};
use futures_util::TryFutureExt as _;

/// Ordinary Runtime business flow. State access stays finite, and each Native
/// query retains its own Page authority while this local workflow can await.
pub(in crate::domains::runtime) struct RuntimeWorkflow {
    pub(in crate::domains::runtime) driver: ProtocolWorkflowDriver,
    pub(in crate::domains::runtime) context: CommandWorkflowContext,
    command_id: u64,
    operation_group: Option<String>,
    pub(in crate::domains::runtime) scope: Option<crate::conn::RuntimePageScope>,
    inventory_scope: Option<crate::conn::RuntimePageScope>,
}

pub(in crate::domains::runtime) fn workflow_error(error: impl std::fmt::Display) -> DevToolsError {
    DevToolsError::new(DevToolsErrorKind::Internal, format!("{error:#}"))
}

enum RuntimeReferenceInput {
    Frontend,
    Native,
}

impl RuntimeWorkflow {
    pub(in crate::domains::runtime) fn capture_scope(
        conn: &CdpConnection,
        command: &AutomationCommand,
    ) -> Result<Option<crate::conn::RuntimePageScope>, DevToolsError> {
        if matches!(command, AutomationCommand::TerminateExecution(_)) {
            return Ok(None);
        }
        let Some(target) = command.context().target_id.as_ref() else {
            return Ok(None);
        };
        let route = conn
            .target_session_route_for_target_id(target.as_str())
            .or_else(|| conn.target_session_route_for_child_frame_id(target.as_str()));
        match route {
            Some(route @ CdpSessionRoute::PageTarget { .. }) => {
                crate::conn::RuntimePageScope::capture(conn, &CommandOwnerScope::for_route(route))
                    .map(Some)
                    .map_err(workflow_error)
            }
            _ => Ok(None),
        }
    }

    pub(in crate::domains::runtime) fn pin_inventory_scope(&mut self) {
        if self.scope.is_none() {
            self.scope = self.inventory_scope.clone();
        }
    }

    fn state_raw<T: 'static>(
        &mut self,
        operation: impl for<'state> FnOnce(ProtocolWorkflowState<'state>) -> T,
    ) -> Result<T> {
        let scope = self.scope.as_ref();
        self.context.with_state(&mut self.driver, |state, _| {
            state.with_runtime_scope(scope, operation)
        })?
    }

    pub(in crate::domains::runtime) async fn dom(
        &mut self,
        mut command: AutomationCommand,
    ) -> Result<AutomationResult, DevToolsError> {
        let context = command.context();
        let target_id = context.target_id.clone();
        let owner = self
            .state(|state| state.runtime_dom_query_owner(context))?
            .ok_or_else(|| {
                DevToolsError::new(DevToolsErrorKind::NoSuchTarget, MissingRuntimeTarget)
            })?;
        if let AutomationCommand::ResolveNode(resolve) = &mut command
            && resolve.execution_context_id.is_none()
            && let Some(target_id) = target_id
        {
            let id = target_id.as_str().to_owned();
            if self
                .state(move |state| state.runtime_target_route(&id, false))?
                .is_none()
            {
                let lookup_owner = owner.clone();
                let frame_id = target_id.into_string();
                resolve.execution_context_id = Some(
                    self.query(move |state| {
                        state.prepare_runtime_child_context_query(&lookup_owner, frame_id)
                    })
                    .await?
                    .ok_or_else(|| {
                        DevToolsError::new(DevToolsErrorKind::Internal, MissingFrameRuntimeContext)
                    })?,
                );
            }
        }
        let pending =
            self.state(move |state| state.prepare_runtime_dom_query(owner, command))??;
        pending
            .run(
                &mut self.driver,
                self.context.context_mut().renderer_output_predecessor_mut(),
            )
            .await
    }
    pub(in crate::domains::runtime) async fn execute(
        &mut self,
        command: AutomationCommand,
    ) -> Result<AutomationResult, DevToolsError> {
        self.execute_with_references(command, RuntimeReferenceInput::Frontend)
            .await
    }

    pub(in crate::domains::runtime) async fn execute_native_references(
        &mut self,
        command: AutomationCommand,
    ) -> Result<AutomationResult, DevToolsError> {
        self.execute_with_references(command, RuntimeReferenceInput::Native)
            .await
    }

    async fn execute_with_references(
        &mut self,
        command: AutomationCommand,
        references: RuntimeReferenceInput,
    ) -> Result<AutomationResult, DevToolsError> {
        let (mut command, script_bindings) = match command {
            AutomationCommand::CallFunctionWithNativeBindings(call, bindings) => {
                (AutomationCommand::CallFunction(call), Some(bindings))
            }
            command => (command, None),
        };
        match command {
            AutomationCommand::GetRealms(command) => {
                return execute_devtools_get_realms_command_using(self, command).await;
            }
            AutomationCommand::ReleaseObjects(command) => {
                return execute_devtools_release_objects_command_using(self, command).await;
            }
            AutomationCommand::LocateNodes(command) => {
                return Box::pin(execute_devtools_locate_nodes_command_using(self, command)).await;
            }
            AutomationCommand::GetOrCreateNodeReference(command) => {
                return self.get_or_create_node_reference(command).await;
            }
            _ => {}
        }
        let is_bidi = matches!(&command, AutomationCommand::EvaluateScript(call) if call.context.protocol == FrontendProtocol::WebDriverBidi)
            || matches!(&command, AutomationCommand::CallFunction(call) if call.context.protocol == FrontendProtocol::WebDriverBidi);
        let result_kind = devtools_runtime_command_result_kind(&command);
        let ownership = devtools_runtime_result_ownership(&command);
        let options = devtools_runtime_serialization_options(&command);
        let target = devtools_runtime_target_using(self, &command).await?;
        let execution = if result_kind == DevToolsRuntimeCommandResultKind::Script {
            devtools_runtime_realm_for_target_using(self, &target).await
        } else {
            None
        };
        let realm = execution.as_ref().and_then(|event| event.realm_id.as_ref());
        let owner = CommandOwnerScope::for_route(target.route.clone());
        if matches!(references, RuntimeReferenceInput::Frontend) {
            self.state(|state| state.validate_runtime_node_references(&owner, &command))??;
        }
        let lease = if is_bidi && target.window_context_id.is_some() {
            Some(self.state(|state| state.allocate_runtime_object_group_for_owner(&owner))??)
        } else {
            None
        };
        let previous_group = std::mem::replace(
            &mut self.operation_group,
            lease.as_ref().map(|lease| lease.name().to_owned()),
        );
        let result = async {
            let remapped_nodes = if let AutomationCommand::CallFunction(call) = &mut command
                && call.context.protocol == FrontendProtocol::WebDriverBidi
            {
                remap_bidi_node_shared_references_for_target_using(self, &target, call, realm)
                    .await?
            } else {
                None
            };
            if matches!(references, RuntimeReferenceInput::Frontend) {
                self.state(|state| {
                    state.resolve_runtime_automation_handles(&owner, &mut command, realm)
                })??;
            }
            let response = self
                .native_with_script_bindings(
                    target.clone(),
                    command,
                    script_bindings,
                    execution.as_ref(),
                )
                .await;
            if let Some(lease) = remapped_nodes {
                // Cleanup follows the original Page even if the script navigated;
                // checking the current scope would reject its accepted result.
                self.context
                    .with_state(&mut self.driver, move |state, _| {
                        state.release_runtime_object_group(lease)
                    })
                    .map_err(workflow_error)?;
            }
            let response = response?;
            if result_kind == DevToolsRuntimeCommandResultKind::Empty {
                return devtools_empty_result_from_response(response.into_value());
            }
            let mut result = devtools_script_result_from_response(
                response.into_value(),
                ownership,
                realm.cloned(),
            )?;
            // An accepted public-script result still belongs to its original
            // command after navigation. Do not materialize or register its handles
            // against a replacement Document.
            if let Some(scope) = self.scope.clone() {
                let current = self
                    .context
                    .with_state(&mut self.driver, move |state, _| {
                        state.runtime_scope_accepts_work(&scope)
                    })
                    .map_err(workflow_error)?;
                if !current {
                    return Ok(result);
                }
            }
            materialize_devtools_script_deep_serialized_root_value_using(
                self,
                &mut result,
                options.as_ref(),
                &target,
            )
            .await;
            if is_bidi && let Some(value) = devtools_script_result_remote_value_mut(&mut result) {
                self.state(|state| state.export_runtime_script_nodes(&owner, value))?;
            }
            if devtools_script_result_remote_value(&result)
                .is_some_and(|value| value.node_value.is_none())
            {
                materialize_devtools_script_node_remote_value_using(
                    self,
                    &mut result,
                    options.as_ref(),
                    &target,
                    realm,
                )
                .await;
            }
            materialize_devtools_script_window_remote_value(&mut result, &target);
            if is_bidi && matches!(references, RuntimeReferenceInput::Frontend) {
                self.register_result(&owner, &mut result, realm)?;
            }
            Ok(result)
        }
        .await;
        self.operation_group = previous_group;
        if let Some(lease) = lease {
            self.context
                .with_state(&mut self.driver, move |state, _| {
                    state.finish_runtime_object_group(lease)
                })
                .map_err(workflow_error)?;
        }
        result
    }

    pub(in crate::domains::runtime) async fn native(
        &mut self,
        target: DevToolsRuntimeTarget,
        command: AutomationCommand,
    ) -> Result<moli_inspector_json::InspectorJson, DevToolsError> {
        self.native_with_script_bindings(target, command, None, None)
            .await
    }

    async fn native_with_script_bindings(
        &mut self,
        target: DevToolsRuntimeTarget,
        command: AutomationCommand,
        mut script_bindings: Option<RendererWebDriverScriptBindings>,
        execution: Option<&RuntimeExecutionContextEvent>,
    ) -> Result<moli_inspector_json::InspectorJson, DevToolsError> {
        let owner = CommandOwnerScope::for_route(target.route.clone());
        let mut listeners = Vec::new();
        let (command, mut params) = match command {
            AutomationCommand::EvaluateScript(command) => {
                let params = devtools_evaluate_script_params(&command, target.execution_context_id);
                (AutomationCommand::EvaluateScript(command), params)
            }
            AutomationCommand::CallFunction(mut command) => {
                if command.context.protocol == FrontendProtocol::WebDriverBidi {
                    listeners = Box::pin(materialize_bidi_channel_argument_proxies_using(
                        self,
                        &target,
                        execution,
                        &mut command,
                    ))
                    .await?;
                }
                if command.materialize_bidi_script_result && target.window_context_id.is_some() {
                    script_bindings = Some(RendererWebDriverScriptBindings::BidiCall);
                }
                let params = devtools_call_function_params_using(
                    self,
                    &owner,
                    &command,
                    target.execution_context_id,
                    script_bindings,
                )
                .await
                .map_err(workflow_error)?;
                (AutomationCommand::CallFunction(command), params)
            }
            command @ AutomationCommand::TerminateExecution(_) => (command, json!({})),
            _ => {
                return Err(DevToolsError::new(
                    DevToolsErrorKind::Unsupported,
                    crate::conn::RuntimeInspectorError::UnknownMethod,
                ));
            }
        };
        let cleanup_group = if let Some(group) = &self.operation_group {
            if params
                .get("objectGroup")
                .and_then(Value::as_str)
                .is_none_or(|group| group == "webdriver-bidi")
            {
                params["objectGroup"] = json!(group);
            }
            params
                .get("objectGroup")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else if matches!(&command, AutomationCommand::CallFunction(call) if call.context.protocol == FrontendProtocol::WebDriverBidi && call.object_group.is_some())
        {
            // Internal proxy creation already owns a separate private lease.
            params
                .get("objectGroup")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        let command = match (command, script_bindings) {
            (AutomationCommand::CallFunction(call), Some(bindings)) => {
                AutomationCommand::CallFunctionWithNativeBindings(call, bindings)
            }
            (command, _) => command,
        };
        let id = self.command_id;
        let scope = self.scope.clone();
        let (prepared, identity) = self
            .context
            .with_state(&mut self.driver, move |state, context| {
                state.with_runtime_scope(scope.as_ref(), move |state| {
                    state.prepare_runtime_script(
                        owner,
                        command,
                        params,
                        id,
                        cleanup_group,
                        listeners,
                        context,
                    )
                })
            })
            .map_err(workflow_error)?
            .map_err(workflow_error)?;
        let recovery = prepared.recovery_scope();
        let recovery_owner = prepared.output_owner();
        let host = prepared.runtime_host_scope();
        let completed = match prepared.run_using(&mut self.driver).await {
            Ok(completed) => completed,
            Err(error) => {
                let response = CommandOutputPlan::error(-32000, error);
                let prepared = self
                    .context
                    .with_state(&mut self.driver, move |state, context| {
                        state.recover_runtime_script(
                            recovery,
                            recovery_owner,
                            identity,
                            host,
                            response,
                            context,
                        )
                    })
                    .map_err(workflow_error)?;
                prepared
                    .run_using(&mut self.driver)
                    .await
                    .map_err(workflow_error)?
            }
        };
        self.context
            .with_state(&mut self.driver, move |state, context| {
                state.finish_protocol_subcommand(completed, id, context)
            })
            .map_err(workflow_error)?
            .ok_or_else(|| {
                DevToolsError::new(DevToolsErrorKind::Internal, MissingRuntimeCommandResult)
            })
    }

    pub(in crate::domains::runtime) async fn query_raw<T: 'static>(
        &mut self,
        operation: impl for<'state> FnOnce(
            ProtocolWorkflowState<'state>,
        ) -> Result<PreparedRuntimePageQuery<T>>,
    ) -> Result<T> {
        let prepared = self.state_raw(operation)??;
        prepared
            .run(
                &mut self.driver,
                self.context.context_mut().renderer_output_predecessor_mut(),
            )
            .await
    }

    pub(in crate::domains::runtime) fn register_result(
        &mut self,
        owner: &CommandOwnerScope,
        result: &mut AutomationResult,
        realm: Option<&DevToolsRealmId>,
    ) -> Result<(), DevToolsError> {
        let group = self.operation_group.clone();
        self.state(|state| {
            state.export_runtime_script_result(owner, result, realm, group.as_deref())
        })
    }

    pub(in crate::domains::runtime) fn node_snapshot(
        &mut self,
        owner: &CommandOwnerScope,
        object_id: &str,
        depth: i32,
        pierce: bool,
    ) -> impl Future<Output = Result<Option<moli_core::page::DocumentNodeObjectSnapshot>, DevToolsError>>
    {
        self.query(move |state| {
            state.prepare_runtime_object_node_query(owner, object_id.to_owned(), depth, pierce)
        })
    }

    pub(in crate::domains::runtime) fn backend_node_snapshot(
        &mut self,
        owner: &CommandOwnerScope,
        id: u32,
        depth: i32,
        pierce: bool,
    ) -> impl Future<Output = Result<Option<moli_core::page::DocumentNodeObjectSnapshot>, DevToolsError>>
    {
        self.query(move |state| state.prepare_runtime_backend_node_query(owner, id, depth, pierce))
    }

    pub(in crate::domains::runtime) async fn register_node_binding(
        &mut self,
        owner: &CommandOwnerScope,
        shared_id: &str,
        backend_node_id: u32,
        frame_id: Option<&str>,
        kind: WebDriverNodeKind,
    ) -> Result<(), DevToolsError> {
        self.query(move |state| {
            state.prepare_runtime_bidi_binding_registration(
                owner,
                shared_id.to_owned(),
                backend_node_id,
            )
        })
        .await?;
        self.state(|state| {
            state.register_webdriver_node_reference(
                owner,
                shared_id.to_owned(),
                backend_node_id,
                frame_id,
                kind,
            )
        })
    }

    async fn get_or_create_node_reference(
        &mut self,
        command: DevToolsGetOrCreateNodeReferenceCommand,
    ) -> Result<AutomationResult, DevToolsError> {
        let owner = self
            .state(|state| state.runtime_dom_query_owner(&command.context))?
            .ok_or_else(|| {
                DevToolsError::new(DevToolsErrorKind::NoSuchTarget, MissingRuntimeTarget)
            })?;
        let lookup_owner = owner.clone();
        let node = self
            .query(move |state| {
                state.prepare_webdriver_node_reference_query(
                    &lookup_owner,
                    command.reference,
                    command.context.protocol,
                )
            })
            .await?
            .filter(|node| WebDriverNodeKind::from_snapshot(&node.snapshot) == command.kind)
            .ok_or_else(|| DevToolsError::new(DevToolsErrorKind::NoSuchNode, "node not found"))?;
        let backend_node_id = node.snapshot.backend_node_id.ok_or_else(|| {
            DevToolsError::new(
                DevToolsErrorKind::NoSuchNode,
                "node has no backend identity",
            )
        })?;
        let shared_id = webdriver_bidi_node_shared_id_for_backend_node_id(backend_node_id);
        if self
            .state(|state| {
                state.webdriver_node_reference(&command.context, shared_id.as_str(), command.kind)
            })??
            .is_some()
        {
            return Ok(AutomationResult::NodeReference(shared_id));
        }
        self.register_node_binding(
            &owner,
            shared_id.as_str(),
            backend_node_id,
            node.frame_id.as_deref(),
            command.kind,
        )
        .await?;
        Ok(AutomationResult::NodeReference(shared_id))
    }

    pub(in crate::domains::runtime) fn register_node_reference(
        &mut self,
        owner: &CommandOwnerScope,
        object_id: &str,
        realm: Option<&DevToolsRealmId>,
        shared_id: Option<&str>,
    ) {
        let group = self.operation_group.clone();
        if let Err(error) = self.state(|state| {
            state.register_runtime_node_reference(
                owner,
                object_id.to_owned(),
                realm.cloned(),
                shared_id.map(str::to_owned),
                group.as_deref(),
            )
        }) {
            tracing::debug!(?error, "failed to register Runtime node reference");
        }
    }

    pub(in crate::domains::runtime) fn new(
        driver: ProtocolWorkflowDriver,
        context: CommandWorkflowContext,
        command_id: u64,
    ) -> Self {
        Self {
            driver,
            context,
            command_id,
            scope: None,
            inventory_scope: None,
            operation_group: None,
        }
    }

    pub(in crate::domains::runtime) fn state<T: 'static>(
        &mut self,
        operation: impl for<'state> FnOnce(ProtocolWorkflowState<'state>) -> T,
    ) -> Result<T, DevToolsError> {
        self.state_raw(operation).map_err(workflow_error)
    }

    pub(in crate::domains::runtime) fn query<T: 'static>(
        &mut self,
        operation: impl for<'state> FnOnce(
            ProtocolWorkflowState<'state>,
        ) -> Result<PreparedRuntimePageQuery<T>>,
    ) -> impl Future<Output = Result<T, DevToolsError>> {
        self.query_raw(operation).map_err(workflow_error)
    }

    pub(in crate::domains::runtime) async fn helper(
        &mut self,
        owner: CommandOwnerScope,
        method: impl Into<String>,
        params: Value,
    ) -> Result<BackgroundCommandResponsePayload, DevToolsError> {
        let method = method.into();
        let release = matches!(
            method.as_str(),
            "Runtime.releaseObject" | "Runtime.releaseObjectGroup"
        );
        let pending = self
            .state(move |state| state.prepare_runtime_helper(owner, &method, params))?
            .map_err(workflow_error)?;
        if release {
            // These release Inspector storage without producing observations.
            return pending
                .run(&mut self.driver)
                .await
                .response
                .map_err(workflow_error);
        }
        pending
            .run_collecting_renderer_predecessor(
                &mut self.driver,
                self.context.context_mut().renderer_output_predecessor_mut(),
            )
            .await
            .map_err(workflow_error)
    }

    pub(in crate::domains::runtime) fn realms(
        &mut self,
        route: CdpSessionRoute,
    ) -> impl Future<Output = Result<Vec<RuntimeExecutionContextEvent>, DevToolsError>> {
        self.realms_inner(route, false)
    }

    pub(in crate::domains::runtime) fn realms_for_search(
        &mut self,
        route: CdpSessionRoute,
    ) -> impl Future<Output = Result<Vec<RuntimeExecutionContextEvent>, DevToolsError>> {
        self.realms_inner(route, true)
    }

    async fn realms_inner(
        &mut self,
        route: CdpSessionRoute,
        allow_unavailable_document: bool,
    ) -> Result<Vec<RuntimeExecutionContextEvent>, DevToolsError> {
        self.inventory_scope = None;
        let facts_route = route.clone();
        if let Some(realms) =
            self.state(move |state| state.runtime_worker_realms(&facts_route))??
        {
            return Ok(realms);
        }
        let owner = CommandOwnerScope::for_route(route);
        let pending = self.state(move |state| state.prepare_runtime_realm_inventory(&owner))?;
        let result = match pending {
            // Inventory only reads realm metadata. In particular, an all-page
            // search must not join cursors from unrelated renderer streams.
            Ok(pending) => {
                self.inventory_scope = Some(pending.scope());
                pending.run(&mut self.driver).await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(realms) => Ok(realms),
            // A realm search may inspect several independent Pages. One
            // unavailable Document must not prevent resolving another Page's
            // exact realm; the selected inventory scope is still pinned.
            Err(error) if allow_unavailable_document && unavailable_realm_inventory(&error) => {
                Ok(Vec::new())
            }
            Err(error) => Err(workflow_error(error)),
        }
    }
}

fn unavailable_realm_inventory(error: &anyhow::Error) -> bool {
    use moli_core::RendererPageAccessError::{DocumentReplaced, Missing, Retiring};
    error.is::<crate::conn::NoDocumentLoaded>()
        || error.is::<crate::conn::DocumentNavigationInProgress>()
        || matches!(
            error.downcast_ref::<moli_core::RendererPageAccessError>(),
            Some(Missing { .. } | Retiring { .. } | DocumentReplaced)
        )
}

#[test]
fn realm_search_skips_retired_pages_but_preserves_live_page_errors() {
    use moli_core::{PageId, RendererPageAccessError};
    let page_id = PageId::new_for_testing(42);
    for failure in [
        RendererPageAccessError::Missing { page_id },
        RendererPageAccessError::Retiring { page_id },
        RendererPageAccessError::DocumentReplaced,
    ] {
        let error = anyhow::Error::new(failure).context("runtime realm inventory failed");
        assert!(unavailable_realm_inventory(&error));
    }
    let busy = anyhow::Error::new(RendererPageAccessError::Busy { page_id });
    assert!(!unavailable_realm_inventory(&busy));
    assert!(!unavailable_realm_inventory(&anyhow::anyhow!(
        "unknown renderer failure"
    )));
}

#[derive(Debug, thiserror::Error)]
#[error("MissingDevToolsCommandResult")]
struct MissingRuntimeCommandResult;

#[derive(Debug, thiserror::Error)]
#[error("NoSuchTarget")]
struct MissingRuntimeTarget;

#[derive(Debug, thiserror::Error)]
#[error("NoExecutionContextForFrame")]
struct MissingFrameRuntimeContext;
