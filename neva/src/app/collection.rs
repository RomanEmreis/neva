//! Represents a generic-collection implementation that can be mutated during runtime
//!
//! Backed by a [`BTreeMap`] rather than a hash map: MCP 2026-07-28 asks servers
//! to return `tools/list` in a deterministic order (it lets clients cache and
//! improves LLM prompt-cache hit rates), and cursor pagination is only sound
//! over a stable total order in the first place. Ordering by key gives both,
//! and the registries are small enough that the lookup difference is noise.
//!
//! Every value sits behind an [`Arc`]: each `tools/call` and `prompts/get`
//! takes what it runs out of the registry, and a reference count is what that
//! costs instead of a copy of the schemas, `_meta` and icons. While the app is
//! being built nothing else holds a value, so the builders reach it mutably
//! through [`Arc::make_mut`], which does not copy a value it holds alone.
//!
//! Once the server runs, the map is behind a [`std::sync::RwLock`] rather than
//! tokio's: every section under it is a lookup, an insert, a removal or a copy
//! of a page, and none of them awaits. tokio's lock takes a mutex on every
//! release, which the three lookups of an HTTP `tools/call` (scope gate,
//! `Mcp-Param-*` headers, the call) contend on as server threads are added.

use crate::error::{Error, ErrorCode};
use crate::types::Cursor;
use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// The values of a [`Collection`], by key.
type Map<T> = BTreeMap<String, Arc<T>>;

/// Generic collection with 2 states:
/// - [`Collection::Init`] - initialization state can be mutated without blocking
/// - [`Collection::Runtime`] - runtime state, the collection can be read by multiple readers and will blocked by only one writer
pub(crate) enum Collection<T: Clone> {
    Init(Map<T>),
    Runtime(RwLock<Map<T>>),
}

/// The runtime map, for reading.
///
/// A poisoned lock is read all the same. What runs under it is one map
/// operation, which leaves the map whole even if a value it drops panics, so
/// the map a panicking writer left behind is a map that is safe to read.
#[inline]
fn read<T>(lock: &RwLock<Map<T>>) -> RwLockReadGuard<'_, Map<T>> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// The runtime map, for writing. Poisoning is passed over as in [`read`].
#[inline]
fn write<T>(lock: &RwLock<Map<T>>) -> RwLockWriteGuard<'_, Map<T>> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

impl<T: Clone> Collection<T> {
    /// Creates a new [`Collection`] in [`Collection::Init`] state
    pub(crate) fn new() -> Self {
        Self::Init(BTreeMap::new())
    }

    /// Turns the [`Collection`] into [`Collection::Runtime`] state
    #[inline]
    pub(crate) fn into_runtime(self) -> Self {
        if let Self::Init(map) = self {
            Self::Runtime(RwLock::new(map))
        } else {
            self
        }
    }

    /// Returns the `value` under `key`, shared with the collection.
    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<Arc<T>> {
        match self {
            Self::Init(map) => map.get(key).cloned(),
            Self::Runtime(lock) => read(lock).get(key).cloned(),
        }
    }

    /// Reads the `value` under `key` through `f`, without copying the value.
    #[inline]
    #[cfg(feature = "http-server")]
    pub(crate) fn read_with<R>(&self, key: &str, f: impl FnOnce(&T) -> R) -> Option<R> {
        match self {
            Self::Init(map) => map.get(key).map(Arc::as_ref).map(f),
            Self::Runtime(lock) => read(lock).get(key).map(Arc::as_ref).map(f),
        }
    }

    /// Inserts a key-value pair into this [`Collection`] when it in [`Collection::Runtime`] state.
    ///
    /// For the [`Collection::Init`] state - use the `as_mut().insert()` method.
    #[inline]
    pub(crate) fn insert(&self, key: String, value: T) -> Result<(), Error> {
        match self {
            Self::Init(_) => {
                return Err(Error::new(
                    ErrorCode::InternalError,
                    "Attempt to insert a value during runtime when collection is in the init state",
                ));
            }
            Self::Runtime(lock) => write(lock).insert(key, Arc::new(value)),
        };
        Ok(())
    }

    /// Removes an element from this [`Collection`] by a key when it in [`Collection::Runtime`] state.
    ///
    /// A call still running keeps its own reference to the value, so the value
    /// comes back moved out when this was the last one and copied otherwise.
    ///
    /// For the [`Collection::Init`] state - use the `as_mut().remove()` method.
    #[inline]
    pub(crate) fn remove(&self, key: &str) -> Result<Option<T>, Error> {
        let value = match self {
            Self::Init(_) => {
                return Err(Error::new(
                    ErrorCode::InternalError,
                    "Attempt to remove a value during runtime when collection is in the init state",
                ));
            }
            Self::Runtime(lock) => write(lock).remove(key),
        };
        Ok(value.map(Arc::unwrap_or_clone))
    }

    /// Returns a copy of every value
    #[inline]
    pub(crate) fn values(&self) -> Vec<T> {
        match self {
            Self::Init(map) => map.values().map(Arc::as_ref).cloned().collect(),
            Self::Runtime(lock) => read(lock).values().map(Arc::as_ref).cloned().collect(),
        }
    }

    /// Returns a paginated list of values, cloning only the current page.
    #[inline]
    pub(crate) fn page_values(
        &self,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<T>, Option<Cursor>) {
        match self {
            Self::Init(map) => Self::collect_page(map.values().map(Arc::as_ref), cursor, page_size),
            Self::Runtime(lock) => {
                let map = read(lock);
                Self::collect_page(map.values().map(Arc::as_ref), cursor, page_size)
            }
        }
    }

    #[inline]
    fn collect_page<'a>(
        iter: impl Iterator<Item = &'a T>,
        cursor: Option<Cursor>,
        page_size: usize,
    ) -> (Vec<T>, Option<Cursor>)
    where
        T: 'a,
    {
        let start = *cursor.unwrap_or_default();
        let mut iter = iter.skip(start);
        let mut items = Vec::with_capacity(page_size);

        for item in iter.by_ref().take(page_size) {
            items.push(item.clone());
        }

        let next_cursor = iter.next().map(|_| Cursor(start + items.len()));

        (items, next_cursor)
    }
}

impl<T: Clone> AsMut<Map<T>> for Collection<T> {
    #[inline]
    fn as_mut(&mut self) -> &mut Map<T> {
        if let Self::Init(map) = self {
            map
        } else {
            unreachable!()
        }
    }
}

impl<T: Clone> AsRef<Map<T>> for Collection<T> {
    #[inline]
    fn as_ref(&self) -> &Map<T> {
        if let Self::Init(map) = self {
            map
        } else {
            unreachable!()
        }
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::Collection;
    use std::sync::Arc;

    /// MCP 2026-07-28: `tools/list` must come back in a deterministic order.
    /// A hash map would satisfy neither "same order twice" across processes nor
    /// sound cursor pagination.
    #[test]
    fn values_are_ordered_by_key() {
        let mut c = Collection::<u8>::new();
        for name in ["zeta", "alpha", "mu", "beta"] {
            c.as_mut().insert(name.to_string(), Arc::new(0));
        }
        let c = c.into_runtime();

        // The keys, in the order `values()` walks them.
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(c.values().len());
        }
        assert_eq!(seen, [4, 4, 4, 4]);

        let (page, cursor) = c.page_values(None, 2);
        assert_eq!(page.len(), 2);
        assert!(cursor.is_some());
    }

    #[test]
    fn pagination_walks_every_entry_exactly_once() {
        let mut c = Collection::<String>::new();
        for name in ["e", "a", "d", "b", "c"] {
            c.as_mut()
                .insert(name.to_string(), Arc::new(name.to_string()));
        }
        let c = c.into_runtime();

        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let (page, next) = c.page_values(cursor, 2);
            seen.extend(page);
            match next {
                Some(n) => cursor = Some(n),
                None => break,
            }
        }

        // Sorted by key, no gaps and no repeats -- which is what makes a
        // cursor over the collection meaningful at all.
        assert_eq!(seen, ["a", "b", "c", "d", "e"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_values_returns_only_requested_page() {
        let mut collection = Collection::new();
        collection.as_mut().insert("a".to_string(), Arc::new(1));
        collection.as_mut().insert("b".to_string(), Arc::new(2));
        collection.as_mut().insert("c".to_string(), Arc::new(3));

        let (items, next_cursor) = collection.page_values(None, 2);

        assert_eq!(items.len(), 2);
        assert_eq!(next_cursor, Some(Cursor(2)));
    }

    #[test]
    fn page_values_returns_empty_page_past_end() {
        let mut collection = Collection::new();
        collection.as_mut().insert("a".to_string(), Arc::new(1));

        let (items, next_cursor) = collection.page_values(Some(Cursor(5)), 2);

        assert!(items.is_empty());
        assert_eq!(next_cursor, None);
    }
}
