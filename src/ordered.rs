//! Range planning over the existing ordered keys. Bounds are necessary
//! conditions of a conjunction. Only exact bounds may replace a WHERE check.
use super::{
    Agg, Field, Matches, Op, Output, Predicate, QueryResult, Row, Scan, Select, Table, Term, Value,
    key_for,
};
use std::ops::Bound::{self, Excluded, Included, Unbounded};

pub(super) struct Span {
    pub(super) col: usize,
    pub(super) lo: Bound<Value>,
    pub(super) hi: Bound<Value>,
    pub(super) empty: bool,
    pub(super) exact: bool,
}

fn edge(bound: &Bound<Value>) -> Option<(&Value, bool)> {
    match bound {
        Included(v) => Some((v, true)),
        Excluded(v) => Some((v, false)),
        Unbounded => None,
    }
}

pub(super) fn indexed_column(p: &Predicate, table: &Table) -> Option<usize> {
    use Term::{Col, Val};
    match p {
        Predicate::And(a, b) => indexed_column(a, table).or_else(|| indexed_column(b, table)),
        Predicate::Compare(Col(i), Op::Like, Val(Value::Text(s)))
            if table.indexed(*i) && !s.starts_with(['%', '_']) =>
        {
            Some(*i)
        }
        Predicate::Compare(Col(i), Op::Gt | Op::Ge | Op::Lt | Op::Le | Op::Eq, Val(_))
        | Predicate::Compare(Val(_), Op::Gt | Op::Ge | Op::Lt | Op::Le | Op::Eq, Col(i))
        | Predicate::IsNull(Col(i), _)
            if table.indexed(*i) =>
        {
            Some(*i)
        }
        _ => None,
    }
}

impl Span {
    pub(super) fn new(scan: &Scan, col: usize) -> Self {
        let mut range = Self {
            col,
            lo: Unbounded,
            hi: Unbounded,
            empty: false,
            exact: true,
        };
        if let Some(filter) = &scan.predicate {
            range.exact = range.restrict(scan.table, filter);
        }
        // Never send reversed bounds or equal exclusive endpoints to range().
        if let (Some((a, inc_a)), Some((b, inc_b))) = (edge(&range.lo), edge(&range.hi)) {
            range.empty |= a > b || (a == b && !(inc_a && inc_b));
        }
        range
    }
    pub(super) fn bounded(&self) -> bool {
        self.empty || !matches!((&self.lo, &self.hi), (Unbounded, Unbounded))
    }
    fn lower(&mut self, v: &Value, inclusive: bool) {
        if edge(&self.lo).is_none_or(|(old, inc)| v > old || (v == old && inc && !inclusive)) {
            self.lo = if inclusive {
                Included(v.clone())
            } else {
                Excluded(v.clone())
            };
        }
    }
    fn upper(&mut self, v: &Value, inclusive: bool) {
        if edge(&self.hi).is_none_or(|(old, inc)| v < old || (v == old && inc && !inclusive)) {
            self.hi = if inclusive {
                Included(v.clone())
            } else {
                Excluded(v.clone())
            };
        }
    }

    // UTF-8 byte order agrees with Unicode scalar order. The first
    // successor after every string with prefix p increments its rightmost
    // non-maximum scalar, skipping surrogate code points, then truncates.
    fn like_prefix(&mut self, pattern: &str) -> bool {
        let Some(end) = pattern.find(['%', '_']) else {
            let literal = Value::Text(pattern.into());
            self.lower(&literal, true);
            self.upper(&literal, true);
            return true;
        };
        if end == 0 {
            return false;
        }
        let prefix = &pattern[..end];
        self.lower(&Value::Text(prefix.into()), true);
        for (i, c) in prefix.char_indices().rev() {
            if c == char::MAX {
                continue;
            }
            let next = if c == '\u{d7ff}' {
                '\u{e000}'
            } else {
                char::from_u32(c as u32 + 1).unwrap()
            };
            let mut hi = prefix[..i].to_owned();
            hi.push(next);
            self.upper(&Value::Text(hi), false);
            break;
        }
        pattern[end..].bytes().all(|c| c == b'%')
    }

    fn restrict(&mut self, table: &Table, p: &Predicate) -> bool {
        use Term::{Col, Val};
        let (op, v) = match p {
            Predicate::And(a, b) => {
                // Evaluate both sides. A usable bound can follow a residual.
                let lhs = self.restrict(table, a);
                let rhs = self.restrict(table, b);
                return lhs && rhs;
            }
            Predicate::IsNull(Col(i), neg) if *i == self.col => {
                if *neg {
                    self.lower(&Value::Null, false)
                } else {
                    self.upper(&Value::Null, true)
                }
                return true;
            }
            Predicate::Compare(Col(i), Op::Like, Val(Value::Text(pattern))) if *i == self.col => {
                return self.like_prefix(pattern);
            }
            Predicate::Compare(Col(i), op, Val(v)) if *i == self.col => (*op, *v),
            Predicate::Compare(Val(v), op, Col(i)) if *i == self.col => (
                match op {
                    Op::Gt => Op::Lt,
                    Op::Lt => Op::Gt,
                    Op::Ge => Op::Le,
                    Op::Le => Op::Ge,
                    Op::Eq => Op::Eq,
                    _ => return false,
                },
                *v,
            ),
            _ => return false,
        };
        if *v == Value::Null {
            self.empty = true;
            return true;
        }
        let ty = table.columns[self.col].ty;
        let key = key_for(v, ty);
        // key_for leaves inexact mixed numeric bounds in their original
        // type. Enum discriminants cannot be used to order mixed types.
        if matches!(
            (&*key, ty),
            (Value::Real(_), crate::DataType::Int) | (Value::Int(_), crate::DataType::Real)
        ) {
            // No value in the indexed domain can equal this literal.
            if op == Op::Eq {
                self.empty = true;
                return true;
            }
            return false;
        }
        match op {
            Op::Gt | Op::Ge => self.lower(&key, op == Op::Ge),
            Op::Lt | Op::Le => {
                // SQL comparisons exclude NULL even though it sorts first.
                self.lower(&Value::Null, false);
                self.upper(&key, op == Op::Le);
            }
            Op::Eq => {
                self.lower(&key, true);
                self.upper(&key, true);
            }
            _ => return false,
        }
        true
    }

    fn groups<'a>(
        &self,
        table: &'a Table,
    ) -> Box<dyn DoubleEndedIterator<Item = (&'a Value, Matches<'a>)> + 'a> {
        if self.empty {
            Box::new(std::iter::empty())
        } else {
            table.key_groups(self.col, (self.lo.as_ref(), self.hi.as_ref()))
        }
    }
}

pub(super) struct Path {
    span: Span,
    descending: Option<bool>,
    probe_budget: usize,
}

/// Inclusive integer bounds and separate NULL eligibility for a packed
/// column. Widen before adjusting an open endpoint at either i64 extreme.
pub(super) fn integer_bounds(scan: &Scan, col: usize) -> Option<(i64, i64, bool)> {
    let span = Span::new(scan, col);
    if !span.exact {
        return None;
    }
    if span.empty {
        return Some((1, 0, false));
    }
    let nulls = matches!(span.lo, Unbounded | Included(Value::Null));
    let lo = match span.lo {
        Unbounded | Included(Value::Null) | Excluded(Value::Null) => i128::from(i64::MIN),
        Included(Value::Int(n)) => i128::from(n),
        Excluded(Value::Int(n)) => i128::from(n) + 1,
        _ => return None,
    };
    let hi = match span.hi {
        Unbounded => i128::from(i64::MAX),
        Included(Value::Null) => return Some((1, 0, nulls)),
        Included(Value::Int(n)) => i128::from(n),
        Excluded(Value::Int(n)) => i128::from(n) - 1,
        _ => return None,
    };
    Some(if lo > hi {
        (1, 0, nulls)
    } else {
        (lo as i64, hi as i64, nulls)
    })
}

impl Path {
    pub(super) fn operation(&self) -> &'static str {
        if self.span.bounded() {
            "Index Range"
        } else {
            "Index Scan"
        }
    }
    pub(super) fn detail(&self) -> &'static str {
        match self.descending {
            Some(true) => "DESC · stable ties",
            Some(false) => "ASC · stable ties",
            None => "row-ID order · fall back to a scan for broad ranges",
        }
    }
    pub(super) fn col(&self) -> usize {
        self.span.col
    }
    pub(super) fn rows<'a>(
        &self,
        table: &'a Table,
    ) -> Box<dyn Iterator<Item = (u64, &'a Row)> + 'a> {
        let groups = self.span.groups(table);
        let row = |id| (id, &table.rows[&id]);
        if let Some(desc) = self.descending {
            let ordered = if desc {
                Box::new(groups.rev()) as Box<dyn Iterator<Item = _>>
            } else {
                groups
            };
            return Box::new(ordered.flat_map(|(_, ids)| ids).map(row));
        }
        // Unordered scans, floating-point aggregates, stable sorts and
        // mutations all use insertion order. Bound candidate memory and the
        // cost of probing a low-selectivity range before falling back.
        let mut selected = Vec::new();
        for (_, ids) in groups {
            if ids.len() > self.probe_budget - selected.len() {
                return Box::new(table.rows.iter());
            }
            selected.extend(ids);
        }
        selected.sort_unstable();
        Box::new(selected.into_iter().map(row))
    }
}

impl Scan<'_> {
    pub(super) fn plan_range(&mut self) {
        if self.seek.is_some() {
            return;
        }
        let Some(col) = self
            .predicate
            .as_ref()
            .and_then(|p| indexed_column(p, self.table))
        else {
            return;
        };
        let span = Span::new(self, col);
        if span.bounded() {
            self.path = Some(Path {
                span,
                descending: None,
                probe_budget: (self.table.rows.len() / 8).clamp(64, 16384),
            });
        }
    }

    pub(super) fn plan_access(&mut self, out: &mut Output, q: &Select) {
        if self.seek.is_some() {
            return;
        }
        // Both joins preserve left-side order and a right column never
        // resolves to an index of the left relation.
        if !out.grouped
            && let [(field, desc)] = out.order.as_slice()
            && let Some(col) = out.fields[*field].col
            && self.table.indexed(col)
        {
            let span = Span::new(self, col);
            if q.limit.is_some() || span.bounded() {
                self.path = Some(Path {
                    span,
                    descending: Some(*desc),
                    probe_budget: 0,
                });
                out.order.clear();
                return;
            }
        }
        self.plan_range();
        if let Some(path) = &mut self.path
            && !out.grouped
            && out.order.is_empty()
            && let Some(n) = q.limit
        {
            path.probe_budget = path
                .probe_budget
                .min(n.saturating_add(q.offset).saturating_mul(8).max(64))
        }
    }
}

fn count(n: usize) -> Value {
    Value::Int(n as i64)
}

/// COUNT, MIN and MAX can use posting lengths and B-tree endpoints. Require
/// a single indexed column and a fully covered predicate, without joins.
pub(super) fn cover(scan: &Scan, out: &Output, q: &Select, explain: bool) -> Option<QueryResult> {
    let table = scan.table;
    let col = out
        .groups
        .first()
        .copied()
        .or_else(|| out.fields.iter().find_map(|f| f.col))
        .or_else(|| indexed_column(scan.predicate.as_ref()?, table))?;
    if out.groups.len() > 1
        || !table.indexed(col)
        || out
            .fields
            .iter()
            .any(|f| f.col.is_some_and(|c| c != col) || matches!(f.agg, Some(Agg::Avg | Agg::Sum)))
    {
        return None;
    }
    let span = Span::new(scan, col);
    if !span.exact {
        return None;
    }
    let grouped = !out.groups.is_empty();
    let mut result = QueryResult {
        columns: out.names.clone(),
        plan: if grouped {
            "Index Group"
        } else {
            "Index Aggregate"
        }
        .into(),
        ..Default::default()
    };
    if explain {
        result.columns = vec!["Step".into(), "Operation".into(), "Details".into()];
        result.rows.push(vec![
            count(1),
            Value::Text(result.plan.clone()),
            Value::Text(format!(
                "{}.{} · index only · {} grouping columns",
                q.from.table,
                table.columns[col].name,
                out.groups.len()
            )),
        ]);
        return Some(result);
    }
    let limit = q.limit.unwrap_or(usize::MAX);
    if limit == 0 {
        return Some(result);
    }
    if grouped {
        // A group key is represented once in the tree. Carry the earliest
        // row ID as tiebreaker to match first-seen group ordering.
        let mut groups = Vec::new();
        for (key, mut ids) in span.groups(table) {
            let n = ids.len();
            let first = ids.next().expect("Empty index posting");
            let row = out
                .fields
                .iter()
                .map(|f| match f.agg {
                    Some(Agg::Count) => count(if f.col.is_some() && *key == Value::Null {
                        0
                    } else {
                        n
                    }),
                    _ => key.clone(),
                })
                .collect::<Row>();
            groups.push((first, row));
        }
        groups.sort_unstable_by(|(ai, a), (bi, b)| {
            out.ordering(|i| a[i].cmp(&b[i])).then(ai.cmp(bi))
        });
        result.rows = groups
            .into_iter()
            .skip(q.offset)
            .take(limit)
            .map(|(_, mut row)| {
                row.truncate(out.names.len());
                row
            })
            .collect();
    } else if q.offset == 0 {
        let mut cardinality = None;
        let mut row = Vec::new();
        for field in &out.fields[..out.names.len()] {
            let value = match *field {
                Field {
                    agg: Some(Agg::Count),
                    col: column,
                } => {
                    let (total, nulls) = *cardinality.get_or_insert_with(|| {
                        if !span.bounded() {
                            (
                                table.rows.len(),
                                table.lookup(col, &Value::Null).unwrap().len(),
                            )
                        } else {
                            span.groups(table).fold((0, 0), |(n, nulls), (v, ids)| {
                                (
                                    n + ids.len(),
                                    if *v == Value::Null { ids.len() } else { nulls },
                                )
                            })
                        }
                    });
                    count(if column.is_some() {
                        total - nulls
                    } else {
                        total
                    })
                }
                Field {
                    agg: Some(Agg::Min),
                    ..
                } => span
                    .groups(table)
                    .map(|(key, _)| key)
                    .find(|v| **v != Value::Null)
                    .cloned()
                    .unwrap_or(Value::Null),
                Field {
                    agg: Some(Agg::Max),
                    ..
                } => span
                    .groups(table)
                    .next_back()
                    .map_or(Value::Null, |(key, _)| key.clone()),
                _ => return None,
            };
            row.push(value);
        }
        result.rows.push(row);
    }
    Some(result)
}
