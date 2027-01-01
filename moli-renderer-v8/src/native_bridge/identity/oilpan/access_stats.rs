//! Diagnostic builds only. Count synchronous reads on the renderer thread,
//! never work on cppgc's marker threads. Take differences between two
//! explicit GC boundaries in a fresh single-page process. Counters include
//! every graph on this thread, even if the current page navigates.
use std::cell::Cell;

macro_rules! counters {
    ($($name:ident),+ $(,)?) => {
        struct Counters {
            $($name: Cell<u64>,)+
        }

        thread_local! {
            static COUNTERS: Counters = const { Counters {
                $($name: Cell::new(0),)+
            } };
        }

        $(
            #[inline]
            pub(super) fn $name() {
                COUNTERS.with(|stats| {
                    let count = &stats.$name;
                    count.set(count.get().wrapping_add(1));
                });
            }
        )+

        pub(super) fn report(graph: u64) {
            COUNTERS.with(|stats| {
                eprintln!(
                    concat!("DOM_ACCESS,graph={}", $(",", stringify!($name), "={}"),+),
                    graph, $(stats.$name.get()),+
                );
            });
        }
    };
}

counters!(
    lookup,
    pin,
    weak_slot,
    follow,
    tree_follow,
    receiver,
    document_hit,
    edit_hit,
    edit_miss,
    link_document,
    issued_new,
    deferred_new,
    traced_id,
    traced_value,
    export_id,
    late_id,
    bind_wrapper,
);
