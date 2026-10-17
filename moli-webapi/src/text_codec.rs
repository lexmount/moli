use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use encoding_rs::{CoderResult, Decoder, DecoderResult, Encoding};
use parking_lot::Mutex;

use moli_v8_util::{V8FinalizerRegistry, get_private_value, set_private_value};
use std::{cell::RefCell, rc::Rc};

const TEXT_DECODER_ID_SLOT: &str = "__lmTextDecoderId";

#[derive(Default)]
pub struct TextEncoderState {
    leading_surrogate: Option<u16>,
}

impl TextEncoderState {
    pub fn new(leading_surrogate: Option<u16>) -> Self {
        debug_assert!(leading_surrogate.is_none_or(|unit| (0xd800..=0xdbff).contains(&unit)));
        Self { leading_surrogate }
    }

    pub fn leading_surrogate(&self) -> Option<u16> {
        self.leading_surrogate
    }

    pub fn encode(&mut self, input: &[u16]) -> Vec<u8> {
        if input.is_empty() {
            return Vec::new();
        }
        let previous = self.leading_surrogate.take();
        let body = match input.split_last() {
            Some((last, rest)) if (0xd800..=0xdbff).contains(last) => {
                self.leading_surrogate = Some(*last);
                rest
            }
            _ => input,
        };
        char::decode_utf16(previous.into_iter().chain(body.iter().copied()))
            .map(|result| result.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
            .into_bytes()
    }

    pub fn flush(&mut self) -> Vec<u8> {
        if self.leading_surrogate.take().is_some() {
            vec![0xef, 0xbf, 0xbd]
        } else {
            Vec::new()
        }
    }
}

pub struct TextCodecStore {
    state: Arc<Mutex<Option<TextCodecStoreState>>>,
    finalizers: RefCell<V8FinalizerRegistry>,
}

impl Default for TextCodecStore {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(Some(TextCodecStoreState::default()))),
            finalizers: RefCell::default(),
        }
    }
}

#[derive(Default)]
struct TextCodecStoreState {
    next_decoder_id: u32,
    decoders: HashMap<u32, TextDecoderState>,
}

pub struct TextDecoderState {
    encoding: &'static Encoding,
    decoder: Decoder,
    fatal: bool,
    ignore_bom: bool,
    bom_seen: bool,
}

#[derive(Debug)]
pub enum TextDecodeError {
    MalformedInput,
}

impl TextDecodeError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::MalformedInput => "The encoded data was not valid.",
        }
    }
}

struct TextCodecBinding(std::rc::Weak<TextCodecStore>);

impl TextCodecStore {
    /// The realm retains only a weak component binding; the Page/Worker owner
    /// controls teardown without exposing its native host to these value APIs.
    pub fn install(context: v8::Local<'_, v8::Context>, store: &Rc<Self>) {
        if let Some(binding) = context.get_slot::<TextCodecBinding>() {
            assert!(
                std::rc::Weak::ptr_eq(&binding.0, &Rc::downgrade(store)),
                "a realm's codec owner must not be rebound"
            );
            return;
        }
        context.set_slot(Rc::new(TextCodecBinding(Rc::downgrade(store))));
    }

    pub fn from_scope(scope: &mut v8::PinScope<'_, '_>) -> Option<Rc<Self>> {
        let store = scope
            .get_current_context()
            .get_slot::<TextCodecBinding>()?
            .0
            .upgrade()?;
        let active = store.state.lock().is_some();
        active.then_some(store)
    }

    pub fn clear_for_context_teardown(&self) {
        // Retire before running cleanup, which may reenter the component.
        drop(self.state.lock().take());
        let mut finalizers = std::mem::take(&mut *self.finalizers.borrow_mut());
        finalizers.clear_for_context_teardown();
    }

    pub fn init_decoder(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        decoder: v8::Local<'_, v8::Object>,
        encoding: &'static Encoding,
        fatal: bool,
        ignore_bom: bool,
    ) -> Option<u32> {
        let decoder_id = {
            let mut state = self.state.lock();
            let state = state.as_mut()?;
            let decoder_id = state.alloc_decoder_id();
            state.decoders.insert(
                decoder_id,
                TextDecoderState::new(encoding, fatal, ignore_bom),
            );
            decoder_id
        };
        set_private_value(
            scope,
            decoder,
            TEXT_DECODER_ID_SLOT,
            v8::Number::new(scope, decoder_id as f64).into(),
        );
        let state = Arc::downgrade(&self.state);
        V8FinalizerRegistry::track(&self.finalizers, scope, decoder, move || {
            remove_decoder_state(&state, decoder_id);
        });
        Some(decoder_id)
    }

    pub fn decode(
        &self,
        decoder_id: u32,
        bytes: &[u8],
        stream: bool,
    ) -> Result<String, TextDecodeError> {
        self.state
            .lock()
            .as_mut()
            .and_then(|state| state.decoders.get_mut(&decoder_id))
            .map(|state| state.decode(bytes, stream))
            .unwrap_or_else(|| Ok(String::new()))
    }

    pub fn decoder_id_from_object<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<u32> {
        get_private_value(scope, object, TEXT_DECODER_ID_SLOT)
            .and_then(|value| value.number_value(scope))
            .filter(|value| value.is_finite() && *value >= 1.0)
            .map(|value| value as u32)
    }
}

impl TextCodecStoreState {
    fn alloc_decoder_id(&mut self) -> u32 {
        self.next_decoder_id = self
            .next_decoder_id
            .checked_add(1)
            .expect("TextDecoder id space exhausted");
        self.next_decoder_id
    }
}

fn remove_decoder_state(state: &Weak<Mutex<Option<TextCodecStoreState>>>, decoder_id: u32) {
    if let Some(state) = state.upgrade()
        && let Some(state) = state.lock().as_mut()
    {
        state.decoders.remove(&decoder_id);
    }
}

impl TextDecoderState {
    fn new(encoding: &'static Encoding, fatal: bool, ignore_bom: bool) -> Self {
        Self {
            encoding,
            decoder: encoding.new_decoder_without_bom_handling(),
            fatal,
            ignore_bom,
            bom_seen: false,
        }
    }

    pub fn decode(&mut self, bytes: &[u8], stream: bool) -> Result<String, TextDecodeError> {
        let last = !stream;
        let mut output = String::new();

        let result = if self.fatal {
            self.decode_without_replacement(bytes, &mut output, last)
        } else {
            self.decode_with_replacement(bytes, &mut output, last);
            Ok(())
        };
        if let Err(error) = result {
            self.reset_decoder();
            return Err(error);
        }

        self.serialize_output(&mut output);
        if last {
            self.reset_decoder();
        }

        Ok(output)
    }

    fn serialize_output(&mut self, output: &mut String) {
        let unicode = self.encoding == encoding_rs::UTF_8
            || self.encoding == encoding_rs::UTF_16LE
            || self.encoding == encoding_rs::UTF_16BE;
        if unicode && !self.ignore_bom && !self.bom_seen && !output.is_empty() {
            self.bom_seen = true;
            if output.starts_with('\u{feff}') {
                output.remove(0);
            }
        }
    }

    fn decode_with_replacement(&mut self, bytes: &[u8], output: &mut String, last: bool) {
        let mut total_read = 0usize;
        loop {
            let input = &bytes[total_read..];
            let reserve = self
                .decoder
                .max_utf8_buffer_length(input.len())
                .unwrap_or_else(|| input.len().saturating_mul(3).saturating_add(16));
            output.reserve(reserve);
            let (result, read, _) = self.decoder.decode_to_string(input, output, last);
            total_read += read;
            match result {
                CoderResult::InputEmpty => return,
                CoderResult::OutputFull => continue,
            }
        }
    }

    fn decode_without_replacement(
        &mut self,
        bytes: &[u8],
        output: &mut String,
        last: bool,
    ) -> Result<(), TextDecodeError> {
        let mut total_read = 0usize;
        loop {
            let input = &bytes[total_read..];
            let reserve = self
                .decoder
                .max_utf8_buffer_length_without_replacement(input.len())
                .unwrap_or_else(|| input.len().saturating_mul(3).saturating_add(16));
            output.reserve(reserve);
            let (result, read) = self
                .decoder
                .decode_to_string_without_replacement(input, output, last);
            total_read += read;
            match result {
                DecoderResult::InputEmpty => return Ok(()),
                DecoderResult::OutputFull => continue,
                DecoderResult::Malformed(_, _) => {
                    return Err(TextDecodeError::MalformedInput);
                }
            }
        }
    }

    fn reset_decoder(&mut self) {
        self.decoder = self.encoding.new_decoder_without_bom_handling();
        self.bom_seen = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_text_codec_state_releases_collected_and_teardown_decoders() {
        moli_v8_test_util::ensure_v8();
        let codecs = Rc::new(TextCodecStore::default());
        let mut isolate = v8::Isolate::new(Default::default());
        let (context, retained_decoder, retained_id) = {
            let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            TextCodecStore::install(context, &codecs);
            let scope = &mut v8::ContextScope::new(scope, context);
            let collected = v8::Object::new(scope);
            let _ = codecs.init_decoder(scope, collected, encoding_rs::UTF_8, false, false);
            let retained = v8::Object::new(scope);
            let id = codecs
                .init_decoder(scope, retained, encoding_rs::UTF_8, false, false)
                .unwrap();
            assert_eq!(codecs.state.lock().as_ref().unwrap().decoders.len(), 2);
            (
                v8::Global::new(scope, context),
                v8::Global::new(scope, retained),
                id,
            )
        };
        for _ in 0..2 {
            isolate.low_memory_notification();
        }
        assert_eq!(codecs.state.lock().as_ref().unwrap().decoders.len(), 1);
        assert_eq!(codecs.decode(retained_id, &[0xE2, 0x82], true).unwrap(), "");
        assert_eq!(codecs.decode(retained_id, &[0xAC], false).unwrap(), "€");
        codecs.clear_for_context_teardown();
        assert!(codecs.state.lock().is_none());
        assert!(codecs.finalizers.borrow().is_empty());
        codecs.clear_for_context_teardown();
        drop(retained_decoder);
        drop(context);
        drop(isolate);
    }

    #[test]
    fn text_decoder_state_streams_split_utf8_sequences() {
        let mut state = TextDecoderState::new(encoding_rs::UTF_8, false, false);

        assert_eq!(state.decode(&[0xE2, 0x82], true).unwrap(), "");
        assert_eq!(state.decode(&[0xAC], false).unwrap(), "\u{20AC}");
    }

    #[test]
    fn text_decoder_state_replaces_invalid_utf8_when_not_fatal() {
        let mut state = TextDecoderState::new(encoding_rs::UTF_8, false, false);

        assert_eq!(
            state.decode(&[0x61, 0xFF, 0x62], false).unwrap(),
            "a\u{FFFD}b"
        );
    }

    #[test]
    fn text_decoder_state_errors_on_invalid_utf8_when_fatal() {
        let mut state = TextDecoderState::new(encoding_rs::UTF_8, true, false);

        assert!(matches!(
            state.decode(&[0x61, 0xFF, 0x62], false),
            Err(TextDecodeError::MalformedInput)
        ));
    }

    #[test]
    fn text_decoder_state_removes_utf8_bom_across_stream_chunks() {
        let mut state = TextDecoderState::new(encoding_rs::UTF_8, false, false);

        assert_eq!(state.decode(&[0xEF], true).unwrap(), "");
        assert_eq!(state.decode(&[0xBB, 0xBF, b'a'], false).unwrap(), "a");
    }

    #[test]
    fn text_decoder_state_supports_legacy_encoding_labels() {
        let mut state = TextDecoderState::new(encoding_rs::WINDOWS_1252, false, false);

        assert_eq!(state.decode(&[0x80], false).unwrap(), "\u{20AC}");
    }
    #[test]
    fn text_encoder_state_preserves_utf16_across_all_three_chunk_partitions() {
        let cases: &[&[u16]] = &[
            &[],
            &[0, 0x41, 0x20ac],
            &[0xd800],
            &[0xdfff],
            &[0xd800, 0xdc00],
            &[0xdbff, 0xdfff],
            &[0x41, 0xd83d, 0xdc99, 0x42],
            &[0xd800, 0xd800, 0xdc00, 0xdfff],
            &[0xd800, 0x41, 0xdc00, 0xdbff],
        ];
        for input in cases {
            let expected = String::from_utf16_lossy(input).into_bytes();
            for first in 0..=input.len() {
                for second in first..=input.len() {
                    let mut state = TextEncoderState::default();
                    let mut actual = Vec::new();
                    for chunk in [&input[..first], &input[first..second], &input[second..]] {
                        actual.extend(state.encode(chunk));
                        assert!(state.encode(&[]).is_empty());
                    }
                    actual.extend(state.flush());
                    assert_eq!(actual, expected, "input={input:?}, cuts={first}/{second}");
                    assert!(state.flush().is_empty());
                }
            }
        }
    }

    #[test]
    fn legacy_decoders_reprocess_ascii_after_an_invalid_trail() {
        for (encoding, bytes, expected) in [
            (encoding_rs::BIG5, [0xfe, 0x40], "\u{9442}"),
            (encoding_rs::SHIFT_JIS, [0x81, 0x87], "\u{221e}"),
            (encoding_rs::EUC_KR, [0x81, 0x41], "\u{ac02}"),
        ] {
            for fatal in [false, true] {
                let mut decoder = TextDecoderState::new(encoding, fatal, false);
                assert_eq!(decoder.decode(&bytes[..1], true).unwrap(), "");
                assert_eq!(decoder.decode(&[], true).unwrap(), "");
                let result = decoder.decode(b"\nA", true);
                if fatal {
                    assert!(result.is_err(), "{}", encoding.name());
                } else {
                    assert_eq!(result.unwrap(), "\u{fffd}\nA", "{}", encoding.name());
                }
                assert_eq!(
                    decoder.decode(&bytes, false).unwrap(),
                    expected,
                    "{}",
                    encoding.name()
                );
            }
        }
    }

    #[test]
    fn empty_final_chunk_still_flushes_pending_legacy_input() {
        for fatal in [true, false] {
            let mut decoder = TextDecoderState::new(encoding_rs::BIG5, fatal, false);
            assert_eq!(decoder.decode(&[0xfe], true).unwrap(), "");
            assert_eq!(decoder.decode(&[], true).unwrap(), "");
            let result = decoder.decode(&[], false);
            if fatal {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), "\u{fffd}");
            }
            assert_eq!(decoder.decode(b"A", false).unwrap(), "A");
        }
    }

    #[test]
    fn text_decoder_state_preserves_multibyte_sequences_across_empty_chunks() {
        let cases: &[(&'static Encoding, &[u8], &str)] = &[
            (encoding_rs::BIG5, &[0xfe, 0x40], "\u{9442}"),
            (encoding_rs::SHIFT_JIS, &[0x81, 0x87], "\u{221e}"),
            (encoding_rs::EUC_KR, &[0x81, 0x41], "\u{ac02}"),
        ];
        for &(encoding, input, expected) in cases {
            for fatal in [false, true] {
                for split in 0..=input.len() {
                    let mut state = TextDecoderState::new(encoding, fatal, false);
                    let mut output = state.decode(&input[..split], true).unwrap();
                    for _ in 0..4 {
                        assert_eq!(state.decode(&[], true).unwrap(), "");
                    }
                    output.push_str(&state.decode(&input[split..], true).unwrap());
                    for _ in 0..4 {
                        assert_eq!(state.decode(&[], true).unwrap(), "");
                    }
                    output.push_str(&state.decode(&[], false).unwrap());
                    assert_eq!(
                        output,
                        expected,
                        "{} fatal={fatal} split={split}",
                        encoding.name()
                    );
                }
            }
        }
    }

    #[test]
    fn legacy_decoder_preserves_pending_bytes_when_output_is_full() {
        for (encoding, input, expected) in [
            (encoding_rs::BIG5, [0xfe, 0x40], "\u{9442}"),
            (encoding_rs::SHIFT_JIS, [0x81, 0x87], "\u{221e}"),
            (encoding_rs::EUC_KR, [0x81, 0x41], "\u{ac02}"),
        ] {
            let mut decoder = encoding.new_decoder_without_bom_handling();
            let mut output = [0; 8];
            assert_eq!(
                decoder.decode_to_utf8_without_replacement(&input[..1], &mut output, false),
                (DecoderResult::InputEmpty, 1, 0)
            );
            assert_eq!(
                decoder.decode_to_utf8_without_replacement(&input[1..], &mut [], false),
                (DecoderResult::OutputFull, 0, 0)
            );
            let (result, read, written) =
                decoder.decode_to_utf8_without_replacement(&input[1..], &mut output, true);
            assert_eq!((result, read), (DecoderResult::InputEmpty, 1));
            assert_eq!(
                &output[..written],
                expected.as_bytes(),
                "{}",
                encoding.name()
            );
        }
    }

    #[test]
    fn text_decoder_state_resets_iso2022jp_after_fatal_errors() {
        for (escape, byte) in [(0x4a, 0x7e), (0x49, 0x42)] {
            let mut state = TextDecoderState::new(encoding_rs::ISO_2022_JP, true, false);
            for stream in [true, false] {
                assert!(matches!(
                    state.decode(&[0x1b, 0x28, escape, 0xff], stream),
                    Err(TextDecodeError::MalformedInput)
                ));
                assert_eq!(state.decode(&[], true).unwrap(), "");
                assert_eq!(
                    state.decode(&[byte], false).unwrap(),
                    char::from(byte).to_string()
                );
            }
        }
    }

    #[test]
    fn text_decoder_state_resets_bom_after_fatal_stream_errors() {
        let cases: &[(&'static Encoding, &[u8], &[u8], &[u8])] = &[
            (encoding_rs::UTF_8, &[0xef, 0xbb, 0xbf], &[65], &[0xff]),
            (encoding_rs::UTF_16LE, &[0xff, 0xfe], &[65, 0], &[0, 0xdc]),
            (encoding_rs::UTF_16BE, &[0xfe, 0xff], &[0, 65], &[0xdc, 0]),
        ];
        for &(encoding, bom, ascii, invalid) in cases {
            for ignore_bom in [false, true] {
                let input = [bom, ascii].concat();
                let expected_after_reset = if ignore_bom { "\u{feff}A" } else { "A" };
                for prefix in [&[][..], ascii, bom] {
                    let mut state = TextDecoderState::new(encoding, true, ignore_bom);
                    let expected = if prefix == ascii {
                        "A"
                    } else if prefix == bom && ignore_bom {
                        "\u{feff}"
                    } else {
                        ""
                    };
                    assert_eq!(state.decode(prefix, true).unwrap(), expected);
                    assert!(matches!(
                        state.decode(invalid, true),
                        Err(TextDecodeError::MalformedInput)
                    ));
                    assert_eq!(state.decode(&input, false).unwrap(), expected_after_reset);
                    assert_eq!(state.decode(&input, false).unwrap(), expected_after_reset);
                }
                let mut state = TextDecoderState::new(encoding, true, ignore_bom);
                assert!(matches!(
                    state.decode(&[bom, invalid].concat(), true),
                    Err(TextDecodeError::MalformedInput)
                ));
                assert_eq!(state.decode(&input, false).unwrap(), expected_after_reset);
            }
        }
    }

    #[test]
    fn text_decoder_state_preserves_bom_serialization_across_all_chunk_partitions() {
        let cases: &[(&'static Encoding, &[u8], &[u8])] = &[
            (encoding_rs::UTF_8, &[0xef, 0xbb, 0xbf], &[65]),
            (encoding_rs::UTF_16LE, &[0xff, 0xfe], &[65, 0]),
            (encoding_rs::UTF_16BE, &[0xfe, 0xff], &[0, 65]),
        ];
        for &(encoding, bom, ascii) in cases {
            let input = [bom, ascii, bom, ascii].concat();
            for fatal in [false, true] {
                for ignore_bom in [false, true] {
                    let expected = if ignore_bom {
                        "\u{feff}A\u{feff}A"
                    } else {
                        "A\u{feff}A"
                    };
                    for first in 0..=input.len() {
                        for second in first..=input.len() {
                            let mut state = TextDecoderState::new(encoding, fatal, ignore_bom);
                            let mut actual = String::new();
                            for chunk in [&input[..first], &input[first..second], &input[second..]]
                            {
                                actual.push_str(&state.decode(chunk, true).unwrap());
                                assert_eq!(state.decode(&[], true).unwrap(), "");
                            }
                            actual.push_str(&state.decode(&[], false).unwrap());
                            assert_eq!(
                                actual,
                                expected,
                                "{} cuts={first}/{second}",
                                encoding.name()
                            );
                        }
                    }
                }
            }
        }
    }
}
