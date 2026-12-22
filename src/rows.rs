//! Stable row IDs with a dense append region. A relation has at least one
//! column, so an empty Vec is an unambiguous vacant slot and allocates nothing.
//! Rare surviving rows after a large delete can move to a sparse prefix.
//! Repacking never changes an ID or the scan order.
use crate::Row;
use std::collections::BTreeMap;
use std::ops::Index;

#[derive(Debug, Default)]
pub struct Rows {
    prefix: BTreeMap<u64, Row>,
    base: u64,
    slots: Vec<Row>,
    live: usize,
    origin: u64,
}

impl PartialEq for Rows {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Index<&u64> for Rows {
    type Output = Row;
    #[inline]
    fn index(&self, id: &u64) -> &Row {
        self.get(id).expect("Internal row ID is missing")
    }
}

impl Rows {
    pub(crate) fn align(&mut self, key: i64, id: u64) {
        self.origin = (key as u64).wrapping_sub(id);
    }

    pub(crate) fn predict(&self, key: i64) -> u64 {
        (key as u64).wrapping_sub(self.origin)
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.prefix.len() + self.live
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn get(&self, id: &u64) -> Option<&Row> {
        if *id < self.base {
            return self.prefix.get(id);
        }
        let slot = usize::try_from(*id - self.base).ok()?;
        self.slots.get(slot).filter(|r| !r.is_empty())
    }

    pub(crate) fn cells_mut(&mut self, id: u64) -> &mut [crate::Value] {
        let row = if id < self.base {
            self.prefix
                .get_mut(&id)
                .expect("Missing row in sparse prefix")
        } else {
            &mut self.slots[(id - self.base) as usize]
        };
        debug_assert!(!row.is_empty());
        row.as_mut_slice()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (u64, &Row)> {
        self.prefix.iter().map(|(&id, r)| (id, r)).chain(
            self.slots
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.is_empty())
                .map(|(i, r)| (self.base + i as u64, r)),
        )
    }

    #[inline]
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Row> {
        self.prefix
            .values()
            .chain(self.slots.iter().filter(|r| !r.is_empty()))
    }

    // Only the engine can fill a row. New IDs are consecutive, reversals
    // either refill a slot or restore an ID in the sparse prefix.
    pub(crate) fn replace(&mut self, id: u64, row: Option<Row>) -> Option<Row> {
        debug_assert!(row.as_ref().is_none_or(|r| !r.is_empty()));
        if id < self.base {
            return match row {
                Some(r) => self.prefix.insert(id, r),
                None => self.prefix.remove(&id),
            };
        }
        let i = usize::try_from(id - self.base).expect("Row slot exceeds address space");
        if i == self.slots.len() {
            self.slots
                .push(row.expect("Missing row at end of relation"));
            self.live += 1;
            return None;
        }
        let old = std::mem::replace(&mut self.slots[i], row.unwrap_or_default());
        self.live += usize::from(!self.slots[i].is_empty());
        if old.is_empty() {
            None
        } else {
            self.live -= 1;
            Some(old)
        }
    }

    pub(crate) fn reserve(&mut self, n: usize) -> Result<(), String> {
        self.slots
            .try_reserve(n)
            .map_err(|_| "Insufficient memory for inserted rows.".into())
    }

    pub(crate) fn truncate(&mut self, next: u64) {
        // Undo has already removed each live entry and its index postings.
        if next < self.base {
            debug_assert!(
                self.prefix
                    .last_key_value()
                    .is_none_or(|(&id, _)| id < next)
            );
            self.base = next;
        }
        self.slots.truncate((next - self.base) as usize);
        self.reclaim();
    }

    pub(crate) fn reclaim(&mut self) {
        // Bound memory after both deletes and an aborted bulk insertion.
        // Leave small, short-lived holes alone. A later rollback can restore
        // deleted rows in the prefix without allocating the missing ID span.
        if self.slots.len() > 4096 && self.live <= self.slots.len() / 4 {
            let start = self.base;
            self.base += self.slots.len() as u64;
            for (i, r) in std::mem::take(&mut self.slots).into_iter().enumerate() {
                if !r.is_empty() {
                    self.prefix.insert(start + i as u64, r);
                }
            }
            self.live = 0;
        } else if self.slots.capacity() > 4096 && self.slots.len() <= self.slots.capacity() / 4 {
            self.slots.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value::Int;
    #[test]
    fn sparse_deletes_restore_and_append_keep_ids_and_order() {
        let mut rows = Rows::default();
        for n in 0..10_000 {
            rows.replace(n, Some(vec![Int(n as i64)]));
        }
        for n in 0..9999 {
            if n % 100 != 0 {
                rows.replace(n, None);
            }
        }
        rows.reclaim();
        assert!(rows.slots.is_empty());
        rows.replace(23, Some(vec![Int(23)]));
        rows.replace(10_000, Some(vec![Int(10_000)]));
        assert_eq!(rows.len(), 103);
        assert!(rows.iter().map(|(n, _)| n).is_sorted());
        for (i, r) in rows.iter() {
            assert_eq!(&rows[&i], r);
            assert_eq!(r, &[Int(i as i64)])
        }
        for n in 3000..=10_000 {
            rows.replace(n, None);
        }
        rows.truncate(3000);
        rows.replace(3000, Some(vec![Int(1)]));
        assert_eq!(rows.iter().next_back(), Some((3000, &vec![Int(1)])));
        assert_eq!(rows.len(), 32);
    }
}
