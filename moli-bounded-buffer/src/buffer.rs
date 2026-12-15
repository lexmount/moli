use std::{borrow::Borrow, hash::Hash};

use hashlink::LinkedHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Total and per-entry byte limits for a [`BoundedByteBuffer`].
pub struct ByteLimits {
    /// Maximum sum of the retained entry charges.
    pub max_total_bytes: usize,
    /// Maximum charge accepted for any one entry.
    pub max_entry_bytes: usize,
}

impl ByteLimits {
    /// Constructs a pair of byte limits.
    pub const fn new(max_total_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            max_total_bytes,
            max_entry_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BufferedValue<V> {
    value: V,
    byte_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A byte-budgeted buffer that evicts entries in insertion order.
pub struct BoundedByteBuffer<K: Eq + Hash, V> {
    limits: ByteLimits,
    used_bytes: usize,
    entries: LinkedHashMap<K, BufferedValue<V>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// The ownership result of inserting a value into a [`BoundedByteBuffer`].
pub enum InsertOutcome<K, V> {
    /// The value was retained and older entries may have been evicted.
    Stored { evicted: Vec<(K, V)> },
    /// The value exceeded an entry or total limit and was not retained.
    Rejected { key: K, value: V },
}

impl<K, V> BoundedByteBuffer<K, V>
where
    K: Clone + Eq + Hash,
{
    /// Constructs an empty buffer with the provided limits.
    pub fn new(limits: ByteLimits) -> Self {
        Self {
            limits,
            used_bytes: 0,
            entries: LinkedHashMap::new(),
        }
    }

    /// Returns the configured limits.
    pub fn limits(&self) -> ByteLimits {
        self.limits
    }

    /// Apply new budgets without changing the order of the surviving entries.
    pub fn set_limits(&mut self, limits: ByteLimits) -> Vec<(K, V)> {
        let mut evicted = Vec::new();
        if limits.max_entry_bytes < self.limits.max_entry_bytes {
            let oversized = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.byte_len > limits.max_entry_bytes)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            for key in oversized {
                let value = self.remove(&key).expect("oversized entry exists");
                evicted.push((key, value));
            }
        }
        self.limits = limits;
        while self.used_bytes > limits.max_total_bytes {
            evicted.push(self.pop_oldest().expect("charged entry exists"));
        }
        evicted
    }

    /// Returns the sum of the logical byte charges for retained entries.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Replace a value and reconcile its charge without changing FIFO order.
    /// Return the supplied value if the key no longer exists.
    pub fn update<Q>(&mut self, key: &Q, value: V, byte_len: usize) -> Result<Vec<(K, V)>, V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(value);
        };
        entry.value = value;
        if byte_len <= entry.byte_len {
            self.used_bytes -= entry.byte_len - byte_len;
            entry.byte_len = byte_len;
            return Ok(Vec::new());
        }
        let extra = byte_len - entry.byte_len;
        Ok(self.grow(key, extra))
    }

    /// Charge another chunk to an in-flight entry without moving it to the
    /// back of the queue. An evicted entry stays absent on subsequent chunks.
    pub fn grow<Q>(&mut self, key: &Q, bytes: usize) -> Vec<(K, V)>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let Some(entry) = self.entries.get(key) else {
            return Vec::new();
        };
        let max = self.limits.max_entry_bytes.min(self.limits.max_total_bytes);
        if bytes > max - entry.byte_len {
            return vec![self.remove_entry(key).expect("entry exists")];
        }
        let mut evicted = Vec::new();
        while self.used_bytes > self.limits.max_total_bytes - bytes {
            let oldest = self.pop_oldest().expect("charged entry exists");
            let removed_self = oldest.0.borrow() == key;
            evicted.push(oldest);
            if removed_self {
                return evicted;
            }
        }
        self.used_bytes += bytes;
        self.entries.get_mut(key).expect("entry exists").byte_len += bytes;
        evicted
    }

    /// Returns the number of retained entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns whether the buffer contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns whether the buffer contains `key`.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.contains_key(key)
    }

    /// Returns the value retained for `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.get(key).map(|entry| &entry.value)
    }

    /// Returns the mutable value retained for `key`.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.get_mut(key).map(|entry| &mut entry.value)
    }

    /// Iterates over retained entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, entry)| (key, &entry.value))
    }

    /// Inserts an entry with its logical byte charge.
    ///
    /// Replacing an existing key first removes its previous charge. A stored
    /// replacement becomes the newest entry for future eviction.
    pub fn insert(&mut self, key: K, value: V, byte_len: usize) -> InsertOutcome<K, V> {
        self.remove(&key);
        if byte_len > self.limits.max_entry_bytes || byte_len > self.limits.max_total_bytes {
            return InsertOutcome::Rejected { key, value };
        }

        let mut evicted = Vec::new();
        while self.used_bytes > self.limits.max_total_bytes - byte_len {
            let Some((evicted_key, evicted_value)) = self.pop_oldest() else {
                break;
            };
            evicted.push((evicted_key, evicted_value));
        }

        self.used_bytes += byte_len;
        self.entries.insert(key, BufferedValue { value, byte_len });
        InsertOutcome::Stored { evicted }
    }

    /// Removes an entry and returns its value, releasing its byte charge.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.remove_entry(key).map(|(_, value)| value)
    }

    fn remove_entry<Q>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let (key, entry) = self.entries.remove_entry(key)?;
        self.used_bytes -= entry.byte_len;
        Some((key, entry.value))
    }

    /// Keep matching entries in FIFO order and release the other byte charges.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.entries.retain(|key, entry| {
            let retained = keep(key, &entry.value);
            if !retained {
                self.used_bytes -= entry.byte_len;
            }
            retained
        });
    }

    /// Removes all entries and releases all byte charges.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    fn pop_oldest(&mut self) -> Option<(K, V)> {
        let (key, entry) = self.entries.pop_front()?;
        self.used_bytes -= entry.byte_len;
        Some((key, entry.value))
    }
}
