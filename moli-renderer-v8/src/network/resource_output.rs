use std::sync::Arc;

use parking_lot::Mutex;

use super::interception_output::ResourceInterceptionContext;
use crate::types::{ScriptNetworkOutput, ScriptNetworkOutputItem};

#[derive(Debug, Default)]
struct ResourceNetworkState {
    pending: Vec<ScriptNetworkOutputItem>,
    activity_epoch: u64,
    adopted: Option<ResourceNetworkOutput>,
}

/// A producer's immutable protocol route and the Page's shared diagnostic log.
/// Standalone Documents retain the same facts without a CDP/task-queue port.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResourceNetworkOutput {
    state: Arc<Mutex<ResourceNetworkState>>,
    protocol: Option<ResourceInterceptionContext>,
}

impl ResourceNetworkOutput {
    pub(crate) fn set_protocol(&mut self, protocol: Option<ResourceInterceptionContext>) {
        self.protocol = protocol;
    }

    pub(crate) fn protocol(&self) -> Option<ResourceInterceptionContext> {
        self.protocol.clone()
    }

    pub(crate) fn publish(&self, mut item: ScriptNetworkOutputItem) -> bool {
        {
            let mut state = self.state.lock();
            if let Some(output) = state.adopted.clone() {
                drop(state);
                return output.publish(item);
            }
            state.activity_epoch = state.activity_epoch.wrapping_add(1);
            if let Some(ResourceInterceptionContext::Document {
                source_document,
                output,
            }) = &self.protocol
            {
                let record = output.network_record(*source_document, &mut item);
                state.pending.push(item);
                drop(state);
                return output.publish_record(record);
            }
            state.pending.push(item.clone());
        }
        self.protocol
            .as_ref()
            .is_none_or(|output| output.publish_network(item))
    }

    /// Navigation speculation starts before its Document exists. Commit moves
    /// the buffered prefix and all future facts to that Document's output.
    pub(crate) fn adopt_into(&self, output: Self) {
        assert!(!Arc::ptr_eq(&self.state, &output.state));
        let mut state = self.state.lock();
        if let Some(current) = &state.adopted {
            assert!(Arc::ptr_eq(&current.state, &output.state));
            return;
        }
        for item in state.pending.drain(..) {
            output.publish(item);
        }
        state.adopted = Some(output);
    }

    /// Page-owned API producers already publish through their active turn.
    pub(crate) fn record(&self, item: ScriptNetworkOutputItem) {
        self.state.lock().pending.push(item);
    }

    pub(crate) fn note_activity(&self) {
        let mut state = self.state.lock();
        state.activity_epoch = state.activity_epoch.wrapping_add(1);
    }

    pub(crate) fn activity_epoch(&self) -> u64 {
        self.state.lock().activity_epoch
    }

    pub(crate) fn take(&self) -> ScriptNetworkOutput {
        ScriptNetworkOutput::from_items(std::mem::take(&mut self.state.lock().pending))
    }
}
