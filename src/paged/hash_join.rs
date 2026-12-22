//! A bounded, insertion-ordered build side for unindexed Paged equality joins.
//! Complete the build before exposing any rows. A failed admission therefore
//! falls back without replaying a predicate, result or aggregate.
use super::{BoundJoin, Db, Row, Table, Tx, Value};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;

const BUDGET: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 131_072;
const MAX_CHAIN: u32 = 4096;
const END: u32 = u32::MAX;
const TEXT_OVERHEAD: usize = 32;

#[derive(Clone, Copy)]
struct Bucket {
    first: u32,
    last: u32,
    len: u32,
}

// Keep keys in their original columns. One flat row buffer and one link per
// retained row avoid both a second key allocation and per-key vector growth.
pub(super) struct HashJoin {
    buckets: Vec<Bucket>,
    links: Vec<u32>,
    cells: Vec<Value>,
    hash: RandomState,
    width: usize,
    rhs: usize,
    left: bool,
    remaining: usize,
}

fn fixed(buckets: usize, links: usize, cells: usize) -> Option<usize> {
    size_of::<HashJoin>()
        .checked_add(buckets.checked_mul(size_of::<Bucket>())?)?
        .checked_add(links.checked_mul(size_of::<u32>())?)?
        .checked_add(cells.checked_mul(size_of::<Value>())?)
}

fn shape(count: usize, width: usize) -> Option<(usize, usize)> {
    if count > MAX_ROWS || width == 0 {
        return None;
    }
    let buckets = count.max(1).next_power_of_two();
    let cells = count.checked_mul(width)?;
    (fixed(buckets, count, cells)? <= BUDGET).then_some((buckets, cells))
}

pub(super) fn eligible(tx: &Tx<'_>, rhs_name: &str, lhs: &Table, j: &BoundJoin<'_>) -> Db<bool> {
    Ok(!j.table.indexed(j.rhs)
        && lhs.columns[j.lhs].ty == j.table.columns[j.rhs].ty
        && shape(tx.count(rhs_name)?, j.table.columns.len()).is_some())
}

pub(super) fn build(
    tx: &Tx<'_>,
    rhs_name: &str,
    lhs: &Table,
    j: &BoundJoin<'_>,
) -> Db<Option<HashJoin>> {
    if !eligible(tx, rhs_name, lhs, j)? {
        return Ok(None);
    }
    let Some(mut join) = HashJoin::new(tx.count(rhs_name)?, j.table.columns.len(), j.rhs, j.left)
    else {
        return Ok(None);
    };
    let complete = tx.visit(rhs_name, None, false, |_, row| Ok(join.append(row)))?;
    Ok(complete.then_some(join))
}

impl HashJoin {
    fn new(count: usize, width: usize, rhs: usize, left: bool) -> Option<Self> {
        let (n, slots) = shape(count, width)?;
        let mut buckets = Vec::new();
        let mut links = Vec::new();
        let mut cells = Vec::new();
        buckets.try_reserve_exact(n).ok()?;
        links.try_reserve_exact(count).ok()?;
        cells.try_reserve_exact(slots).ok()?;
        let reserved = fixed(buckets.capacity(), links.capacity(), cells.capacity())?;
        let remaining = BUDGET.checked_sub(reserved)?;
        buckets.resize(
            n,
            Bucket {
                first: END,
                last: END,
                len: 0,
            },
        );
        Some(Self {
            buckets,
            links,
            cells,
            hash: RandomState::new(),
            width,
            rhs,
            left,
            remaining,
        })
    }

    fn bucket(&self, key: &Value) -> usize {
        self.hash.hash_one(key) as usize & (self.buckets.len() - 1)
    }

    // On false the entire builder is discarded, including any partial row.
    fn append(&mut self, row: &Row) -> bool {
        if row.len() != self.width {
            return false;
        }
        let key = &row[self.rhs];
        if *key == Value::Null {
            return true;
        }
        let index = self.bucket(key);
        let b = &mut self.buckets[index];
        if b.len == MAX_CHAIN
            || self.links.len() >= self.links.capacity()
            || self.cells.capacity() - self.cells.len() < self.width
        {
            return false;
        }
        for value in row {
            if let Value::Text(s) = value {
                let overhead = if s.is_empty() { 0 } else { TEXT_OVERHEAD };
                let mut copy = String::new();
                if s.len().saturating_add(overhead) > self.remaining
                    || copy.try_reserve_exact(s.len()).is_err()
                {
                    return false;
                }
                let Some(rest) = self
                    .remaining
                    .checked_sub(copy.capacity().saturating_add(overhead))
                else {
                    return false;
                };
                self.remaining = rest;
                copy.push_str(s);
                self.cells.push(Value::Text(copy));
            } else {
                self.cells.push(value.clone());
            }
        }
        let id = self.links.len() as u32;
        self.links.push(END);
        if b.first == END {
            b.first = id;
        } else {
            self.links[b.last as usize] = id;
        }
        b.last = id;
        b.len += 1;
        true
    }

    pub(super) fn visit(
        &self,
        key: &Value,
        nulls: &[Value],
        mut emit: impl FnMut(&[Value]) -> Db<bool>,
    ) -> Db<bool> {
        let mut matched = false;
        if *key != Value::Null {
            let mut id = self.buckets[self.bucket(key)].first;
            while id != END {
                let start = id as usize * self.width;
                let row = &self.cells[start..start + self.width];
                // Exact typed equality resolves hash collisions. ON determines
                // whether to extend a LEFT row, independently of WHERE in emit.
                if row[self.rhs] == *key {
                    matched = true;
                    if !emit(row)? {
                        return Ok(false);
                    }
                }
                id = self.links[id as usize];
            }
        }
        if self.left && !matched {
            emit(nulls)
        } else {
            Ok(true)
        }
    }
}
