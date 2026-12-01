use std::collections::BTreeMap;

use futures_util::{
    FutureExt, StreamExt,
    future::{LocalBoxFuture, Shared, join_all},
    stream::FuturesUnordered,
};
use moli_protocol::automation::{
    AutomationContext, DevToolsSessionId, DevToolsTargetId, FrontendProtocol,
};
use moli_protocol_webdriver_bidi::{
    BidiConnectionState, BidiEventSourceHookPlan, script_realm_created_event,
};
use serde_json::Value;

use super::{
    CdpScheduler, apply_bidi_non_runtime_source_hooks, replay_contexts_for_new_subscription,
};

type RuntimeInstallation = Shared<LocalBoxFuture<'static, ()>>;

#[derive(Default)]
pub(super) struct BidiSubscriptionWork {
    runtime_installations: BTreeMap<Option<String>, RuntimeInstallation>,
    pending: FuturesUnordered<LocalBoxFuture<'static, BidiSubscriptionReady>>,
}

pub(in crate::protocol_server) struct BidiSubscriptionReady {
    pub(super) subscription_id: String,
    pub(super) response: Value,
    pub(super) inventory: Vec<(Option<String>, Vec<Value>)>,
}

impl BidiSubscriptionWork {
    pub(super) fn retire_runtime_installations(&mut self, plan: &BidiEventSourceHookPlan) {
        // A later subscription must use the next installation. Earlier
        // subscribers still own their copies of this receipt.
        if plan.runtime_events_disabled() {
            self.runtime_installations.remove(&None);
        }
        for context in plan.runtime_disabled_contexts().unwrap_or_default() {
            self.runtime_installations.remove(&Some(context.clone()));
        }
    }

    pub(super) fn start(
        &mut self,
        scheduler: &mut CdpScheduler,
        bidi: &mut BidiConnectionState,
        plan: Option<&BidiEventSourceHookPlan>,
        response: Value,
        previous_realm_contexts: Option<Vec<String>>,
        channel: Option<&str>,
    ) -> bool {
        let subscription_id = response["result"]["subscription"]
            .as_str()
            .expect("accepted BiDi subscription owns an ID")
            .to_owned();
        let session_id = bidi
            .session_id()
            .expect("accepted BiDi subscription owns a session")
            .to_owned();
        self.runtime_installations
            .retain(|_, installation| installation.peek().is_none());
        let mut network = None;
        if let Some(plan) = plan {
            if let Some(contexts) = plan.runtime_contexts() {
                for target in scoped_contexts(contexts) {
                    if self.runtime_installations.contains_key(&target) {
                        continue;
                    }
                    if let Some(receipt) =
                        scheduler.publish_bidi_runtime_listener(target.as_deref())
                    {
                        match &target {
                            Some(target) => bidi.record_bidi_runtime_event_source_opened(target),
                            None => bidi.record_bidi_runtime_events_opened(),
                        }
                        let installation = async move {
                            let _ = receipt.await;
                        }
                        .boxed_local()
                        .shared();
                        self.runtime_installations.insert(target, installation);
                    }
                }
            }
            if plan
                .network_contexts()
                .is_some_and(|contexts| contexts.is_empty())
            {
                network = Some(scheduler.publish_bidi_root_network_listener());
            }
            apply_bidi_non_runtime_source_hooks(scheduler, bidi, plan);
        }
        let listeners = bidi
            .runtime_contexts_for_bidi_subscription(&subscription_id)
            .map(|scope| {
                self.runtime_installations
                    .iter()
                    .filter(|(target, _)| {
                        target
                            .as_ref()
                            .is_none_or(|target| scope.is_empty() || scope.contains(target))
                    })
                    .map(|(_, installation)| installation.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let replay_scope = replay_contexts_for_new_subscription(
            bidi.replay_contexts_for_bidi_event_on_channel("script.realmCreated", channel),
            previous_realm_contexts,
        );
        if listeners.is_empty() && network.is_none() && replay_scope.is_none() {
            return false;
        }
        if replay_scope.is_some() {
            bidi.begin_bidi_realm_replay(&subscription_id);
        }
        let owner = scheduler.bidi_realm_inventory_owner();
        self.pending.push(
            async move {
                join_all(listeners).await;
                if let Some(network) = network {
                    let _ = network.await;
                }
                let mut inventory = Vec::new();
                if let Some(scope) = replay_scope {
                    let receipts = scoped_contexts(&scope).filter_map(|target| {
                        let context = AutomationContext {
                            protocol: FrontendProtocol::WebDriverBidi,
                            session_id: Some(DevToolsSessionId::from(session_id.clone())),
                            target_id: target.as_deref().map(DevToolsTargetId::from),
                            browser_context_id: None,
                        };
                        Some((target, owner(context)?))
                    });
                    for (target, receipt) in receipts.collect::<Vec<_>>() {
                        if let Ok(realms) = receipt.await {
                            inventory.push((
                                target,
                                realms
                                    .iter()
                                    .filter_map(script_realm_created_event)
                                    .collect(),
                            ));
                        }
                    }
                }
                BidiSubscriptionReady {
                    subscription_id,
                    response,
                    inventory,
                }
            }
            .boxed_local(),
        );
        true
    }

    pub(super) async fn recv_ready(&mut self) -> BidiSubscriptionReady {
        if self.pending.is_empty() {
            return std::future::pending().await;
        }
        self.pending.next().await.expect("active BiDi subscription")
    }
}

fn scoped_contexts(contexts: &[String]) -> impl Iterator<Item = Option<String>> {
    std::iter::once(None)
        .filter(|_| contexts.is_empty())
        .chain(contexts.iter().cloned().map(Some))
}
