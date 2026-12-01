use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, ensure};
use moli_inspector_json::InspectorJson;
use moli_page_types::{RendererWebDriverScriptBindings, WEBDRIVER_BIDI_ROOT_CONTEXT_ID};
use serde_json::{Value, json};

use crate::{
    devtools::route::RendererInspectorSessionExecutorRouteId,
    host_bindings::{BIDI_ROOT_CONTEXT_ID, BIDI_WINDOW_RESULT, webdriver_script_bindings},
    inspector_microtasks::with_scoped_inspector_microtasks,
    native_bridge::{
        enter_active_child_window_scope, entered_child_window_handle,
        restore_active_child_window_scope,
    },
    util::{context_host_ptr_from_context_slot, get_private_value, set_private_value, v8_string},
};

use super::wrap_remote_object;

pub(in crate::script_vm) struct PreparedWebDriverScript<'session> {
    json: String,
    context: v8::Global<v8::Context>,
    binding_group: ScriptBindingsObjectGroup<'session>,
    pub(in crate::script_vm) window_result: Option<PendingWebDriverWindowResult>,
}

/// Until the Inspector sends its reply, keep the private helper that may
/// capture a Window from an awaited result in this same session.
pub(in crate::script_vm) struct PendingWebDriverWindowResult {
    isolate: v8::UnsafeRawIsolatePtr,
    context: v8::Global<v8::Context>,
    bindings: v8::Global<v8::Object>,
    object_group: String,
}

impl PendingWebDriverWindowResult {
    pub(super) fn complete(
        mut self,
        session: &v8::inspector::V8InspectorSession,
        response: InspectorJson,
    ) -> InspectorJson {
        if response.has_field("error") {
            return response;
        }
        // The native channel calls this while the originating isolate and
        // session are entered. Its pending record is removed on detach.
        let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut self.isolate) };
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let bindings = v8::Local::new(scope, &self.bindings);
        let Some(result) = get_private_value(scope, bindings, BIDI_WINDOW_RESULT)
            .and_then(|result| v8::Local::<v8::Array>::try_from(result).ok())
        else {
            return response;
        };
        let Some(window) = result.get_index(scope, 0) else {
            return response;
        };
        let Some(context_id) = result
            .get_index(scope, 1)
            .and_then(|id| v8::Local::<v8::String>::try_from(id).ok())
        else {
            return response;
        };
        let mut remote = wrap_remote_object(scope, session, context, window, &self.object_group)
            .unwrap_or_else(|| json!({ "type": "object" }));
        remote["deepSerializedValue"] = json!({
            "type": "window",
            "value": { "context": context_id.to_rust_string_lossy(scope) },
        });
        let mut response = response.value().clone();
        response["result"]["result"] = remote;
        response.into()
    }
}

struct ScriptBindingsObjectGroup<'session> {
    session: &'session v8::inspector::V8InspectorSession,
    name: String,
}

impl Drop for ScriptBindingsObjectGroup<'_> {
    fn drop(&mut self) {
        self.session
            .release_object_group(v8::inspector::StringView::from(self.name.as_bytes()));
    }
}

impl<'session> PreparedWebDriverScript<'session> {
    pub(in crate::script_vm) fn prepare<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        inspector: &v8::inspector::V8Inspector,
        session: &'session v8::inspector::V8InspectorSession,
        default_context: v8::Local<'s, v8::Context>,
        raw_json: &str,
        bindings: RendererWebDriverScriptBindings,
    ) -> Result<Self> {
        let mut message: Value = serde_json::from_str(raw_json)?;
        let is_evaluate = match message.get("method").and_then(Value::as_str) {
            Some("Runtime.callFunctionOn") => false,
            Some("Runtime.evaluate")
                if bindings == RendererWebDriverScriptBindings::BidiWindowResult =>
            {
                true
            }
            _ => anyhow::bail!("WebDriver script bindings require an Inspector script call"),
        };
        let params = message
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .context("WebDriver script call has no parameters")?;
        let (context, inherited_group) = if let Some(object_id) =
            params.get("objectId").and_then(Value::as_str)
        {
            let (_, context, group) = session
                .unwrap_object(scope, v8::inspector::StringView::from(object_id.as_bytes()))
                .map_err(|_| anyhow::anyhow!("Could not find object with given id"))?;
            (
                context,
                group.as_ref().map(|group| group.string().to_string()),
            )
        } else if let Some(context_id) = params
            .get(if is_evaluate {
                "contextId"
            } else {
                "executionContextId"
            })
            .and_then(Value::as_i64)
        {
            let context_id = i32::try_from(context_id).context("Invalid execution context id")?;
            // Both callers obtain the Inspector of the entered isolate.
            let context = unsafe { inspector.context_by_id(scope, context_id) }
                .context("Cannot find context with specified id")?;
            (context, None)
        } else {
            (default_context, None)
        };
        let route = default_context
            .get_slot::<RendererInspectorSessionExecutorRouteId>()
            .context("WebDriver script call has no live Page owner")?;
        ensure!(
            context
                .get_slot::<RendererInspectorSessionExecutorRouteId>()
                .is_some_and(|other| other == route)
                && context_host_ptr_from_context_slot(context).is_some(),
            "WebDriver script call belongs to another or retired Page"
        );
        if is_evaluate {
            let declaration = params
                .remove("expression")
                .context("WebDriver evaluation has no source")?;
            params.remove("contextId");
            params.insert("functionDeclaration".to_owned(), declaration);
            params.insert(
                "executionContextId".to_owned(),
                json!(v8::inspector::V8Inspector::execution_context_id(context)),
            );
        }
        // Create an Inspector argument only in the exact session and context
        // that will run this command. No JS property provides access to it.
        static NEXT_BINDING_GROUP: AtomicU64 = AtomicU64::new(1);
        let group = ScriptBindingsObjectGroup {
            session,
            name: format!(
                "moli:webdriver-script-bindings:{}",
                NEXT_BINDING_GROUP.fetch_add(1, Ordering::Relaxed)
            ),
        };
        let window_result = {
            let scope = &mut v8::ContextScope::new(scope, context);
            let object = webdriver_script_bindings(scope, bindings)?;
            let object_id = wrap_remote_object(scope, session, context, object.into(), &group.name)
                .and_then(|remote| remote.get("objectId")?.as_str().map(str::to_owned))
                .context("Could not bind WebDriver script arguments in the requested realm")?;
            let arguments = params
                .entry("arguments")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .context("WebDriver script call arguments must be an array")?;
            arguments.insert(0, json!({ "objectId": object_id }));
            if bindings == RendererWebDriverScriptBindings::BidiWindowResult {
                let root_id = params
                    .remove(WEBDRIVER_BIDI_ROOT_CONTEXT_ID)
                    .and_then(|id| v8_string(scope, id.as_str()?))
                    .context("WebDriver script has no Page browsing context")?;
                set_private_value(scope, object, BIDI_ROOT_CONTEXT_ID, root_id.into());
                let object_group = params
                    .get("objectGroup")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(inherited_group)
                    .unwrap_or_default();
                Some(PendingWebDriverWindowResult {
                    // Later the owning Inspector session calls back on this isolate.
                    isolate: unsafe { scope.as_raw_isolate_ptr() },
                    context: v8::Global::new(scope, context),
                    bindings: v8::Global::new(scope, object),
                    object_group,
                })
            } else {
                None
            }
        };
        if is_evaluate {
            message["method"] = json!("Runtime.callFunctionOn");
        }
        Ok(Self {
            json: serde_json::to_string(&message)?,
            context: v8::Global::new(scope, context),
            binding_group: group,
            window_result,
        })
    }

    pub(in crate::script_vm) fn dispatch(self, scope: &mut v8::PinScope<'_, '_, ()>) {
        let context = v8::Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let child = entered_child_window_handle(scope);
        let previous = enter_active_child_window_scope(scope, child);
        with_scoped_inspector_microtasks(scope, || {
            self.binding_group
                .session
                .dispatch_protocol_message(v8::inspector::StringView::from(self.json.as_bytes()));
        });
        restore_active_child_window_scope(scope, previous);
        // A Promise continuation retains the JS helper argument in its own
        // closure. The temporary Inspector reference ends with this dispatch.
    }
}
