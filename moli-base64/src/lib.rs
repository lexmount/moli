//! Standard, padded Base64 for binary payloads. Web forgiving-base64 and
//! URL-safe encodings have different decoding rules and use their own engines.

use base64::Engine;

// The upstream SIMD engine handles short inputs and runtime CPU detection.
// It is only exported on these targets, so keep the scalar path for e.g. ARMv7.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
fn standard() -> &'static impl Engine {
    use base64::engine::{Simd, general_purpose::PAD};
    use std::sync::LazyLock;

    static ENGINE: LazyLock<Simd> = LazyLock::new(|| Simd::standard(PAD));
    &*ENGINE
}

#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
)))]
fn standard() -> &'static impl Engine {
    &base64::engine::general_purpose::STANDARD
}

pub fn encode(input: impl AsRef<[u8]>) -> String {
    standard().encode(input)
}

pub fn encode_string(input: impl AsRef<[u8]>, output: &mut String) {
    let input = input.as_ref();
    if let Some(len) = base64::encoded_len(input.len(), true) {
        output.reserve(len);
    }
    standard().encode_string(input, output);
}

pub fn decode(input: impl AsRef<[u8]>) -> Result<Vec<u8>, base64::DecodeError> {
    standard().decode(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    #[test]
    fn matches_scalar_engine_across_block_and_padding_boundaries() {
        for len in [
            0, 1, 2, 3, 47, 48, 49, 63, 64, 65, 127, 128, 129, 32767, 32768, 32769,
        ] {
            let input: Vec<_> = (0..=u8::MAX).cycle().take(len).collect();
            let expected = STANDARD.encode(&input);
            assert_eq!(encode(&input), expected);
            assert_eq!(decode(&expected).unwrap(), input);

            let mut url = String::from("data:;base64,");
            encode_string(&input, &mut url);
            assert_eq!(url, format!("data:;base64,{expected}"));
        }
    }

    #[test]
    fn rejects_invalid_symbols_padding_and_trailing_bits() {
        let prefix = "A".repeat(4096);
        for suffix in ["AA", "A===", "A A=", "AB==", "AA-_", "AA==AAAA"] {
            let input = format!("{prefix}{suffix}");
            assert_eq!(
                decode(&input).unwrap_err(),
                STANDARD.decode(&input).unwrap_err()
            );
        }
        let mut input = prefix.into_bytes();
        input[127] = b'!';
        assert_eq!(
            decode(&input).unwrap_err(),
            STANDARD.decode(&input).unwrap_err()
        );
    }
}
