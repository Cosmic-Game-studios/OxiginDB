//! Transient integer projections for repeated analytics. Blocks carry
//! validity masks and exact statistics, so an aggregate can skip disjoint
//! blocks and merge fully covered blocks without visiting individual rows.
//! Projection order is stable row-ID order across all columns of the table.
use super::{
    Accumulator, Agg, DataType, Db, Field, Output, Predicate, QueryResult, Scan, Select, Table,
    Term, Value, ordered,
};
use crate::cache::Reservation;
use std::sync::Arc;

const BLOCK: usize = 1024;
const MIN_ROWS: usize = 4 * BLOCK;
const MAX_GROUPS: usize = 65536;

#[derive(Clone, Copy)]
struct Stats {
    rows: usize,
    count: usize,
    sum: i128,
    min: i64,
    max: i64,
}
impl Default for Stats {
    fn default() -> Self {
        Self {
            rows: 0,
            count: 0,
            sum: 0,
            min: i64::MAX,
            max: i64::MIN,
        }
    }
}
impl Stats {
    #[inline]
    fn push(&mut self, n: i64) {
        self.rows += 1;
        self.count += 1;
        self.sum += i128::from(n);
        self.min = self.min.min(n);
        self.max = self.max.max(n);
    }
    fn merge(&mut self, other: &Self, include_nulls: bool) {
        self.rows += if include_nulls {
            other.rows
        } else {
            other.count
        };
        self.count += other.count;
        self.sum += other.sum;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }
    fn output(&self, field: Field, key: &Value) -> Db<Value> {
        match field.agg {
            None => Ok(key.clone()),
            Some(Agg::Count) => Ok(Value::Int(if field.col.is_some() {
                self.count
            } else {
                self.rows
            } as i64)),
            Some(_) if self.count == 0 => Ok(Value::Null),
            Some(Agg::Min) => Ok(Value::Int(self.min)),
            Some(Agg::Max) => Ok(Value::Int(self.max)),
            Some(Agg::Sum | Agg::Avg) => Accumulator {
                count: self.count as i64,
                integer: self.sum,
                ..Default::default()
            }
            .finish(field),
        }
    }
}

#[derive(Default)]
struct Block {
    stats: Stats,
    valid: [u64; BLOCK / 64],
}
impl Block {
    #[inline]
    fn present(&self, i: usize) -> bool {
        self.valid[i / 64] & (1u64 << (i % 64)) != 0
    }
}
pub(crate) struct Column {
    data: Vec<i64>,
    blocks: Vec<Block>,
    all: Stats,
    _reservation: Reservation,
}

impl Column {
    fn obtain(table: &Table, col: usize) -> Option<Arc<Self>> {
        let n = table.rows.len();
        let size = n
            .checked_mul(size_of::<i64>())?
            .checked_add(n.div_ceil(BLOCK).checked_mul(size_of::<Block>())?)?;
        table
            .integers
            .obtain::<()>(col, || Ok(Self::build(table, col, size)))
            .ok()
            .flatten()
    }

    fn build(table: &Table, col: usize, size: usize) -> Option<Self> {
        let reservation = Reservation::new(size)?;
        let mut data = Vec::new();
        let mut blocks = Vec::new();
        let n = table.rows.len();
        data.try_reserve_exact(n).ok()?;
        blocks.try_reserve_exact(n.div_ceil(BLOCK)).ok()?;
        for (i, row) in table.rows.values().enumerate() {
            if i % BLOCK == 0 {
                blocks.push(Block::default())
            }
            let b = blocks.last_mut().unwrap();
            match row[col] {
                Value::Int(v) => {
                    data.push(v);
                    b.valid[(i % BLOCK) / 64] |= 1u64 << (i % 64);
                    b.stats.push(v)
                }
                Value::Null => {
                    data.push(0);
                    b.stats.rows += 1
                }
                _ => return None,
            }
        }
        let mut all = Stats::default();
        for b in &blocks {
            all.merge(&b.stats, true)
        }
        Some(Self {
            data,
            blocks,
            all,
            _reservation: reservation,
        })
    }

    fn aggregate(&self, (lo, hi, nulls): (i64, i64, bool)) -> Stats {
        let mut total = Stats::default();
        if self.all.min >= lo && self.all.max <= hi {
            total.merge(&self.all, nulls);
            return total;
        }
        for (b, values) in self.blocks.iter().zip(self.data.chunks(BLOCK)) {
            let s = &b.stats;
            if s.min >= lo && s.max <= hi {
                total.merge(s, nulls);
                continue;
            }
            if nulls {
                total.rows += s.rows - s.count;
            }
            if s.max < lo || s.min > hi || lo > hi {
                continue;
            }
            // Individual values are read only in partially covered blocks.
            if s.rows == s.count {
                for &v in values {
                    if lo <= v && v <= hi {
                        total.push(v)
                    }
                }
            } else {
                for (i, &v) in values.iter().enumerate() {
                    if b.present(i) && lo <= v && v <= hi {
                        total.push(v)
                    }
                }
            }
        }
        total
    }

    fn groups(&self, key: &Self, bounds: (i64, i64, bool)) -> Option<Vec<(Value, Stats)>> {
        let width = if key.all.count == 0 {
            0
        } else {
            usize::try_from(i128::from(key.all.max) - i128::from(key.all.min) + 1).ok()?
        };
        // Use the ordinary hash aggregate when integer keys are too sparse.
        if width > MAX_GROUPS.min(self.data.len() / 2) {
            return None;
        }
        let mut states = vec![Stats::default(); width + 1];
        let mut order = Vec::new();
        let mut accumulate = |index: usize, value: Option<i64>| {
            let stats = &mut states[index];
            if stats.rows == 0 {
                order.push(index);
            }
            if let Some(v) = value {
                stats.push(v)
            } else {
                stats.rows += 1
            }
        };
        let (lo, hi, nulls) = bounds;
        let group_index = |v: i64| v.wrapping_sub(key.all.min) as usize;
        if key.all.rows == key.all.count
            && self.all.rows == self.all.count
            && lo <= self.all.min
            && hi >= self.all.max
        {
            for (&v, &g) in self.data.iter().zip(&key.data) {
                accumulate(group_index(g), Some(v))
            }
        } else {
            for (i, (&v, &g)) in self.data.iter().zip(&key.data).enumerate() {
                let present = self.blocks[i / BLOCK].present(i % BLOCK);
                if (present && (v < lo || v > hi)) || (!present && !nulls) {
                    continue;
                }
                let index = if key.blocks[i / BLOCK].present(i % BLOCK) {
                    group_index(g)
                } else {
                    width
                };
                accumulate(index, present.then_some(v));
            }
        }
        Some(
            order
                .into_iter()
                .map(|idx| {
                    let label = if idx == width {
                        Value::Null
                    } else {
                        Value::Int(key.all.min + idx as i64)
                    };
                    (label, states[idx])
                })
                .collect(),
        )
    }
}

fn first_column(p: &Predicate) -> Option<usize> {
    match p {
        Predicate::Compare(Term::Col(i), _, _)
        | Predicate::Compare(_, _, Term::Col(i))
        | Predicate::IsNull(Term::Col(i), _) => Some(*i),
        Predicate::And(a, b) => first_column(a).or_else(|| first_column(b)),
        _ => None,
    }
}

pub(super) fn aggregate(
    scan: &Scan,
    out: &Output,
    q: &Select,
    explain: bool,
) -> Option<Db<QueryResult>> {
    let t = scan.table;
    if t.rows.len() < MIN_ROWS
        || scan.seek.is_some()
        || scan.adaptive.is_some()
        || scan.path.is_some()
        || out.groups.len() > 1
        || scan
            .predicate
            .as_ref()
            .is_some_and(|p| p.equality().is_some())
    {
        return None;
    }
    let group = out.groups.first().copied();
    let mut measurements = out
        .fields
        .iter()
        .filter(|f| f.agg.is_some())
        .filter_map(|f| f.col);
    let col = measurements
        .next()
        .or_else(|| first_column(scan.predicate.as_ref()?))
        .or(group)?;
    if measurements.any(|c| c != col)
        || t.columns[col].ty != DataType::Int
        || group.is_some_and(|g| t.columns[g].ty != DataType::Int)
    {
        return None;
    }
    let bounds = ordered::integer_bounds(scan, col)?;
    let mut result = QueryResult {
        columns: out.names.clone(),
        plan: if group.is_some() {
            "Columnar Group"
        } else {
            "Columnar Aggregate"
        }
        .into(),
        ..Default::default()
    };
    if explain {
        result.columns = vec!["Step".into(), "Operation".into(), "Details".into()];
        result.rows.push(vec![
            Value::Int(1),
            Value::Text(result.plan.clone()),
            Value::Text(format!(
                "{}.{} · blocks of {BLOCK} integers · row fallback if unavailable",
                q.from.table, t.columns[col].name
            )),
        ]);
        return Some(Ok(result));
    }
    if q.limit == Some(0) {
        return Some(Ok(result));
    }
    let metric = Column::obtain(t, col)?;
    let states = if let Some(g) = group {
        let key = if g == col {
            metric.clone()
        } else {
            Column::obtain(t, g)?
        };
        metric.groups(&key, bounds)?
    } else {
        vec![(Value::Null, metric.aggregate(bounds))]
    };
    // Finish every field before pagination so even a hidden or skipped
    // overflowing SUM is reported in the same way as the row executor.
    let mut rows = Vec::with_capacity(states.len());
    for (key, stats) in states {
        let row = out
            .fields
            .iter()
            .map(|&field| stats.output(field, &key))
            .collect::<Db<Vec<_>>>();
        match row {
            Ok(row) => rows.push(row),
            Err(e) => return Some(Err(e)),
        }
    }
    if !out.order.is_empty() {
        rows.sort_by(|a, b| out.ordering(|i| a[i].cmp(&b[i])))
    }
    result.rows = rows
        .into_iter()
        .skip(q.offset)
        .take(q.limit.unwrap_or(usize::MAX))
        .map(|mut row| {
            row.truncate(out.names.len());
            row
        })
        .collect();
    Some(Ok(result))
}
