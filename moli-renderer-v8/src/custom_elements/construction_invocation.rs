use super::reactions::enter_custom_element_reaction;

use super::super::native_bridge::PageScriptHost;
use crate::script_vm::perform_window_microtask_checkpoint;

pub(super) enum CustomElementConstructorInvocation {
    Created(v8::Global<v8::Object>),
    Exception(v8::Global<v8::Value>),
    Empty,
}

pub(super) fn invoke_custom_element_constructor(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    constructor: v8::Local<'_, v8::Function>,
) -> CustomElementConstructorInvocation {
    let invocation = {
        let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
        let mut scope = try_catch.init();
        let created = {
            let _reaction = enter_custom_element_reaction(host_ptr);
            crate::script_execution::construct(&mut scope, constructor, &[])
        };
        match created {
            Ok(object) => {
                CustomElementConstructorInvocation::Created(v8::Global::new(&scope, object))
            }
            Err(_) if moli_v8_util::js::propagate_termination(&mut scope) => {
                return CustomElementConstructorInvocation::Empty;
            }
            Err(_) if scope.has_caught() => scope
                .exception()
                .map(|exception| {
                    CustomElementConstructorInvocation::Exception(v8::Global::new(
                        &scope, exception,
                    ))
                })
                .unwrap_or(CustomElementConstructorInvocation::Empty),
            Err(_) => CustomElementConstructorInvocation::Empty,
        }
    };

    // Cleaning up a constructor call checkpoints only when its caller left no
    // JavaScript on the stack. Parser construction must do this before result
    // validation, while createElement() and document.write() called from script
    // must leave the queued microtasks for that outer script's completion.
    if can_perform_custom_element_microtask_checkpoint(scope) {
        perform_window_microtask_checkpoint(scope);
    }
    invocation
}

pub(super) use crate::script_execution::can_perform_script_cleanup_checkpoint as can_perform_custom_element_microtask_checkpoint;
