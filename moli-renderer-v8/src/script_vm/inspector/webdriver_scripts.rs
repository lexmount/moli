use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, ensure};
use moli_page_types::RendererWebDriverScriptBindings;
use serde_json::{Value, json};

use crate::{
    devtools::route::RendererInspectorSessionExecutorRouteId,
    host_bindings::webdriver_script_bindings,
    inspector_microtasks::with_scoped_inspector_microtasks,
    native_bridge::{
        enter_active_child_window_scope, entered_child_window_handle,
        restore_active_child_window_scope,
    },
    util::context_host_ptr_from_context_slot,
};

use super::wrap_remote_object;

pub(in crate::script_vm) struct PreparedWebDriverScript<'session> {
    json: String,
    context: v8::Global<v8::Context>,
    binding_group: ScriptBindingsObjectGroup<'session>,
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
        ensure!(
            message.get("method").and_then(Value::as_str) == Some("Runtime.callFunctionOn"),
            "WebDriver script bindings require Runtime.callFunctionOn"
        );
        let params = message
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .context("WebDriver script call has no parameters")?;
        let context = if let Some(object_id) = params.get("objectId").and_then(Value::as_str) {
            let (_, context, _) = session
                .unwrap_object(scope, v8::inspector::StringView::from(object_id.as_bytes()))
                .map_err(|_| anyhow::anyhow!("Could not find object with given id"))?;
            context
        } else if let Some(context_id) = params.get("executionContextId").and_then(Value::as_i64) {
            let context_id = i32::try_from(context_id).context("Invalid execution context id")?;
            // Both callers obtain the Inspector of the entered isolate.
            unsafe { inspector.context_by_id(scope, context_id) }
                .context("Cannot find context with specified id")?
        } else {
            default_context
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
        {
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
        }
        Ok(Self {
            json: serde_json::to_string(&message)?,
            context: v8::Global::new(scope, context),
            binding_group: group,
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
