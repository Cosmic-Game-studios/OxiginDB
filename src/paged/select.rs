//! Paged executor. Share the SQL binder, numeric semantics, WHERE evaluation,
//! join validation and range planner with the in-memory execution paths.
use super::*;
use crate::paged::Tx;
use std::{collections::BinaryHeap, ops::Bound};

type Probe = Option<(usize, Value)>;
pub(crate) fn mutation<'a>(
    name: &'a str,
    t: &'a Table,
    filter: Option<&'a Expr>,
) -> Db<(Probe, impl Fn(&Row) -> bool + 'a)> {
    let layout = Layout {
        left: (name, t),
        right: None,
    };
    let scan = Scan::bind(&layout, filter, Bindings::default())?;
    let probe = scan.seek.as_ref().and_then(|s| {
        let i = s.col;
        let unique =
            t.primary == Some(i) || t.indexes.values().any(|idx| idx.unique && idx.col == i);
        if !unique || s.null_key {
            return None;
        }
        let span = ordered::Span::new(&scan, i);
        match (span.lo, span.hi) {
            (Bound::Included(a), Bound::Included(b)) if a == b => Some((i, a)),
            _ => None,
        }
    });
    Ok((probe, move |row: &Row| scan.accepts(Record(row, &[]))))
}

// This governs retained projected rows and group states, independently of
// the shared page cache. A caller can page by an ordered, indexed column.
const WORK: usize = 16 * 1024 * 1024;
const TOO_BIG: &str = "Paged query exceeds the 16 MiB working budget. Select fewer fields or use an indexed filter and LIMIT.";
fn extra(v: &Value) -> usize {
    if let Value::Text(s) = v { s.len() } else { 0 }
}
fn bytes(row: &Row) -> usize {
    64 + row.capacity() * size_of::<Value>() + row.iter().map(extra).sum::<usize>()
}
fn charge(total: &mut usize, n: usize) -> Db<()> {
    *total = total.saturating_add(n);
    if *total > WORK {
        return Err(TOO_BIG.into());
    }
    Ok(())
}

#[derive(Default, Clone)]
struct Owned {
    item: Option<Value>,
    sum: Accumulator<'static>,
}
impl Owned {
    fn add(&mut self, field: Field, record: Record, total: &mut usize) -> Db<()> {
        let Some(i) = field.col else {
            self.sum.count += 1;
            return Ok(());
        };
        let v = record.at(i);
        if *v == Value::Null {
            return Ok(());
        }
        match field.agg {
            Some(Agg::Count) => self.sum.count += 1,
            Some(Agg::Sum | Agg::Avg) => {
                self.sum.count += 1;
                match v {
                    Value::Int(n) => self.sum.integer += i128::from(*n),
                    Value::Real(x) => *self.sum.real.get_or_insert(0.0) += x.0,
                    _ => unreachable!(),
                }
            }
            _ => {
                let change = self.item.as_ref().is_none_or(|old| match field.agg {
                    Some(Agg::Min) => v < old,
                    Some(Agg::Max) => v > old,
                    _ => false,
                });
                if change {
                    *total -= self.item.as_ref().map_or(0, extra);
                    charge(total, extra(v))?;
                    self.item = Some(v.clone())
                }
            }
        }
        Ok(())
    }
    fn finish(self, f: Field) -> Db<Value> {
        match f.agg {
            None | Some(Agg::Min | Agg::Max) => Ok(self.item.unwrap_or(Value::Null)),
            _ => self.sum.finish(f),
        }
    }
}

struct Ranked<'a> {
    out: &'a Output,
    position: usize,
    row: Row,
}
impl Ord for Ranked<'_> {
    fn cmp(&self, b: &Self) -> Ordering {
        self.out
            .ordering(|i| self.row[i].cmp(&b.row[i]))
            .then_with(|| self.position.cmp(&b.position))
    }
}
impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        Some(self.cmp(b))
    }
}
impl PartialEq for Ranked<'_> {
    fn eq(&self, b: &Self) -> bool {
        self.cmp(b).is_eq()
    }
}
impl Eq for Ranked<'_> {}

struct Results<'a> {
    out: &'a Output,
    offset: usize,
    limit: usize,
    seen: usize,
    sorted: bool,
    rows: Vec<Row>,
    best: BinaryHeap<Ranked<'a>>,
    groups: HashMap<Row, usize>,
    states: Vec<Vec<Owned>>,
    used: usize,
}
impl<'a> Results<'a> {
    fn new(q: &Select, out: &'a Output, ordered: bool) -> Self {
        let mut states = Vec::new();
        if out.grouped && out.groups.is_empty() {
            states.push(vec![Owned::default(); out.fields.len()])
        }
        Self {
            out,
            offset: q.offset,
            limit: q.limit.unwrap_or(usize::MAX),
            seen: 0,
            sorted: !ordered && !out.order.is_empty(),
            rows: vec![],
            best: BinaryHeap::new(),
            groups: HashMap::new(),
            states,
            used: 0,
        }
    }
    fn record(&mut self, r: Record) -> Db<bool> {
        let out = self.out;
        if out.grouped {
            let i = if out.groups.is_empty() {
                0
            } else {
                let key = out.groups.iter().map(|&i| r.at(i).clone()).collect::<Row>();
                if let Some(i) = self.groups.get(&key) {
                    *i
                } else {
                    let i = self.states.len();
                    charge(
                        &mut self.used,
                        bytes(&key) + out.fields.len() * size_of::<Owned>() + 64,
                    )?;
                    self.groups.insert(key, i);
                    self.states.push(vec![Owned::default(); out.fields.len()]);
                    i
                }
            };
            for (acc, &field) in self.states[i].iter_mut().zip(&out.fields) {
                acc.add(field, r, &mut self.used)?
            }
            return Ok(true);
        }
        if !self.sorted && self.seen < self.offset {
            self.seen += 1;
            return Ok(true);
        }
        let fields = if self.sorted {
            &out.fields[..]
        } else {
            &out.fields[..out.names.len()]
        };
        let mut size = 64 + fields.len() * size_of::<Value>();
        for f in fields {
            charge(&mut size, extra(r.at(f.col.unwrap())))?
        }
        self.push(
            fields
                .iter()
                .map(|f| r.at(f.col.unwrap()).clone())
                .collect(),
        )
    }
    fn push(&mut self, mut row: Row) -> Db<bool> {
        let position = self.seen;
        self.seen += 1;
        if self.sorted {
            let item = Ranked {
                out: self.out,
                position,
                row,
            };
            if self.best.len() >= self.limit.saturating_add(self.offset) {
                if self.best.peek().is_none_or(|worst| item >= *worst) {
                    return Ok(true);
                }
                self.used -= bytes(&self.best.pop().unwrap().row);
            }
            charge(&mut self.used, bytes(&item.row))?;
            self.best.push(item);
            Ok(true)
        } else {
            if position >= self.offset && self.rows.len() < self.limit {
                row.truncate(self.out.names.len());
                charge(&mut self.used, bytes(&row))?;
                self.rows.push(row)
            }
            Ok(self.rows.len() < self.limit)
        }
    }
    fn finish(mut self) -> Db<Vec<Row>> {
        if self.out.grouped {
            self.groups.clear();
            self.used = 0;
            for state in std::mem::take(&mut self.states) {
                let row = state
                    .into_iter()
                    .zip(&self.out.fields)
                    .map(|(acc, &f)| acc.finish(f))
                    .collect::<Db<Row>>()?;
                self.push(row)?;
            }
        }
        if self.sorted {
            for mut r in self.best.into_sorted_vec().into_iter().skip(self.offset) {
                r.row.truncate(self.out.names.len());
                self.rows.push(r.row);
            }
        }
        Ok(self.rows)
    }
}

pub(crate) fn select(
    tx: &Tx<'_>,
    state: &State,
    q: &Select,
    explain: bool,
    positions: &[usize],
    params: &[Value],
) -> Db<QueryResult> {
    let source = |s: &Source| {
        state
            .tables
            .get(&s.table)
            .ok_or_else(|| format!("Unknown table '{}'.", s.table))
    };
    let name = &q.from.table;
    let left = (q.from.alias.as_deref().unwrap_or(name), source(&q.from)?);
    let right = if let Some(j) = &q.join {
        let alias = j.source.alias.as_deref().unwrap_or(&j.source.table);
        if left.0 == alias {
            return Err(format!(
                "Duplicate table name '{alias}'. Use table aliases."
            ));
        }
        Some((alias, source(&j.source)?))
    } else {
        None
    };
    let layout = Layout { left, right };
    let scan = Scan::bind(
        &layout,
        q.filter.as_ref(),
        Bindings {
            positions,
            params,
            ordinal: 0,
        },
    )?;
    let join = q
        .join
        .as_ref()
        .map(|j| BoundJoin::bind(&layout, j))
        .transpose()?;
    let out = Output::bind(&layout, q)?;
    let count = join.is_none()
        && q.filter.is_none()
        && out.groups.is_empty()
        && out.fields.iter().all(|f| match f.agg {
            Some(Agg::Count) => true,
            Some(Agg::Sum | Agg::Avg) => {
                f.col.is_some_and(|i| left.1.columns[i].ty == DataType::Int)
            }
            _ => false,
        });
    let ordering = match out.order.as_slice() {
        [(i, desc)] if !out.grouped => out.fields[*i]
            .col
            .filter(|&c| left.1.indexed(c))
            .map(|c| (c, *desc)),
        _ => None,
    };
    let probe = scan.seek.as_ref().map(|s| s.col);
    let by_order = ordering.filter(|(i, _)| probe.is_none_or(|c| c == *i));
    let mut col = by_order.map(|p| p.0).or(probe);
    if col.is_none() {
        col = scan
            .predicate
            .as_ref()
            .and_then(|p| ordered::indexed_column(p, left.1));
    }
    let mut bounds = None;
    let mut index_count = false;
    let mut empty = false;
    let mut op = if count {
        if out.fields.iter().all(|f| f.col.is_none()) {
            "Paged Catalog Count"
        } else {
            "Paged Column Totals"
        }
    } else {
        "Paged Table Scan"
    };
    let mut details = name.clone();
    if let Some(i) = col {
        let span = ordered::Span::new(&scan, i);
        empty = span.empty;
        if span.bounded() || by_order.is_some() {
            bounds = Some(tx.bounds(name, i, &span.lo, &span.hi)?);
            index_count = span.exact
                && join.is_none()
                && out.groups.is_empty()
                && out.fields.iter().all(|f| f.col.is_none());
            op = if index_count {
                "Paged Index Count"
            } else if probe.is_some() {
                "Paged Index Seek"
            } else {
                "Paged Index Range"
            };
            let idx = if left.1.primary == Some(i) {
                "PRIMARY"
            } else {
                left.1
                    .indexes
                    .iter()
                    .find(|(_, idx)| idx.col == i)
                    .map_or("Index", |(n, _)| n)
            };
            details = format!("{name}.{} · {idx}", left.1.columns[i].name);
        }
    }
    let mut result = QueryResult::default();
    let mut step = |label: &str, detail: &str| {
        if !result.plan.is_empty() {
            result.plan.push_str(" → ")
        }
        result.plan.push_str(label);
        if explain {
            result.rows.push(vec![
                Value::Int(result.rows.len() as i64 + 1),
                Value::Text(label.into()),
                Value::Text(detail.into()),
            ]);
        }
    };
    step(op, &details);
    if let Some(j) = &join {
        step(
            if j.table.indexed(j.rhs) {
                "Paged Index Join"
            } else {
                "Nested Loop Join"
            },
            "Snapshot-consistent join",
        )
    }
    if out.grouped && !count && !index_count {
        step("Aggregate", "Streaming aggregates")
    }
    if !out.order.is_empty() && by_order.is_none() && !count {
        step("Sort", "Bounded by LIMIT + OFFSET")
    }
    if q.limit.is_some() {
        step("Limit", "Apply after WHERE")
    }
    if explain {
        result.columns = vec!["Step".into(), "Operation".into(), "Details".into()];
        return Ok(result);
    }
    result.columns = out.names.clone();
    if q.limit == Some(0) {
        return Ok(result);
    }
    if index_count && let Some(b) = &bounds {
        if q.offset == 0 {
            let n = if empty { 0 } else { tx.index_count(b)? };
            result.rows.push(vec![Value::Int(n); out.names.len()]);
        }
        return Ok(result);
    }
    if count {
        let mut row = Row::new();
        for &field in &out.fields {
            let (n, sum) = tx.total(name, field.col)?;
            row.push(
                Accumulator {
                    count: n,
                    integer: sum,
                    ..Default::default()
                }
                .finish(field)?,
            );
        }
        row.truncate(out.names.len());
        if q.offset == 0 {
            result.rows.push(row)
        }
        return Ok(result);
    }
    let mut results = Results::new(q, &out, by_order.is_some());
    let nulls = vec![Value::Null; right.map_or(0, |(_, t)| t.columns.len())];
    if !empty {
        let visit = |_: u64, row: &Row| {
            let mut emit = |other: &[Value]| {
                let rec = Record(row, other);
                if scan.accepts(rec) {
                    results.record(rec)
                } else {
                    Ok(true)
                }
            };
            if let (Some(j), Some(src)) = (&join, &q.join) {
                let mut matched = false;
                let key = &row[j.lhs];
                if *key != Value::Null {
                    let other = &src.source.table;
                    let exact = if j.table.indexed(j.rhs) {
                        let k =
                            Bound::Included(key_for(key, j.table.columns[j.rhs].ty).into_owned());
                        Some(tx.bounds(other, j.rhs, &k, &k)?)
                    } else {
                        None
                    };
                    let more = tx.visit(other, exact.as_ref(), false, |_, rhs| {
                        if rhs[j.rhs] != Value::Null && compare(key, &rhs[j.rhs]).is_eq() {
                            matched = true;
                            emit(rhs)
                        } else {
                            Ok(true)
                        }
                    })?;
                    if !more {
                        return Ok(false);
                    }
                }
                if !matched && j.left {
                    emit(&nulls)
                } else {
                    Ok(true)
                }
            } else {
                emit(&[])
            }
        };
        if let Some(b) = &bounds
            && by_order.is_none()
            && probe.is_none()
        {
            tx.visit_candidates(name, b, visit)?;
        } else {
            tx.visit(name, bounds.as_ref(), by_order.is_some_and(|p| p.1), visit)?;
        }
    }
    result.rows = results.finish()?;
    Ok(result)
}
