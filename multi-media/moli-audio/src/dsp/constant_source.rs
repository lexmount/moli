use super::Param;

pub struct ConstantSource {
    pub(super) offset: Param,
    start: usize,
    stop: usize,
}

impl ConstantSource {
    pub fn new(offset: Param, start: usize, stop: usize) -> Self {
        Self {
            offset,
            start,
            stop,
        }
    }

    pub(super) fn begin_quantum(&mut self, frame: usize) {
        self.offset.begin_quantum(frame);
    }

    pub(super) fn is_playing(&self, start: usize, end: usize) -> bool {
        self.start < end && self.stop > start
    }

    pub(super) fn offset(&self) -> f32 {
        self.offset.current_value()
    }

    pub(super) fn render(&mut self, start: usize, output: &mut [f32]) {
        let mut frame = self.start.max(start);
        let end = self.stop.min(start + output.len());
        while frame < end {
            let value = self.offset.at(frame);
            let span_end = end.min(self.offset.next_change().unwrap_or(end));
            output[frame - start..span_end - start].fill(value);
            frame = span_end;
        }
    }
}
