use super::*;

pub(super) fn is_attribute_node_remote_metadata(
    remote_type: Option<&str>,
    remote_subtype: Option<&str>,
    description: Option<&str>,
    class_name: Option<&str>,
) -> bool {
    remote_type == Some("object")
        && matches!(remote_subtype, None | Some("node"))
        && (matches!(class_name, Some("Attr"))
            || matches!(description, Some("Attr") | Some("[object Attr]")))
}

pub(super) fn deep_serialized_property<'a>(
    properties: &'a [Value],
    name: &str,
) -> Option<&'a Value> {
    properties.iter().find_map(|property| {
        let pair = property.as_array()?;
        let [key, value] = pair.as_slice() else {
            return None;
        };
        (key.as_str() == Some(name)).then_some(value)
    })
}

pub(super) async fn materialize_devtools_script_node_remote_value_using(
    workflow: &mut RuntimeWorkflow,
    result: &mut AutomationResult,
    serialization_options: Option<&DevToolsSerializationOptions>,
    target: &DevToolsRuntimeTarget,
    realm_id: Option<&DevToolsRealmId>,
) {
    let owner = CommandOwnerScope::for_route(target.route.clone());
    let Some(value) = devtools_script_result_remote_value_mut(result) else {
        return;
    };
    let is_attribute_node = is_attribute_node_remote_metadata(
        value.remote_type.as_deref(),
        value.remote_subtype.as_deref(),
        value.description.as_deref(),
        value.class_name.as_deref(),
    );
    if value.remote_subtype.as_deref() != Some("node") && !is_attribute_node {
        return;
    }
    if materialize_devtools_script_node_remote_value_from_deep_serialized_using(
        workflow, &owner, value, realm_id,
    )
    .await
    {
        return;
    }
    let Some(shared_id) = value
        .shared_id
        .as_ref()
        .map(|shared_id| shared_id.as_str().to_owned())
    else {
        return;
    };
    let node_options = bidi_node_serialization_options(serialization_options);
    let object_snapshot = match workflow
        .node_snapshot(&owner, &shared_id, node_options.snapshot_depth, true)
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::debug!(%shared_id, ?error, "failed to materialize BiDi node remote value");
            None
        }
    };
    let Some(object_snapshot) = object_snapshot else {
        if is_attribute_node {
            match devtools_attribute_node_value_using(workflow, target, shared_id.clone()).await {
                Ok(Some(attribute_value)) => {
                    value.remote_subtype = Some("node".to_owned());
                    value.node_value = Some(attribute_value);
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(
                        %shared_id,
                        ?error,
                        "failed to materialize BiDi attribute node remote value"
                    );
                }
            }
        }
        if value.node_value.is_some() {
            return;
        }
        match devtools_detached_node_value_using(workflow, target, shared_id.clone(), &node_options)
            .await
        {
            Ok(Some(node_value)) => {
                value.remote_subtype = Some("node".to_owned());
                value.node_value = Some(node_value);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(
                    %shared_id,
                    ?error,
                    "failed to materialize detached BiDi node remote value"
                );
            }
        }
        return;
    };
    let Some(canonical_shared_id) = bidi_node_shared_id_for_snapshot(&object_snapshot.snapshot)
    else {
        return;
    };
    register_bidi_node_bindings_for_snapshot_tree_using(
        workflow,
        &owner,
        &object_snapshot.snapshot,
        object_snapshot.frame_id.as_deref(),
    )
    .await;
    workflow.register_node_reference(
        &owner,
        &shared_id,
        realm_id,
        Some(canonical_shared_id.as_str()),
    );
    value.node_id = object_snapshot.snapshot.frontend_node_id;
    value.backend_node_id = object_snapshot.snapshot.backend_node_id;
    value.shared_id = Some(canonical_shared_id);
    value.node_value = Some(bidi_node_value_from_snapshot(
        &object_snapshot.snapshot,
        &node_options,
    ));
}

pub(super) async fn materialize_devtools_script_node_remote_value_from_deep_serialized_using(
    workflow: &mut RuntimeWorkflow,
    owner: &CommandOwnerScope,
    value: &mut DevToolsRemoteValue,
    realm_id: Option<&DevToolsRealmId>,
) -> bool {
    let Some(remote) = bidi_node_remote_value_from_deep_serialized_remote_value(value) else {
        return false;
    };
    let original_object_id = value
        .shared_id
        .as_ref()
        .map(|shared_id| shared_id.as_str().to_owned());
    let Some(shared_id) = bidi_node_remote_value_shared_id(&remote).map(str::to_owned) else {
        return false;
    };
    let Some(node_value) = remote.get("value").cloned() else {
        return false;
    };
    if let Some(original_object_id) = original_object_id.as_deref() {
        workflow.register_node_reference(
            owner,
            original_object_id,
            realm_id,
            bidi_node_remote_value_shared_id(&remote),
        );
    }
    value.remote_type = Some("object".to_owned());
    value.remote_subtype = Some("node".to_owned());
    value.shared_id = Some(DevToolsRemoteHandleId::from(shared_id));
    value.node_value = Some(node_value);
    true
}

pub(super) async fn register_bidi_node_bindings_for_snapshot_tree_using(
    workflow: &mut RuntimeWorkflow,
    owner: &CommandOwnerScope,
    snapshot: &DocumentNodeSnapshot,
    frame_id: Option<&str>,
) {
    let mut entries = Vec::new();
    let mut stack = vec![snapshot];
    while let Some(snapshot) = stack.pop() {
        if let Some(backend_node_id) = snapshot.backend_node_id {
            entries.push((
                webdriver_bidi_node_shared_id_for_backend_node_id(backend_node_id),
                backend_node_id,
                WebDriverNodeKind::from_snapshot(snapshot),
            ));
        }
        stack.extend(snapshot.shadow_roots.iter().rev());
        stack.extend(snapshot.children.iter().rev());
    }

    for (shared_id, backend_node_id, kind) in entries {
        if let Err(error) = workflow
            .register_node_binding(owner, shared_id.as_str(), backend_node_id, frame_id, kind)
            .await
        {
            tracing::debug!(
                ?error,
                shared_id = shared_id.as_str(),
                backend_node_id,
                "failed to register renderer BiDi node binding"
            );
        }
    }
}

pub(super) async fn devtools_detached_node_value_using(
    workflow: &mut RuntimeWorkflow,
    target: &DevToolsRuntimeTarget,
    remote_object_id: String,
    node_options: &BidiNodeSerializationOptions,
) -> Result<Option<Value>, DevToolsError> {
    let command = AutomationCommand::CallFunction(DevToolsCallFunctionCommand {
        context: AutomationContext {
            protocol: FrontendProtocol::WebDriverBidi,
            session_id: None,
            target_id: target.window_context_id.clone(),
            browser_context_id: None,
        },
        realm_id: None,
        world_name: None,
        object_id: Some(DevToolsRemoteHandleId::from(remote_object_id)),
        this_parameter: None,
        function_declaration: r#"function(maxDepth) {
            if (!this || typeof this.nodeType !== "number") {
                return null;
            }
            const nodeType = Number(this.nodeType);
            if (!Number.isFinite(nodeType)) {
                return null;
            }
            const childNodes = this.childNodes;
            const childNodeCount = childNodes == null ? 0 : Number(childNodes.length) || 0;
            const value = {
                nodeType,
                childNodeCount,
            };
            if (nodeType === 1) {
                value.localName = this.localName == null ? "" : String(this.localName);
                value.namespaceURI = this.namespaceURI == null ? null : String(this.namespaceURI);
                const attributes = {};
                if (this.attributes) {
                    for (let index = 0; index < this.attributes.length; index++) {
                        const attr = this.attributes[index];
                        if (!attr) {
                            continue;
                        }
                        const localName = attr.localName == null ? String(attr.name ?? "") : String(attr.localName);
                        const name = attr.prefix ? `${attr.prefix}:${localName}` : (attr.name == null ? localName : String(attr.name));
                        attributes[name] = attr.value == null ? "" : String(attr.value);
                    }
                }
                value.attributes = attributes;
                value.shadowRoot = null;
            } else if (nodeType === 3 || nodeType === 4 || nodeType === 7 || nodeType === 8) {
                value.nodeValue = this.nodeValue == null ? "" : String(this.nodeValue);
            } else if (nodeType === 11 && this.mode != null) {
                value.mode = String(this.mode);
            }
            const depth = Number(maxDepth);
            if (depth !== 0 && childNodeCount === 0) {
                value.children = [];
            }
            return value;
        }"#
        .to_owned(),
        arguments: vec![json!(node_options.value_depth)],
        await_promise: false,
        user_gesture: false,
        webdriver_bidi_file_prompt_handler: None,
        result_ownership: DevToolsResultOwnership::ByValue,
        object_group: None,
        preserve_remote_metadata: false,
            materialize_bidi_script_result: false,
        serialization_options: None,
    });
    let Some(value) = devtools_probe_value_using(workflow, target.clone(), command).await? else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(value))
}

pub(super) async fn devtools_attribute_node_value_using(
    workflow: &mut RuntimeWorkflow,
    target: &DevToolsRuntimeTarget,
    remote_object_id: String,
) -> Result<Option<Value>, DevToolsError> {
    let command = AutomationCommand::CallFunction(DevToolsCallFunctionCommand {
        context: AutomationContext {
            protocol: FrontendProtocol::WebDriverBidi,
            session_id: None,
            target_id: target.window_context_id.clone(),
            browser_context_id: None,
        },
        realm_id: None,
        world_name: None,
        object_id: Some(DevToolsRemoteHandleId::from(remote_object_id)),
        this_parameter: None,
        function_declaration: r#"function() {
            if (!this || Number(this.nodeType) !== 2) {
                return null;
            }
            const localName = this.localName == null ? String(this.name ?? "") : String(this.localName);
            const namespaceURI = this.namespaceURI == null ? null : String(this.namespaceURI);
            const nodeValue = this.nodeValue == null ? String(this.value ?? "") : String(this.nodeValue);
            return {
                childNodeCount: 0,
                localName,
                namespaceURI,
                nodeType: 2,
                nodeValue,
            };
        }"#
        .to_owned(),
        arguments: Vec::new(),
        await_promise: false,
        user_gesture: false,
        webdriver_bidi_file_prompt_handler: None,
        result_ownership: DevToolsResultOwnership::ByValue,
        object_group: None,
        preserve_remote_metadata: false,
            materialize_bidi_script_result: false,
        serialization_options: None,
    });
    let Some(value) = devtools_probe_value_using(workflow, target.clone(), command).await? else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(value))
}
