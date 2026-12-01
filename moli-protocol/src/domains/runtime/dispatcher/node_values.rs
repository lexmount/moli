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

pub(super) async fn materialize_devtools_script_dom_collection_remote_value_using(
    workflow: &mut RuntimeWorkflow,
    result: &mut AutomationResult,
    serialization_options: Option<&DevToolsSerializationOptions>,
    target: &DevToolsRuntimeTarget,
    realm_id: Option<&DevToolsRealmId>,
) {
    let Some(root_object_id) = devtools_script_result_remote_value(result)
        .and_then(|value| value.shared_id.as_ref())
        .map(|shared_id| shared_id.as_str().to_owned())
    else {
        return;
    };
    let probe = match devtools_dom_collection_probe_using(workflow, target, &root_object_id).await {
        Ok(probe) => probe,
        Err(error) => {
            tracing::debug!(
                %root_object_id,
                ?error,
                "failed to probe BiDi DOM collection remote value"
            );
            None
        }
    };
    let Some(probe) = probe else {
        return;
    };

    let node_options = bidi_node_serialization_options(serialization_options);
    let entries = materialize_bidi_dom_collection_entries_using(
        workflow,
        target,
        &root_object_id,
        probe.length,
        &node_options.with_decremented_value_depth(),
        realm_id,
    )
    .await;
    if let Some(remote_value) = devtools_script_result_remote_value_mut(result) {
        remote_value.remote_type = Some("object".to_owned());
        remote_value.remote_subtype = Some(probe.kind.as_bidi_type().to_owned());
        remote_value.node_value = None;
        remote_value.deep_serialized_value = Some(json!({
            "type": probe.kind.as_bidi_type(),
            "value": entries,
        }));
    }
}

pub(super) async fn devtools_dom_collection_probe_using(
    workflow: &mut RuntimeWorkflow,
    target: &DevToolsRuntimeTarget,
    root_object_id: &str,
) -> Result<Option<BidiDomCollectionProbe>, DevToolsError> {
    let command = AutomationCommand::CallFunction(DevToolsCallFunctionCommand {
        context: AutomationContext {
            protocol: FrontendProtocol::WebDriverBidi,
            session_id: None,
            target_id: target.window_context_id.clone(),
            browser_context_id: None,
        },
        realm_id: None,
        world_name: None,
        object_id: Some(DevToolsRemoteHandleId::from(root_object_id.to_owned())),
        this_parameter: None,
        function_declaration: r#"function() {
            const length = Number(this && this.length);
            if (!Number.isFinite(length) || length < 0) {
                return null;
            }
            function hasPrototypeNamed(value, name) {
                let proto = Object.getPrototypeOf(value);
                const expected = globalThis[name] && globalThis[name].prototype;
                while (proto !== null) {
                    if (expected && proto === expected) {
                        return true;
                    }
                    const ctorName = proto.constructor && proto.constructor.name;
                    if (ctorName === name) {
                        return true;
                    }
                    proto = Object.getPrototypeOf(proto);
                }
                return false;
            }
            let kind = null;
            try {
                if (
                    (typeof HTMLCollection === "function" && this instanceof HTMLCollection) ||
                    hasPrototypeNamed(this, "HTMLCollection") ||
                    (typeof this.item === "function" && typeof this.namedItem === "function")
                ) {
                    kind = "htmlcollection";
                }
            } catch (_) {}
            try {
                if (
                    kind === null &&
                    (
                        (typeof NodeList === "function" && this instanceof NodeList) ||
                        hasPrototypeNamed(this, "NodeList") ||
                        (
                            typeof this.item === "function" &&
                            typeof this.namedItem !== "function" &&
                            (typeof this.forEach === "function" ||
                                typeof this[Symbol.iterator] === "function")
                        )
                    )
                ) {
                    kind = "nodelist";
                }
            } catch (_) {}
            if (kind === null) {
                return null;
            }
            return {
                kind,
                length: Math.min(Math.trunc(length), 4096),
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
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    let Some(kind) = object
        .get("kind")
        .and_then(Value::as_str)
        .and_then(BidiDomCollectionKind::from_bidi_type)
    else {
        return Ok(None);
    };
    let length = object
        .get("length")
        .and_then(Value::as_u64)
        .map(|length| length.min(4096) as usize)
        .unwrap_or(0);
    Ok(Some(BidiDomCollectionProbe { kind, length }))
}

pub(super) async fn materialize_bidi_dom_collection_entries_using(
    workflow: &mut RuntimeWorkflow,
    target: &DevToolsRuntimeTarget,
    root_object_id: &str,
    length: usize,
    node_options: &BidiNodeSerializationOptions,
    realm_id: Option<&DevToolsRealmId>,
) -> Vec<Value> {
    let owner = CommandOwnerScope::for_route(target.route.clone());
    let mut entries = Vec::new();
    for index in 0..length {
        let remote_value = match devtools_collection_entry_remote_value_using(
            workflow,
            target,
            root_object_id,
            index,
            Some(&devtools_serialization_options_for_node_probe(node_options)),
        )
        .await
        {
            Ok(remote_value) => remote_value,
            Err(error) => {
                tracing::debug!(
                    %root_object_id,
                    index,
                    ?error,
                    "failed to resolve BiDi DOM collection entry"
                );
                None
            }
        };
        let Some(mut remote_value) = remote_value else {
            continue;
        };
        if workflow
            .state(|state| state.export_runtime_script_nodes(&owner, &mut remote_value))
            .is_ok()
            && remote_value.backend_node_id.is_some()
            && let Some(native) = remote_value.deep_serialized_value.take()
        {
            entries.push(native);
            continue;
        }
        let Some(object_id) = remote_value
            .shared_id
            .as_ref()
            .map(|shared_id| shared_id.as_str().to_owned())
        else {
            continue;
        };
        if let Some(remote) =
            bidi_node_remote_value_from_deep_serialized_remote_value(&remote_value)
        {
            workflow.register_node_reference(
                &owner,
                &object_id,
                realm_id,
                bidi_node_remote_value_shared_id(&remote),
            );
            entries.push(remote);
            continue;
        }
        let object_snapshot = match workflow
            .node_snapshot(&owner, &object_id, node_options.snapshot_depth, true)
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::debug!(
                    %object_id,
                    index,
                    ?error,
                    "failed to materialize BiDi DOM collection entry node"
                );
                None
            }
        };
        let Some(object_snapshot) = object_snapshot else {
            continue;
        };
        let Some(shared_id) = bidi_node_shared_id_for_snapshot(&object_snapshot.snapshot) else {
            continue;
        };
        register_bidi_node_bindings_for_snapshot_tree_using(
            workflow,
            &owner,
            &object_snapshot.snapshot,
            object_snapshot.frame_id.as_deref(),
        )
        .await;
        workflow.register_node_reference(&owner, &object_id, realm_id, Some(shared_id.as_str()));
        entries.push(bidi_node_remote_value_from_snapshot(
            &object_snapshot.snapshot,
            shared_id,
            node_options,
        ));
    }
    entries
}

pub(super) async fn devtools_collection_entry_remote_value_using(
    workflow: &mut RuntimeWorkflow,
    target: &DevToolsRuntimeTarget,
    root_object_id: &str,
    index: usize,
    serialization_options: Option<&DevToolsSerializationOptions>,
) -> Result<Option<DevToolsRemoteValue>, DevToolsError> {
    let command = AutomationCommand::CallFunction(DevToolsCallFunctionCommand {
        context: AutomationContext {
            protocol: FrontendProtocol::WebDriverBidi,
            session_id: None,
            target_id: target.window_context_id.clone(),
            browser_context_id: None,
        },
        realm_id: None,
        world_name: None,
        object_id: Some(DevToolsRemoteHandleId::from(root_object_id.to_owned())),
        this_parameter: None,
        function_declaration: "function(index) { return this[index]; }".to_owned(),
        arguments: vec![json!(index)],
        await_promise: false,
        user_gesture: false,
        webdriver_bidi_file_prompt_handler: None,
        result_ownership: DevToolsResultOwnership::Root,
        object_group: None,
        preserve_remote_metadata: false,
        materialize_bidi_script_result: false,
        serialization_options: serialization_options.cloned(),
    });
    devtools_probe_remote_value_using(workflow, target.clone(), command).await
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
