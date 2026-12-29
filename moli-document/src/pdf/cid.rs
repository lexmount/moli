//! Immutable Adobe character collections shared across documents.
use std::{io::Read, sync::LazyLock};

pub(super) struct CidMap(Box<[u16]>);

impl CidMap {
    pub(super) fn get(registry: &[u8], ordering: &[u8]) -> Option<&'static Self> {
        static CNS1: LazyLock<CidMap> =
            LazyLock::new(|| CidMap::decode(include_bytes!(concat!(env!("OUT_DIR"), "/CNS1.br"))));
        static GB1: LazyLock<CidMap> =
            LazyLock::new(|| CidMap::decode(include_bytes!(concat!(env!("OUT_DIR"), "/GB1.br"))));
        static JAPAN1: LazyLock<CidMap> = LazyLock::new(|| {
            CidMap::decode(include_bytes!(concat!(env!("OUT_DIR"), "/Japan1.br")))
        });
        static KOREA1: LazyLock<CidMap> = LazyLock::new(|| {
            CidMap::decode(include_bytes!(concat!(env!("OUT_DIR"), "/Korea1.br")))
        });
        match (registry, ordering) {
            (b"Adobe", b"CNS1") => Some(&CNS1),
            (b"Adobe", b"GB1") => Some(&GB1),
            (b"Adobe", b"Japan1") => Some(&JAPAN1),
            (b"Adobe", b"Korea1") => Some(&KOREA1),
            _ => None,
        }
    }

    fn decode(data: &[u8]) -> Self {
        let mut bytes = Vec::new();
        brotlic::DecompressorReader::new(data)
            .read_to_end(&mut bytes)
            .expect("embedded Adobe CMap");
        let mut word = 0u16;
        Self(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&delta| {
                    word = word.wrapping_add(u16::from_le_bytes(delta));
                    word
                })
                .collect(),
        )
    }

    pub(super) fn append(&self, cid: u16, text: &mut String) {
        let words = &self.0;
        let i = usize::from(cid);
        if i + 1 >= usize::from(words[0]) || words[i] == words[i + 1] {
            text.push(char::REPLACEMENT_CHARACTER);
            return;
        }
        let units = &words[usize::from(words[i])..usize::from(words[i + 1])];
        text.extend(
            char::decode_utf16(units.iter().copied()).map(|c| c.expect("generated UTF-16")),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hayro_cmap::{BfString, CMap, CidFamily, load_embedded};

    #[test]
    fn unrelated_collections_do_not_get_an_adobe_fallback() {
        assert!(CidMap::get(b"Other", b"Japan1").is_none());
        assert!(CidMap::get(b"Adobe", b"Identity").is_none());
    }

    #[test]
    fn every_identity_code_matches_the_original_adobe_collection() {
        for ordering in ["CNS1", "GB1", "Japan1", "Korea1"] {
            let family = CidFamily::from_registry_ordering(b"Adobe", ordering.as_bytes());
            let name = family.ucs2_cmap().unwrap();
            let reference = CMap::parse(load_embedded(name).unwrap(), load_embedded).unwrap();
            let map = CidMap::get(b"Adobe", ordering.as_bytes()).unwrap();
            let mut actual = String::new();
            for cid in 0..=u16::MAX {
                actual.clear();
                map.append(cid, &mut actual);
                let expected = match reference.lookup_bf_string(cid.into()) {
                    Some(BfString::Char(c)) => c.to_string(),
                    Some(BfString::String(s)) => s.to_string(),
                    None => char::REPLACEMENT_CHARACTER.to_string(),
                };
                assert_eq!(actual, expected, "Adobe-{ordering} CID {cid}");
            }
        }
    }
}
