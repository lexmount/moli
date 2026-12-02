use std::collections::HashSet;

use super::*;
use crate::{dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT, util::RealmObjectHandle};

const DETACHED_TREE_WRAPPERS_SLOT: &str = "__moliDetachedTreeWrappers";

pub(crate) struct DetachedNodeSweep {
    groups: Vec<DetachedNodeGroup>,
}

struct DetachedNodeGroup {
    nodes: Vec<DomHandle>,
    wrappers: Vec<ReflectorId>,
}

impl DetachedNodeSweep {
    pub(crate) fn has_wrappers(&self) -> bool {
        self.groups.iter().any(|group| !group.wrappers.is_empty())
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge) fn extend_detached_node_roots(
        &self,
        roots: &mut HashSet<DomHandle>,
    ) {
        let collections = self.static_handle_collections.borrow();
        roots.extend(
            collections
                .handles
                .values()
                .flat_map(|nodes| nodes.iter())
                .copied(),
        );
        roots.extend(
            self.live_collections
                .descriptors
                .values()
                .map(|descriptor| descriptor.root),
        );
        // getComputedStyle() returns distinct objects, so the canonical
        // wrapper caches cannot determine whether these handles are live.
        roots.extend(
            self.reflector_handles
                .iter()
                .filter_map(|handle| match handle {
                    BridgeHandle::ComputedStyle(node, _) => Some(*node),
                    _ => None,
                }),
        );
    }

    pub(in crate::native_bridge) fn prepare_detached_node_sweep(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        trees: Vec<Vec<DomHandle>>,
    ) -> DetachedNodeSweep {
        let isolated_caches: Vec<_> = self.isolated_wrapper_caches().collect();
        let mut default_cache = self.default_world_wrapper_cache.borrow_mut();
        let mut groups = Vec::new();
        let context = scope.get_current_context();
        let group_key = moli_v8_util::private_key(scope, DETACHED_TREE_WRAPPERS_SLOT);
        'tree: for nodes in trees {
            let mut ids = Vec::new();
            let mut objects = Vec::new();
            for id in nodes
                .iter()
                .copied()
                .flat_map(ReflectorId::for_node_wrappers)
            {
                if isolated_caches
                    .iter()
                    .any(|cache| cache.borrow().wrappers.get(&id).is_some())
                {
                    continue 'tree;
                }
                let Some(entry) = default_cache.wrappers.get(&id) else {
                    continue;
                };
                let Some(object) = entry.wrapper.to_local(scope) else {
                    continue 'tree;
                };
                if !entry.wrapper.is_strong()
                    || object.get_creation_context(scope) != Some(context)
                    || crate::util::get_private_value(scope, object, DOM_PARSER_FOREIGN_NODE_SLOT)
                        .is_some()
                {
                    // In addition to other realms, DOMParser objects may
                    // retain their paired native tree by handle.
                    continue 'tree;
                }
                ids.push(id);
                objects.push(object.into());
            }

            // A live wrapper makes its entire tree and the other wrappers
            // reachable. Use a V8 edge so a dead tree still dies as a group.
            if let Some(key) = group_key.filter(|_| objects.len() > 1) {
                let group = v8::Array::new_with_elements(scope, &objects);
                for (index, object) in objects.iter().enumerate() {
                    let object = v8::Local::<v8::Object>::try_from(*object).expect("node wrapper");
                    if object.set_private(scope, key, group.into()) != Some(true) {
                        for value in &objects[..index] {
                            let object =
                                v8::Local::<v8::Object>::try_from(*value).expect("node wrapper");
                            let _ = object.delete_private(scope, key);
                        }
                        continue 'tree;
                    }
                }
            } else if objects.len() > 1 {
                continue;
            }

            for (&id, object) in ids.iter().zip(objects) {
                let object = v8::Local::<v8::Object>::try_from(object).expect("node wrapper");
                let entry = default_cache
                    .wrappers
                    .get_mut(&id)
                    .expect("prepared node wrapper");
                entry.wrapper = RealmObjectHandle::weak(scope, object);
            }
            groups.push(DetachedNodeGroup {
                nodes,
                wrappers: ids,
            });
        }
        DetachedNodeSweep { groups }
    }

    pub(in crate::native_bridge) fn finish_detached_node_sweep(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        sweep: DetachedNodeSweep,
    ) -> Vec<DomHandle> {
        let mut collected = Vec::new();
        let mut collected_wrappers = HashSet::new();
        let mut cache = self.default_world_wrapper_cache.borrow_mut();
        let group_key = moli_v8_util::private_key(scope, DETACHED_TREE_WRAPPERS_SLOT);
        for group in sweep.groups {
            let mut live_wrappers = 0;
            for id in &group.wrappers {
                let entry = cache.wrappers.get_mut(id).expect("prepared node wrapper");
                if let Some(object) = entry.wrapper.to_local(scope) {
                    if let Some(key) = group_key.filter(|_| group.wrappers.len() > 1) {
                        let _ = object.delete_private(scope, key);
                    }
                    entry.wrapper = RealmObjectHandle::Strong(v8::Global::new(scope, object));
                    live_wrappers += 1;
                }
            }
            if live_wrappers == 0 {
                collected_wrappers.extend(group.wrappers);
                collected.extend(group.nodes);
            } else {
                debug_assert_eq!(live_wrappers, group.wrappers.len());
            }
        }

        if !collected_wrappers.is_empty() {
            cache
                .wrappers
                .retain(|id, _| !collected_wrappers.contains(&id));
            cache.wrappers.compact();
        }
        collected.sort_unstable_by_key(|handle| handle.index());
        collected
    }
}
