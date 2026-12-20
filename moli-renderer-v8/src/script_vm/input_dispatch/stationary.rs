use super::*;

impl ScriptVm {
    /// Resolve one stationary sample. Never loop on listener mutations, even
    /// when a listener forces synchronous layout.
    pub(in crate::script_vm) fn refresh_stationary_pointer(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
    ) -> Result<bool> {
        let host = unsafe { &*runtime_ptr };
        let Some(sample) = host.uncaptured_hover_sample() else {
            return Ok(false);
        };
        let id = sample.pointer.pointer_id;
        let position = InputPosition::headless(sample.position.0, sample.position.1);
        let hit = match input_surface_hit_test(
            host,
            host.document_handle(),
            position.layout_point(),
            InputHitTestPolicy::INTERACTIVE,
            InputHitTestMode::Mouse,
        ) {
            Err(moli_layout::LayoutError::NoLayoutSnapshot) => InputSurfaceHit::default(),
            result => result?,
        };
        let next = hit.input.map_or(BoundaryOrigin::None, BoundaryOrigin::Hit);
        let changed = host.pointer_origin(id) != next || host.mouse_origin() != next;
        let sample = changed.then(|| sample.clone());
        unsafe { &mut *runtime_ptr }.set_stationary_hover(hit.hover_source());
        let Some(sample) = sample else {
            return Ok(false);
        };
        Self::dispatch_hover_boundaries(scope, runtime_ptr, &sample, hit.input);
        Ok(true)
    }

    pub(super) fn dispatch_hover_boundaries(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        sample: &HoverSample,
        target: Option<InputHit>,
    ) {
        let position = InputPosition::headless(sample.position.0, sample.position.1);
        let pointer = HoveringPointerInput {
            position,
            button: -1,
            buttons: sample.buttons,
            pointer: &sample.pointer,
            modifiers: sample.modifiers,
        };
        pointer.update_boundary(scope, runtime_ptr, target);
        if let Some(hit) = target {
            unsafe { &mut *runtime_ptr }.restore_stationary_mouse_target(hit);
        }
        update_mouse_boundary(
            scope,
            runtime_ptr,
            target,
            position,
            0,
            sample.buttons,
            sample.modifiers,
        );
    }
}
