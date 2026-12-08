use super::PageVm;

/// A frame subscription follows the Page across document replacement.
#[derive(Default)]
pub(super) struct ViewportFrames {
    #[cfg(feature = "molio")]
    pub(super) active: Option<Box<super::page_viewport::ViewportFrameState>>,
}

impl ViewportFrames {
    pub(super) fn is_subscribed(&self) -> bool {
        #[cfg(feature = "molio")]
        {
            self.active.is_some()
        }
        #[cfg(not(feature = "molio"))]
        {
            false
        }
    }

    pub(super) fn detach(page: &mut PageVm) -> Self {
        #[cfg(feature = "molio")]
        {
            let mut active = page.take_viewport_frames();
            if let Some(frames) = active.as_mut() {
                frames.discard_document();
            }
            Self { active }
        }
        #[cfg(not(feature = "molio"))]
        {
            let _ = page;
            Self {}
        }
    }

    pub(super) fn attach(self, page: &mut PageVm) {
        #[cfg(feature = "molio")]
        if let Some(frames) = self.active {
            page.restore_viewport_frames(frames);
        }
        #[cfg(not(feature = "molio"))]
        let _ = page;
    }
}
