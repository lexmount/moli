use icu_properties::{CodePointMapData, props::Script};

// Word movement stops between Hangul and other scripts even when Unicode's
// default word boundaries keep the letters together. Classify the first
// scalar of each grapheme so a combining mark stays with its base.
#[derive(Default)]
pub(crate) struct WordRun {
    hangul: Option<bool>,
}

impl WordRun {
    pub(crate) fn started(&self) -> bool {
        self.hangul.is_some()
    }

    pub(crate) fn push(&mut self, base: char) -> bool {
        let hangul =
            !base.is_ascii() && CodePointMapData::<Script>::new().get(base) == Script::Hangul;
        *self.hangul.get_or_insert(hangul) == hangul
    }
}
