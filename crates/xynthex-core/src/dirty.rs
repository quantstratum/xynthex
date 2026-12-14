//! Change journals for the incremental scenario figures
//! (`docs/design/margin-incremental.md` section 3): the stores the figures
//! read (the ledger's positions, the order table) mark the keys they write,
//! and the gate takes the marks before it evaluates.
//!
//! A journal is not part of the state of its store: two journals are always
//! equal, so no comparison, output or hash sees it. A clone copies the
//! marks, so a cloned store and its cloned gate stay in step. The set is
//! bounded by its key space (a key is marked once until it is taken).

use std::cell::RefCell;
use std::collections::BTreeSet;

/// The keys written since the last [`Dirty::take`].
pub(crate) struct Dirty<K: Ord>(RefCell<BTreeSet<K>>);

impl<K: Ord> Default for Dirty<K> {
    fn default() -> Self {
        Self(RefCell::new(BTreeSet::new()))
    }
}

impl<K: Ord + Clone> Clone for Dirty<K> {
    fn clone(&self) -> Self {
        Self(RefCell::new(self.0.borrow().clone()))
    }
}

impl<K: Ord> PartialEq for Dirty<K> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<K: Ord> Eq for Dirty<K> {}

impl<K: Ord> std::fmt::Debug for Dirty<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dirty")
    }
}

impl<K: Ord> Dirty<K> {
    /// Marks `key` as written.
    pub(crate) fn mark(&self, key: K) {
        self.0.borrow_mut().insert(key);
    }

    /// The keys written since the last take, in key order; the journal is
    /// then empty.
    pub(crate) fn take(&self) -> BTreeSet<K> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

/// A map whose every write marks its key: the only way to change it is
/// [`Journaled::insert`] and [`Journaled::remove`], so no mutation path can
/// skip the journal (no `&mut` to a value escapes). Equality compares the
/// entries only.
#[derive(Clone)]
pub(crate) struct Journaled<K: Ord, V> {
    map: std::collections::BTreeMap<K, V>,
    dirty: Dirty<K>,
}

impl<K: Ord, V> Default for Journaled<K, V> {
    fn default() -> Self {
        Self {
            map: std::collections::BTreeMap::new(),
            dirty: Dirty::default(),
        }
    }
}

impl<K: Ord, V: PartialEq> PartialEq for Journaled<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.map == other.map
    }
}

impl<K: Ord, V: Eq> Eq for Journaled<K, V> {}

impl<K: Ord + std::fmt::Debug, V: std::fmt::Debug> std::fmt::Debug for Journaled<K, V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.map.fmt(f)
    }
}

impl<K: Ord + Clone, V> Journaled<K, V> {
    /// The entries, read only.
    pub(crate) const fn map(&self) -> &std::collections::BTreeMap<K, V> {
        &self.map
    }

    /// Writes `key`, marking it.
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.dirty.mark(key.clone());
        self.map.insert(key, value)
    }

    /// Removes `key`, marking it if it was there.
    pub(crate) fn remove(&mut self, key: &K) -> Option<V> {
        let old = self.map.remove(key)?;
        self.dirty.mark(key.clone());
        Some(old)
    }

    /// Marks `key` as written without writing it.
    pub(crate) fn mark(&self, key: K) {
        self.dirty.mark(key);
    }

    /// The keys written since the last call.
    pub(crate) fn take_dirty(&self) -> BTreeSet<K> {
        self.dirty.take()
    }
}

impl<K: Ord, V> std::ops::Deref for Journaled<K, V> {
    type Target = std::collections::BTreeMap<K, V>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A journaled map marks every insert and every removal of a present
    /// key; a clone keeps the marks; equality reads the entries only.
    #[test]
    fn every_write_is_marked_and_equality_ignores_the_journal() {
        let mut m: Journaled<u32, i64> = Journaled::default();
        m.insert(1, 10);
        m.insert(2, 20);
        m.insert(1, 11);
        assert_eq!(m.get(&1), Some(&11));
        let copy = m.clone();
        assert_eq!(m.take_dirty(), BTreeSet::from([1, 2]));
        assert_eq!(
            copy.take_dirty(),
            BTreeSet::from([1, 2]),
            "a clone keeps the marks"
        );
        assert!(m.remove(&3).is_none());
        assert!(
            m.take_dirty().is_empty(),
            "removing an absent key writes nothing"
        );
        assert_eq!(m.remove(&2), Some(20));
        assert_eq!(m.take_dirty(), BTreeSet::from([2]));
        let mut other: Journaled<u32, i64> = Journaled::default();
        other.insert(1, 11);
        assert_eq!(m, other);
        assert_eq!(other.take_dirty(), BTreeSet::from([1]));
        assert_eq!(m, other, "the journal is not part of equality");
    }
}
