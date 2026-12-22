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
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry, btree_set};

#[derive(Debug, Default, PartialEq)]
pub struct State {
    pub tables: BTreeMap<String, Table>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: BTreeMap<u64, Row>,
    pub indexes: BTreeMap<String, Index>,
    pub primary: Option<usize>,
    pub(crate) adaptive: crate::optimize::Adaptive,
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

impl Index {
    fn lookup(&self, key: &Value) -> Matches<'_> {
        match self.entries.get(key) {
            None => Matches::Single(None),
            Some(Posting::One(id)) => Matches::Single(Some(*id)),
            Some(Posting::Many(ids)) => Matches::Many(ids.iter()),
        }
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
    match (column.ty, value) {
        (_, Value::Null) if column.nullable => Ok(Value::Null),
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
            Ok(Value::Real(real.into()))
        }
        (DataType::Real, Value::Real(x)) if x.is_finite() => Ok(value.clone()),
        (DataType::Int, Value::Int(_))
        | (DataType::Text, Value::Text(_))
        | (DataType::Bool, Value::Bool(_)) => Ok(value.clone()),
        _ => Err(format!(
            "Column '{}' requires a value of type {}.",
            column.name, column.ty
        )),
    }
}

impl Table {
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

    fn mapping<'a>(&self, names: impl Iterator<Item = &'a String>) -> Result<Vec<usize>, String> {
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

    /// Ordered traversal for queries sorted by the logical primary key.
    pub(crate) fn primary_ids(&self) -> impl DoubleEndedIterator<Item = u64> + '_ {
        self.keys.values().copied()
    }

    pub(crate) fn primary_from(&self, lower: Value) -> impl Iterator<Item = u64> + '_ {
        self.keys.range(lower..).map(|(_, id)| *id)
    }

    /// None means a scan is required. An indexed miss yields an empty iterator.
    /// Callers must normalize lookup keys to the column type first.
    pub fn lookup(&self, col: usize, key: &Value) -> Option<Matches<'_>> {
        if self.primary == Some(col) {
            Some(Matches::Single(self.keys.get(key).copied()))
        } else {
            self.indexes
                .values()
                .find(|idx| idx.col == col)
                .map(|idx| idx.lookup(key))
        }
    }

    fn check_keys(&self, row: &Row, current: Option<u64>) -> Result<(), String> {
        if let Some(i) = self.primary
            && let Some(&id) = self.keys.get(&row[i])
            && Some(id) != current
        {
            return Err(format!(
                "Duplicate primary key in column '{}'.",
                self.columns[i].name
            ));
        }
        for (name, index) in &self.indexes {
            index.check(name, &row[index.col], current)?;
        }
        Ok(())
    }

    // Both forward execution and undo pass through this single write path.
    // Only touch an index when its key actually changes.
    fn write(&mut self, id: u64, new: Option<Row>) -> Option<Row> {
        let entry = self.rows.entry(id);
        let old = match &entry {
            Entry::Occupied(e) => Some(e.get()),
            Entry::Vacant(_) => None,
        };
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
        match (entry, new) {
            (Entry::Vacant(e), Some(row)) => {
                e.insert(row);
                None
            }
            (Entry::Occupied(mut e), Some(row)) => Some(e.insert(row)),
            (Entry::Occupied(e), None) => Some(e.remove()),
            (Entry::Vacant(_), None) => unreachable!("Missing row during deletion"),
        }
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
            self.check_keys(&row, None)?;
            self.write(self.next_id, Some(row));
            self.next_id += 1;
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
}

fn done(plan: String, affected: usize) -> QueryResult {
    QueryResult {
        plan,
        affected,
        ..QueryResult::default()
    }
}

impl State {
    fn table_mut(&mut self, name: &str) -> Result<&mut Table, String> {
        let table = self
            .tables
            .get_mut(name)
            .ok_or_else(|| format!("Unknown table '{name}'."))?;
        table.adaptive.clear();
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
    pub(crate) fn replay(&mut self, stmt: &Statement) -> Result<(), String> {
        self.mutate(stmt, &mut Vec::new(), WriteMode::Replay)?;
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
                relation.adaptive.clear();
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
                for (&id, row) in &relation.rows {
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
                        relation.adaptive.clear();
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
                let relation = self.table_mut(table)?;
                let indices = relation.mapping(assignments.iter().map(|(name, _)| name))?;
                let replacements = indices
                    .into_iter()
                    .zip(assignments)
                    .map(|(i, (_, v))| {
                        convert(&relation.columns[i], v, mode).map(|value| (i, value))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let ids = matching_ids(relation, table, filter.as_ref())?;
                let count = ids.len();
                let mut previous = Vec::with_capacity(count);
                for id in ids {
                    let mut row = relation.rows[&id].clone();
                    for (i, value) in &replacements {
                        row[*i].clone_from(value);
                    }
                    if let Err(e) = relation.check_keys(&row, Some(id)) {
                        undo.push(Undo(Change::RestoreRows(table.clone(), previous)));
                        return Err(e);
                    }
                    previous.push((id, relation.write(id, Some(row)).unwrap()));
                }
                undo.push(Undo(Change::RestoreRows(table.clone(), previous)));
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
