use super::*;

impl ScriptVm {
    /// Resolve one stationary sample. Never loop on listener mutations, even
    /// when a listener forces synchronous layout.
    pub(in crate::script_vm) fn refresh_stationary_pointer(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
    ) -> Result<bool> {
        let host = unsafe { &*runtime_ptr };
        let Some(sample) = host.hover_sample() else {
            return Ok(false);
        };
        let id = sample.pointer.pointer_id;
        if host.active_pointer_capture_target(id).is_some()
            || host.pending_pointer_capture_target(id).is_some()
        {
            return Ok(false);
        }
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
        let next = hit.target.map_or(BoundaryOrigin::None, BoundaryOrigin::Hit);
        let changed = host.pointer_origin(id) != next || host.mouse_origin() != next;
        let sample = changed.then(|| sample.clone());
        unsafe { &mut *runtime_ptr }.set_stationary_hover(hit.hover_source());
        let Some(sample) = sample else {
            return Ok(false);
        };
        let host = unsafe { &mut *runtime_ptr };
        if let Some(document) = hit
            .target
            .and_then(|target| InputDocument::for_target(host, target))
        {
            host.set_pointer_active_document(id, document.owner);
        }
        let geometry = host.published_frame_geometry();
        let pointer = PreparedPointerEvent {
            coordinates: position.coordinates(None),
            button: -1,
            buttons: sample.buttons,
            pointer: &sample.pointer,
            modifiers: sample.modifiers,
        };
        pointer.update_boundary(
            scope,
            runtime_ptr,
            hit.target,
            position,
            geometry.as_deref(),
        );
        update_mouse_boundary(
            scope,
            runtime_ptr,
            hit.target,
            position,
            geometry.as_deref(),
            0,
            sample.buttons,
            sample.modifiers,
        );
        Ok(true)
    }
}
