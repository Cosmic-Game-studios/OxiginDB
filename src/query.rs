//! Bind names once, then evaluate against borrowed rows. A join does not copy
//! either side, and ordered queries only materialize the projected result.
use crate::engine::{Matches, State, Table};
use crate::model::*;
use std::{borrow::Cow, cmp::Ordering, collections::HashMap};
#[path = "columnar.rs"]
pub(crate) mod columnar;
#[path = "paged/select.rs"]
pub(crate) mod disk;
#[path = "ordered.rs"]
mod ordered;

type Db<T> = Result<T, String>;

struct Layout<'a> {
    left: (&'a str, &'a Table),
    right: Option<(&'a str, &'a Table)>,
}

impl Layout<'_> {
    fn columns(&self) -> impl Iterator<Item = (usize, (&str, &Column))> {
        std::iter::once(self.left)
            .chain(self.right)
            .flat_map(|(name, table)| table.columns.iter().map(move |c| (name, c)))
            .enumerate()
    }

    fn resolve(&self, name: &str) -> Db<(usize, DataType)> {
        let (table, field) = name
            .split_once('.')
            .map_or((None, name), |(t, f)| (Some(t), f));
        // Table creation enforces unique field names. A single source cannot
        // have a second matching column, so stop at the first one.
        if self.right.is_none() && table.is_none_or(|t| t == self.left.0) {
            return self
                .left
                .1
                .columns
                .iter()
                .enumerate()
                .find(|(_, c)| c.name == field)
                .map(|(i, c)| (i, c.ty))
                .ok_or_else(|| format!("Unknown column '{name}'."));
        }
        let mut matches = self
            .columns()
            .filter(|(_, (t, c))| table.is_none_or(|q| q == *t) && c.name == field);
        let (i, (_, c)) = matches
            .next()
            .ok_or_else(|| format!("Unknown column '{name}'."))?;
        if matches.next().is_some() {
            return Err(format!(
                "Ambiguous column '{name}'. Qualify it with a table name."
            ));
        }
        Ok((i, c.ty))
    }
}

#[derive(Clone, Copy)]
struct Record<'a>(&'a [Value], &'a [Value]);
impl<'a> Record<'a> {
    fn at(self, i: usize) -> &'a Value {
        // Empty right slice represents an unmatched LEFT JOIN.
        if i < self.0.len() {
            &self.0[i]
        } else {
            self.1.get(i - self.0.len()).unwrap_or(&Value::Null)
        }
    }
}

fn compatible(a: DataType, b: DataType) -> Db<()> {
    use DataType::*;
    if a == b || matches!((a, b), (Int, Real) | (Real, Int)) {
        Ok(())
    } else {
        Err(format!("Cannot compare {a} and {b}."))
    }
}

// Converting the integer straight to f64 loses precision beyond 2^53.
fn int_cmp_real(n: i64, r: f64) -> Ordering {
    if r >= 9223372036854775808.0 {
        return Ordering::Less;
    }
    if r < i64::MIN as f64 {
        return Ordering::Greater;
    }
    n.cmp(&(r as i64))
        .then_with(|| (n as f64).partial_cmp(&r).unwrap_or(Ordering::Equal))
}

fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Int(n), Value::Real(r)) => int_cmp_real(*n, r.0),
        (Value::Real(r), Value::Int(n)) => int_cmp_real(*n, r.0).reverse(),
        _ => a.cmp(b),
    }
}

// Inexact keys cannot occur in the target column. Keep their original tag
// so that both the persistent index and the temporary hash table miss.
fn key_for(value: &Value, ty: DataType) -> Cow<'_, Value> {
    match (value, ty) {
        (Value::Int(n), DataType::Real) if int_cmp_real(*n, *n as f64).is_eq() => {
            Cow::Owned(Value::Real((*n as f64).into()))
        }
        (Value::Real(r), DataType::Int) if int_cmp_real(r.0 as i64, r.0).is_eq() => {
            Cow::Owned(Value::Int(r.0 as i64))
        }
        _ => Cow::Borrowed(value),
    }
}

/// '%' matches any substring and '_' one Unicode scalar. Backtrack to
/// the most recent '%' only, without recursion or a per-row allocation.
fn like(mut text: &str, mut pattern: &str) -> bool {
    let mut star = None;
    while let Some(c) = text.chars().next() {
        match pattern.chars().next() {
            Some('%') => {
                pattern = &pattern[1..];
                if pattern.is_empty() {
                    return true;
                }
                star = Some((text, pattern));
            }
            Some(p) if p == '_' || p == c => {
                pattern = &pattern[p.len_utf8()..];
                text = &text[c.len_utf8()..];
            }
            _ => {
                let Some((saved, suffix)) = star else {
                    return false;
                };
                let Some(head) = saved.chars().next() else {
                    return false;
                };
                text = &saved[head.len_utf8()..];
                pattern = suffix;
                star = Some((text, pattern));
            }
        }
    }
    pattern.trim_matches('%').is_empty()
}

#[derive(Clone, Copy)]
enum Term<'q> {
    Col(usize),
    Val(&'q Value),
}

// SELECT parameters can be borrowed for the lifetime of the read guard.
// Each literal consumes one ordinal, including ordinary SQL NULL literals.
#[derive(Default)]
struct Bindings<'q> {
    positions: &'q [usize],
    params: &'q [Value],
    ordinal: usize,
}

impl<'q> Bindings<'q> {
    fn literal(&mut self, original: &'q Value) -> Db<&'q Value> {
        let current = self.ordinal;
        self.ordinal += 1;
        if self.positions.first() != Some(&current) {
            return Ok(original);
        }
        let (param, rest) = self
            .params
            .split_first()
            .ok_or("Internal error while binding parameters.")?;
        self.params = rest;
        self.positions = &self.positions[1..];
        Ok(param)
    }
}

impl<'q> Term<'q> {
    fn bind(
        layout: &Layout,
        operand: &'q Operand,
        binds: &mut Bindings<'q>,
    ) -> Db<(Self, Option<DataType>)> {
        Ok(match operand {
            Operand::Column(c) => {
                let (i, ty) = layout.resolve(c)?;
                (Self::Col(i), Some(ty))
            }
            Operand::Literal(v) => {
                let v = binds.literal(v)?;
                (
                    Self::Val(v),
                    match v {
                        Value::Null => None,
                        Value::Int(_) => Some(DataType::Int),
                        Value::Real(_) => Some(DataType::Real),
                        Value::Text(_) => Some(DataType::Text),
                        Value::Bool(_) => Some(DataType::Bool),
                    },
                )
            }
        })
    }

    fn get<'a>(self, r: Record<'a>) -> &'a Value
    where
        'q: 'a,
    {
        match self {
            Self::Col(i) => r.at(i),
            Self::Val(v) => v,
        }
    }
}

enum Predicate<'q> {
    Compare(Term<'q>, Op, Term<'q>),
    IsNull(Term<'q>, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
}

impl<'q> Predicate<'q> {
    fn bind(layout: &Layout, e: &'q Expr, binds: &mut Bindings<'q>) -> Db<Self> {
        let mut sub = |expr| Self::bind(layout, expr, binds).map(Box::new);
        Ok(match e {
            Expr::Compare(a, op, b) => {
                let (a, t) = Term::bind(layout, a, binds)?;
                let (b, u) = Term::bind(layout, b, binds)?;
                if let (Some(t), Some(u)) = (t, u) {
                    compatible(t, u)?;
                }
                if matches!(op, Op::Like | Op::NotLike)
                    && t.or(u).is_some_and(|ty| ty != DataType::Text)
                {
                    return Err("LIKE requires text values.".into());
                }
                Self::Compare(a, *op, b)
            }
            Expr::IsNull(a, neg) => Self::IsNull(Term::bind(layout, a, binds)?.0, *neg),
            Expr::And(a, b) => Self::And(sub(a)?, sub(b)?),
            Expr::Or(a, b) => Self::Or(sub(a)?, sub(b)?),
            Expr::Not(a) => Self::Not(sub(a)?),
        })
    }

    // None represents SQL UNKNOWN, which must survive a surrounding NOT.
    fn evaluate(&self, r: Record) -> Option<bool> {
        match self {
            Self::Compare(a, op, b) => {
                let (a, b) = (a.get(r), b.get(r));
                if matches!(a, Value::Null) || matches!(b, Value::Null) {
                    return None;
                }
                Some(match op {
                    Op::Eq => compare(a, b).is_eq(),
                    Op::Ne => compare(a, b).is_ne(),
                    Op::Lt => compare(a, b).is_lt(),
                    Op::Le => compare(a, b).is_le(),
                    Op::Gt => compare(a, b).is_gt(),
                    Op::Ge => compare(a, b).is_ge(),
                    Op::Like | Op::NotLike => {
                        let (Value::Text(a), Value::Text(b)) = (a, b) else {
                            return None;
                        };
                        like(a, b) != (*op == Op::NotLike)
                    }
                })
            }
            Self::IsNull(a, neg) => Some(matches!(a.get(r), Value::Null) != *neg),
            Self::And(a, b) => match a.evaluate(r) {
                Some(false) => Some(false),
                Some(true) => b.evaluate(r),
                None => b.evaluate(r).filter(|v| !*v),
            },
            Self::Or(a, b) => match a.evaluate(r) {
                Some(true) => Some(true),
                Some(false) => b.evaluate(r),
                None => b.evaluate(r).filter(|v| *v),
            },
            Self::Not(a) => a.evaluate(r).map(|v| !v),
        }
    }

    fn equality(&self) -> Option<(usize, &'q Value)> {
        use Term::*;
        match self {
            Self::Compare(Col(c), Op::Eq, Val(v)) | Self::Compare(Val(v), Op::Eq, Col(c)) => {
                Some((*c, *v))
            }
            Self::IsNull(Col(c), false) => Some((*c, &Value::Null)),
            _ => None,
        }
    }

    fn seek(&self, table: &'q Table) -> Option<Seek<'q>> {
        if let Self::And(a, b) = self {
            return a
                .seek(table)
                .into_iter()
                .chain(b.seek(table))
                .min_by_key(|s| s.ids.len());
        }
        let (col, v) = self.equality()?;
        let key = key_for(v, table.columns.get(col)?.ty);
        let ids = table.lookup(col, &key)?;
        Some(Seek {
            col,
            ids,
            null_key: *key == Value::Null,
        })
    }
}

struct Seek<'q> {
    col: usize,
    ids: Matches<'q>,
    null_key: bool,
}

struct Scan<'a> {
    table: &'a Table,
    predicate: Option<Predicate<'a>>,
    seek: Option<Seek<'a>>,
    path: Option<ordered::Path>,
    adaptive: Option<crate::optimize::Candidates>,
}

impl<'a> Scan<'a> {
    fn bind(layout: &Layout<'a>, filter: Option<&'a Expr>, mut binds: Bindings<'a>) -> Db<Self> {
        let table = layout.left.1;
        let predicate = filter
            .map(|e| Predicate::bind(layout, e, &mut binds))
            .transpose()?;
        if !binds.positions.is_empty() || !binds.params.is_empty() {
            return Err("Internal error while binding parameters.".into());
        }
        let seek = predicate.as_ref().and_then(|p| p.seek(table));
        Ok(Self {
            table,
            predicate,
            seek,
            path: None,
            adaptive: None,
        })
    }

    fn rows(&self) -> Box<dyn Iterator<Item = (u64, &'a Row)> + '_> {
        let table = self.table;
        if let Some(s) = &self.seek {
            // Only the iterator cursor is copied, never the posting list.
            return Box::new(s.ids.clone().map(|i| (i, &table.rows[&i])));
        }
        if let Some(path) = &self.path {
            return path.rows(table);
        }
        Box::new(table.rows.iter())
    }

    fn accepts(&self, row: Record) -> bool {
        self.predicate
            .as_ref()
            .is_none_or(|p| p.evaluate(row) == Some(true))
    }

    fn try_adaptive(&mut self, explain: bool) {
        let Some(predicate) = self.predicate.as_ref() else {
            return;
        };
        let Some((col, value)) = predicate.equality() else {
            return;
        };
        if *value == Value::Null && !matches!(predicate, Predicate::IsNull(..)) {
            return;
        }
        let key = key_for(value, self.table.columns[col].ty);
        self.adaptive = self.table.adaptive.lookup(self.table, col, &key, explain);
    }

    // Dispatch once before the scan. Normalizing the search key up front
    // preserves mixed INTEGER/REAL comparison semantics without per-row casts.
    fn visit_table(&self, mut emit: impl FnMut(Record<'a>) -> bool) {
        if let Some(candidates) = &self.adaptive {
            for id in candidates.ids() {
                let record = Record(&self.table.rows[&id], &[]);
                // Hashes only select candidates. Recheck the original SQL
                // comparison before LIMIT, aggregation, or projecting a row.
                if self.accepts(record) && !emit(record) {
                    break;
                }
            }
            return;
        }
        let mut rows = self.table.rows.values();
        let Some(predicate) = &self.predicate else {
            rows.all(|row| emit(Record(row, &[])));
            return;
        };
        let Some((col, value)) = predicate.equality() else {
            rows.all(|row| {
                let record = Record(row, &[]);
                predicate.evaluate(record) != Some(true) || emit(record)
            });
            return;
        };
        if *value == Value::Null && !matches!(predicate, Predicate::IsNull(..)) {
            return;
        }
        let key = key_for(value, self.table.columns[col].ty);
        let mut hits = 0;
        let mut matched = |row| {
            hits += 1;
            emit(Record(row, &[]))
        };
        let complete = match key.as_ref() {
            Value::Int(n) => {
                rows.all(|row| !matches!(row[col], Value::Int(x) if x == *n) || matched(row))
            }
            key => rows.all(|row| row[col] != *key || matched(row)),
        };
        if complete {
            self.table
                .adaptive
                .observe(col, self.table.rows.len(), hits);
        }
    }

    // A single index predicate already has the exact cardinality. A second
    // condition (e.g. AND) would require reading and checking the candidates.
    fn exact_count(&self) -> Option<usize> {
        match (&self.predicate, &self.seek) {
            (None, _) => Some(self.table.rows.len()),
            (Some(Predicate::IsNull(_, false)), Some(s)) => Some(s.ids.len()),
            (Some(Predicate::Compare(_, Op::Eq, _)), Some(s)) => {
                Some(if s.null_key { 0 } else { s.ids.len() })
            }
            _ => None,
        }
    }
}

/// Mutations and SELECT share the same type checks, index choices and null rules.
pub fn matching_ids(table: &Table, name: &str, filter: Option<&Expr>) -> Db<Vec<u64>> {
    let mut scan = Scan::bind(
        &Layout {
            left: (name, table),
            right: None,
        },
        filter,
        Bindings::default(),
    )?;
    if let Some(seek) = &scan.seek
        && let Some(n) = scan.exact_count()
    {
        return Ok(seek.ids.clone().take(n).collect());
    }
    scan.plan_range();
    Ok(scan
        .rows()
        .filter_map(|(i, r)| scan.accepts(Record(r, &[])).then_some(i))
        .collect())
}

struct BoundJoin<'a> {
    table: &'a Table,
    lhs: usize,
    rhs: usize,
    left: bool,
}

impl<'a> BoundJoin<'a> {
    fn bind(layout: &Layout<'a>, join: &Join) -> Db<Self> {
        let table = layout
            .right
            .ok_or("Missing table on the right side of the join.")?
            .1;
        let width = layout.left.1.columns.len();
        let (a, t) = layout.resolve(&join.lhs)?;
        let (b, u) = layout.resolve(&join.rhs)?;
        compatible(t, u)?;
        let (lhs, rhs) = (a.min(b), a.max(b));
        if lhs >= width || rhs < width {
            return Err("ON requires one column from each table.".into());
        }
        Ok(Self {
            table,
            lhs,
            rhs: rhs - width,
            left: join.left,
        })
    }
}

impl<'a> Scan<'a> {
    /// The consumer can stop early for unordered queries with a LIMIT.
    fn visit(&self, join: Option<&BoundJoin<'a>>, mut emit: impl FnMut(Record<'a>) -> bool) {
        if join.is_none() && self.seek.is_none() && self.path.is_none() {
            self.visit_table(emit);
            return;
        }
        let mut push = |r| !self.accepts(r) || emit(r);
        let Some(j) = join else {
            for (_, row) in self.rows() {
                if !push(Record(row, &[])) {
                    break;
                }
            }
            return;
        };
        let mut buckets: HashMap<&Value, Vec<&Row>> = HashMap::new();
        if !j.table.indexed(j.rhs) {
            for row in j.table.rows.values() {
                if row[j.rhs] != Value::Null {
                    buckets.entry(&row[j.rhs]).or_default().push(row);
                }
            }
        }
        for (_, l) in self.rows() {
            let key = key_for(&l[j.lhs], j.table.columns[j.rhs].ty);
            let mut found = false;
            if *key != Value::Null {
                if let Some(ids) = j.table.lookup(j.rhs, &key) {
                    for id in ids {
                        found = true;
                        if !push(Record(l, &j.table.rows[&id])) {
                            return;
                        }
                    }
                } else if let Some(hits) = buckets.get(key.as_ref()) {
                    found = true;
                    for row in hits {
                        if !push(Record(l, row)) {
                            return;
                        }
                    }
                }
            }
            // ON matching happens before the WHERE filter.
            if j.left && !found && !push(Record(l, &[])) {
                return;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Field {
    col: Option<usize>, // None denotes COUNT(*)
    agg: Option<Agg>,
}

impl Field {
    fn plain(i: usize) -> Self {
        Self {
            col: Some(i),
            agg: None,
        }
    }

    fn bind(layout: &Layout, column: &str, agg: Option<Agg>) -> Db<Self> {
        if column == "*" && agg == Some(Agg::Count) {
            return Ok(Self { col: None, agg });
        }
        let (i, ty) = layout.resolve(column)?;
        if matches!(agg, Some(Agg::Sum | Agg::Avg)) && !matches!(ty, DataType::Int | DataType::Real)
        {
            return Err(format!(
                "SUM and AVG require numeric values. Column '{column}' has type {ty}."
            ));
        }
        Ok(Self { col: Some(i), agg })
    }

    fn order_expression(layout: &Layout, name: &str) -> Db<Self> {
        if let Some((function, column)) = name.strip_suffix(')').and_then(|s| s.split_once('(')) {
            let agg = match function {
                "COUNT" => Agg::Count,
                "SUM" => Agg::Sum,
                "AVG" => Agg::Avg,
                "MIN" => Agg::Min,
                "MAX" => Agg::Max,
                _ => return Self::bind(layout, name, None),
            };
            return Self::bind(layout, column, Some(agg));
        }
        Self::bind(layout, name, None)
    }
}

struct Output {
    names: Vec<String>,
    fields: Vec<Field>, // includes hidden ORDER BY expressions
    groups: Vec<usize>,
    order: Vec<(usize, bool)>,
    grouped: bool,
}

impl Output {
    fn bind(layout: &Layout, query: &Select) -> Db<Self> {
        let mut fields = Vec::new();
        let mut names = Vec::new();
        for p in &query.fields {
            let name = p.column.as_str();
            if p.agg.is_none() && (name == "*" || name.ends_with(".*")) {
                let target = name.strip_suffix(".*");
                let before = fields.len();
                for (i, (table, c)) in layout
                    .columns()
                    .filter(|(_, (t, _))| target.is_none_or(|s| s == *t))
                {
                    names.push(if layout.right.is_some() {
                        format!("{table}.{}", c.name)
                    } else {
                        c.name.clone()
                    });
                    fields.push(Field::plain(i));
                }
                if fields.len() == before {
                    return Err(format!("Unknown source for '{name}'."));
                }
                continue;
            }
            fields.push(Field::bind(layout, name, p.agg)?);
            names.push(p.alias.clone().unwrap_or_else(|| {
                if let Some(agg) = p.agg {
                    format!("{}({name})", format!("{agg:?}").to_ascii_uppercase())
                } else {
                    name.to_owned()
                }
            }));
        }
        let mut order = Vec::new();
        for (name, desc) in &query.order_by {
            let mut labels = names.iter().enumerate().filter(|(_, n)| *n == name);
            let pos = if let Ok(ordinal) = name.parse::<usize>() {
                if ordinal == 0 || ordinal > names.len() {
                    return Err(format!("Invalid column position {ordinal} in ORDER BY."));
                }
                ordinal - 1
            } else if let Some((i, _)) = labels.next() {
                if labels.any(|(j, _)| fields[i] != fields[j]) {
                    return Err(format!("Ambiguous column '{name}' in ORDER BY."));
                }
                i
            } else {
                let field = Field::order_expression(layout, name)?;
                fields.iter().position(|f| *f == field).unwrap_or_else(|| {
                    fields.push(field);
                    fields.len() - 1
                })
            };
            order.push((pos, *desc));
        }
        let groups: Vec<_> = query
            .group_by
            .iter()
            .map(|n| layout.resolve(n).map(|p| p.0))
            .collect::<Db<_>>()?;
        let grouped = !groups.is_empty() || fields.iter().any(|f| f.agg.is_some());
        if grouped {
            for f in &fields {
                if f.agg.is_none()
                    && let Some(i) = f.col
                    && !groups.contains(&i)
                {
                    let name = &layout.columns().nth(i).unwrap().1.1.name;
                    return Err(format!(
                        "Column '{name}' must appear in GROUP BY or in an aggregate function."
                    ));
                }
            }
        }
        Ok(Self {
            names,
            fields,
            groups,
            order,
            grouped,
        })
    }

    fn project(&self, r: Record) -> Row {
        self.fields[..self.names.len()]
            .iter()
            .map(|f| r.at(f.col.unwrap()).clone())
            .collect()
    }

    fn ordering(&self, cmp: impl Fn(usize) -> Ordering) -> Ordering {
        for &(i, desc) in &self.order {
            let ord = cmp(i);
            if !ord.is_eq() {
                return if desc { ord.reverse() } else { ord };
            }
        }
        Ordering::Equal
    }
}

#[derive(Default, Clone)]
struct Accumulator<'a> {
    item: Option<&'a Value>,
    count: i64,
    integer: i128,
    real: Option<f64>,
}

impl<'a> Accumulator<'a> {
    fn add(&mut self, field: Field, record: Record<'a>) {
        let Some(i) = field.col else {
            self.count += 1;
            return;
        };
        let v = record.at(i);
        if *v == Value::Null {
            return;
        }
        match field.agg {
            None => self.item = Some(v),
            Some(Agg::Count) => self.count += 1,
            Some(Agg::Max) => self.item = Some(self.item.map_or(v, |old| old.max(v))),
            Some(Agg::Min) => self.item = Some(self.item.map_or(v, |old| old.min(v))),
            Some(Agg::Avg | Agg::Sum) => {
                self.count += 1;
                match v {
                    Value::Int(n) => self.integer += i128::from(*n),
                    Value::Real(x) => *self.real.get_or_insert(0.0) += x.0,
                    _ => unreachable!("SUM/AVG type checked during binding"),
                }
            }
        }
    }

    fn finish(self, field: Field) -> Db<Value> {
        match field.agg {
            Some(Agg::Count) => Ok(Value::Int(self.count)),
            Some(Agg::Sum | Agg::Avg) if self.count == 0 => Ok(Value::Null),
            Some(Agg::Sum) if self.real.is_none() => {
                let sum = i64::try_from(self.integer).map_err(|_| "INTEGER overflow in SUM.")?;
                Ok(Value::Int(sum))
            }
            Some(Agg::Sum | Agg::Avg) => {
                let sum = self.real.unwrap_or(self.integer as f64);
                let result = if field.agg == Some(Agg::Avg) {
                    sum / self.count as f64
                } else {
                    sum
                };
                if !result.is_finite() {
                    return Err("REAL overflow in SUM or AVG.".into());
                }
                Ok(Value::Real(result.into()))
            }
            _ => Ok(self.item.cloned().unwrap_or(Value::Null)),
        }
    }
}

impl Output {
    fn aggregate<'a>(
        &self,
        scan: &Scan<'a>,
        join: Option<&BoundJoin<'a>>,
        query: &Select,
    ) -> Db<Vec<Row>> {
        let fresh = || vec![Accumulator::default(); self.fields.len()];
        let mut states = Vec::new();
        let mut ids = HashMap::<Vec<&Value>, usize>::new();
        let mut key = Vec::with_capacity(self.groups.len());
        // With no GROUP BY, even empty input produces a single result.
        if self.groups.is_empty() {
            states.push(fresh());
        }
        scan.visit(join, |r| {
            let index = if self.groups.is_empty() {
                0
            } else {
                key.clear();
                key.extend(self.groups.iter().map(|&i| r.at(i)));
                if let Some(&i) = ids.get(&key) {
                    i
                } else {
                    let i = states.len();
                    ids.insert(key.clone(), i);
                    states.push(fresh());
                    i
                }
            };
            for (acc, &field) in states[index].iter_mut().zip(&self.fields) {
                acc.add(field, r);
            }
            true
        });
        let mut rows = states
            .into_iter()
            .map(|state| {
                state
                    .into_iter()
                    .zip(&self.fields)
                    .map(|(acc, &field)| acc.finish(field))
                    .collect::<Db<Row>>()
            })
            .collect::<Db<Vec<Row>>>()?;
        if !self.order.is_empty() {
            rows.sort_by(|a, b| self.ordering(|i| a[i].cmp(&b[i])));
        }
        Ok(rows
            .into_iter()
            .skip(query.offset)
            .take(query.limit.unwrap_or(usize::MAX))
            .map(|mut row| {
                row.truncate(self.names.len());
                row
            })
            .collect())
    }

    fn sorted<'a>(
        &self,
        scan: &Scan<'a>,
        join: Option<&BoundJoin<'a>>,
        query: &Select,
    ) -> Vec<Row> {
        let k = query
            .offset
            .saturating_add(query.limit.unwrap_or(usize::MAX));
        let batch = k.saturating_mul(2);
        let (first, descending) = self.order[0];
        let first_col = self.fields[first].col.unwrap();
        let better = if descending {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        let mut rows = Vec::new();
        let mut ordinal = 0usize;
        let keys = |a: Record, b: Record| {
            self.ordering(|i| {
                let c = self.fields[i].col.unwrap();
                a.at(c).cmp(b.at(c))
            })
        };
        let cmp = |(ia, a): &(usize, Record<'a>), (ib, b): &(usize, Record<'a>)| {
            keys(*a, *b).then(ia.cmp(ib))
        };
        // A previous Kth row remains a safe rejection boundary as the top K
        // can only improve. Cache its first key to keep the common case cheap.
        let mut cutoff: Option<(&Value, Record)> = None;
        scan.visit(join, |r| {
            if let Some((key, boundary)) = cutoff {
                let competitive = match r.at(first_col).cmp(key) {
                    // A later ordinal always loses a tie on all sort keys.
                    Ordering::Equal => self.order.len() > 1 && keys(r, boundary).is_lt(),
                    ord => ord == better,
                };
                if !competitive {
                    return true;
                }
            }
            rows.push((ordinal, r));
            ordinal += 1;
            if rows.len() == batch {
                let (_, &mut (_, boundary), _) = rows.select_nth_unstable_by(k - 1, cmp);
                cutoff = Some((boundary.at(first_col), boundary));
                rows.truncate(k);
            }
            true
        });
        if query.offset >= rows.len() {
            return Vec::new();
        }
        if rows.len() > k {
            rows.select_nth_unstable_by(k, cmp);
            rows.truncate(k);
        }
        // Partition away a skipped prefix without sorting it. Only the
        // actual result page gets sorted and its projected values cloned.
        if query.offset > 0 {
            rows.select_nth_unstable_by(query.offset, cmp);
        }
        let page = &mut rows[query.offset..];
        page.sort_unstable_by(cmp);
        page.iter().map(|(_, r)| self.project(*r)).collect()
    }
}

fn describe(
    scan: &Scan,
    join: Option<&BoundJoin>,
    out: &Output,
    q: &Select,
    explain: bool,
    fast_count: bool,
) -> QueryResult {
    let mut res = QueryResult::default();
    if explain {
        res.columns = vec!["Step".into(), "Operation".into(), "Details".into()];
    }
    let mut step = |name: &str, details: std::fmt::Arguments| {
        if !res.plan.is_empty() {
            res.plan.push_str(" → ");
        }
        res.plan.push_str(name);
        if explain {
            res.rows.push(vec![
                Value::Int(res.rows.len() as i64 + 1),
                Value::Text(name.into()),
                Value::Text(details.to_string()),
            ]);
        }
    };
    if fast_count && let Some(s) = &scan.seek {
        step(
            "Index Count",
            format_args!(
                "{}.{} · Row count from index",
                q.from.table, scan.table.columns[s.col].name
            ),
        );
    } else if fast_count {
        step(
            "Count",
            format_args!("{} · Row count from table metadata", q.from.table),
        );
    } else {
        if let Some(seek) = &scan.seek {
            let index = if scan.table.primary == Some(seek.col) {
                "PRIMARY KEY"
            } else {
                scan.table
                    .indexes
                    .iter()
                    .find(|(_, idx)| idx.col == seek.col)
                    .map_or("Index", |(name, _)| name)
            };
            step(
                "Index Seek",
                format_args!(
                    "{}.{} · {index} · Matches: {}",
                    q.from.table,
                    scan.table.columns[seek.col].name,
                    seek.ids.len()
                ),
            );
        } else if let Some(candidates) = &scan.adaptive {
            step(
                "Adaptive Index Seek",
                format_args!(
                    "{}.{} · in memory · verify matching rows",
                    q.from.table, scan.table.columns[candidates.col].name
                ),
            );
        } else if let Some(path) = &scan.path {
            step(
                path.operation(),
                format_args!(
                    "{}.{} · {}",
                    q.from.table,
                    scan.table.columns[path.col()].name,
                    path.detail()
                ),
            );
        } else {
            step(
                "Table Scan",
                format_args!("{} · Rows: {}", q.from.table, scan.table.rows.len()),
            );
        }
        if let (Some(j), Some(src)) = (join, &q.join) {
            let kind = if j.left { "LEFT" } else { "INNER" };
            let op = if j.table.indexed(j.rhs) {
                "Index Join"
            } else {
                "Hash Join"
            };
            step(
                op,
                format_args!(
                    "{kind} JOIN {} ON {} = {}",
                    src.source.table, src.lhs, src.rhs
                ),
            );
        }
        if scan.predicate.is_some() {
            step("Filter", format_args!("Evaluate WHERE condition"));
        }
        if out.grouped {
            step(
                "Aggregate",
                format_args!("Grouping columns: {}", out.groups.len()),
            );
        }
        if !out.order.is_empty() {
            if let Some(n) = q.limit
                && !out.grouped
            {
                step(
                    "Top-K",
                    format_args!("Top rows: {}", n.saturating_add(q.offset)),
                );
            } else {
                step("Sort", format_args!("Sort columns: {}", out.order.len()));
            }
        }
    }
    if let Some(limit) = q.limit {
        step("Limit", format_args!("LIMIT {limit} OFFSET {}", q.offset));
    } else if q.offset > 0 {
        step("Offset", format_args!("OFFSET {}", q.offset));
    }
    res
}

pub fn select(state: &State, query: &Select, explain: bool) -> Db<QueryResult> {
    select_bound(state, query, explain, &[], &[])
}

// A single candidate and plain projection need neither an intermediate field
// vector nor a boxed scan. Resolve names even on a miss, or when LIMIT/OFFSET
// hides the row, so an invalid column always produces the normal binding error.
fn point_result(layout: &Layout, query: &Select, scan: &Scan, id: Option<u64>) -> Db<QueryResult> {
    let hit = id
        .filter(|_| query.limit != Some(0) && query.offset == 0)
        .map(|i| &scan.table.rows[&i])
        .filter(|r| scan.accepts(Record(r, &[])));
    let mut columns = Vec::with_capacity(query.fields.len());
    let mut row = Vec::with_capacity(if hit.is_some() { query.fields.len() } else { 0 });
    for field in &query.fields {
        let (i, _) = layout.resolve(&field.column)?;
        columns.push(field.alias.as_ref().unwrap_or(&field.column).clone());
        if let Some(r) = hit {
            row.push(r[i].clone());
        }
    }
    let plan = if query.limit.is_some() {
        "Index Seek → Filter → Limit"
    } else if query.offset != 0 {
        "Index Seek → Filter → Offset"
    } else {
        "Index Seek → Filter"
    };
    Ok(QueryResult {
        columns,
        rows: if hit.is_some() { vec![row] } else { Vec::new() },
        plan: plan.to_owned(),
        affected: 0,
    })
}

pub(crate) fn select_bound(
    state: &State,
    query: &Select,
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
    let left = (
        query.from.alias.as_deref().unwrap_or(&query.from.table),
        source(&query.from)?,
    );
    let right = if let Some(j) = &query.join {
        let name = j.source.alias.as_deref().unwrap_or(&j.source.table);
        if left.0 == name {
            return Err(format!("Duplicate table name '{name}'. Use table aliases."));
        }
        Some((name, source(&j.source)?))
    } else {
        None
    };
    let layout = Layout { left, right };
    let mut scan = Scan::bind(
        &layout,
        query.filter.as_ref(),
        Bindings {
            positions,
            params,
            ordinal: 0,
        },
    )?;
    if !explain
        && let Some(Seek {
            ids: Matches::Single(id),
            ..
        }) = &scan.seek
        && query.join.is_none()
        && query.group_by.is_empty()
        && query.order_by.is_empty()
        && query
            .fields
            .iter()
            .all(|f| f.agg.is_none() && !f.column.ends_with('*'))
    {
        return point_result(&layout, query, &scan, *id);
    }
    let join = query
        .join
        .as_ref()
        .map(|j| BoundJoin::bind(&layout, j))
        .transpose()?;
    let mut out = Output::bind(&layout, query)?;
    scan.plan_access(&mut out, query);
    if join.is_none() && scan.seek.is_none() && scan.path.is_none() && query.limit != Some(0) {
        scan.try_adaptive(explain);
    }
    let fast_count =
        if join.is_none() && out.groups.is_empty() && out.fields.iter().all(|f| f.col.is_none()) {
            scan.exact_count()
        } else {
            None
        };
    if fast_count.is_none()
        && join.is_none()
        && out.grouped
        && let Some(result) = ordered::cover(&scan, &out, query, explain)
    {
        return Ok(result);
    }
    if fast_count.is_none()
        && join.is_none()
        && out.grouped
        && let Some(result) = columnar::aggregate(&scan, &out, query, explain)
    {
        return result;
    }
    let mut result = describe(
        &scan,
        join.as_ref(),
        &out,
        query,
        explain,
        fast_count.is_some(),
    );
    if explain {
        return Ok(result);
    }

    let limit = query.limit.unwrap_or(usize::MAX);
    if limit > 0 {
        if let Some(count) = fast_count {
            if query.offset == 0 {
                result
                    .rows
                    .push(vec![Value::Int(count as i64); out.names.len()]);
            }
        } else if out.grouped {
            result.rows = out.aggregate(&scan, join.as_ref(), query)?;
        } else if !out.order.is_empty() {
            result.rows = out.sorted(&scan, join.as_ref(), query);
        } else if join.is_none()
            && let Some(seek) = &scan.seek
            && let Some(n) = scan.exact_count()
        {
            // The posting list is the complete filter result. Apply pagination
            // to IDs before fetching rows and allocate the output exactly once.
            result.rows = seek
                .ids
                .clone()
                .take(n)
                .skip(query.offset)
                .take(limit)
                .map(|id| out.project(Record(&scan.table.rows[&id], &[])))
                .collect();
        } else {
            let mut skip = query.offset;
            scan.visit(join.as_ref(), |r| {
                if skip > 0 {
                    skip -= 1;
                } else {
                    result.rows.push(out.project(r));
                }
                result.rows.len() < limit
            });
        }
    }
    result.columns = out.names;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use crate::{Database, Value::*};

    fn sample() -> Database {
        let db = Database::memory();
        db.execute(
            "CREATE TABLE a(id INT PRIMARY KEY, s TEXT, n INT);
                   INSERT INTO a VALUES (1,'Mühle',10),(2,'Grün',20),(3,'Blau',20),(4,NULL,NULL);
                   CREATE TABLE b(id INT, k REAL);
                   INSERT INTO b VALUES (1,10),(2,10),(3,20),(4,NULL);",
        )
        .unwrap();
        db
    }

    #[test]
    fn scan_and_exact_postings_match_general_evaluation() {
        let db = Database::memory();
        db.execute(
            "CREATE TABLE t(id INT PRIMARY KEY, n INT, x REAL, s TEXT, b BOOL);
            INSERT INTO t VALUES (1,1,1,'A',true),(2,1,1,'A',true),(3,1,1,'A',false),
            (4,NULL,NULL,NULL,NULL),(5,NULL,NULL,NULL,NULL),
            (6,9007199254740993,9007199254740992,'B',false)",
        )
        .unwrap();
        for indexed in [false, true] {
            if indexed {
                db.execute(
                    "CREATE INDEX n1 ON t(n); CREATE INDEX x1 ON t(x);
                            CREATE INDEX s1 ON t(s); CREATE INDEX b1 ON t(b)",
                )
                .unwrap();
            }
            for predicate in [
                "n=1",
                "1.0=n",
                "n=1.5",
                "n=9007199254740992.0",
                "x=1",
                "9007199254740993=x",
                "s='A'",
                "false=b",
                "b IS NULL",
                "s=NULL",
            ] {
                for suffix in ["", " LIMIT 1 OFFSET 1", " OFFSET 12", " ORDER BY id DESC"] {
                    let sql = format!("SELECT id, n, s FROM t WHERE {predicate}");
                    let actual = db.execute(&format!("{sql}{suffix}")).unwrap();
                    let general = db.execute(&format!("{sql} AND 1=1{suffix}")).unwrap();
                    assert_eq!(actual, general, "{predicate}{suffix}, indexed={indexed}");
                }
            }
        }
        assert_eq!(
            db.execute("DELETE FROM t WHERE b=NULL").unwrap().affected,
            0
        );
        assert_eq!(
            db.execute("UPDATE t SET b=true WHERE b IS NULL")
                .unwrap()
                .affected,
            2
        );
        assert_eq!(db.execute("DELETE FROM t WHERE n=1.0").unwrap().affected, 3);
    }

    #[test]
    fn single_match_checks_residuals_misses_and_matches_explain() {
        let db = sample();
        db.execute("CREATE INDEX n_a ON a(n)").unwrap();
        for (predicate, suffix, expected) in [
            ("1.0=x.id", "", Some(1)),
            ("x.id=7", "", None),
            ("x.id=1 AND x.s LIKE 'Z%'", "", None),
            ("x.n IS NULL", "", Some(4)),
            ("x.n=NULL", "", None),
            ("x.id=2", " LIMIT 0", None),
            ("x.id=2", " LIMIT 1", Some(2)),
            ("x.id=2", " LIMIT 1 OFFSET 1", None),
            ("x.id=2", " OFFSET 3", None),
        ] {
            let sql = format!("SELECT x.id AS a, x.id FROM a x WHERE {predicate}{suffix}");
            let result = db.execute(&sql).unwrap();
            assert_eq!(result.columns, ["a", "x.id"]);
            assert_eq!(
                result.plan,
                db.execute(&format!("EXPLAIN {sql}")).unwrap().plan
            );
            assert_eq!(
                result.rows,
                expected
                    .into_iter()
                    .map(|n| vec![Int(n), Int(n)])
                    .collect::<Vec<_>>(),
                "{sql}"
            );
        }
        for sql in [
            "SELECT bad FROM a WHERE id=88",
            "SELECT a.id FROM a x WHERE x.id=1 LIMIT 0",
        ] {
            assert_eq!(
                db.execute(sql).unwrap_err(),
                db.execute(&format!("EXPLAIN {sql}")).unwrap_err()
            );
        }
    }

    #[test]
    fn primary_index_can_supply_page_order_after_changes_and_joins() {
        let db = sample();
        db.execute("UPDATE a SET id = 9 WHERE id=2").unwrap();
        let page = db
            .execute("SELECT id AS x FROM a ORDER BY x ASC LIMIT 2 OFFSET 1")
            .unwrap();
        assert_eq!(page.rows, vec![vec![Int(3)], vec![Int(4)]]);
        assert_eq!(page.plan, "Index Scan → Limit");
        let joined = db
            .execute(
                "SELECT a.id FROM a JOIN b ON a.n=b.k WHERE a.id<>3 ORDER BY a.id DESC LIMIT 2",
            )
            .unwrap();
        assert_eq!(joined.rows, vec![vec![Int(9)], vec![Int(1)]]);
        assert!(joined.plan.contains("Index Scan"));
    }

    #[test]
    fn index_only_count_keeps_null_semantics_and_checks_residual_predicates() {
        let db = sample();
        db.execute("CREATE INDEX n_a ON a(n)").unwrap();
        let count = db.execute("SELECT COUNT(*) FROM a WHERE n = 20").unwrap();
        assert_eq!(count.rows, vec![vec![Int(2)]]);
        assert_eq!(count.plan, "Index Count");
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM a WHERE n IS NULL")
                .unwrap()
                .rows,
            vec![vec![Int(1)]]
        );
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM a WHERE n = NULL")
                .unwrap()
                .rows,
            vec![vec![Int(0)]]
        );
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM a WHERE n=20 AND id>2")
                .unwrap()
                .rows,
            vec![vec![Int(1)]]
        );
    }

    #[test]
    fn null_logic_and_unicode_like() {
        let db = sample();
        assert_eq!(
            db.execute("SELECT id FROM a WHERE s LIKE 'M_h%e' OR s LIKE '%_au' ORDER BY 1")
                .unwrap()
                .rows,
            vec![vec![Int(1)], vec![Int(3)]]
        );
        assert_eq!(
            db.execute("SELECT id FROM a WHERE NOT (s = NULL OR n = 20)")
                .unwrap()
                .rows
                .len(),
            0
        );
        assert_eq!(
            db.execute("SELECT id FROM a WHERE NOT (s = NULL AND n = 20)")
                .unwrap()
                .rows,
            vec![vec![Int(1)]]
        );
        assert_eq!(
            db.execute("SELECT id FROM a WHERE n IS NOT NULL AND s NOT LIKE '%ü%'")
                .unwrap()
                .rows,
            vec![vec![Int(3)]]
        );
        assert!(db.execute("SELECT * FROM a WHERE id LIKE '1'").is_err());
    }

    #[test]
    fn compare_scan_to_index_and_shared_mutation_filter() {
        let db = sample();
        let q = "SELECT id FROM a WHERE n=20.0 AND id>2";
        let before = db.execute(q).unwrap();
        assert_eq!(before.rows, vec![vec![Int(3)]]);
        assert!(before.plan.contains("Index Range"));
        db.execute("CREATE INDEX n_a ON a(n)").unwrap();
        let after = db.execute(q).unwrap();
        assert_eq!(before.rows, after.rows);
        assert!(after.plan.contains("Index Seek"));
        assert_eq!(
            db.execute("SELECT id FROM a WHERE n IS NULL").unwrap().rows,
            vec![vec![Int(4)]]
        );
        assert_eq!(
            db.execute("UPDATE a SET n=42 WHERE 20=n AND id=3")
                .unwrap()
                .affected,
            1
        );
        assert_eq!(
            db.execute("DELETE FROM a WHERE n=42.0").unwrap().affected,
            1
        );
        assert!(db.execute(q).unwrap().rows.is_empty());
        assert_eq!(
            db.execute("SELECT id FROM a WHERE n=20 OR id=4 ORDER BY id")
                .unwrap()
                .rows,
            vec![vec![Int(2)], vec![Int(4)]]
        );
    }

    #[test]
    fn joins_are_consistent_with_and_without_index() {
        let db = sample();
        let q = "SELECT x.id, y.id FROM a x LEFT JOIN b y ON y.k=x.n ORDER BY 1, 2";
        let hash = db.execute(q).unwrap();
        assert!(hash.plan.contains("Hash Join"));
        assert_eq!(
            hash.rows,
            vec![
                vec![Int(1), Int(1)],
                vec![Int(1), Int(2)],
                vec![Int(2), Int(3)],
                vec![Int(3), Int(3)],
                vec![Int(4), Null]
            ]
        );
        db.execute("CREATE INDEX k_b ON b(k)").unwrap();
        let index = db.execute(q).unwrap();
        assert_eq!(hash.rows, index.rows);
        assert!(index.plan.contains("Index Join"));
        assert_eq!(
            db.execute("SELECT x.id FROM a x LEFT JOIN b y ON x.n=y.k WHERE y.id IS NULL")
                .unwrap()
                .rows,
            vec![vec![Int(4)]]
        );
        assert_eq!(
            db.execute("SELECT b.* FROM a JOIN b ON a.id=b.id WHERE a.id=4")
                .unwrap()
                .rows,
            vec![vec![Int(4), Null]]
        );
        assert!(db.execute("SELECT id FROM a JOIN b ON a.id=b.id").is_err());
        assert!(db.execute("SELECT * FROM a JOIN b ON a.id=a.n").is_err());
    }

    #[test]
    fn grouped_aggregation_and_hidden_sort_key() {
        let db = sample();
        let r=db.execute("SELECT n,COUNT(*) AS total, SUM(id), MIN(s), MAX(s), AVG(id) FROM a GROUP BY n ORDER BY total DESC, n ASC LIMIT 2").unwrap();
        assert_eq!(r.columns[1], "total");
        assert_eq!(
            r.rows,
            vec![
                vec![
                    Int(20),
                    Int(2),
                    Int(5),
                    Text("Blau".into()),
                    Text("Grün".into()),
                    Real(2.5.into())
                ],
                vec![Null, Int(1), Int(4), Null, Null, Real(4.0.into())]
            ]
        );
        assert_eq!(
            db.execute("SELECT n FROM a GROUP BY n ORDER BY COUNT(*) DESC LIMIT 1")
                .unwrap()
                .rows,
            vec![vec![Int(20)]]
        );
        assert_eq!(
            db.execute("SELECT COUNT(*),COUNT(n),SUM(n),AVG(n),MIN(s),MAX(s) FROM a WHERE id=0")
                .unwrap()
                .rows,
            vec![vec![Int(0), Int(0), Null, Null, Null, Null]]
        );
        assert_eq!(
            db.execute("SELECT COUNT(*) FROM a").unwrap().rows,
            vec![vec![Int(4)]]
        );
        assert!(db.execute("SELECT n, COUNT(*) FROM a").is_err());
        assert!(db.execute("SELECT SUM(s) FROM a WHERE id=0").is_err());
    }

    #[test]
    fn bounded_sort_matches_full_sort_with_ties() {
        let db = sample();
        let values = (5..100)
            .map(|i| format!("({i},{})", i % 6))
            .collect::<Vec<_>>()
            .join(",");
        db.execute(&format!("INSERT INTO a(id,n) VALUES {values}"))
            .unwrap();
        let sql = "SELECT id FROM a ORDER BY n DESC";
        let all = db.execute(sql).unwrap();
        let page = db.execute(&format!("{sql} LIMIT 7 OFFSET 5")).unwrap();
        assert_eq!(page.rows, all.rows[5..12]);
        assert!(page.plan.contains("Top-K"));
        assert!(
            db.execute(&format!("{sql} LIMIT 0"))
                .unwrap()
                .rows
                .is_empty()
        );
        assert_eq!(
            db.execute("SELECT id FROM a LIMIT 2 OFFSET 3")
                .unwrap()
                .rows,
            vec![vec![Int(4)], vec![Int(5)]]
        );
    }

    #[test]
    fn exact_comparisons_and_numeric_overflow() {
        let db = sample();
        db.execute("INSERT INTO a(id,n) VALUES (9007199254740993,9223372036854775807)")
            .unwrap();
        assert!(
            db.execute("SELECT * FROM a WHERE id=9007199254740992.0")
                .unwrap()
                .rows
                .is_empty()
        );
        assert_eq!(
            db.execute("SELECT id FROM a WHERE id>9007199254740992.0")
                .unwrap()
                .rows,
            vec![vec![Int(9007199254740993)]]
        );
        assert!(db.execute("SELECT SUM(n) FROM a").is_err());
        assert!(db.execute("EXPLAIN SELECT SUM(n) FROM a").is_ok());
        assert!(
            db.execute("EXPLAIN SELECT missing FROM a WHERE id=0")
                .is_err()
        );
    }
}
