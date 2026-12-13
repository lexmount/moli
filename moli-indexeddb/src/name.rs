use std::fmt;

/// An IndexedDB DOMString name, ordered by UTF-16 code units. Unlike Rust
/// text, this preserves unpaired surrogates and keeps them distinct from U+FFFD.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct IndexedDbName(Vec<u16>);

impl IndexedDbName {
    pub fn from_utf16(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn as_utf16(&self) -> &[u16] {
        &self.0
    }
}

impl From<&str> for IndexedDbName {
    fn from(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }
}

impl From<String> for IndexedDbName {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&String> for IndexedDbName {
    fn from(value: &String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&IndexedDbName> for IndexedDbName {
    fn from(value: &IndexedDbName) -> Self {
        value.clone()
    }
}

impl fmt::Display for IndexedDbName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // This projection is only for diagnostics, never identity or storage.
        formatter.write_str(&String::from_utf16_lossy(&self.0))
    }
}

impl PartialEq<str> for IndexedDbName {
    fn eq(&self, other: &str) -> bool {
        self.0.iter().copied().eq(other.encode_utf16())
    }
}
impl PartialEq<&str> for IndexedDbName {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::{BTreeSet, HashSet},
        hash::{Hash, Hasher},
    };

    #[test]
    fn native_names_keep_utf16_identity_and_diagnostic_projection_separate() {
        let names = [
            IndexedDbName::from_utf16(vec![0xd800]),
            IndexedDbName::from_utf16(vec![0xd801]),
            IndexedDbName::from("\u{fffd}"),
        ];
        assert_eq!(
            names.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec!["\u{fffd}"; 3]
        );
        assert_eq!(names.iter().cloned().collect::<HashSet<_>>().len(), 3);
        assert_eq!(names.iter().cloned().collect::<BTreeSet<_>>().len(), 3);
        for name in names {
            let copied = IndexedDbName::from(&name);
            assert_eq!(copied, name);
            assert_eq!(copied.as_utf16(), name.as_utf16());
            let hash = |value: &IndexedDbName| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                value.hash(&mut h);
                h.finish()
            };
            assert_eq!(hash(&copied), hash(&name));
        }
    }

    #[test]
    fn native_names_use_code_unit_order() {
        let astral = IndexedDbName::from("\u{10000}");
        let bmp = IndexedDbName::from("\u{e000}");
        assert!(astral < bmp);
    }
}
