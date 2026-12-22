//! Typed CSV ingestion and exact, snapshot-consistent column profiles.
use crate::{
    Column, DataType, Database, LOCK_ERR, QueryResult, Row, Statement, Value, engine::Table,
};
use rayon::prelude::*;
use std::collections::HashSet;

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
        if self
            .inner
            .read()
            .map_err(|_| LOCK_ERR)?
            .state
            .tables
            .contains_key(&name)
        {
            return Err(format!("Table '{name}' already exists."));
        }
        let (columns, rows) = infer_csv(csv)?;
        let width = columns.len();
        let height = rows.len();
        let mut batch = vec![Statement::CreateTable {
            table: name.clone(),
            columns,
            if_not_exists: false,
        }];
        if height > 0 {
            batch.push(Statement::Insert {
                table: name.clone(),
                columns: Vec::new(),
                rows,
            });
        }
        // CREATE also checks for competing creators under the transaction lock.
        self.execute_parsed(&batch)?;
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

    /// Profile every column in schema order under one read lock. No row copies.
    pub fn profile(&self, table: &str) -> Result<QueryResult, String> {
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
        Ok(QueryResult {
            columns: [
                "column", "type", "count", "nulls", "min", "max", "avg", "distinct",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            rows,
            plan: if parallel {
                "Parallel Column Profile"
            } else {
                "Column Profile"
            }
            .into(),
            affected: 0,
        })
    }
}

fn profile_column(table: &Table, i: usize) -> Row {
    let c = &table.columns[i];
    let unique = c.primary || table.indexes.values().any(|idx| idx.unique && idx.col == i);
    let mut distinct = HashSet::new();
    let mut min: Option<&Value> = None;
    let mut max: Option<&Value> = None;
    let mut count = 0i64;
    let mut sum = 0i128;
    let mut mean = 0.0;
    for row in table.rows.values() {
        let v = &row[i];
        if *v == Value::Null {
            continue;
        }
        count += 1;
        if !unique {
            distinct.insert(v);
        }
        min = Some(min.map_or(v, |m| m.min(v)));
        max = Some(max.map_or(v, |m| m.max(v)));
        match v {
            Value::Int(n) => sum += i128::from(*n),
            Value::Real(x) => {
                // Avoid overflow for large same-sign totals and opposite-sign deltas.
                let delta = x.0 - mean;
                let n = count as f64;
                mean += if delta.is_finite() {
                    delta / n
                } else {
                    x.0 / n - mean / n
                };
            }
            _ => {}
        }
    }
    let avg = match c.ty {
        DataType::Int if count > 0 => Value::Real((sum as f64 / count as f64).into()),
        DataType::Real if count > 0 => Value::Real(mean.into()),
        _ => Value::Null,
    };
    vec![
        Value::Text(c.name.clone()),
        Value::Text(c.ty.to_string()),
        Value::Int(count),
        Value::Int(table.rows.len() as i64 - count),
        min.cloned().unwrap_or(Value::Null),
        max.cloned().unwrap_or(Value::Null),
        avg,
        Value::Int(if unique { count } else { distinct.len() as i64 }),
    ]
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

fn infer_csv(input: &str) -> Result<(Vec<Column>, Vec<Row>), String> {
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
    let mut data = records.clone();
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
    let mut rows = Vec::with_capacity(records.number - 1);
    while data.read(&mut cells)? {
        rows.push(
            cells
                .iter()
                .zip(&columns)
                .map(|(cell, col)| cell.decode(col.ty))
                .collect::<Result<Row, _>>()?,
        );
    }
    Ok((columns, rows))
}

#[cfg(test)]
mod tests {
    use crate::{DataType, Database, Value::*};
    use std::fmt::Write;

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
