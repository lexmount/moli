use moli_layout::{LayoutError, MAX_RETAINED_LAYOUT_BOXES};
use moli_selector::QueryContainerSizes;

// Bound rebuild work by the number of boxes visited across feedback passes.
const MAX_FEEDBACK_BOXES: usize = 16 * MAX_RETAINED_LAYOUT_BOXES;

#[derive(Default)]
pub(super) struct ContainerQueryFeedback {
    checkpoint: Option<Checkpoint>,
    iterations: usize,
    boxes: usize,
}

struct Checkpoint {
    sizes: QueryContainerSizes,
    window: usize,
    steps: usize,
}

impl Checkpoint {
    fn new(sizes: QueryContainerSizes, window: usize) -> Self {
        Self {
            sizes,
            window,
            steps: 0,
        }
    }
}

impl ContainerQueryFeedback {
    /// Brent's expanding checkpoint detects exact repeats with one retained table.
    pub(super) fn observe(&mut self, sizes: QueryContainerSizes) -> Result<(), LayoutError> {
        let Some(checkpoint) = self.checkpoint.as_mut() else {
            self.checkpoint = Some(Checkpoint::new(sizes, 1));
            return Ok(());
        };
        checkpoint.steps += 1;
        if checkpoint.sizes == sizes {
            return Err(LayoutError::ContainerQueryFeedbackCycle {
                period: checkpoint.steps,
            });
        }
        if checkpoint.steps == checkpoint.window {
            *checkpoint = Checkpoint::new(sizes, checkpoint.window.saturating_mul(2));
        }
        Ok(())
    }

    pub(super) fn reserve_rebuild(&mut self, box_count: usize) -> Result<(), LayoutError> {
        self.boxes = self.boxes.saturating_add(box_count);
        if self.boxes > MAX_FEEDBACK_BOXES {
            return Err(LayoutError::ContainerQueryFeedbackBudgetExceeded {
                iterations: self.iterations,
                boxes: self.boxes,
                max_boxes: MAX_FEEDBACK_BOXES,
            });
        }
        self.iterations += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_runtime::DomHandle;
    use app_units::Au;
    use euclid::default::Size2D;

    fn size_table(width: i32) -> QueryContainerSizes {
        [(
            DomHandle::new(1),
            Size2D::new(Some(Au::from_px(width)), None),
        )]
        .into_iter()
        .collect()
    }

    #[test]
    fn container_feedback_checks_actual_repeats_and_rebuild_work_separately() {
        let mut feedback = ContainerQueryFeedback::default();
        for width in 0..128 {
            assert_eq!(feedback.observe(size_table(width)), Ok(()));
            feedback.reserve_rebuild(20).unwrap();
        }

        let mut feedback = ContainerQueryFeedback::default();
        // The repeated tail has three states.
        for width in [10, 20, 30, 40, 20, 30] {
            assert_eq!(feedback.observe(size_table(width)), Ok(()));
        }
        assert_eq!(
            feedback.observe(size_table(40)),
            Err(LayoutError::ContainerQueryFeedbackCycle { period: 3 }),
        );

        let mut feedback = ContainerQueryFeedback::default();
        feedback.reserve_rebuild(MAX_FEEDBACK_BOXES).unwrap();
        assert_eq!(
            feedback.reserve_rebuild(1),
            Err(LayoutError::ContainerQueryFeedbackBudgetExceeded {
                iterations: 1,
                boxes: MAX_FEEDBACK_BOXES + 1,
                max_boxes: MAX_FEEDBACK_BOXES,
            }),
        );
    }
}
