use anyhow::{Context as _, Result, anyhow, ensure};
use moli_dom::accessibility::{
    AccessibilityInput, computed_accessible_name, computed_accessible_role,
};
use moli_page_types::RendererWebDriverScriptBindings;
use moli_webapi_declare::WebApiObject;

use crate::{
    context_bootstrap::CHILD_BROWSING_CONTEXT_HANDLE_SLOT,
    dom::{NodeId, native::DomHost},
    native_bridge::node_runtime_and_handle_from_object_or_detached,
    script_execution::{call_function, execute_compiled_script},
    util::{
        context_host_ptr_from_context_slot, get_private_value, set_private_value, v8_string, v8str,
    },
};

const WEBDRIVER_SCRIPT_FACTORY: &str = "__moliWebDriverScriptFactory";

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct ClassicAccessibilityBindings {
    #[webapi(method = "computedLabel", callback = host_computed_label_callback)]
    computed_label: (),
    #[webapi(method = "computedRole", callback = host_computed_role_callback)]
    computed_role: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct ClassicResultBindings {
    #[webapi(method = "backendNodeId", callback = host_resolve_backend_node_id_for_object_callback)]
    backend_node_id: (),
    #[webapi(method = "frameOwnerBackendNodeId", callback = host_child_frame_owner_backend_node_id_for_window_callback)]
    frame_owner_backend_node_id: (),
    #[webapi(method = "popupId", callback = host_lightweight_popup_id_for_object_callback)]
    popup_id: (),
}

pub(crate) fn install_webdriver_script_factory(scope: &mut v8::PinScope<'_, '_>) -> Result<()> {
    // Capture mutable realm intrinsics before author code. The single private
    // factory allocates helpers only for commands that need them.
    let source = v8str(scope, include_str!("webdriver_script_helpers.js"));
    let factory = v8::Script::compile(scope, source, None)
        .and_then(|script| execute_compiled_script(scope, script).ok())
        .filter(|value| value.is_function())
        .context("failed to initialize the private WebDriver script factory")?;
    let global = scope.get_current_context().global(scope);
    set_private_value(scope, global, WEBDRIVER_SCRIPT_FACTORY, factory);
    Ok(())
}

pub(crate) fn webdriver_script_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bindings: RendererWebDriverScriptBindings,
) -> Result<v8::Local<'s, v8::Object>> {
    let object = match bindings {
        RendererWebDriverScriptBindings::ClassicComputedLabel
        | RendererWebDriverScriptBindings::ClassicComputedRole => {
            ClassicAccessibilityBindings::default().bind(scope)
        }
        RendererWebDriverScriptBindings::ClassicResult => {
            ClassicResultBindings::default().bind(scope)
        }
        RendererWebDriverScriptBindings::BidiCall => Ok(v8::Object::new(scope)),
    }
    .map_err(|error| anyhow!("failed to bind native WebDriver script helpers: {error}"))?;
    let null = v8::null(scope);
    ensure!(
        object.set_prototype(scope, null.into()) == Some(true),
        "failed to initialize the private WebDriver bindings object"
    );
    if matches!(
        bindings,
        RendererWebDriverScriptBindings::ClassicComputedLabel
            | RendererWebDriverScriptBindings::ClassicComputedRole
    ) {
        return Ok(object);
    }
    let global = scope.get_current_context().global(scope);
    let factory = get_private_value(scope, global, WEBDRIVER_SCRIPT_FACTORY)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .context("private WebDriver script factory is unavailable")?;
    let receiver = v8::undefined(scope);
    let classic = v8::Boolean::new(
        scope,
        bindings == RendererWebDriverScriptBindings::ClassicResult,
    );
    call_function(
        scope,
        factory,
        receiver.into(),
        &[object.into(), classic.into()],
    )
    .map_err(|error| anyhow!("WebDriver script factory failed: {error:?}"))
    .and_then(|value| {
        v8::Local::<v8::Object>::try_from(value)
            .ok()
            .context("failed to create private WebDriver script helpers")
    })
}

fn host_computed_label_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    host_computed_accessibility_value(scope, args.get(0), rv, computed_accessible_name, "");
}

fn host_computed_role_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    host_computed_accessibility_value(scope, args.get(0), rv, computed_accessible_role, "generic");
}

fn host_computed_accessibility_value<'s, T: AsRef<str>>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Value>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    compute: impl FnOnce(&DomHost, &mut AccessibilityInput<'_>, NodeId) -> Option<T>,
    fallback: &str,
) {
    let result = v8::Local::<v8::Object>::try_from(element)
        .ok()
        .and_then(|object| {
            let (host, handle) =
                node_runtime_and_handle_from_object_or_detached(scope, object).ok()?;
            let host = unsafe { &*host };
            host.dom_host().element(handle)?;
            if !host.dom_host().is_connected_to_document(handle) {
                return None;
            }
            Some(host.with_accessibility_input(handle, |document, input| {
                compute(document, input, handle)
            }))
        });
    let Some(result) = result else {
        let message = v8str(scope, "__moli_webdriver_classic_stale_element_reference__");
        let exception = v8::Exception::error(scope, message);
        scope.throw_exception(exception);
        return;
    };
    if let Some(value) = v8_string(scope, result.as_ref().map_or(fallback, AsRef::as_ref)) {
        rv.set(value.into());
    }
}

fn host_child_frame_owner_backend_node_id_for_window_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(owner_node_id) = child_frame_owner_node_id_from_window(scope, args.get(0)) else {
        rv.set_null();
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_context_slot(scope.get_current_context()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &*host_ptr };
    let Some(backend_node_id) = host.renderer_backend_node_id_for_live_handle(owner_node_id) else {
        rv.set_null();
        return;
    };
    rv.set(v8::Number::new(scope, backend_node_id as f64).into());
}

fn child_frame_owner_node_id_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<NodeId> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let handle_index = get_private_value(scope, object, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)?
        .number_value(scope)?;
    if !handle_index.is_finite() || handle_index < 0.0 || handle_index.fract() != 0.0 {
        return None;
    }
    Some(NodeId::new(handle_index as usize))
}

fn host_lightweight_popup_id_for_object_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(object) = args.get(0).to_object(scope) else {
        rv.set_null();
        return;
    };
    let popup_id =
        crate::native_bridge::lightweight_popup_id_from_window(scope, object).or_else(|| {
            let context = object.get_creation_context(scope)?;
            context.get_slot::<crate::util::MainDefaultWindowContext>()?;
            if object != context.global(scope) {
                return None;
            }
            let host = crate::util::context_host_ptr_from_context_slot(context)?;
            unsafe { &*host }
                .auxiliary_window()
                .map(|window| window.id())
        });
    let Some(popup_id) = popup_id else {
        rv.set_null();
        return;
    };
    if let Some(value) = v8_string(scope, &popup_id.to_string()) {
        rv.set(value.into());
    } else {
        rv.set_null();
    }
}

fn host_resolve_backend_node_id_for_object_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_context_slot(scope.get_current_context()) else {
        rv.set_null();
        return;
    };
    let host = unsafe { &*host_ptr };
    let Some(handle) = v8::Local::<v8::Object>::try_from(args.get(0))
        .ok()
        .and_then(|object| {
            crate::native_bridge::node_runtime_and_handle_from_object(scope, object).ok()
        })
        .and_then(|(owner, handle)| std::ptr::eq(owner, host_ptr).then_some(handle))
    else {
        rv.set_null();
        return;
    };
    let Some(backend_node_id) = host.renderer_backend_node_id_for_live_handle(handle) else {
        rv.set_null();
        return;
    };
    rv.set(v8::Number::new(scope, backend_node_id as f64).into());
}
