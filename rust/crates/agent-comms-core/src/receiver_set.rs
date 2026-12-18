//! Observer fan-out receiver sets (`#500`).

/// Opaque registration handle returned by [`ReceiverSet::add`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReceiverToken(pub u64);

/// Generic ordered collection of registered event observers keyed by monotonic [`ReceiverToken`].
#[derive(Clone, Debug)]
pub struct ReceiverSet<T> {
    entries: Vec<(u64, T)>,
    next_id: u64,
}

impl<T> Default for ReceiverSet<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }
}

impl<T> ReceiverSet<T> {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a receiver and returns its removal token.
    pub fn add(&mut self, receiver: T) -> ReceiverToken {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push((id, receiver));
        ReceiverToken(id)
    }

    /// Removes a receiver by token, returning whether it was present.
    pub fn remove(&mut self, token: ReceiverToken) -> bool {
        let Some(pos) = self.entries.iter().position(|(id, _)| *id == token.0) else {
            return false;
        };
        self.entries.remove(pos);
        true
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().map(|(_, receiver)| receiver)
    }
}

/// Lightweight token index tracking insertion order and active state across the Wasm boundary.
#[derive(Clone, Debug, Default)]
pub struct ReceiverSetIndex {
    inner: ReceiverSet<()>,
}

impl ReceiverSetIndex {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self) -> u64 {
        self.inner.add(()).0
    }

    pub fn remove(&mut self, token_id: u64) -> bool {
        self.inner.remove(ReceiverToken(token_id))
    }

    #[must_use]
    pub fn has_any(&self, has_primary: bool) -> bool {
        has_primary || !self.inner.is_empty()
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<u64> {
        self.inner.entries.iter().map(|(id, ())| *id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_and_snapshot_preserve_order() {
        let mut set = ReceiverSet::new();
        let t1 = set.add("first");
        let t2 = set.add("second");
        let t3 = set.add("third");
        assert!(set.remove(t2));
        assert!(!set.remove(t2));
        let remaining: Vec<&str> = set.iter().copied().collect();
        assert_eq!(remaining, vec!["first", "third"]);
        assert!(set.remove(t1));
        assert!(set.remove(t3));
        assert!(set.is_empty());

        let mut idx = ReceiverSetIndex::new();
        assert!(!idx.has_any(false));
        assert!(idx.has_any(true));
        let a = idx.add();
        let b = idx.add();
        assert!(idx.has_any(false));
        assert_eq!(idx.snapshot(), vec![a, b]);
        assert!(idx.remove(a));
        assert_eq!(idx.snapshot(), vec![b]);
    }
}
