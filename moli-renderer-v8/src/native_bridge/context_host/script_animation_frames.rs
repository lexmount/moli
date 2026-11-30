//! Script playback state for the shared rendering opportunity.

use super::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentTaskTarget, WindowExecutionContextOwner,
};
use crate::{
    context_bootstrap::{
        animation_playback_document, current_performance_time_origin,
        publish_document_timeline_sample, sample_script_animation_frame,
    },
    document_runtime::DomHandle,
};
use moli_webapi::animation::animation_creation_order;
use std::collections::BTreeMap;
#[derive(Default)]
pub(super) struct ScriptAnimationFrames {
    providers: Vec<AnimationFrameProvider>,
}

struct AnimationFrameProvider {
    dispatch_scope: OwnerDispatchScope,
    owner: WindowExecutionContextOwner,
    playback_animations: BTreeMap<u64, v8::Global<v8::Object>>,
}

impl ScriptAnimationFrames {
    pub(super) fn retire_owner(&mut self, owner: WindowExecutionContextOwner) {
        self.providers.retain(|provider| provider.owner != owner);
    }

    fn provider_mut(
        &mut self,
        owner: WindowExecutionContextOwner,
    ) -> Option<&mut AnimationFrameProvider> {
        self.providers
            .iter_mut()
            .find(|provider| provider.owner == owner)
    }

    fn ensure_provider(
        &mut self,
        owner: WindowExecutionContextOwner,
        dispatch_scope: OwnerDispatchScope,
    ) -> &mut AnimationFrameProvider {
        if !self
            .providers
            .iter()
            .any(|provider| provider.owner == owner)
        {
            self.providers.push(AnimationFrameProvider {
                dispatch_scope,
                owner,
                playback_animations: BTreeMap::new(),
            });
        }
        self.provider_mut(owner).expect("provider was inserted")
    }
}

impl PageScriptHost {
    pub(crate) fn queue_script_animation_frame<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        document: DomHandle,
        animation: v8::Local<'s, v8::Object>,
    ) {
        let Some(target) = self.window_document_task_target_for_node(scope, document) else {
            return;
        };
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let order = animation_creation_order(scope, animation);
        self.script_animation_frames
            .ensure_provider(owner, dispatch_scope)
            .playback_animations
            .entry(order)
            .or_insert_with(|| v8::Global::new(scope, animation));
        self.request_document_frame();
    }

    pub(crate) fn remove_script_animation_frame(&mut self, order: u64) {
        for provider in &mut self.script_animation_frames.providers {
            provider.playback_animations.remove(&order);
        }
    }

    pub(crate) fn has_pending_script_animation_frame(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.rendering_target_is_runnable(target)
            && self
                .script_animation_frames
                .providers
                .iter()
                .any(|provider| {
                    provider.dispatch_scope == target.dispatch_scope()
                        && !provider.playback_animations.is_empty()
                        && self.current_window_execution_context_owner(provider.dispatch_scope)
                            == Some(provider.owner)
                })
    }

    pub(crate) fn sample_animations_for_frame(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        frame_epoch_ms: f64,
    ) -> bool {
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return false;
        };
        let Some((document, context)) =
            self.resolve_current_rendering_update_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let previous = dispatch_scope.enter(scope);
        let timestamp = moli_time::relative_dom_time_millis(
            frame_epoch_ms,
            current_performance_time_origin(scope),
        );
        publish_document_timeline_sample(scope, document, timestamp);
        let invoked = self.sample_document_frame_animations(
            scope,
            host_ptr,
            target,
            owner,
            document,
            frame_epoch_ms,
            false,
        );
        dispatch_scope.restore(scope, previous);
        invoked
    }

    fn sample_document_frame_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
        document: DomHandle,
        frame_epoch_ms: f64,
        sample_css: bool,
    ) -> bool {
        let sampled_playback =
            self.sample_script_animations(scope, host_ptr, target, owner, document);
        if sample_css
            || sampled_playback
            || self
                .animation_playback_events
                .rendering
                .contains_key(&target)
        {
            self.dispatch_authorized_animation_events(
                scope,
                host_ptr,
                target,
                frame_epoch_ms,
                sample_css,
            )
        } else {
            false
        }
    }

    fn sample_script_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        owner: WindowExecutionContextOwner,
        document: DomHandle,
    ) -> bool {
        let Some(provider) = self.script_animation_frames.provider_mut(owner) else {
            return false;
        };
        let animations = std::mem::take(&mut provider.playback_animations);
        let sampled = !animations.is_empty();
        for (order, animation) in animations {
            if self
                .resolve_current_rendering_update_context(scope, target)
                .is_none()
            {
                break;
            }
            let object = v8::Local::new(scope, &animation);
            if animation_playback_document(scope, object) != Some((host_ptr, document))
                || !sample_script_animation_frame(scope, object)
            {
                continue;
            }
            // A ready promise can consult an author-defined then property and
            // move the animation to another timeline while this frame runs.
            if animation_playback_document(scope, object) == Some((host_ptr, document))
                && let Some(provider) = self.script_animation_frames.provider_mut(owner)
            {
                provider
                    .playback_animations
                    .entry(order)
                    .or_insert(animation);
            }
        }
        if self
            .script_animation_frames
            .provider_mut(owner)
            .is_some_and(|provider| !provider.playback_animations.is_empty())
        {
            self.request_document_frame();
        }
        sampled
    }
}
