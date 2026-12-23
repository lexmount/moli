use super::super::{BridgeIdentityStore, NativeBridgeBindings, abort, traversal};
use super::NativeDomBridge;

impl NativeDomBridge {
    pub(crate) fn new(bindings: NativeBridgeBindings) -> Self {
        Self {
            bindings,
            identity: BridgeIdentityStore::default(),
            abort: abort::AbortStore::default(),
            web_mcp: crate::context_bootstrap::web_mcp::ModelContextStore::default(),
            traversal: traversal::TraversalStore::default(),
        }
    }
}
