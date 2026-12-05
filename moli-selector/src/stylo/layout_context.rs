use std::{marker::PhantomData, rc::Rc};

use style::{
    Atom,
    animation::DocumentAnimationSet,
    context::{
        RegisteredSpeculativePainter, RegisteredSpeculativePainters, SharedStyleContext,
        StyleSystemOptions,
    },
    selector_parser::SnapshotMap,
    shared_lock::StylesheetGuards,
    stylist::Stylist,
    thread_state::{self, ThreadState},
    traversal_flags::TraversalFlags,
};

/// Shared setup for demand-driven style resolution with host-owned snapshots.
pub fn layout_style_context<'a>(
    stylist: &'a Stylist,
    guards: StylesheetGuards<'a>,
    snapshot_map: &'a SnapshotMap,
) -> SharedStyleContext<'a> {
    SharedStyleContext {
        stylist,
        visited_styles_enabled: false,
        // Demand-driven resolution can skip ancestors that a full traversal
        // would have marked ineligible for cousin sharing.
        options: StyleSystemOptions {
            disable_style_sharing_cache: true,
            ..Default::default()
        },
        guards,
        current_time_for_animations: 0.0,
        traversal_flags: TraversalFlags::SkipAnimationUpdates,
        snapshot_map,
        animations: DocumentAnimationSet::default(),
        registered_speculative_painters: &NoPainters,
    }
}

struct NoPainters;

impl RegisteredSpeculativePainters for NoPainters {
    fn get(&self, _name: &Atom) -> Option<&dyn RegisteredSpeculativePainter> {
        None
    }
}

/// Marks rendering work on the calling thread, including nested style passes.
pub struct StyloLayoutThreadGuard {
    entered: bool,
    thread: PhantomData<Rc<()>>,
}

impl StyloLayoutThreadGuard {
    pub fn enter() -> Self {
        let entered = !thread_state::get().contains(ThreadState::LAYOUT);
        if entered {
            thread_state::enter(ThreadState::LAYOUT);
        }
        Self {
            entered,
            thread: PhantomData,
        }
    }
}

impl Drop for StyloLayoutThreadGuard {
    fn drop(&mut self) {
        if self.entered {
            thread_state::exit(ThreadState::LAYOUT);
        }
    }
}
