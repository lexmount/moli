use std::{cell::Cell, rc::Rc, time::Instant};

pub(crate) struct AnimationClock {
    pub(crate) origin: Instant,
    script_time: Rc<Cell<Option<Instant>>>,
}

impl Default for AnimationClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            script_time: Rc::default(),
        }
    }
}

impl AnimationClock {
    pub(crate) fn sample_time(&self) -> Instant {
        self.script_time.get().unwrap_or_else(Instant::now)
    }

    pub(crate) fn enter_script_time(&self, now: Instant) -> AnimationScriptTimeGuard {
        let previous = self.script_time.get();
        self.script_time.set(Some(previous.unwrap_or(now)));
        AnimationScriptTimeGuard {
            time: Rc::clone(&self.script_time),
            previous,
        }
    }
}

/// Nested realm entry and callbacks use the enclosing task's sample. The
/// guard holds the sample cell independently of the host borrow.
pub(crate) struct AnimationScriptTimeGuard {
    time: Rc<Cell<Option<Instant>>>,
    previous: Option<Instant>,
}

impl Drop for AnimationScriptTimeGuard {
    fn drop(&mut self) {
        self.time.set(self.previous);
    }
}
