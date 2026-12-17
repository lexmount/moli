#[derive(Clone, Copy)]
pub(super) struct History<const TAPS: usize> {
    pub(super) input: [f64; TAPS],
    pub(super) output: [f64; TAPS],
}

impl<const TAPS: usize> Default for History<TAPS> {
    fn default() -> Self {
        Self {
            input: [0.0; TAPS],
            output: [0.0; TAPS],
        }
    }
}
