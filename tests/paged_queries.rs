//! Public SQL contract across engines. Compare row order too, including ties
//! at pagination boundaries. Execution plans and file sizes are engine-specific.
use oxigindb::{Database, Prepared, QueryResult, SqlBatch, Value, Value::*};

struct Pair {
    memory: Database,
    paged: Database,
    dir: tempfile::TempDir,
}

fn compare(label: &str, memory: QueryResult, paged: QueryResult) -> QueryResult {
    assert_eq!(paged.columns, memory.columns, "columns: {label}");
    assert_eq!(paged.affected, memory.affected, "affected: {label}");
    assert_eq!(paged.rows.len(), memory.rows.len(), "row count: {label}");
    for (i, (actual, expected)) in paged.rows.iter().zip(&memory.rows).enumerate() {
        assert_eq!(actual, expected, "row {i}: {label}");
    }
    paged
}

impl Pair {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paged = Database::create_paged(dir.path().join("test.oxdb"), 1024 * 1024).unwrap();
        Self {
            memory: Database::memory(),
            paged,
            dir,
        }
    }

    fn reopen(&mut self) {
        self.paged = Database::memory(); // close the only disk handle first
        self.paged = Database::open_existing(self.dir.path().join("test.oxdb")).unwrap();
        assert!(self.paged.is_paged());
        assert_eq!(self.paged.cache_bytes(), Some(1024 * 1024));
        self.same("SHOW TABLES");
    }

    fn same(&self, sql: &str) -> QueryResult {
        let expected = self
            .memory
            .execute(sql)
            .unwrap_or_else(|e| panic!("Memory: {e}\n{sql}"));
        let actual = self
            .paged
            .execute(sql)
            .unwrap_or_else(|e| panic!("Paged: {e}\n{sql}"));
        compare(sql, expected, actual)
    }

    fn reject(&self, sql: &str) {
        for (engine, db) in [("Memory", &self.memory), ("Paged", &self.paged)] {
            assert!(db.execute(sql).is_err(), "{engine} accepted {sql}");
        }
    }

    // One prepared syntax tree must work across both engines and schema changes.
    fn prepared(&self, stmt: &Prepared, args: &[Value]) -> QueryResult {
        let expected = stmt.execute(&self.memory, args).unwrap();
        let actual = stmt.execute(&self.paged, args).unwrap();
        compare(&format!("{stmt:?} {args:?}"), expected, actual)
    }

    fn explain(&self, sql: &str) -> String {
        let batch = SqlBatch::parse(sql).unwrap();
        let expected = batch.explain(&self.memory).unwrap();
        let plan = batch.explain(&self.paged).unwrap();
        assert_eq!(plan, self.paged.execute(&format!("EXPLAIN {sql}")).unwrap());
        assert_eq!(plan.columns, expected.columns);
        assert!(!plan.rows.is_empty(), "{sql}");
        for (i, row) in plan.rows.iter().enumerate() {
            assert!(
                matches!(row.as_slice(), [Int(step), Text(op), Text(_)]
                if *step == i as i64 + 1 && !op.is_empty() && plan.plan.contains(op)),
                "{sql}: {row:?}"
            );
        }
        plan.plan
    }
}

fn indexed() -> Pair {
    let pair = Pair::new();
    pair.same(
        "CREATE TABLE t(id INT PRIMARY KEY, n INT, x REAL, label TEXT, active BOOL);
         INSERT INTO t VALUES
            (8, NULL, NULL, NULL, NULL), (2, 0, -0.0, 'a', TRUE),
            (7, -3, -1.5, 'ä', FALSE), (9, -3, 0.0, 'ab', TRUE),
            (1, 0, 1.5, 'a', NULL), (6, 2, 2, 'Ω', FALSE),
            (5, NULL, -1.5, '', TRUE), (4, 2, 2, '🍐', TRUE),
            (3, 2, 2.5, NULL, FALSE), (-1, 1, NULL, '東京', NULL),
            (10, 9007199254740993, 9007199254740992.0, 'a', TRUE),
            (11, -9007199254740993, -9007199254740992.0, 'A', FALSE);
         CREATE INDEX by_n ON t(n);
         CREATE INDEX by_x ON t(x);
         CREATE INDEX by_label ON t(label);
         CREATE INDEX by_active ON t(active)",
    );
    pair
}

#[test]
fn descending_ranges_preserve_duplicate_order_and_nulls_across_pages() {
    let mut p = indexed();
    p.reopen();
    for (col, lo, hi) in [
        ("id", "-1", "9"),
        ("n", "-3", "2"),
        ("x", "-1.5", "2"),
        ("label", "'a'", "'東京'"),
        ("active", "FALSE", "TRUE"),
    ] {
        for condition in [
            format!("{lo} <= {col} AND {col} < {hi}"),
            format!("{col} > {lo} AND {hi} >= {col}"),
            format!("{col} >= {hi} AND {col} < {hi}"),
            format!("{col} = {hi}"),
            format!("{col} IS NULL"),
            format!("{col} IS NOT NULL"),
            format!("{col} IS NULL OR {col} >= {lo}"),
        ] {
            // The sort key need not be projected. Equal keys retain insertion order.
            for page in [
                "ASC",
                "DESC",
                "DESC LIMIT 2 OFFSET 1",
                "ASC LIMIT 0",
                "DESC OFFSET 99",
            ] {
                p.same(&format!(
                    "SELECT id FROM t WHERE {condition} ORDER BY {col} {page}"
                ));
            }
            p.same(&format!(
                "SELECT COUNT(*),COUNT({col}),MIN({col}),MAX({col}) FROM t WHERE {condition}"
            ));
        }
    }
    for sql in [
        "SELECT id FROM t ORDER BY label DESC LIMIT 5 OFFSET 4",
        "SELECT id FROM t WHERE n IS NOT NULL ORDER BY active DESC,x,label LIMIT 3 OFFSET 4",
        "SELECT label AS name,id FROM t WHERE label LIKE '_%' ORDER BY name,2 DESC LIMIT 4",
        "SELECT id FROM t WHERE 0.0=x ORDER BY n DESC",
        "SELECT id FROM t WHERE n > -1.25 AND n <= 1.75 ORDER BY n",
        "SELECT id FROM t WHERE n = 9007199254740992.0",
        "SELECT id FROM t WHERE n > 9007199254740992.0 ORDER BY n DESC",
        "SELECT id FROM t WHERE x < 9007199254740993 ORDER BY x DESC",
        "SELECT id FROM t WHERE -9007199254740993 < x ORDER BY x LIMIT 3",
        "SELECT id FROM t WHERE n < 9223372036854775808.0 ORDER BY n",
        "SELECT id FROM t WHERE n = x OR NOT (active = FALSE) ORDER BY 1",
    ] {
        p.same(sql);
    }
}

#[test]
fn joins_preserve_multiplicity_and_filter_after_null_extension() {
    let mut p = indexed();
    p.same(
        "CREATE TABLE rhs(k REAL, tag TEXT);
            INSERT INTO rhs VALUES (2,'two'), (2,'二'), (0,'zero'), (NULL,'nil'),
                (-3,NULL), (9007199254740992.0,'large'), (1.5,'fraction')",
    );
    for indexed in [false, true] {
        if indexed {
            p.same("CREATE INDEX lookup_k ON rhs(k)");
            p.reopen();
        }
        for sql in [
            "SELECT a.id,b.tag FROM t a JOIN rhs b ON b.k=a.n ORDER BY a.id,b.tag",
            "SELECT a.id,b.tag FROM t a LEFT JOIN rhs b ON a.n=b.k ORDER BY a.n DESC LIMIT 4 OFFSET 2",
            "SELECT a.id FROM t a LEFT JOIN rhs b ON b.k=a.n WHERE b.k IS NULL ORDER BY a.id",
            "SELECT a.id FROM t a LEFT JOIN rhs b ON b.k=a.n WHERE b.tag IS NULL ORDER BY b.k,a.id",
            "SELECT a.id FROM t a LEFT JOIN rhs b ON a.n=b.k WHERE b.tag='二' OR b.k IS NULL ORDER BY a.id",
            "SELECT b.tag,a.id FROM rhs b LEFT JOIN t a ON a.n=b.k ORDER BY b.k DESC,a.id",
            "SELECT a.id,COUNT(*),COUNT(b.k),MIN(b.tag) FROM t a LEFT JOIN rhs b ON a.n=b.k
                GROUP BY a.id ORDER BY COUNT(b.k) DESC,a.id LIMIT 7 OFFSET 1",
            "SELECT a.*,b.* FROM t a JOIN rhs b ON a.n=b.k WHERE a.n=2 LIMIT 3 OFFSET 1",
        ] {
            p.same(sql);
        }
        let plan = p.explain("SELECT a.id,b.tag FROM t a LEFT JOIN rhs b ON a.n=b.k");
        assert_eq!(plan.contains("Index Join"), indexed, "{plan}");
    }
    p.same("SELECT a.id,b.id FROM t a JOIN t b ON a.label=b.label ORDER BY a.id,b.id");
}

#[test]
fn grouped_and_scalar_results_include_hidden_aggregate_sort_keys() {
    let p = indexed();
    for sql in [
        "SELECT active,COUNT(*),COUNT(n),SUM(n),AVG(n),MIN(label),MAX(label) FROM t GROUP BY active",
        "SELECT label FROM t GROUP BY label ORDER BY COUNT(*) DESC,label DESC LIMIT 4 OFFSET 2",
        "SELECT n,active,SUM(id) AS amount FROM t GROUP BY n,active ORDER BY amount DESC,2,1 LIMIT 8",
        "SELECT n FROM t GROUP BY n ORDER BY SUM(id) DESC,n",
        "SELECT label,COUNT(*) FROM t WHERE id<0 GROUP BY label LIMIT 0",
        "SELECT n,COUNT(*) FROM t WHERE id=1234 GROUP BY n",
        "SELECT COUNT(*),COUNT(n),SUM(n),AVG(n),MIN(n),MAX(n) FROM t WHERE n IS NULL",
        "SELECT COUNT(*),COUNT(*),COUNT(label) FROM t WHERE id=1234",
        "SELECT COUNT(*) AS c,COUNT(*) FROM t ORDER BY c OFFSET 1",
        "SELECT COUNT(*) FROM t LIMIT 0",
        "SELECT SUM(id),AVG(id),COUNT(id) FROM t ORDER BY COUNT(*)",
    ] {
        p.same(sql);
    }
    for sql in [
        "SELECT n,COUNT(*) FROM t",
        "SELECT SUM(label) FROM t",
        "SELECT id FROM t ORDER BY 2",
        "EXPLAIN SELECT unknown_column FROM t LIMIT 0",
        "SELECT a.id FROM t a JOIN t b ON a.n=a.id",
        "SELECT id FROM t a JOIN t b ON a.n=b.n",
    ] {
        p.reject(sql);
    }
}

#[test]
fn prepared_text_keys_rebind_after_restart_and_schema_replacement() {
    let mut p = Pair::new();
    let select = p.memory.prepare("SELECT n FROM notes WHERE k=?").unwrap();
    let insert = p
        .memory
        .prepare("INSERT INTO notes(k,n) VALUES (?,?)")
        .unwrap();
    p.same("CREATE TABLE notes(k TEXT PRIMARY KEY, n INT)");
    let keys = [
        "", "a", "a\0", "a\0\0", "a\0b", "ab", "é", "e\u{301}", "猫", "🦀", "O'Neil?",
    ];
    for (i, key) in keys.iter().enumerate() {
        p.prepared(&insert, &[Text((*key).into()), Int(i as i64)]);
    }
    let range = p
        .paged
        .prepare("SELECT n FROM notes WHERE ? <= k AND k < ? ORDER BY k DESC LIMIT 4 OFFSET 1")
        .unwrap();
    let args = [Text("a".into()), Text("b".into())];
    p.prepared(&range, &args);
    p.reopen();
    for (i, key) in keys.iter().enumerate() {
        let row = p.prepared(&select, &[Text((*key).into())]);
        assert_eq!(row.rows, vec![vec![Int(i as i64)]]);
    }
    p.prepared(&select, &[Null]);
    p.prepared(&range, &args);
    let update = p
        .paged
        .prepare("UPDATE notes SET k=?, n=? WHERE k=?")
        .unwrap();
    p.prepared(&update, &[Text("a\0x".into()), Null, Text("a\0".into())]);
    let delete = p.memory.prepare("DELETE FROM notes WHERE k=?").unwrap();
    p.prepared(&delete, &[Text("a\0b".into())]);
    p.same("SELECT * FROM notes ORDER BY k DESC");
    p.same("DROP TABLE notes; CREATE TABLE notes(n TEXT,k INT PRIMARY KEY); INSERT INTO notes VALUES ('new',1)");
    p.reopen();
    assert_eq!(
        p.prepared(&select, &[Real(1.0.into())]).rows,
        vec![vec![Text("new".into())]]
    );
    for db in [&p.memory, &p.paged] {
        assert!(select.execute(db, &[]).is_err());
        assert!(select.execute(db, &[Text("a".into())]).is_err());
    }
}

#[test]
fn mixed_numeric_keys_require_exact_matches_for_reads_and_writes() {
    let mut p = Pair::new();
    p.same(
        "CREATE TABLE numbers(k REAL PRIMARY KEY, n INT);
            CREATE UNIQUE INDEX uq ON numbers(n);
            INSERT INTO numbers VALUES (0,0),(-1.25,NULL),(2.5,NULL),
            (9007199254740992.0,9007199254740993),(-9223372036854775808,-9223372036854775808)",
    );
    let get = p
        .memory
        .prepare("SELECT k,n FROM numbers WHERE k=? OR n=? ORDER BY k")
        .unwrap();
    for key in [
        Int(0),
        Real((-0.0).into()),
        Null,
        Int(i64::MIN),
        Int(i64::MAX),
        Int(9007199254740993),
        Real(9007199254740992.0.into()),
    ] {
        p.prepared(&get, &[key.clone(), key]);
    }
    for sql in [
        "INSERT INTO numbers VALUES (-0.0,4)",
        "INSERT INTO numbers VALUES (4,8),(9007199254740993,9)",
        "UPDATE numbers SET k=9223372036854775807 WHERE n=0",
        "UPDATE numbers SET n=0 WHERE n IS NULL",
    ] {
        p.reject(sql);
    }
    for sql in [
        "UPDATE numbers SET n=7 WHERE k=9007199254740993",
        "DELETE FROM numbers WHERE n=9007199254740992.0",
        "UPDATE numbers SET k=1.5 WHERE n=0.0",
        "UPDATE numbers SET n=5 WHERE n=-9223372036854775808.0",
        "DELETE FROM numbers WHERE k=9007199254740992",
        "DELETE FROM numbers WHERE n IS NULL",
    ] {
        p.same(sql);
        p.same("SELECT * FROM numbers ORDER BY k");
    }
    p.reopen();
    p.same("SELECT * FROM numbers ORDER BY n DESC");
}

#[test]
fn chunks_and_sparse_row_ids_survive_index_rebuilds_and_rollback() {
    let mut p = Pair::new();
    // More than two mutation chunks, including a duplicate run crossing a chunk boundary.
    let rows = (0..615)
        .map(|id| format!("({id},{},{})", id % 2, id - 300))
        .collect::<Vec<_>>()
        .join(",");
    p.same(&format!(
        "CREATE TABLE bulk(id INT PRIMARY KEY, tag INT, amount INT);
                     INSERT INTO bulk VALUES {rows}"
    ));
    let page = "SELECT id,amount FROM bulk WHERE tag>=0 ORDER BY tag DESC LIMIT 13 OFFSET 302";
    p.same(page);
    p.same("CREATE INDEX by_tag ON bulk(tag)");
    assert!(p.explain(page).contains("Index"));
    p.same(page);
    p.same("CREATE INDEX IF NOT EXISTS by_tag ON bulk(amount)");
    p.same("CREATE TABLE IF NOT EXISTS bulk(other TEXT)");
    p.reject("CREATE UNIQUE INDEX bad ON bulk(tag)");
    p.reject("UPDATE bulk SET amount=0; CREATE UNIQUE INDEX broken ON bulk(amount)");
    p.same("BEGIN; UPDATE bulk SET tag=9; DROP INDEX by_tag; DELETE FROM bulk; ROLLBACK");
    p.same(page);
    p.same("UPDATE bulk SET tag=2,amount=NULL WHERE id>=48 AND id<577");
    p.same("DELETE FROM bulk WHERE id>120 AND id<=430");
    p.same("INSERT INTO bulk VALUES (323,2,40),(1200,NULL,-8)");
    p.same("SELECT id,amount FROM bulk ORDER BY tag DESC");
    p.same("SELECT COUNT(*),COUNT(tag),COUNT(amount),SUM(id),SUM(amount),AVG(amount) FROM bulk");
    p.same("DROP INDEX by_tag; DROP INDEX IF EXISTS by_tag");
    assert!(!p.explain(page).contains("Index"));
    p.same(page);
    p.same("CREATE INDEX by_tag ON bulk(tag)");
    p.reopen();
    assert!(p.explain(page).contains("Index"));
    p.same(page);
    p.same("SELECT * FROM bulk ORDER BY amount DESC,id");
    p.same("SELECT tag,COUNT(*),COUNT(amount),SUM(amount),AVG(amount) FROM bulk GROUP BY tag ORDER BY tag");
}

#[test]
fn failed_batches_and_preview_leave_schema_rows_and_postings_intact() {
    let mut p = Pair::new();
    p.same(
        "CREATE TABLE accounts(id INT PRIMARY KEY, code TEXT, balance INT);
            CREATE UNIQUE INDEX by_code ON accounts(code);
            INSERT INTO accounts VALUES (1,'one',5),(2,NULL,8),(3,'three',NULL),(4,NULL,-2)",
    );
    const TOTALS: &str =
        "SELECT COUNT(*),COUNT(code),COUNT(balance),SUM(balance),AVG(balance) FROM accounts";
    let before = p.same(TOTALS);
    let preview = SqlBatch::parse(
        "UPDATE accounts SET balance=NULL; DROP INDEX by_code; DELETE FROM accounts",
    )
    .unwrap();
    compare(
        "preview",
        preview.preview(&p.memory).unwrap(),
        preview.preview(&p.paged).unwrap(),
    );
    assert_eq!(p.same(TOTALS).rows, before.rows);
    for failure in [
        "INSERT INTO accounts VALUES (5,'five',4),(6,'one',8)",
        "BEGIN; UPDATE accounts SET balance=17; DELETE FROM accounts WHERE id=2;
         INSERT INTO accounts VALUES (1,'duplicate',1); COMMIT",
        "UPDATE accounts SET code='same',balance=0 WHERE code IS NULL",
        "DROP INDEX by_code; CREATE INDEX temp_key ON accounts(balance); SELECT missing FROM accounts",
        "DROP TABLE accounts; CREATE TABLE accounts(name TEXT); INSERT INTO accounts VALUES (1)",
        "DELETE FROM accounts; INSERT INTO accounts(id) VALUES (NULL)",
    ] {
        p.reject(failure);
        p.same("SHOW TABLES");
        p.same("DESCRIBE accounts");
        p.same("SELECT * FROM accounts ORDER BY code DESC");
        assert_eq!(p.same(TOTALS).rows, before.rows);
    }
    p.reopen();
    assert!(
        p.explain("SELECT balance FROM accounts WHERE code='three'")
            .contains("Index")
    );
    p.same("SELECT id FROM accounts WHERE code IS NULL ORDER BY id");
    p.same(
        "BEGIN; UPDATE accounts SET id=9,code='two' WHERE id=2;
            INSERT INTO accounts VALUES (2,NULL,10); SELECT * FROM accounts ORDER BY id; COMMIT",
    );
    p.reopen();
    p.same(TOTALS);
    p.same("SELECT * FROM accounts ORDER BY code DESC");
}

#[test]
fn integer_totals_follow_partial_writes_nulls_and_empty_tables() {
    let mut p = Pair::new();
    p.same("CREATE TABLE ledger(id INT PRIMARY KEY, n INT, m INT, note TEXT)");
    const TOTALS: &str = "SELECT COUNT(*),COUNT(n),SUM(n),AVG(n),COUNT(m),SUM(m),AVG(m),SUM(id),COUNT(note) FROM ledger";
    p.same(TOTALS);
    assert!(p.explain(TOTALS).contains("Column Totals"));
    for mutation in [
        "INSERT INTO ledger(id) VALUES (1),(2)",
        "INSERT INTO ledger VALUES (3,15,-9,'abc'),(4,-5,2,NULL)",
        "UPDATE ledger SET n=7 WHERE id=2",
        "UPDATE ledger SET n=NULL,m=3 WHERE id=3",
        "UPDATE ledger SET id=-4, note='Ω' WHERE id=4",
        "UPDATE ledger SET m=0 WHERE m IS NULL",
        "DELETE FROM ledger WHERE id=1",
        "BEGIN; INSERT INTO ledger VALUES (9,10,8,'undo'); DELETE FROM ledger WHERE n=7; ROLLBACK",
        "DELETE FROM ledger",
    ] {
        p.same(mutation);
        let totals = p.same(TOTALS);
        let scanned = p.same(&format!("{TOTALS} WHERE 1=1"));
        assert_eq!(totals.rows, scanned.rows, "{mutation}");
        p.reopen();
        assert_eq!(p.same(TOTALS).rows, totals.rows, "{mutation}");
    }
}

#[test]
fn floating_point_aggregates_keep_insertion_order_across_indexed_ranges() {
    let p = Pair::new();
    // Summing in index order instead of insertion order would lose the final 1.
    p.same(
        "CREATE TABLE sample(id INT PRIMARY KEY, n REAL);
            INSERT INTO sample VALUES (1,1e16),(3,-1e16),(2,1.0)",
    );
    p.same("SELECT SUM(n),AVG(n) FROM sample WHERE id >= 1");
    p.same("CREATE INDEX amount ON sample(n)");
    p.same("SELECT SUM(n),AVG(n) FROM sample WHERE n <= 1e16");
    p.same("SELECT SUM(b.n) FROM sample a JOIN sample b ON a.id=b.id WHERE a.id>=1");
    // Hidden aggregates can overflow if a range reorders the two positive inputs.
    p.same("DELETE FROM sample; INSERT INTO sample VALUES (1,1e308),(3,-1e308),(2,1e308)");
    p.same("SELECT COUNT(*) FROM sample WHERE id>=1 ORDER BY SUM(n)");
}

#[test]
fn overflowing_integer_sums_do_not_poison_counts_averages_or_future_commits() {
    let mut p = Pair::new();
    p.same("CREATE TABLE ledger(id INT PRIMARY KEY, n INT)");
    const SUM: &str = "SELECT SUM(n) FROM ledger";
    for (edge, delta) in [(i64::MAX, 1i64), (i64::MIN, -1)] {
        p.same(&format!(
            "INSERT INTO ledger VALUES (1,{edge}),(2,{delta}),(3,NULL)"
        ));
        p.reopen();
        p.explain(SUM);
        p.same("SELECT COUNT(*),COUNT(n),AVG(n) FROM ledger");
        p.same("SELECT SUM(n) FROM ledger LIMIT 0");
        for db in [&p.memory, &p.paged] {
            assert!(db.execute(SUM).unwrap_err().contains("overflow"));
        }
        // An intermediate sum may exceed i64 while the final sum fits.
        p.same(&format!("UPDATE ledger SET n={} WHERE id=3", -delta));
        assert_eq!(p.same(SUM).rows, vec![vec![Int(edge)]]);
        p.reject("BEGIN; DELETE FROM ledger WHERE id=3; SELECT SUM(n) FROM ledger; COMMIT");
        p.reopen();
        assert_eq!(p.same(SUM).rows, vec![vec![Int(edge)]]);
        p.same("DELETE FROM ledger");
    }
}
