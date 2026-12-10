use super::*;

pub(super) struct ResponseArrays<'s> {
    frequencies: v8::Local<'s, v8::Float32Array>,
    magnitudes: v8::Local<'s, v8::Float32Array>,
    phases: v8::Local<'s, v8::Float32Array>,
}

impl<'s> ResponseArrays<'s> {
    pub(super) fn nonempty(
        scope: &mut v8::PinScope<'s, '_>,
        frequencies: v8::Local<'s, v8::Float32Array>,
        magnitudes: v8::Local<'s, v8::Float32Array>,
        phases: v8::Local<'s, v8::Float32Array>,
    ) -> Option<Self> {
        let length = frequencies.length();
        if magnitudes.length() != length || phases.length() != length {
            throw_dom_exception(
                scope,
                "InvalidAccessError",
                15,
                "Frequency response arrays must have equal lengths.",
            );
            return None;
        }
        (length != 0).then_some(Self {
            frequencies,
            magnitudes,
            phases,
        })
    }

    pub(super) fn write(self, response: impl Fn(f64) -> (f32, f32)) {
        let frequency_store = self
            .frequencies
            .get_backing_store()
            .expect("Frequencies should have storage");
        let offset = self.frequencies.byte_offset();
        // Snapshot frequencies before writing outputs because their views may overlap.
        let frequencies: Vec<_> = frequency_store[offset..offset + self.frequencies.byte_length()]
            .as_chunks::<{ size_of::<f32>() }>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(std::array::from_fn(|index| bytes[index].get())))
            .collect();
        let magnitudes = self
            .magnitudes
            .get_backing_store()
            .expect("Magnitudes should have storage");
        let phases = self
            .phases
            .get_backing_store()
            .expect("Phases should have storage");
        let magnitude_offset = self.magnitudes.byte_offset();
        let phase_offset = self.phases.byte_offset();
        for (index, frequency) in frequencies.into_iter().enumerate() {
            let (magnitude, phase) = response(f64::from(frequency));
            for (store, offset, value) in [
                (&magnitudes, magnitude_offset, magnitude),
                (&phases, phase_offset, phase),
            ] {
                let start = offset + index * size_of::<f32>();
                for (target, byte) in store[start..start + size_of::<f32>()]
                    .iter()
                    .zip(value.to_ne_bytes())
                {
                    target.set(byte);
                }
            }
        }
    }
}
