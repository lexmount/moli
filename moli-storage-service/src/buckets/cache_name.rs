use std::fmt;

/// CacheStorage names are DOMStrings. Identity and persistence retain UTF-16
/// code units, including unpaired surrogates, rather than a lossy UTF-8 view.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct StorageBucketCacheName(Vec<u16>);

impl StorageBucketCacheName {
    pub fn from_utf16(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn as_utf16(&self) -> &[u16] {
        &self.0
    }

    pub(super) fn to_database_key(&self) -> Vec<u8> {
        self.0.iter().flat_map(|unit| unit.to_be_bytes()).collect()
    }

    pub(super) fn from_database_key(bytes: &[u8]) -> anyhow::Result<Self> {
        let (units, remainder) = bytes.as_chunks::<2>();
        anyhow::ensure!(remainder.is_empty(), "invalid UTF-16 CacheStorage name");
        Ok(Self(
            units.iter().copied().map(u16::from_be_bytes).collect(),
        ))
    }
}

impl From<&str> for StorageBucketCacheName {
    fn from(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }
}

impl From<String> for StorageBucketCacheName {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&String> for StorageBucketCacheName {
    fn from(value: &String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&StorageBucketCacheName> for StorageBucketCacheName {
    fn from(value: &StorageBucketCacheName) -> Self {
        value.clone()
    }
}

impl fmt::Display for StorageBucketCacheName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Diagnostics only. This projection never participates in identity.
        formatter.write_str(&String::from_utf16_lossy(&self.0))
    }
}
