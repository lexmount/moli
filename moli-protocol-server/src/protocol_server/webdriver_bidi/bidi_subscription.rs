use futures_util::{
    FutureExt, StreamExt,
    future::{LocalBoxFuture, join_all},
    stream::FuturesUnordered,
};
use moli_protocol::automation::{
    AutomationContext, DevToolsSessionId, DevToolsTargetId, FrontendProtocol,
};
use moli_protocol_webdriver_bidi::{
    BidiConnectionState, BidiEventSource, BidiEventSourceHookPlan, script_realm_created_event,
};
use serde_json::Value;

use super::{CdpScheduler, apply_bidi_non_runtime_source_hooks};

#[derive(Default)]
pub(super) struct BidiSubscriptionWork {
    pending: FuturesUnordered<LocalBoxFuture<'static, BidiSubscriptionReady>>,
}

pub(in crate::protocol_server) struct BidiSubscriptionReady {
    pub(super) subscription_id: String,
    pub(super) response: Value,
    pub(super) inventory: Vec<(Option<String>, Vec<Value>)>,
}

impl BidiSubscriptionWork {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) fn start(
        &mut self,
        scheduler: &mut CdpScheduler,
        bidi: &mut BidiConnectionState,
        plan: Option<&BidiEventSourceHookPlan>,
        response: Value,
    ) -> bool {
        let subscription_id = response["result"]["subscription"]
            .as_str()
            .expect("accepted BiDi subscription owns an ID")
            .to_owned();
        let session_id = bidi
            .session_id()
            .expect("accepted BiDi subscription owns a session")
            .to_owned();
        bidi.settle_bidi_event_source_installations();
        if let Some(plan) = plan {
            if let Some(contexts) = plan.runtime_contexts() {
                for target in scoped_contexts(contexts) {
                    if bidi.needs_bidi_event_source_installation(BidiEventSource::Runtime, target)
                        && let Some(receipt) = scheduler.publish_bidi_runtime_listener(target)
                    {
                        bidi.record_bidi_event_source_installation(
                            BidiEventSource::Runtime,
                            target,
                            receipt,
                        );
                    }
                }
            }
            if plan
                .network_contexts()
                .is_some_and(|contexts| contexts.is_empty())
                && bidi.needs_bidi_event_source_installation(BidiEventSource::Network, None)
            {
                bidi.record_bidi_event_source_installation(
                    BidiEventSource::Network,
                    None,
                    scheduler.publish_bidi_root_network_listener(),
                );
            }
            apply_bidi_non_runtime_source_hooks(scheduler, bidi, plan);
        }
        let listeners = bidi.bidi_event_source_installations_for_subscription(&subscription_id);
        let replay_scope = bidi.realm_replay_contexts_for_bidi_subscription(&subscription_id);
        if listeners.is_empty() && replay_scope.is_none() {
            return false;
        }
        if replay_scope.is_some() {
            bidi.begin_bidi_realm_replay(&subscription_id);
        }
        let owner = scheduler.bidi_realm_inventory_owner();
        self.pending.push(
            async move {
                join_all(listeners.into_iter().map(|receipt| receipt.wait())).await;
                let mut inventory = Vec::new();
                if let Some(scope) = replay_scope {
                    let receipts = scoped_contexts(&scope).filter_map(|target| {
                        let context = AutomationContext {
                            protocol: FrontendProtocol::WebDriverBidi,
                            session_id: Some(DevToolsSessionId::from(session_id.clone())),
                            target_id: target.map(DevToolsTargetId::from),
                            browser_context_id: None,
                        };
                        Some((target.map(str::to_owned), owner(context)?))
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
        if self.is_empty() {
            return std::future::pending().await;
        }
        self.pending.next().await.expect("active BiDi subscription")
    }
}

fn scoped_contexts(contexts: &[String]) -> impl Iterator<Item = Option<&str>> {
    std::iter::once(None)
        .filter(|_| contexts.is_empty())
        .chain(contexts.iter().map(|context| Some(context.as_str())))
}
