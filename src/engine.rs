//! In-memory relations and reversible changes. Row identifiers are private to
//! a table and stable even when a user changes the logical primary key.
//!
//! New writes only convert an INTEGER to REAL when the result is exact.
//! Existing v0.1.0 logs may contain implicitly rounded integer operands.
//! Reopening those logs reproduces the stored values, including prior rounding.
//! This compatibility rule is limited to replay and does not change subsequent
//! writes, even when the database was created by v0.1.0.
use crate::model::{Column, DataType, QueryResult, Row, Statement, Value};
use crate::query::matching_ids;
pub use crate::rows::Rows;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry, btree_set};

#[derive(Debug, Default, PartialEq)]
pub struct State {
    pub tables: BTreeMap<String, Table>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Rows,
    pub indexes: BTreeMap<String, Index>,
    pub primary: Option<usize>,
    pub(crate) adaptive: crate::optimize::Adaptive,
    pub(crate) vectors: crate::cache::Cache<String, crate::vector::Packed>,
    pub(crate) integers: crate::cache::Cache<usize, crate::query::columnar::Column>,
    keys: BTreeMap<Value, u64>,
    next_id: u64,
}

#[derive(Debug, PartialEq)]
pub struct Index {
    pub col: usize,
    pub unique: bool,
    entries: BTreeMap<Value, Posting>,
}

// Avoid a heap allocation per distinct value on high-cardinality indexes.
#[derive(Debug, PartialEq)]
enum Posting {
    One(u64),
    Many(BTreeSet<u64>),
}

#[derive(Clone)]
pub enum Matches<'a> {
    Single(Option<u64>),
    Many(btree_set::Iter<'a, u64>),
}

impl Iterator for Matches<'_> {
    type Item = u64;
    fn next(&mut self) -> Option<u64> {
        match self {
            Self::Single(id) => id.take(),
            Self::Many(ids) => ids.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = match self {
            Self::Single(id) => usize::from(id.is_some()),
            Self::Many(ids) => ids.len(),
        };
        (n, Some(n))
    }
}

impl ExactSizeIterator for Matches<'_> {}

impl Posting {
    fn ids(&self) -> Matches<'_> {
        match self {
            Self::One(id) => Matches::Single(Some(*id)),
            Self::Many(ids) => Matches::Many(ids.iter()),
        }
    }
}

impl Index {
    fn lookup(&self, key: &Value) -> Matches<'_> {
        self.entries
            .get(key)
            .map_or(Matches::Single(None), Posting::ids)
    }

    fn check(&self, name: &str, key: &Value, current: Option<u64>) -> Result<(), String> {
        if self.unique && *key != Value::Null && self.lookup(key).any(|id| Some(id) != current) {
            return Err(format!("Duplicate value for unique index '{name}'."));
        }
        Ok(())
    }

    fn add(&mut self, key: &Value, id: u64) {
        match self.entries.get_mut(key) {
            None => {
                self.entries.insert(key.clone(), Posting::One(id));
            }
            Some(p) => match p {
                Posting::One(other) => *p = Posting::Many(BTreeSet::from([*other, id])),
                Posting::Many(ids) => {
                    ids.insert(id);
                }
            },
        }
    }

    fn remove(&mut self, key: &Value, id: u64) {
        let posting = self.entries.get_mut(key).expect("Missing index entry");
        match posting {
            Posting::One(other) => {
                debug_assert_eq!(*other, id);
                self.entries.remove(key);
            }
            Posting::Many(ids) => {
                ids.remove(&id);
                if ids.len() == 1 {
                    *posting = Posting::One(*ids.first().unwrap());
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum WriteMode {
    Live,
    Replay,
}

fn convert(column: &Column, value: &Value, mode: WriteMode) -> Result<Value, String> {
    Ok(conversion(column, value, mode)?.unwrap_or_else(|| value.clone()))
}

// None means the input value is already in its final representation.
fn conversion(column: &Column, value: &Value, mode: WriteMode) -> Result<Option<Value>, String> {
    match (column.ty, value) {
        (_, Value::Null) if column.nullable => Ok(None),
        (_, Value::Null) => Err(format!("Column '{}' cannot be NULL.", column.name)),
        (DataType::Real, Value::Int(n)) => {
            let real = *n as f64;
            // Going back via i64 would saturate 2^63 at i64::MAX and miss
            // that rounding error. Exactly representable large ints are fine.
            if matches!(mode, WriteMode::Live) && real as i128 != i128::from(*n) {
                return Err(format!(
                    "Column '{}' cannot store this integer exactly as REAL. Use an INTEGER column to preserve all digits.",
                    column.name
                ));
            }
            Ok(Some(Value::Real(real.into())))
        }
        (DataType::Real, Value::Real(x)) if x.is_finite() => Ok(None),
        (DataType::Int, Value::Int(_))
        | (DataType::Text, Value::Text(_))
        | (DataType::Bool, Value::Bool(_)) => Ok(None),
        _ => Err(format!(
            "Column '{}' requires a value of type {}.",
            column.name, column.ty
        )),
    }
}

impl Table {
    pub(crate) fn typed(&self, i: usize, value: &Value) -> Result<Value, String> {
        convert(&self.columns[i], value, WriteMode::Live)
    }
    fn invalidate(&mut self) {
        self.adaptive.clear();
        self.vectors.clear();
        self.integers.clear();
    }

    fn create(mut columns: Vec<Column>) -> Result<Self, String> {
        if columns.is_empty() {
            return Err("A table must have at least one column.".into());
        }
        let mut seen = BTreeSet::new();
        let mut primary = None;
        for (i, column) in columns.iter_mut().enumerate() {
            if !seen.insert(&column.name) {
                return Err(format!(
                    "Column '{}' specified more than once.",
                    column.name
                ));
            }
            if column.primary {
                if primary.replace(i).is_some() {
                    return Err("Only one single-column primary key is supported.".into());
                }
                column.nullable = false;
            }
        }
        Ok(Self {
            columns,
            primary,
            ..Self::default()
        })
    }

    fn column(&self, name: &str) -> Result<usize, String> {
        self.columns
            .iter()
            .position(|c| c.name == name)
            .ok_or_else(|| format!("Unknown column '{name}'."))
    }

    pub(crate) fn mapping<'a>(
        &self,
        names: impl Iterator<Item = &'a String>,
    ) -> Result<Vec<usize>, String> {
        let mut seen = vec![false; self.columns.len()];
        names
            .map(|name| {
                let i = self.column(name)?;
                if std::mem::replace(&mut seen[i], true) {
                    return Err(format!("Column '{name}' specified more than once."));
                }
                Ok(i)
            })
            .collect()
    }

    pub fn indexed(&self, col: usize) -> bool {
        self.primary == Some(col) || self.indexes.values().any(|idx| idx.col == col)
    }

    /// Ordered key groups. Reverse only the groups for DESC: inside a group
    /// an ascending ID cursor preserves stable ties, including after updates.
    pub(crate) fn key_groups(
        &self,
        col: usize,
        bounds: (std::ops::Bound<&Value>, std::ops::Bound<&Value>),
    ) -> Box<dyn DoubleEndedIterator<Item = (&Value, Matches<'_>)> + '_> {
        if self.primary == Some(col) {
            Box::new(
                self.keys
                    .range(bounds)
                    .map(|(key, &id)| (key, Matches::Single(Some(id)))),
            )
        } else {
            let index = self
                .indexes
                .values()
                .find(|idx| idx.col == col)
                .expect("Bound index missing");
            Box::new(
                index
                    .entries
                    .range(bounds)
                    .map(|(key, ids)| (key, ids.ids())),
            )
        }
    }

    pub(crate) fn primary_from(&self, lower: Value) -> impl Iterator<Item = u64> + '_ {
        self.keys.range(lower..).map(|(_, id)| *id)
    }

    /// None means a scan is required. An indexed miss yields an empty iterator.
    /// Callers must normalize lookup keys to the column type first.
    pub fn lookup(&self, col: usize, key: &Value) -> Option<Matches<'_>> {
        if self.primary == Some(col) {
            // An affine prediction is cheap on sequential INTEGER keys. Treat
            // it only as a hint and verify the actual key, including after
            // deletion, key changes, rollback, snapshot repacking or replay.
            if let Value::Int(n) = key {
                let id = self.rows.predict(*n);
                if self.rows.get(&id).is_some_and(|row| row[col] == *key) {
                    return Some(Matches::Single(Some(id)));
                }
            }
            Some(Matches::Single(self.keys.get(key).copied()))
        } else {
            self.indexes
                .values()
                .find(|idx| idx.col == col)
                .map(|idx| idx.lookup(key))
        }
    }

    // UPDATE assignments are literals. If the statement affects multiple
    // rows, one non-NULL constant cannot satisfy a uniqueness constraint.
    fn validate_update(&self, ids: &[u64], cols: &[usize], values: &[Value]) -> Result<(), String> {
        let Some(&first) = ids.first() else {
            return Ok(());
        };
        for (&col, key) in cols.iter().zip(values) {
            if self.primary == Some(col)
                && (ids.len() > 1 || self.keys.get(key).is_some_and(|&other| other != first))
            {
                return Err(format!(
                    "Duplicate primary key in column '{}'.",
                    self.columns[col].name
                ));
            }
            for (name, index) in &self.indexes {
                if index.col == col && index.unique && *key != Value::Null {
                    if ids.len() > 1 {
                        return Err(format!("Duplicate value for unique index '{name}'."));
                    }
                    index.check(name, key, Some(first))?;
                }
            }
        }
        Ok(())
    }

    /// The caller has checked every constraint before the first change.
    /// Swap only the assigned cells. The same operation restores the old
    /// values on abort without ever cloning untouched payloads.
    fn swap_cells(&mut self, id: u64, cols: &[usize], values: &mut [Value]) {
        let row = self.rows.cells_mut(id);
        for (&col, new) in cols.iter().zip(values) {
            let old = &mut row[col];
            if old != new {
                if self.primary == Some(col) {
                    self.keys.remove(old);
                    self.keys.insert(new.clone(), id);
                }
                for index in self.indexes.values_mut().filter(|i| i.col == col) {
                    index.remove(old, id);
                    index.add(new, id);
                }
            }
            std::mem::swap(old, new);
        }
    }

    // Deletes and their undo maintain the same physical indexes.
    // Only touch an index when its key actually changes.
    fn write(&mut self, id: u64, new: Option<Row>) -> Option<Row> {
        let old = self.rows.get(&id);
        if let Some(i) = self.primary {
            let before = old.map(|r| &r[i]);
            let after = new.as_ref().map(|r| &r[i]);
            if before != after {
                if let Some(value) = before {
                    self.keys.remove(value);
                }
                if let Some(value) = after {
                    self.keys.insert(value.clone(), id);
                }
            }
        }
        for index in self.indexes.values_mut() {
            let before = old.map(|r| &r[index.col]);
            let after = new.as_ref().map(|r| &r[index.col]);
            if before != after {
                if let Some(key) = before {
                    index.remove(key, id);
                }
                if let Some(key) = after {
                    index.add(key, id);
                }
            }
        }
        self.rows.replace(id, new)
    }

    fn append(&mut self, row: Row) -> Result<(), String> {
        let id = self.next_id;
        // Check the fallible secondary constraints before changing a map.
        // The vacant primary entry performs one traversal for check + insert.
        for (name, index) in &self.indexes {
            index.check(name, &row[index.col], None)?;
        }
        if let Some(col) = self.primary {
            match self.keys.entry(row[col].clone()) {
                Entry::Vacant(e) => {
                    e.insert(id);
                }
                Entry::Occupied(_) => {
                    return Err(format!(
                        "Duplicate primary key in column '{}'.",
                        self.columns[col].name
                    ));
                }
            }
            if let Value::Int(n) = row[col] {
                self.rows.align(n, id);
            }
        }
        for index in self.indexes.values_mut() {
            index.add(&row[index.col], id)
        }
        self.rows.replace(id, Some(row));
        self.next_id += 1;
        Ok(())
    }

    fn insert(&mut self, columns: &[String], rows: &[Row], mode: WriteMode) -> Result<(), String> {
        let order = if columns.is_empty() {
            (0..self.columns.len()).collect()
        } else {
            self.mapping(columns.iter())?
        };
        if order.len() != self.columns.len() {
            for (i, col) in self.columns.iter().enumerate() {
                if !col.nullable && !order.contains(&i) {
                    return Err(format!("Missing required column '{}'.", col.name));
                }
            }
        }
        self.next_id
            .checked_add(rows.len() as u64)
            .ok_or("No more row IDs available.")?;
        self.rows.reserve(rows.len())?;
        for (number, source) in rows.iter().enumerate() {
            if source.len() != order.len() {
                return Err(format!(
                    "Row {} has {} values. Expected {}.",
                    number + 1,
                    source.len(),
                    order.len()
                ));
            }
            let mut row = vec![Value::Null; self.columns.len()];
            for (&i, value) in order.iter().zip(source) {
                row[i] = convert(&self.columns[i], value, mode)?;
            }
            self.append(row)?;
        }
        Ok(())
    }
}

// A bulk INSERT only needs the original end of the ID range. DROP moves
// the object into the undo log instead of copying its rows or indexes.
pub struct Undo(Change);

enum Change {
    RemoveTable(String),
    RestoreTable(String, Box<Table>),
    RemoveIndex(String, String),
    RestoreIndex(String, String, Index),
    Truncate(String, u64),
    RestoreRows(String, Vec<(u64, Row)>),
    RestoreCells {
        table: String,
        ids: Vec<u64>,
        columns: Vec<usize>,
        previous: Vec<Value>,
    },
}

fn done(plan: String, affected: usize) -> QueryResult {
    QueryResult {
        plan,
        affected,
        ..QueryResult::default()
    }
}

impl State {
    fn relation(&mut self, name: &str) -> Result<&mut Table, String> {
        self.tables
            .get_mut(name)
            .ok_or_else(|| format!("Unknown table '{name}'."))
    }

    fn table_mut(&mut self, name: &str) -> Result<&mut Table, String> {
        let table = self.relation(name)?;
        table.invalidate();
        Ok(table)
    }

    /// Execute a mutation. On failure discard just this statement's changes,
    /// leaving the caller's previous transaction entries intact.
    pub fn apply(&mut self, stmt: &Statement, undo: &mut Vec<Undo>) -> Result<QueryResult, String> {
        let mark = undo.len();
        let result = self.mutate(stmt, undo, WriteMode::Live);
        if result.is_err() {
            self.rewind(undo, mark);
        }
        result
    }

    /// Old log entries may contain an integer that was implicitly rounded
    /// when stored as REAL. Reproduce the committed value on recovery only.
    /// The caller discards the entire state if any replay step fails.
    pub(crate) fn replay(&mut self, stmt: Statement) -> Result<(), String> {
        if let Statement::Insert {
            table,
            columns,
            rows,
        } = stmt
        {
            let t = self.table_mut(&table)?;
            if !columns.is_empty() {
                return t.insert(&columns, &rows, WriteMode::Replay);
            }
            // Deserialization already owns each row. Reuse its buffers, and
            // keep the legacy INTEGER -> REAL replay conversion where needed.
            t.next_id
                .checked_add(rows.len() as u64)
                .ok_or("No more row IDs available.")?;
            t.rows.reserve(rows.len())?;
            for mut row in rows {
                if row.len() != t.columns.len() {
                    return Err("Logged row width does not match the table.".into());
                }
                for (value, col) in row.iter_mut().zip(&t.columns) {
                    if let Some(coerced) = conversion(col, value, WriteMode::Replay)? {
                        *value = coerced;
                    }
                }
                t.append(row)?;
            }
            return Ok(());
        }
        self.mutate(&stmt, &mut Vec::new(), WriteMode::Replay)?;
        Ok(())
    }

    fn mutate(
        &mut self,
        stmt: &Statement,
        undo: &mut Vec<Undo>,
        mode: WriteMode,
    ) -> Result<QueryResult, String> {
        use Statement::*;
        match stmt {
            CreateTable {
                table,
                columns,
                if_not_exists,
            } => {
                if self.tables.contains_key(table) {
                    if *if_not_exists {
                        return Ok(done(format!("Table '{table}' already exists"), 0));
                    }
                    return Err(format!("Table '{table}' already exists."));
                }
                let relation = Table::create(columns.clone())?;
                self.tables.insert(table.clone(), relation);
                undo.push(Undo(Change::RemoveTable(table.clone())));
                Ok(done(format!("Created table '{table}'"), 0))
            }
            DropTable { table, if_exists } => {
                let Some(mut relation) = self.tables.remove(table) else {
                    if *if_exists {
                        return Ok(done(format!("Table '{table}' does not exist"), 0));
                    }
                    return Err(format!("Unknown table '{table}'."));
                };
                relation.invalidate();
                undo.push(Undo(Change::RestoreTable(
                    table.clone(),
                    Box::new(relation),
                )));
                Ok(done(format!("Dropped table '{table}'"), 0))
            }
            CreateIndex {
                name,
                table,
                column,
                unique,
                if_not_exists,
            } => {
                if self.tables.values().any(|t| t.indexes.contains_key(name)) {
                    if *if_not_exists {
                        return Ok(done(format!("Index '{name}' already exists"), 0));
                    }
                    return Err(format!("Index '{name}' already exists."));
                }
                let relation = self.table_mut(table)?;
                let col = relation.column(column)?;
                let mut index = Index {
                    col,
                    unique: *unique,
                    entries: BTreeMap::new(),
                };
                for (id, row) in relation.rows.iter() {
                    index.check(name, &row[col], None)?;
                    index.add(&row[col], id);
                }
                relation.indexes.insert(name.clone(), index);
                undo.push(Undo(Change::RemoveIndex(table.clone(), name.clone())));
                Ok(done(format!("Created index '{name}'"), 0))
            }
            DropIndex { name, if_exists } => {
                for (table, relation) in &mut self.tables {
                    if let Some(index) = relation.indexes.remove(name) {
                        relation.invalidate();
                        undo.push(Undo(Change::RestoreIndex(
                            table.clone(),
                            name.clone(),
                            index,
                        )));
                        return Ok(done(format!("Dropped index '{name}'"), 0));
                    }
                }
                if *if_exists {
                    return Ok(done(format!("Index '{name}' does not exist"), 0));
                }
                Err(format!("Unknown index '{name}'."))
            }
            Insert {
                table,
                columns,
                rows,
            } => {
                let relation = self.table_mut(table)?;
                undo.push(Undo(Change::Truncate(table.clone(), relation.next_id)));
                relation.insert(columns, rows, mode)?;
                Ok(done(format!("INSERT · {table}"), rows.len()))
            }
            Update {
                table,
                assignments,
                filter,
            } => {
                let relation = self.relation(table)?;
                let columns = relation.mapping(assignments.iter().map(|(name, _)| name))?;
                if columns.is_empty() {
                    return Err("UPDATE requires at least one assignment.".into());
                }
                let replacements = columns
                    .iter()
                    .zip(assignments)
                    .map(|(&i, (_, v))| convert(&relation.columns[i], v, mode))
                    .collect::<Result<Vec<_>, _>>()?;
                let ids = matching_ids(relation, table, filter.as_ref())?;
                let count = ids.len();
                relation.validate_update(&ids, &columns, &replacements)?;
                if count > 0 {
                    let width = columns.len();
                    let mut previous = Vec::new();
                    previous
                        .try_reserve_exact(count.checked_mul(width).ok_or("Update is too large.")?)
                        .map_err(|_| "Insufficient memory for update history.")?;
                    // An update preserves row identity and ordinal position,
                    // so unrelated indexes and integer blocks remain valid.
                    relation.adaptive.invalidate(&columns);
                    relation.integers.invalidate(&columns);
                    relation.vectors.clear();
                    for &id in &ids {
                        let start = previous.len();
                        previous.extend_from_slice(&replacements);
                        relation.swap_cells(id, &columns, &mut previous[start..]);
                    }
                    undo.push(Undo(Change::RestoreCells {
                        table: table.clone(),
                        ids,
                        columns,
                        previous,
                    }));
                }
                Ok(done(format!("UPDATE · {table}"), count))
            }
            Delete { table, filter } => {
                let relation = self.table_mut(table)?;
                let ids = matching_ids(relation, table, filter.as_ref())?;
                let count = ids.len();
                let previous = ids
                    .into_iter()
                    .map(|id| (id, relation.write(id, None).unwrap()))
                    .collect();
                relation.rows.reclaim();
                undo.push(Undo(Change::RestoreRows(table.clone(), previous)));
                Ok(done(format!("DELETE · {table}"), count))
            }
            _ => Err("Expected a statement that modifies the database.".into()),
        }
    }

    pub fn rollback(&mut self, mut undo: Vec<Undo>) {
        self.rewind(&mut undo, 0);
    }

    fn rewind(&mut self, undo: &mut Vec<Undo>, mark: usize) {
        for Undo(action) in undo.drain(mark..).rev() {
            match action {
                Change::RemoveTable(table) => {
                    self.tables.remove(&table);
                }
                Change::RestoreTable(table, relation) => {
                    self.tables.insert(table, *relation);
                }
                Change::RemoveIndex(table, name) => {
                    self.table_mut(&table).unwrap().indexes.remove(&name);
                }
                Change::RestoreIndex(table, name, index) => {
                    self.table_mut(&table).unwrap().indexes.insert(name, index);
                }
                Change::Truncate(table, start) => {
                    let relation = self.table_mut(&table).unwrap();
                    for id in (start..relation.next_id).rev() {
                        relation.write(id, None);
                    }
                    relation.next_id = start;
                    relation.rows.truncate(start);
                }
                Change::RestoreCells {
                    table,
                    ids,
                    columns,
                    mut previous,
                } => {
                    let relation = self.table_mut(&table).unwrap();
                    for (id, values) in ids
                        .into_iter()
                        .zip(previous.chunks_exact_mut(columns.len()))
                        .rev()
                    {
                        relation.swap_cells(id, &columns, values);
                    }
                }
                Change::RestoreRows(table, previous) => {
                    let relation = self.table_mut(&table).unwrap();
                    for (id, row) in previous.into_iter().rev() {
                        relation.write(id, Some(row));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use Value::*;

    fn apply(state: &mut State, undo: &mut Vec<Undo>, sql: &str) -> Result<QueryResult, String> {
        let mut last = QueryResult::default();
        for stmt in parse(sql).unwrap() {
            last = state.apply(&stmt, undo)?;
        }
        Ok(last)
    }

    fn fixture() -> State {
        let mut state = State::default();
        apply(
            &mut state,
            &mut Vec::new(),
            "
            CREATE TABLE t (id INT PRIMARY KEY, code TEXT, active BOOLEAN NOT NULL, cost REAL);
            CREATE UNIQUE INDEX uq ON t(code);
            INSERT INTO t (active, id, code, cost) VALUES
              (TRUE, 7, 'A', 1), (TRUE, 8, NULL, 0.125), (FALSE, 9, NULL, NULL);
            CREATE INDEX ix ON t(active);
        ",
        )
        .unwrap();
        state
    }

    #[test]
    fn failed_statements_affect_neither_rows_nor_indexes() {
        let mut state = fixture();
        let untouched = fixture();
        let mut undo = Vec::new();
        for sql in [
            "INSERT INTO t (id,active) VALUES (10,TRUE), (10,FALSE)",
            "INSERT INTO t (id,active) VALUES (10,TRUE), (11,NULL)",
            "INSERT INTO t (id,active) VALUES (10,TRUE), (11,1)",
            "INSERT INTO t (id,active) VALUES (10,TRUE), (11)",
            "INSERT INTO t (id) VALUES (10)",
            "INSERT INTO t (id,id,active) VALUES (10,10,TRUE)",
            "INSERT INTO t VALUES (10, 'A', TRUE, 12)",
            "UPDATE t SET id=11",
            "UPDATE t SET code='B' WHERE code IS NULL",
            "UPDATE t SET cost=1, cost=2",
            "UPDATE t SET id=NULL",
            "UPDATE t SET active='true' WHERE id = 100",
            "DELETE FROM t WHERE missing = 2",
            "CREATE UNIQUE INDEX bad ON t(active)",
            "CREATE INDEX ix ON t(id)",
            "DROP INDEX missing",
        ] {
            assert!(apply(&mut state, &mut undo, sql).is_err(), "{sql}");
            assert!(undo.is_empty());
            assert_eq!(state, untouched, "{sql}");
        }
    }

    #[test]
    fn rollback_restores_rows_and_indexes_across_schema_changes() {
        let mut state = fixture();
        let mut undo = Vec::new();
        apply(
            &mut state,
            &mut undo,
            "
            UPDATE t SET code='Z', id=2 WHERE id=7;
            DELETE FROM t WHERE code IS NULL;
            INSERT INTO t (id,active) VALUES (7,FALSE),(8,FALSE);
            DROP INDEX ix;
            UPDATE t SET active=TRUE;
            CREATE INDEX ix ON t(id);
            DROP TABLE t;
            CREATE TABLE t (id INT);
            CREATE INDEX ix ON t(id);
            INSERT INTO t VALUES (1),(1);
        ",
        )
        .unwrap();
        assert_eq!(state.tables["t"].rows.len(), 2);
        state.rollback(undo);
        assert_eq!(state, fixture());
    }

    #[test]
    fn integer_to_real_checks_exactness_at_both_ends_of_i64() {
        let column = Column {
            name: "amount".into(),
            ty: DataType::Real,
            primary: false,
            nullable: false,
        };
        let boundary = 1_i64 << 53;
        for n in [
            i64::MIN,
            -boundary - 2,
            -boundary - 1,
            -boundary,
            0,
            boundary - 1,
            boundary,
            boundary + 1,
            boundary + 2,
            i64::MAX,
        ] {
            let expected = Real((n as f64).into());
            let live = convert(&column, &Int(n), WriteMode::Live);
            if n == i64::MAX || n.unsigned_abs() == boundary as u64 + 1 {
                assert!(live.is_err(), "{n}");
            } else {
                assert_eq!(live.unwrap(), expected, "{n}");
            }
            assert_eq!(
                convert(&column, &Int(n), WriteMode::Replay).unwrap(),
                expected
            );
        }
        for x in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            for mode in [WriteMode::Live, WriteMode::Replay] {
                assert!(convert(&column, &Real(x.into()), mode).is_err());
            }
        }
    }

    #[test]
    fn index_maintenance_and_numeric_conversion() {
        let mut state = fixture();
        let mut undo = Vec::new();
        let t = &state.tables["t"];
        assert_eq!(
            t.rows[&0],
            vec![Int(7), Text("A".into()), Bool(true), Real(1.0.into())]
        );
        assert_eq!(t.lookup(0, &Int(0)).unwrap().len(), 0);
        assert_eq!(t.lookup(1, &Null).unwrap().collect::<Vec<_>>(), [1, 2]);
        assert!(t.lookup(3, &Null).is_none());
        assert_eq!(
            apply(
                &mut state,
                &mut undo,
                "UPDATE t SET active=FALSE WHERE active=TRUE"
            )
            .unwrap()
            .affected,
            2
        );
        assert_eq!(
            apply(&mut state, &mut undo, "UPDATE t SET id=1 WHERE id=9")
                .unwrap()
                .affected,
            1
        );
        let t = &state.tables["t"];
        assert_eq!(t.lookup(0, &Int(9)).unwrap().len(), 0);
        assert_eq!(t.lookup(0, &Int(1)).unwrap().next(), Some(2));
        assert_eq!(
            t.lookup(2, &Bool(false)).unwrap().collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(
            apply(
                &mut state,
                &mut undo,
                "DELETE FROM t WHERE active=FALSE AND code IS NULL"
            )
            .unwrap()
            .affected,
            2
        );
        let t = &state.tables["t"];
        assert_eq!(t.lookup(2, &Bool(false)).unwrap().collect::<Vec<_>>(), [0]);
        assert_eq!(t.lookup(1, &Null).unwrap().len(), 0);
        state.rollback(undo);
        assert_eq!(state, fixture());
    }

    #[test]
    fn conditional_ddl_is_idempotent() {
        let mut state = fixture();
        let mut undo = Vec::new();
        apply(
            &mut state,
            &mut undo,
            "
            CREATE TABLE IF NOT EXISTS t (x TEXT);
            CREATE INDEX IF NOT EXISTS ix ON t(cost);
            DROP TABLE IF EXISTS missing;
            DROP INDEX IF EXISTS missing;
        ",
        )
        .unwrap();
        assert!(undo.is_empty());
        assert_eq!(state, fixture());
    }
}
