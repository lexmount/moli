//! Script playback state for the shared rendering opportunity.

use super::css_animations::StyleStamp;
use super::{
    OwnerDispatchScope, PageScriptHost, WindowDocumentTaskTarget, WindowExecutionContextOwner,
};
use crate::{
    context_bootstrap::{
        animation_playback_document, current_performance_time_origin,
        publish_document_timeline_sample, remove_replaced_animations_on_element,
        sample_script_animation_frame,
    },
    document_runtime::DomHandle,
};
use moli_webapi::animation::animation_creation_order;
use std::collections::{BTreeMap, HashSet};
#[derive(Default)]
pub(super) struct ScriptAnimationFrames {
    providers: Vec<AnimationFrameProvider>,
}

struct AnimationFrameProvider {
    dispatch_scope: OwnerDispatchScope,
    owner: WindowExecutionContextOwner,
    playback_animations: BTreeMap<u64, v8::Global<v8::Object>>,
    replacement_targets: HashSet<DomHandle>,
    replacement_check_pending: bool,
    replacement_style_stamp: Option<StyleStamp>,
}

impl AnimationFrameProvider {
    fn needs_replacement_check(&self, stamp: StyleStamp) -> bool {
        !self.replacement_targets.is_empty()
            && (self.replacement_check_pending || self.replacement_style_stamp != Some(stamp))
    }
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
                replacement_targets: HashSet::new(),
                replacement_check_pending: false,
                replacement_style_stamp: None,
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

    pub(crate) fn track_animation_replacement_target(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
    ) {
        let Some(document) = self.dom_host().owner_document_handle(element) else {
            return;
        };
        let Some(target) = self.window_document_task_target_for_node(scope, document) else {
            return;
        };
        let dispatch_scope = target.dispatch_scope();
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let provider = self
            .script_animation_frames
            .ensure_provider(owner, dispatch_scope);
        provider.replacement_targets.insert(element);
        provider.replacement_check_pending = true;
        self.request_document_frame();
    }

    pub(super) fn remove_replaced_document_animations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
    ) {
        let Some(owner) = self.current_window_execution_context_owner(target.dispatch_scope())
        else {
            return;
        };
        let stamp = self.animation_style_stamp(document);
        let Some(provider) = self.script_animation_frames.provider_mut(owner) else {
            return;
        };
        if !provider.needs_replacement_check(stamp) {
            return;
        }
        provider.replacement_check_pending = false;
        let mut targets = std::mem::take(&mut provider.replacement_targets);
        targets.retain(|&element| {
            self.dom_host().owner_document_handle(element) == Some(document)
                && remove_replaced_animations_on_element(scope, host_ptr, element)
        });
        let stamp = self.animation_style_stamp(document);
        if let Some(provider) = self.script_animation_frames.provider_mut(owner) {
            provider.replacement_targets.extend(targets);
            provider.replacement_style_stamp = Some(stamp);
        }
    }

    pub(super) fn queue_animation_replacement_style_changes(&mut self) {
        let changed = self
            .script_animation_frames
            .providers
            .iter()
            .filter(|provider| !provider.replacement_targets.is_empty())
            .filter_map(|provider| {
                let dispatch_scope = provider.dispatch_scope;
                if self.current_window_execution_context_owner(dispatch_scope)
                    != Some(provider.owner)
                {
                    return None;
                }
                let document = self.window_document_handle_for_dispatch_scope(dispatch_scope)?;
                let target =
                    self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
                (provider.replacement_style_stamp != Some(self.animation_style_stamp(document)))
                    .then_some(target)
            })
            .collect::<Vec<_>>();
        for target in changed {
            self.queue_animation_event_phase(target);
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
                        && (!provider.playback_animations.is_empty()
                            || provider.replacement_check_pending)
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
        let style_stamp = self.animation_style_stamp(document);
        let check_replacements = self
            .script_animation_frames
            .provider_mut(owner)
            .is_some_and(|provider| provider.needs_replacement_check(style_stamp));
        if sample_css
            || sampled_playback
            || check_replacements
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
