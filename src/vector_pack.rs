//! Exact search over transposed groups of eight vectors. Each lane preserves
//! the original coordinate order, f64 products and compensated summation.
//! A rank is an offset in case-sensitive ID order, so parallel merges and
//! the serial heap have the same tiebreaker.
use super::{Candidate, check_dimensions, chunk, decode, range};
use crate::{Value, cache::Reservation, engine::Table};
use ordered_float::OrderedFloat;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const LANES: usize = 8;
const PARALLEL: usize = 256 * 1024;
type Tile = [f32; LANES];
type Rank = (Reverse<OrderedFloat<f64>>, usize);

#[derive(Default)]
struct Group {
    ids: [u64; LANES],
    norm: [f64; LANES],
    len: usize,
}

pub(crate) struct Packed {
    data: Vec<Tile>,
    groups: Vec<Group>,
    dims: usize,
    _reservation: Reservation,
}

fn keep(heap: &mut BinaryHeap<Rank>, rank: Rank, k: usize) {
    if heap.len() < k {
        heap.push(rank)
    } else if rank < *heap.peek().unwrap() {
        *heap.peek_mut().unwrap() = rank;
    }
}

fn load(group: &mut Group, tiles: &mut [Tile], t: &Table) -> Result<(), String> {
    for lane in 0..group.len {
        let item = chunk(&t.rows[&group.ids[lane]])?;
        check_dimensions(item.dimensions, tiles.len())?;
        let mut norm = 0.;
        let mut invalid = 0;
        for (tile, digits) in tiles
            .iter_mut()
            .zip(item.data.as_bytes().as_chunks::<8>().0)
        {
            let x = decode(digits, &mut invalid);
            tile[lane] = x;
            norm += f64::from(x) * f64::from(x);
        }
        if invalid > 15 || norm == 0. || !norm.is_finite() {
            return Err(
                "Stored embedding contains invalid, nonfinite or all-zero coordinates.".into(),
            );
        }
        group.norm[lane] = norm;
    }
    Ok(())
}

#[inline]
fn score(tiles: &[Tile], query: &[f32]) -> [f64; LANES] {
    let mut dot = [0f64; LANES];
    let mut correction = [0f64; LANES];
    for (tile, &q) in tiles.iter().zip(query) {
        let q = f64::from(q);
        for lane in 0..LANES {
            let term = f64::from(tile[lane]) * q;
            let prev = dot[lane];
            let next = prev + term;
            correction[lane] += if prev.abs() >= term.abs() {
                (prev - next) + term
            } else {
                (term - next) + prev
            };
            dot[lane] = next;
        }
    }
    std::array::from_fn(|i| dot[i] + correction[i])
}

impl Packed {
    pub(super) fn build(t: &Table, prefix: &str, dims: usize) -> Result<Option<Self>, String> {
        // Counting is bounded even when a collection is too big to pack.
        let stride = dims * size_of::<Tile>() + size_of::<Group>();
        let max_groups = 64 * 1024 * 1024 / stride;
        let n = range(t, prefix).take(max_groups * LANES + 1).count();
        let count = n.div_ceil(LANES);
        if count > max_groups || n < 64 {
            return Ok(None);
        }
        let Some(reservation) = Reservation::new(count * stride + prefix.len()) else {
            return Ok(None);
        };
        let mut data = Vec::new();
        let mut groups = Vec::new();
        if data.try_reserve_exact(count * dims).is_err() || groups.try_reserve_exact(count).is_err()
        {
            return Ok(None);
        }
        data.resize(count * dims, [0.; LANES]);
        groups.resize_with(count, Group::default);
        for (offset, id) in t
            .primary_from(Value::Text(prefix.into()))
            .take(n)
            .enumerate()
        {
            let g = &mut groups[offset / LANES];
            g.ids[offset % LANES] = id;
            g.len += 1;
        }
        if n * dims >= PARALLEL {
            groups
                .par_iter_mut()
                .zip(data.par_chunks_mut(dims))
                .with_min_len(8)
                .try_for_each(|(g, d)| load(g, d, t))?;
        } else {
            for (g, d) in groups.iter_mut().zip(data.chunks_mut(dims)) {
                load(g, d, t)?
            }
        }
        Ok(Some(Self {
            data,
            groups,
            dims,
            _reservation: reservation,
        }))
    }

    pub(super) fn search<'a>(
        &self,
        t: &'a Table,
        query: &[f32],
        query_norm: f64,
        k: usize,
    ) -> Result<Vec<Candidate<'a>>, String> {
        check_dimensions(self.dims, query.len())?;
        let visit = |mut heap: BinaryHeap<Rank>, i: usize| {
            let group = &self.groups[i];
            let dots = score(&self.data[i * self.dims..(i + 1) * self.dims], query);
            for (lane, dot) in dots.iter().enumerate().take(group.len) {
                let cosine = (dot / (group.norm[lane] * query_norm).sqrt()).clamp(-1., 1.);
                keep(
                    &mut heap,
                    (Reverse(OrderedFloat(cosine)), i * LANES + lane),
                    k,
                );
            }
            heap
        };
        let empty = || BinaryHeap::with_capacity(k);
        let best = if self.data.len() * LANES >= PARALLEL {
            (0..self.groups.len())
                .into_par_iter()
                .with_min_len(16)
                .fold(empty, visit)
                .reduce(empty, |mut a, b| {
                    for item in b {
                        keep(&mut a, item, k)
                    }
                    a
                })
        } else {
            (0..self.groups.len()).fold(empty(), visit)
        };
        best.into_sorted_vec()
            .into_iter()
            .map(|(score, offset)| {
                let id = self.groups[offset / LANES].ids[offset % LANES];
                let item = chunk(&t.rows[&id])?;
                Ok(Candidate {
                    score,
                    id: item.id,
                    text: item.text,
                    metadata: item.metadata,
                })
            })
            .collect()
    }
}
