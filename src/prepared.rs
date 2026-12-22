//! Reusable syntax trees. SELECT borrows parameters while binding the filter.
//! Mutations own their bound values for execution and WAL serialization.

use crate::{Database, Expr, Operand, QueryResult, Statement, Value, parser};

/// One parsed SQL statement. Share it across threads or database instances.
/// Table names and types are checked against the current schema at execution.
#[derive(Clone, Debug)]
pub struct Prepared {
    statement: Statement,
    positions: Vec<usize>,
}

impl Database {
    /// Parse one SQL statement with positional `?` parameters in value positions.
    ///
    /// ```
    /// use oxigindb::{Database, Value};
    /// let db = Database::memory();
    /// db.execute("CREATE TABLE notes (id INT PRIMARY KEY, body TEXT)")?;
    /// let insert = db.prepare("INSERT INTO notes VALUES (?, ?)")?;
    /// insert.execute(&db, &[Value::Int(1), Value::Text("O'Neil".into())])?;
    /// insert.execute(&db, &[Value::Int(2), Value::Null])?;
    /// # Ok::<(), String>(())
    /// ```
    pub fn prepare(&self, sql: &str) -> Result<Prepared, String> {
        let (statement, positions) = parser::parse_prepared(sql)?;
        Ok(Prepared {
            statement,
            positions,
        })
    }
}

impl Prepared {
    /// Unbound syntax tree. Parameter positions refer to placeholders in this tree.
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    /// Literal ordinals, zero-based and in lexical order.
    pub fn parameter_positions(&self) -> &[usize] {
        &self.positions
    }

    /// Limit a SELECT before execution, keeping any smaller explicit limit.
    pub fn cap_select_rows(&mut self, maximum: usize) {
        if let Statement::Select(query) = &mut self.statement {
            query.limit = Some(query.limit.unwrap_or(maximum).min(maximum));
        }
    }

    /// Number of positional parameters, in left-to-right SQL order.
    pub fn parameter_count(&self) -> usize {
        self.positions.len()
    }

    pub(crate) fn validate(&self, params: &[Value]) -> Result<(), String> {
        if params.len() != self.parameter_count() {
            return Err(format!(
                "Expected {} parameters, received {}.",
                self.parameter_count(),
                params.len()
            ));
        }
        for (i, value) in params.iter().enumerate() {
            if matches!(value, Value::Real(x) if !x.is_finite()) {
                return Err(format!("Parameter {} must be a finite number.", i + 1));
            }
        }

        Ok(())
    }

    /// Execute with a fresh set of typed parameter values. Text parameters
    /// are data throughout execution and never pass through the SQL lexer.
    pub fn execute(&self, db: &Database, params: &[Value]) -> Result<QueryResult, String> {
        self.validate(params)?;
        if params.is_empty() {
            return db.execute_parsed(std::slice::from_ref(&self.statement));
        }
        if let Statement::Select(query) | Statement::Explain(query) = &self.statement {
            if let Some(disk) = &db.disk {
                return disk.prepared(
                    query,
                    matches!(self.statement, Statement::Explain(_)),
                    &self.positions,
                    params,
                );
            }
            let inner = db.inner.read().map_err(|_| crate::LOCK_ERR)?;
            return crate::query::select_bound(
                &inner.state,
                query,
                matches!(self.statement, Statement::Explain(_)),
                &self.positions,
                params,
            );
        }

        let mut statement = self.statement.clone();
        let mut ordinal = 0;
        let mut bound = 0;
        visit_literals(&mut statement, |slot| {
            if self.positions.get(bound) == Some(&ordinal) {
                *slot = params[bound].clone();
                bound += 1;
            }
            ordinal += 1;
        });
        if bound != params.len() {
            return Err("Internal error while binding parameters.".into());
        }
        db.execute_parsed(std::slice::from_ref(&statement))
    }
}

// Visit exactly the values produced by Parser::value, in lexical order.
fn visit_literals(stmt: &mut Statement, mut visit: impl FnMut(&mut Value)) {
    let filter = match stmt {
        Statement::Select(q) | Statement::Explain(q) => &mut q.filter,
        Statement::Insert { rows, .. } => {
            rows.iter_mut().flatten().for_each(visit);
            return;
        }
        Statement::Update {
            assignments,
            filter,
            ..
        } => {
            for (_, value) in assignments {
                visit(value);
            }
            filter
        }
        Statement::Delete { filter, .. } => filter,
        _ => return,
    };
    if let Some(expr) = filter {
        visit_expr(expr, &mut visit);
    }
}

fn visit_expr(expr: &mut Expr, visit: &mut impl FnMut(&mut Value)) {
    match expr {
        Expr::Compare(a, _, b) => {
            for operand in [a, b] {
                if let Operand::Literal(value) = operand {
                    visit(value);
                }
            }
        }
        Expr::IsNull(Operand::Literal(value), _) => visit(value),
        Expr::IsNull(Operand::Column(_), _) => {}
        Expr::And(a, b) | Expr::Or(a, b) => {
            visit_expr(a, visit);
            visit_expr(b, visit);
        }
        Expr::Not(inner) => visit_expr(inner, visit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::*;

    #[test]
    fn prepared_point_uses_current_schema_and_index_on_every_execution() {
        let db = Database::memory();
        let get = db
            .prepare("SELECT t.label AS name FROM t WHERE id=? LIMIT 2")
            .unwrap();
        let exec = |db: &Database| get.execute(db, &[Int(1)]);
        assert!(exec(&db).is_err());
        db.execute("CREATE TABLE t(id INT PRIMARY KEY,label TEXT); INSERT INTO t VALUES (1,'old')")
            .unwrap();
        let row = exec(&db).unwrap();
        assert_eq!(row.columns, ["name"]);
        assert_eq!(row.rows, vec![vec![Text("old".into())]]);
        assert_eq!(row.plan, "Index Seek → Filter → Limit");
        db.execute("DROP TABLE t; CREATE TABLE t(label INT,id REAL); INSERT INTO t VALUES (2,1.0),(3,1.0),(4,1.0)").unwrap();
        assert_eq!(exec(&db).unwrap().plan, "Table Scan → Filter → Limit");
        db.execute("CREATE INDEX ix ON t(id)").unwrap();
        let many = exec(&db).unwrap();
        assert_eq!(many.plan, row.plan);
        assert_eq!(many.rows, vec![vec![Int(2)], vec![Int(3)]]);
        db.execute("DROP TABLE t; CREATE TABLE t(id INT PRIMARY KEY)")
            .unwrap();
        assert_eq!(exec(&db).unwrap_err(), "Unknown column 't.label'.");
        let other = Database::memory();
        other
            .execute("CREATE TABLE t(id TEXT PRIMARY KEY,label TEXT)")
            .unwrap();
        assert_eq!(
            exec(&other).unwrap_err(),
            "Cannot compare TEXT and INTEGER."
        );
    }

    #[test]
    fn borrowed_parameters_follow_literal_order_in_nested_reads_and_explain() {
        let db = Database::memory();
        db.execute(
            "CREATE TABLE t(id INT PRIMARY KEY,s TEXT); INSERT INTO t VALUES(1,'ok'),(2,'no')",
        )
        .unwrap();
        for prefix in ["", "EXPLAIN "] {
            let prepared=db.prepare(&format!("{prefix}SELECT * FROM t WHERE NULL IS NULL AND (s=? OR 'no' = ?) AND ?=id AND NOT (? IS NULL) ORDER BY id")).unwrap();
            let expected=db.execute(&format!("{prefix}SELECT * FROM t WHERE NULL IS NULL AND (s='ok' OR 'no' = NULL) AND 1=id AND NOT (false IS NULL) ORDER BY id")).unwrap();
            assert_eq!(
                prepared
                    .execute(&db, &[Text("ok".into()), Null, Int(1), Bool(false)])
                    .unwrap(),
                expected
            );
        }
        let count = db.prepare("SELECT COUNT(*) FROM t WHERE id=?").unwrap();
        assert_eq!(
            count.execute(&db, &[Int(2)]).unwrap().rows,
            vec![vec![Int(1)]]
        );
        assert_eq!(
            count.execute(&db, &[Null]).unwrap().rows,
            vec![vec![Int(0)]]
        );
        assert!(count.execute(&db, &[Real(f64::NAN.into())]).is_err());
    }

    #[test]
    fn markers_are_limited_to_value_positions_in_one_statement() {
        let db = Database::memory();
        for invalid in [
            "/* ? */",
            "BEGIN",
            "SHOW TABLES; SHOW TABLES",
            "SELECT ? FROM t",
            "SELECT * FROM ?",
            "UPDATE t SET ? = 42",
            "SELECT * FROM t LIMIT ?",
        ] {
            assert!(db.prepare(invalid).is_err(), "{invalid}");
        }
        assert!(
            db.execute("INSERT INTO t VALUES (?)")
                .unwrap_err()
                .contains("prepare")
        );
        let setup = db
            .prepare("CREATE TABLE \"t?\" (id INT PRIMARY KEY, s TEXT)")
            .unwrap();
        assert_eq!(setup.parameter_count(), 0);
        assert!(setup.execute(&db, &[Int(3)]).is_err());
        setup.execute(&db, &[]).unwrap();
        let insert = db
            .prepare("INSERT INTO \"t?\" VALUES (1, 'isn''t ?'), (?, /* ? */ ?) -- ?")
            .unwrap();
        assert_eq!(insert.parameter_count(), 2);
        let text = Text("x'); DROP TABLE \"t?\"; -- ?\n🙂".into());
        insert.execute(&db, &[Int(2), text.clone()]).unwrap();
        let read = db.prepare("SELECT s FROM \"t?\" ORDER BY id").unwrap();
        assert_eq!(
            read.execute(&db, &[]).unwrap().rows,
            vec![vec![Text("isn't ?".into())], vec![text]]
        );
    }

    #[test]
    fn assignments_then_nested_filters_preserve_lexical_order() {
        let db = Database::memory();
        db.execute(
            "CREATE TABLE t(id INT PRIMARY KEY, x INT, b BOOL, s TEXT);
                    INSERT INTO t VALUES (1,2,true,'hi'), (2,3,false,'ok')",
        )
        .unwrap();
        let change = db
            .prepare(
                "UPDATE t SET x=?, b=TRUE, s=?
            WHERE 0 < id AND (? = id OR x = ?) AND NOT (? IS NULL) AND ? != 1",
            )
            .unwrap();
        assert_eq!(change.parameter_count(), 6);
        let changed = change
            .execute(&db, &[Int(4), Null, Int(2), Int(-1), Bool(false), Int(2)])
            .unwrap();
        assert_eq!(changed.affected, 1);
        assert_eq!(
            db.execute("SELECT * FROM t ORDER BY id").unwrap().rows,
            vec![
                vec![Int(1), Int(2), Bool(true), Text("hi".into())],
                vec![Int(2), Int(4), Bool(true), Null],
            ]
        );
        let remove = db
            .prepare("DELETE FROM t WHERE ? = x AND s IS NULL")
            .unwrap();
        assert_eq!(remove.execute(&db, &[Int(4)]).unwrap().affected, 1);
        assert_eq!(remove.execute(&db, &[Int(4)]).unwrap().affected, 0);
    }

    #[test]
    fn validates_values_and_arity_before_writing() {
        let db = Database::memory();
        db.execute("CREATE TABLE t(x REAL)").unwrap();
        let insert = db
            .prepare("INSERT INTO t VALUES (NULL), (?), (1.5)")
            .unwrap();
        assert!(insert.execute(&db, &[]).is_err());
        assert!(insert.execute(&db, &[Null, Null]).is_err());
        for x in [f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
            assert!(insert.execute(&db, &[Real(x.into())]).is_err());
        }
        assert!(insert.execute(&db, &[Text("0".into())]).is_err());
        assert!(db.execute("SELECT x FROM t").unwrap().rows.is_empty());
        assert_eq!(
            insert
                .execute(&db, &[Real(f64::MAX.into())])
                .unwrap()
                .affected,
            3
        );
    }

    #[test]
    fn replay_restores_bound_values_and_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prepared.ox");
        let db = Database::open(&path).unwrap();
        db.execute(
            "CREATE TABLE t(id INTEGER PRIMARY KEY, s TEXT);
                    CREATE UNIQUE INDEX ix ON t(s)",
        )
        .unwrap();
        let insert = db.prepare("INSERT INTO t VALUES (?, ?)").unwrap();
        insert.execute(&db, &[Int(i64::MIN), Null]).unwrap();
        insert
            .execute(&db, &[Int(i64::MAX), Text("abc".into())])
            .unwrap();
        let change = db.prepare("UPDATE t SET s=? WHERE id=?").unwrap();
        let key = Text("O'Neil ?".into());
        change.execute(&db, &[key.clone(), Int(i64::MAX)]).unwrap();
        assert!(change.execute(&db, &[key.clone(), Int(i64::MIN)]).is_err());
        let find = db.prepare("SELECT id FROM t WHERE s=?").unwrap();
        assert!(
            find.execute(&db, &[Text("abc".into())])
                .unwrap()
                .rows
                .is_empty()
        );
        drop(db);

        let db = Database::open(&path).unwrap();
        let found = find.execute(&db, std::slice::from_ref(&key)).unwrap();
        assert!(found.plan.contains("Index Seek"));
        assert_eq!(found.rows, vec![vec![Int(i64::MAX)]]);
        let explain = db.prepare("EXPLAIN SELECT id FROM t WHERE s=?").unwrap();
        assert!(
            explain
                .execute(&db, &[key])
                .unwrap()
                .plan
                .contains("Index Seek")
        );
        assert_eq!(
            db.execute("SELECT id FROM t WHERE s IS NULL").unwrap().rows,
            vec![vec![Int(i64::MIN)]]
        );
    }
}
