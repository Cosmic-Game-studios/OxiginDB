//! Typed CSV ingestion and exact, snapshot-consistent column profiles.
use crate::{
    Column, DataType, Database, LOCK_ERR, QueryResult, Row, Statement, Value, engine::Table,
};
use rayon::prelude::*;
use std::collections::HashSet;
use std::ops::Bound;

impl Database {
    /// Validate and infer before taking the write lock. No CSV data becomes SQL text.
    pub fn import_csv(&self, table: &str, csv: &str) -> Result<QueryResult, String> {
        let name = identifier(table, "Table name")?;
        if matches!(
            name.as_str(),
            "__oxigin_kv_v1" | "__oxigin_documents_v1" | "__oxigin_vectors_v1"
        ) {
            return Err(format!(
                "Table name '{name}' is reserved for an internal store."
            ));
        }
        let exists = if let Some(disk) = &self.disk {
            disk.read(|tx| Ok(tx.layout()?.tables.contains_key(&name)))?
        } else {
            self.inner
                .read()
                .map_err(|_| LOCK_ERR)?
                .state
                .tables
                .contains_key(&name)
        };
        if exists {
            return Err(format!("Table '{name}' already exists."));
        }
        let (columns, mut data, height) = infer_csv(csv)?;
        let width = columns.len();
        let create = Statement::CreateTable {
            table: name.clone(),
            columns: columns.clone(),
            if_not_exists: false,
        };
        let insert = |rows| Statement::Insert {
            table: name.clone(),
            columns: Vec::new(),
            rows,
        };
        // CREATE also checks for competing creators under the transaction lock.
        if let Some(disk) = &self.disk {
            disk.write(|tx| {
                tx.execute(&[create])?;
                // Decode bounded chunks after full-input inference, keeping
                // the entire CSV, including CREATE, in the same transaction.
                while !data.rest.is_empty() {
                    tx.execute(&[insert(data.decode(&columns, 256 * 1024)?)])?;
                }
                Ok(())
            })?;
        } else {
            let mut batch = vec![create];
            if height > 0 {
                batch.push(insert(data.decode(&columns, usize::MAX)?));
            }
            self.execute_parsed(&batch)?;
        }
        Ok(QueryResult {
            columns: vec!["table".into(), "rows".into(), "columns".into()],
            rows: vec![vec![
                Value::Text(name),
                Value::Int(height as i64),
                Value::Int(width as i64),
            ]],
            affected: height,
            plan: "CSV Import → Create Table → Commit".into(),
        })
    }

    /// Profile every column in schema order from a single read snapshot.
    pub fn profile(&self, table: &str) -> Result<QueryResult, String> {
        if let Some(disk) = &self.disk {
            return disk.read(|tx| paged_profile(tx, table));
        }
        let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
        let tables = &inner.state.tables;
        let relation = tables
            .get(table)
            .or_else(|| tables.get(&table.trim().to_lowercase()))
            .ok_or_else(|| format!("Unknown table '{table}'."))?;
        let width = relation.columns.len();
        let parallel = width > 1 && relation.rows.len().saturating_mul(width) >= 4096;
        let compute = |i| profile_column(relation, i);
        let rows = if parallel {
            (0..width).into_par_iter().map(compute).collect()
        } else {
            (0..width).map(compute).collect()
        };
        let plan = if parallel {
            "Parallel Column Profile"
        } else {
            "Column Profile"
        };
        Ok(profile_result(rows, plan))
    }
}

fn profile_result(rows: Vec<Row>, plan: &str) -> QueryResult {
    QueryResult {
        columns: [
            "column", "type", "count", "nulls", "min", "max", "avg", "distinct",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        rows,
        plan: plan.into(),
        affected: 0,
    }
}

#[derive(Default)]
struct Totals {
    count: i64,
    sum: i128,
    mean: f64,
}

impl Totals {
    fn add(&mut self, v: &Value) {
        self.count += 1;
        match v {
            Value::Int(n) => self.sum += i128::from(*n),
            Value::Real(x) => {
                // Avoid overflow for large same-sign totals and opposite-sign deltas.
                let delta = x.0 - self.mean;
                let n = self.count as f64;
                self.mean += if delta.is_finite() {
                    delta / n
                } else {
                    x.0 / n - self.mean / n
                };
            }
            _ => {}
        }
    }

    fn row(
        &self,
        c: &Column,
        height: i64,
        min: Option<Value>,
        max: Option<Value>,
        distinct: i64,
    ) -> Row {
        let avg = match c.ty {
            DataType::Int if self.count > 0 => {
                Value::Real((self.sum as f64 / self.count as f64).into())
            }
            DataType::Real if self.count > 0 => Value::Real(self.mean.into()),
            _ => Value::Null,
        };
        vec![
            Value::Text(c.name.clone()),
            Value::Text(c.ty.to_string()),
            Value::Int(self.count),
            Value::Int(height - self.count),
            min.unwrap_or(Value::Null),
            max.unwrap_or(Value::Null),
            avg,
            Value::Int(distinct),
        ]
    }
}

fn unique(table: &Table, i: usize) -> bool {
    table.primary == Some(i) || table.indexes.values().any(|idx| idx.unique && idx.col == i)
}

fn profile_column(table: &Table, i: usize) -> Row {
    let c = &table.columns[i];
    let unique = unique(table, i);
    let mut distinct = HashSet::new();
    let mut min: Option<&Value> = None;
    let mut max: Option<&Value> = None;
    let mut totals = Totals::default();
    for row in table.rows.values() {
        let v = &row[i];
        if *v == Value::Null {
            continue;
        }
        totals.add(v);
        if !unique {
            distinct.insert(v);
        }
        min = Some(min.map_or(v, |m| m.min(v)));
        max = Some(max.map_or(v, |m| m.max(v)));
    }
    let n = if unique {
        totals.count
    } else {
        distinct.len() as i64
    };
    totals.row(c, table.rows.len() as i64, min.cloned(), max.cloned(), n)
}

fn text_bytes(value: &Value) -> usize {
    if let Value::Text(s) = value {
        s.len()
    } else {
        0
    }
}

#[derive(Default)]
struct PagedColumn {
    totals: Totals,
    min: Option<Value>,
    max: Option<Value>,
    indexed: bool,
    seen: HashSet<Value>,
    spilled: i64,
}

impl PagedColumn {
    fn add(&mut self, v: &Value) -> usize {
        if *v == Value::Null {
            return 0;
        }
        self.totals.add(v);
        if self.min.as_ref().is_none_or(|m| v < m) {
            self.min = Some(v.clone());
        }
        // Classic uses Ord::max, which keeps the last equal value. Signed
        // zeros compare equal but retain their sign when printed.
        if self
            .max
            .as_ref()
            .is_none_or(|m| v > m || (matches!(v, Value::Real(_)) && v == m))
        {
            self.max = Some(v.clone());
        }
        if self.indexed || self.seen.contains(v) {
            return 0;
        }
        self.seen.insert(v.clone());
        // Include headroom for hash buckets, capacity growth and allocations.
        4 * size_of::<Value>() + text_bytes(v)
    }
}

// All unindexed columns share one buffer budget and one anonymous temporary
// database. A spill never writes to the database being profiled.
const DISTINCT_BUFFER: usize = 1024 * 1024;
const DISTINCT_KEYS: redb::TableDefinition<&[u8], ()> = redb::TableDefinition::new("distinct");

fn temp_error(error: impl std::fmt::Display) -> String {
    format!("Temporary storage for exact column profiles: {error}")
}

fn spill(temp: &mut Option<redb::Database>, columns: &mut [PagedColumn]) -> Result<(), String> {
    if temp.is_none() {
        let file = tempfile::tempfile().map_err(temp_error)?;
        *temp = Some(
            redb::Database::builder()
                .set_cache_size(DISTINCT_BUFFER)
                .create_with_backend(redb::backends::FileBackend::new(file))
                .map_err(temp_error)?,
        );
    }
    let write = temp.as_ref().unwrap().begin_write().map_err(temp_error)?;
    {
        let mut keys = write.open_table(DISTINCT_KEYS).map_err(temp_error)?;
        let mut key = Vec::new();
        for (i, col) in columns.iter_mut().enumerate() {
            // Each column has a fixed declared type. Encode the full value,
            // not a digest. OrderedFloat considers -0.0 and +0.0 equal.
            for value in std::mem::take(&mut col.seen) {
                key.clear();
                key.extend_from_slice(&i.to_be_bytes());
                match value {
                    Value::Null => continue,
                    Value::Bool(v) => key.push(u8::from(v)),
                    Value::Text(v) => key.extend_from_slice(v.as_bytes()),
                    Value::Int(v) => key.extend_from_slice(&v.to_be_bytes()),
                    Value::Real(v) => {
                        let n = if v.0 == 0.0 { 0.0 } else { v.0 };
                        key.extend_from_slice(&n.to_be_bytes());
                    }
                }
                if keys
                    .insert(key.as_slice(), ())
                    .map_err(temp_error)?
                    .is_none()
                {
                    col.spilled += 1;
                }
            }
        }
    }
    write.commit().map_err(temp_error)
}

fn indexed_distinct(tx: &crate::paged::Tx<'_>, name: &str, i: usize) -> Result<i64, String> {
    let span = tx.bounds(name, i, &Bound::Excluded(Value::Null), &Bound::Unbounded)?;
    let mut previous = Value::Null;
    let mut distinct = 0;
    tx.visit(name, Some(&span), false, |_, row| {
        if previous != row[i] {
            previous.clone_from(&row[i]);
            distinct += 1;
        }
        Ok(true)
    })?;
    Ok(distinct)
}

fn paged_profile(tx: &crate::paged::Tx<'_>, table: &str) -> Result<QueryResult, String> {
    let layout = tx.layout()?;
    let (name, relation) = layout
        .tables
        .get_key_value(table)
        .or_else(|| layout.tables.get_key_value(&table.trim().to_lowercase()))
        .ok_or_else(|| format!("Unknown table '{table}'."))?;
    let height = i64::try_from(tx.count(name)?).map_err(|_| "Too many rows to profile.")?;
    let mut columns = (0..relation.columns.len())
        .map(|i| PagedColumn {
            indexed: relation.indexed(i),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let mut temp = None;
    let mut used = 0usize;
    // Row-ID order preserves Classic's running mean, even for indexed REALs.
    tx.visit(name, None, false, |_, row| {
        for (col, value) in columns.iter_mut().zip(row) {
            used = used.saturating_add(col.add(value));
        }
        if used >= DISTINCT_BUFFER {
            spill(&mut temp, &mut columns)?;
            used = 0;
        }
        Ok(true)
    })?;
    if temp.is_some() && used > 0 {
        spill(&mut temp, &mut columns)?;
    }
    let mut rows = Vec::with_capacity(columns.len());
    for (i, col) in columns.into_iter().enumerate() {
        let distinct = if unique(relation, i) {
            col.totals.count
        } else if col.indexed {
            indexed_distinct(tx, name, i)?
        } else {
            col.spilled + col.seen.len() as i64
        };
        rows.push(
            col.totals
                .row(&relation.columns[i], height, col.min, col.max, distinct),
        );
    }
    Ok(profile_result(rows, "Paged Column Profile"))
}

fn identifier(input: &str, what: &str) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() || s.contains(['.', '*']) || s.contains(char::is_control) {
        return Err(format!(
            "{what} must be nonempty and contain no dots, asterisks or control characters."
        ));
    }
    Ok(s.to_lowercase())
}

#[derive(Clone, Copy)]
struct Cell<'a> {
    raw: &'a str,
    quoted: bool,
}

impl Cell<'_> {
    fn is_null(self) -> bool {
        !self.quoted && self.raw.is_empty()
    }

    fn text(self) -> String {
        if self.quoted && self.raw.contains('"') {
            self.raw.replace("\"\"", "\"")
        } else {
            self.raw.to_owned()
        }
    }

    fn decode(self, ty: DataType) -> Result<Value, String> {
        if self.is_null() {
            return Ok(Value::Null);
        }
        let value = match ty {
            DataType::Text => Value::Text(self.text()),
            DataType::Bool => Value::Bool(self.raw.eq_ignore_ascii_case("true")),
            DataType::Int => Value::Int(
                self.raw
                    .parse()
                    .map_err(|_| "Invalid INTEGER in CSV input.")?,
            ),
            DataType::Real => Value::Real(
                self.raw
                    .parse::<f64>()
                    .map_err(|_| "Invalid REAL in CSV input.")?
                    .into(),
            ),
        };
        Ok(value)
    }
}

/// Reuse one vector of borrowed cells across records, including multiline fields.
#[derive(Clone)]
struct Records<'a> {
    rest: &'a str,
    number: usize,
}

impl<'a> Records<'a> {
    fn decode(&mut self, columns: &[Column], limit: usize) -> Result<Vec<Row>, String> {
        let mut cells = Vec::new();
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        while bytes < limit && self.read(&mut cells)? {
            let mut row = Row::with_capacity(columns.len());
            for (cell, col) in cells.iter().zip(columns) {
                let v = cell.decode(col.ty)?;
                bytes = bytes.saturating_add(size_of::<Value>() + text_bytes(&v));
                row.push(v);
            }
            rows.push(row);
        }
        Ok(rows)
    }

    fn read(&mut self, cells: &mut Vec<Cell<'a>>) -> Result<bool, String> {
        cells.clear();
        if self.rest.is_empty() {
            return Ok(false);
        }
        self.number += 1;
        loop {
            let error = |reason: &str| {
                format!(
                    "CSV record {}, column {}: {reason}",
                    self.number,
                    cells.len() + 1
                )
            };
            let cell = if let Some(inner) = self.rest.strip_prefix('"') {
                let mut start = 0;
                let end = loop {
                    let end = inner[start..]
                        .find('"')
                        .ok_or_else(|| error("Unclosed quoted field."))?
                        + start;
                    if inner.as_bytes().get(end + 1) != Some(&b'"') {
                        break end;
                    }
                    start = end + 2;
                };
                self.rest = &inner[end + 1..];
                if !self.rest.is_empty() && !self.rest.starts_with([',', '\n', '\r']) {
                    return Err(error("Unexpected text after closing quote."));
                }
                Cell {
                    raw: &inner[..end],
                    quoted: true,
                }
            } else {
                let end = self
                    .rest
                    .find([',', '\n', '\r', '"'])
                    .unwrap_or(self.rest.len());
                let (raw, tail) = self.rest.split_at(end);
                if tail.starts_with('"') {
                    return Err(error("Unexpected quote in unquoted field."));
                }
                self.rest = tail;
                Cell { raw, quoted: false }
            };
            cells.push(cell);
            if let Some(tail) = self.rest.strip_prefix(',') {
                self.rest = tail;
            } else {
                if let Some(tail) = self.rest.strip_prefix('\r') {
                    self.rest = tail;
                }
                if let Some(tail) = self.rest.strip_prefix('\n') {
                    self.rest = tail;
                }
                return Ok(true);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Empty,
    Bool,
    Int,
    LargeInt,
    Real,
    Text,
}

impl Kind {
    fn detect(s: &str) -> Self {
        if s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false") {
            return Self::Bool;
        }
        let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
        // Do not drop leading zeros on identifiers such as postal codes.
        if digits.starts_with('0') && digits.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            return Self::Text;
        }
        if let Ok(n) = s.parse::<i64>() {
            if n.unsigned_abs() > 1 << 53 {
                return Self::LargeInt;
            }
            return Self::Int;
        }
        if s.contains(['.', 'e', 'E']) && s.parse::<f64>().is_ok_and(f64::is_finite) {
            return Self::Real;
        }
        Self::Text
    }

    fn observe(&mut self, cell: Cell) {
        use Kind::*;
        if *self == Text || cell.is_null() {
            return;
        }
        let next = Self::detect(cell.raw);
        *self = match (*self, next) {
            (Empty, n) => n,
            (a, b) if a == b => a,
            (Int, Real) | (Real, Int) => Real,
            (Int, LargeInt) | (LargeInt, Int) => LargeInt,
            _ => Text,
        };
    }

    fn ty(self) -> DataType {
        match self {
            Self::Bool => DataType::Bool,
            Self::Int | Self::LargeInt => DataType::Int,
            Self::Real => DataType::Real,
            Self::Empty | Self::Text => DataType::Text,
        }
    }
}

fn infer_csv(input: &str) -> Result<(Vec<Column>, Records<'_>, usize), String> {
    let mut records = Records {
        rest: input.strip_prefix('\u{feff}').unwrap_or(input),
        number: 0,
    };
    let mut cells = Vec::new();
    if !records.read(&mut cells)? {
        return Err("CSV header is missing.".into());
    }
    let mut names = Vec::with_capacity(cells.len());
    let mut seen = HashSet::new();
    for (i, c) in cells.iter().enumerate() {
        let name = identifier(&c.text(), &format!("CSV header {}", i + 1))?;
        if !seen.insert(name.clone()) {
            return Err(format!("Duplicate CSV header '{name}'."));
        }
        names.push(name);
    }
    let mut kinds = vec![Kind::Empty; names.len()];
    let data = records.clone();
    while records.read(&mut cells)? {
        if cells.len() != names.len() {
            return Err(format!(
                "CSV record {} has {} fields. Expected {}.",
                records.number,
                cells.len(),
                names.len()
            ));
        }
        for (kind, cell) in kinds.iter_mut().zip(&cells) {
            kind.observe(*cell);
        }
    }
    let columns: Vec<_> = names
        .into_iter()
        .zip(kinds)
        .map(|(name, kind)| Column {
            name,
            ty: kind.ty(),
            primary: false,
            nullable: true,
        })
        .collect();
    // Infer over the entire input before decoding. A late incompatible value
    // promotes the column to TEXT without reformatting earlier source values.
    Ok((columns, data, records.number - 1))
}

#[cfg(test)]
mod tests {
    use crate::{DataType, Database, Value::*};
    use std::fmt::Write;

    #[test]
    fn paged_profile_matches_classic_for_nullable_and_indexed_columns() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("indexes.oxdb");
        let db = Database::create_paged(&path, 4 * 1024 * 1024)?;
        let classic = Database::memory();
        for handle in [&db, &classic] {
            handle.execute(
                "CREATE TABLE \"Mixed\"(id INTEGER PRIMARY KEY, code TEXT, n REAL, group_id INT, flag BOOL);
                 CREATE UNIQUE INDEX uq ON \"Mixed\"(code);
                 CREATE INDEX scores ON \"Mixed\"(n);
                 CREATE INDEX groups ON \"Mixed\"(group_id);
                 INSERT INTO \"Mixed\" VALUES (4,'x',2.75,2,true), (1,NULL,1.25,1,true),
                    (7,NULL,NULL,1,false), (8,'',2.75,NULL,NULL), (9,'β',NULL,2,false);
                 DELETE FROM \"Mixed\" WHERE id = 4;
                 UPDATE \"Mixed\" SET n = 1.25 WHERE id = 7",
            )?;
        }
        let expected = classic.profile("Mixed")?;
        drop(db);
        let db = Database::open_existing(path)?;
        assert!(db.profile("mixed").is_err());
        let profile = db.profile("Mixed")?;
        assert_eq!(profile.columns, expected.columns);
        assert_eq!(profile.rows, expected.rows);
        assert_eq!(profile.rows[1][7], Int(2));
        assert_eq!(profile.rows[2][7], Int(2));
        assert_eq!(profile.rows[3][7], Int(2));
        assert_eq!(db.commit_stats()?.transactions, 0);
        Ok(())
    }

    #[test]
    fn paged_csv_and_exact_distinct_cross_multiple_buffers() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spill.oxdb");
        let db = Database::create_paged(&path, 4 * 1024 * 1024)?;
        let classic = Database::memory();
        let mut csv = String::from("id,price,label,active,zero,empty\n");
        // Repeat complete keys across flushes, including equal signed zeros.
        for n in 0..12_000 {
            let i = n % 6000;
            let zero = if n < 6000 { "-0.0" } else { "0.0" };
            writeln!(csv, "{i},{i}.25,\"item {i}, Ω\",{},{zero},", n % 2 == 0).unwrap();
        }
        assert_eq!(db.import_csv("  BIG  ", &csv)?.affected, 12_000);
        assert_eq!(db.commit_stats()?.transactions, 1);
        classic.import_csv("big", &csv)?;
        let expected = classic.profile("big")?;
        drop(db);
        let db = Database::open_existing(path)?;
        let profile = db.profile(" BIG ")?;
        assert_eq!(profile.rows, expected.rows);
        for field in [4, 5, 6] {
            assert_eq!(
                profile.rows[4][field].to_string(),
                expected.rows[4][field].to_string()
            );
        }
        assert_eq!(profile.rows[0][7], Int(6000));
        assert_eq!(profile.rows[1][7], Int(6000));
        assert_eq!(profile.rows[2][7], Int(6000));
        assert_eq!(profile.rows[3][7], Int(2));
        assert_eq!(profile.rows[4][7], Int(1));
        assert_eq!(
            profile.rows[5][2..],
            [Int(0), Int(12_000), Null, Null, Null, Int(0)]
        );
        assert_eq!(db.commit_stats()?.transactions, 0);
        Ok(())
    }

    #[test]
    fn paged_csv_checks_names_and_errors_before_publication() -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("validation.oxdb");
        let db = Database::create_paged(&path, 4 * 1024 * 1024)?;
        assert!(db.profile("unknown").is_err());
        assert!(db.import_csv("__oxigin_documents_v1", "id\n1").is_err());
        assert!(db.import_csv("bad", "id,name\n1,A\n2,\"unclosed").is_err());
        assert!(db.schema()?.tables.is_empty());
        assert_eq!(db.import_csv("empty", "a,b\n")?.affected, 0);
        let duplicate = db.import_csv("EMPTY", "").unwrap_err();
        assert!(duplicate.contains("already exists"));
        assert_eq!(
            db.profile("empty")?.rows[0][2..],
            [Int(0), Int(0), Null, Null, Null, Int(0)]
        );
        let csv = "x,quoted,opposite,same\n1,\"a,\r\nb\",1e308,1e308\nlate,\"\",-1e308,1e308";
        db.import_csv("numbers", csv)?;
        let result = db.profile("numbers")?;
        assert_eq!(result.rows[0][1], Text("TEXT".into()));
        assert_eq!(result.rows[1][4], Text(String::new()));
        assert_eq!(result.rows[1][5], Text("a,\r\nb".into()));
        assert_eq!(result.rows[2][6], Real(0.0.into()));
        assert_eq!(result.rows[3][6], Real(1e308.into()));
        Ok(())
    }

    #[test]
    fn csv_quoting_unicode_and_nulls_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("import.oxdb");
        let db = Database::open(&path).unwrap();
        let csv = "\u{feff}ID,\"Full Name\",score,Member,note\r\n1,\"Jürgen, A.\",1,True,\"Line 1\r\n\"\"Line 2\"\"\"\r\n2,李,2.5,FALSE,\"\"\r\n3,Zoë,,,";
        let result = db.import_csv("  PEOPLE ", csv).unwrap();
        assert_eq!(result.affected, 3);
        assert_eq!(
            result.rows,
            vec![vec![Text("people".into()), Int(3), Int(5)]]
        );
        let before = db.schema().unwrap().bytes;
        assert!(
            db.import_csv("people", "id\n0")
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(db.schema().unwrap().bytes, before);
        drop(db);
        let db = Database::open(path).unwrap();
        let rows = db
            .execute("SELECT id, \"full name\", score, member, note FROM people ORDER BY id")
            .unwrap()
            .rows;
        assert_eq!(
            rows,
            vec![
                vec![
                    Int(1),
                    Text("Jürgen, A.".into()),
                    Real(1.0.into()),
                    Bool(true),
                    Text("Line 1\r\n\"Line 2\"".into())
                ],
                vec![
                    Int(2),
                    Text("李".into()),
                    Real(2.5.into()),
                    Bool(false),
                    Text(String::new())
                ],
                vec![Int(3), Text("Zoë".into()), Null, Null, Null]
            ]
        );
    }

    #[test]
    fn full_input_inference_preserves_mixed_text_and_codes() {
        let db = Database::memory();
        db.import_csv("codes","zip,v,big,s,integer,real\n00123,1.20,9007199254740993,,9223372036854775807,1\n12345,unknown,0.1,,-2,2e2").unwrap();
        let schema = db.schema().unwrap();
        assert_eq!(
            schema.tables[0]
                .columns
                .iter()
                .map(|c| c.ty)
                .collect::<Vec<_>>(),
            vec![
                DataType::Text,
                DataType::Text,
                DataType::Text,
                DataType::Text,
                DataType::Int,
                DataType::Real
            ]
        );
        assert_eq!(
            db.execute("SELECT * FROM codes WHERE zip='00123'")
                .unwrap()
                .rows[0],
            vec![
                Text("00123".into()),
                Text("1.20".into()),
                Text("9007199254740993".into()),
                Null,
                Int(i64::MAX),
                Real(1.0.into())
            ]
        );
    }

    #[test]
    fn malformed_imports_never_publish_the_table() {
        let db = Database::memory();
        for csv in [
            "",
            "a, A\n1,2",
            "id,\n1,2",
            "a.b\n1",
            "a,b\n1,2\n3",
            "a,b\n1,2,3",
            "a\n\"oops",
            "a\nbad\"quote",
            "a\n\"a\"x",
        ] {
            assert!(db.import_csv("bad", csv).is_err(), "{csv:?}");
            assert!(db.schema().unwrap().tables.is_empty());
        }
        assert!(db.import_csv("", "a\n1").is_err());
        for name in [
            "__oxigin_kv_v1",
            "__OXIGIN_DOCUMENTS_V1",
            "__OXIGIN_VECTORS_V1",
        ] {
            assert!(
                db.import_csv(name, "id\n1")
                    .unwrap_err()
                    .contains("reserved")
            );
        }
        assert!(db.profile("bad").is_err());
        assert_eq!(db.import_csv("empty", "a,b\n").unwrap().affected, 0);
        assert_eq!(
            db.profile("empty").unwrap().rows[0],
            vec![
                Text("a".into()),
                Text("TEXT".into()),
                Int(0),
                Int(0),
                Null,
                Null,
                Null,
                Int(0)
            ]
        );
    }

    #[test]
    fn profiles_ignore_nulls_and_use_exact_distinct_values() {
        let db = Database::memory();
        db.execute("CREATE TABLE t(id INT PRIMARY KEY, code TEXT, score REAL, active BOOL);
            CREATE UNIQUE INDEX uq ON t(code);
            INSERT INTO t VALUES (1,'a',1.25,true),(2,NULL,2.75,true),(3,NULL,NULL,false),(4,'x',NULL,NULL)").unwrap();
        let p = db.profile("t").unwrap();
        assert_eq!(
            p.columns,
            [
                "column", "type", "count", "nulls", "min", "max", "avg", "distinct"
            ]
        );
        assert_eq!(
            p.rows[0][2..],
            [Int(4), Int(0), Int(1), Int(4), Real(2.5.into()), Int(4)]
        );
        assert_eq!(
            p.rows[1][2..],
            [
                Int(2),
                Int(2),
                Text("a".into()),
                Text("x".into()),
                Null,
                Int(2)
            ]
        );
        assert_eq!(
            p.rows[2][2..],
            [
                Int(2),
                Int(2),
                Real(1.25.into()),
                Real(2.75.into()),
                Real(2.0.into()),
                Int(2)
            ]
        );
        assert_eq!(
            p.rows[3][2..],
            [Int(3), Int(1), Bool(false), Bool(true), Null, Int(2)]
        );
    }

    #[test]
    fn profile_averages_large_finite_reals_without_overflow() {
        let db = Database::memory();
        db.import_csv("large", "same,opposite\n1e308,1e308\n1e308,-1e308")
            .unwrap();
        let p = db.profile("large").unwrap();
        assert_eq!(p.rows[0][6], Real(1e308.into()));
        assert_eq!(p.rows[1][6], Real(0.0.into()));
    }

    #[test]
    fn parallel_profile_returns_columns_in_schema_order() {
        let db = Database::memory();
        let mut csv = String::from("id,price,category,empty\n");
        for n in 0..2048 {
            writeln!(csv, "{n},{n}.5,group{},", n % 7).unwrap();
        }
        db.import_csv("wide", &csv).unwrap();
        let p = db.profile("wide").unwrap();
        assert_eq!(p.plan, "Parallel Column Profile");
        assert_eq!(p.rows[0][7], Int(2048));
        assert_eq!(p.rows[1][6], Real(1024.0.into()));
        assert_eq!(p.rows[2][7], Int(7));
        assert_eq!(
            p.rows[3][2..],
            [Int(0), Int(2048), Null, Null, Null, Int(0)]
        );
    }

    #[test]
    fn competing_imports_publish_exactly_one_complete_batch() {
        let db = Database::memory();
        std::thread::scope(|s| {
            let a = s.spawn(|| db.import_csv("t", "id\n1\n2"));
            let b = s.spawn(|| db.import_csv("t", "id\n3\n4"));
            assert_ne!(a.join().unwrap().is_ok(), b.join().unwrap().is_ok());
        });
        let rows = db.execute("SELECT * FROM t ORDER BY id").unwrap().rows;
        assert!(
            rows == vec![vec![Int(1)], vec![Int(2)]] || rows == vec![vec![Int(3)], vec![Int(4)]]
        );
    }
}
