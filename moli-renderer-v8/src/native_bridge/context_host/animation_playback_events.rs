use std::collections::HashMap;

use crate::context_bootstrap::dispatch_simple_event_target_event;
use crate::document_runtime::DomHandle;
use crate::page_task_queue::{
    RendererPageAnimationPlaybackEventTask, RendererPageAnimationPlaybackEventTaskId,
};
use crate::pending_ledger::PendingLedger;
use moli_webapi::animation::animation_creation_order;

use super::{PageScriptHost, WindowDocumentTaskTarget, WindowExecutionContextIdentity};

#[derive(Default)]
pub(super) struct AnimationPlaybackEvents {
    pub(super) rendering: HashMap<WindowDocumentTaskTarget, Vec<AnimationPlaybackEvent>>,
    pub(super) collecting: Option<WindowDocumentTaskTarget>,
    tasks: PendingLedger<
        RendererPageAnimationPlaybackEventTaskId,
        (),
        AnimationPlaybackEvent,
        WindowExecutionContextIdentity,
    >,
}

pub(super) struct AnimationPlaybackEvent {
    animation: v8::Global<v8::Object>,
    event: v8::Global<v8::Object>,
    event_type: &'static str,
    pub(super) scheduled_time: Option<f64>,
    pub(super) animation_order: u64,
}

impl AnimationPlaybackEvent {
    pub(super) fn dispatch(self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        let animation = v8::Local::new(scope, &self.animation);
        let Some(context) = animation.get_creation_context(scope) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let event = v8::Local::new(scope, &self.event);
        dispatch_simple_event_target_event(scope, animation, self.event_type, event);
        true
    }
}

impl PageScriptHost {
    pub(crate) fn queue_animation_playback_event<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        animation: v8::Local<'s, v8::Object>,
        event: v8::Local<'s, v8::Object>,
        event_type: &'static str,
        timing_document: Option<DomHandle>,
        scheduled_time: Option<f64>,
    ) {
        let Some(sender) = self.page_dom_manipulation_sender().cloned() else {
            return;
        };
        let playback_event = AnimationPlaybackEvent {
            animation: v8::Global::new(scope, animation),
            event: v8::Global::new(scope, event),
            event_type,
            scheduled_time,
            animation_order: animation_creation_order(scope, animation),
        };
        if let Some(document) = timing_document {
            let Some(dispatch_scope) = self.owner_dispatch_scope_for_node(document) else {
                return;
            };
            if self.window_document_handle_for_dispatch_scope(dispatch_scope) != Some(document) {
                return;
            }
            let Some(target) =
                self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            else {
                return;
            };
            self.animation_playback_events
                .rendering
                .entry(target)
                .or_default()
                .push(playback_event);
            if self.animation_playback_events.collecting != Some(target)
                && !self.queue_animation_event_phase(target)
            {
                self.animation_playback_events.rendering.remove(&target);
            }
        } else if let Some(target) = self.current_runtime_window_execution_context_identity(scope) {
            let id = self
                .animation_playback_events
                .tasks
                .insert(target, (), playback_event);
            if sender.send_animation_playback_event(target, id).is_err() {
                self.animation_playback_events.tasks.remove(id);
            }
        }
    }

    pub(crate) fn dispatch_animation_playback_event_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: RendererPageAnimationPlaybackEventTask,
    ) -> bool {
        let target = task.owner().target();
        let Some(event) =
            self.animation_playback_events
                .tasks
                .remove_exact(task.task_id(), target, ())
        else {
            return false;
        };
        self.window_execution_context_identity_is_current(target)
            && event.into_payload().dispatch(scope)
    }
}
