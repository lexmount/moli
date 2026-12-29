//! A projection attempt can produce temporary records and still publish a full
//! tree. Keep its costs separate from the path selected for publication.
use std::time::Instant;

#[derive(Default)]
pub(super) struct PublicationProfile {
    pub(super) enabled: bool,
    pub(super) reason: &'static str,
    pub(super) candidates: usize,
    pub(super) scroll_added: usize,
    pub(super) sticky_added: usize,
    pub(super) placement_added: usize,
    pub(super) ancestors_added: usize,
    pub(super) collect_us: u128,
    pub(super) sort_us: u128,
    pub(super) staged_boxes: usize,
    pub(super) staged_fragments: usize,
    pub(super) staged_clips: usize,
    pub(super) staged_rects: usize,
    pub(super) previous_clips: usize,
}

impl PublicationProfile {
    pub(super) fn start(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    pub(super) fn micros(start: Option<Instant>) -> u128 {
        start.map_or(0, |t| t.elapsed().as_micros())
    }
}

// Only the benchmark binary can override publication. Keep the same solve,
// overflow results, scroll inputs and retained index policy in both runs.
pub(super) fn force_full() -> bool {
    #[cfg(feature = "projection-bench")]
    {
        static FORCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *FORCE.get_or_init(|| {
            std::env::var_os("MOLI_FORCE_FULL_PROJECTION").is_some_and(|v| v == "1")
        })
    }
    #[cfg(not(feature = "projection-bench"))]
    false
}
