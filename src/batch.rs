use crate::{Database, LOCK_ERR, QueryResult, Statement, is_read, parser, query};

/// A validated parse of a SQL script. Execution still resolves the current schema.
/// The private statements prevent callers from bypassing the SQL parser.
pub struct SqlBatch(Vec<Statement>);

impl SqlBatch {
    pub fn parse(sql: &str) -> Result<Self, String> {
        let statements = parser::parse(sql)?;
        if statements.is_empty() {
            return Err("Enter a SQL statement.".into());
        }
        Ok(Self(statements))
    }

    /// Inspect validated statements, for example to prompt before destructive changes.
    pub fn statements(&self) -> &[Statement] {
        &self.0
    }

    /// Apply a result row ceiling before execution, keeping smaller explicit limits.
    pub fn cap_select_rows(&mut self, maximum: usize) {
        for statement in &mut self.0 {
            if let Statement::Select(query) = statement {
                query.limit = Some(query.limit.unwrap_or(maximum).min(maximum));
            }
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.0.iter().all(is_read)
    }

    pub fn execute(&self, db: &Database) -> Result<QueryResult, String> {
        db.execute_parsed(&self.0)
    }

    /// Show the plan for one SELECT without evaluating the query.
    pub fn explain(&self, db: &Database) -> Result<QueryResult, String> {
        let [Statement::Select(select)] = self.0.as_slice() else {
            return Err("Select a single SELECT query to see its plan.".into());
        };
        if db.is_paged() {
            return db.execute_parsed(&[Statement::Explain(select.clone())]);
        }
        let inner = db.inner.read().map_err(|_| LOCK_ERR)?;
        query::select(&inner.state, select, true)
    }

    /// Validate changes under a write lock, then discard them without writing a log frame.
    pub fn preview(&self, db: &Database) -> Result<QueryResult, String> {
        if self.0.iter().any(|stmt| {
            matches!(
                stmt,
                Statement::Begin | Statement::Commit | Statement::Rollback
            )
        }) {
            return Err("Remove transaction control from the preview.".into());
        }
        if let Some(disk) = &db.disk {
            return disk.run(&self.0, true);
        }
        let mut inner = db.inner.write().map_err(|_| LOCK_ERR)?;
        Database::execute_locked(&mut inner, &self.0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_never_commits_or_appends_and_explain_rechecks_schema() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::create(dir.path().join("batch.oxdb")).unwrap();
        let size = db.schema().unwrap().bytes;
        let batch = SqlBatch::parse(
            "CREATE TABLE t(id INT PRIMARY KEY);INSERT INTO t VALUES (1); -- comment",
        )
        .unwrap();
        assert!(!batch.is_read_only());
        assert!(batch.explain(&db).is_err());
        batch.preview(&db).unwrap();
        assert_eq!(db.schema().unwrap().bytes, size);
        let select = SqlBatch::parse("SELECT * FROM t; -- tail").unwrap();
        assert!(select.is_read_only());
        assert!(select.explain(&db).is_err());
        batch.execute(&db).unwrap();
        assert_eq!(select.execute(&db).unwrap().rows.len(), 1);
        assert!(select.explain(&db).is_ok());
        let rollback = SqlBatch::parse("BEGIN; DELETE FROM t; COMMIT;").unwrap();
        assert!(rollback.preview(&db).is_err());
        let fail = SqlBatch::parse("DELETE FROM t; INSERT INTO missing VALUES(1);").unwrap();
        assert!(fail.preview(&db).is_err());
        assert_eq!(select.execute(&db).unwrap().rows.len(), 1);
        db.execute("DROP TABLE t;").unwrap();
        assert!(select.explain(&db).is_err());
    }
}
