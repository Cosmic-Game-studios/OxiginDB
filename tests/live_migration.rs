#![cfg(feature = "mysql")]
//! Opt-in CI only. Each service must be a fresh, disposable loopback database.
//! Never read an arbitrary connection URL and never reuse or drop an object.
use oxigindb::{
    Database, Value,
    migration::{Source, migrate, preview},
};
use sqlx::{
    Connection, Row,
    mysql::{MySqlConnectOptions, MySqlConnection},
    postgres::{PgConnectOptions, PgConnection},
};
use std::env;

const MYSQL: &str = "mysql://tester:ci-test-only@127.0.0.1:3306/oxigin_fixture";
const POSTGRES: &str = "postgres://tester:ci-test-only@127.0.0.1:5432/oxigin_fixture";

fn guard() {
    assert!(
        env::var("OXIGIN_CI_DISPOSABLE").as_deref() == Ok("oxigin-ci-fixture-only")
            && env::var("OXIGIN_MIGRATE_MYSQL_URL").as_deref() == Ok(MYSQL)
            && env::var("OXIGIN_MIGRATE_POSTGRES_URL").as_deref() == Ok(POSTGRES)
            && ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGSSLROOTCERT"]
                .iter()
                .all(|k| env::var_os(k).is_none()),
        "Refusing to set up anything outside the dedicated CI service containers."
    );
}

fn check(source: Source) {
    guard();
    let dir = tempfile::tempdir_in(".").unwrap();
    let out = dir.path().join("import.oxdb");
    let plan = preview(source).expect("preview supported fixture");
    assert_eq!(plan.tables.len(), 2);
    let table = &plan.tables[1];
    assert_eq!(table.name, "ledger");
    assert!(table.columns[0].primary && !table.columns[0].nullable);
    assert!(table.columns[3].nullable);
    assert!(
        table
            .indexes
            .contains(&("ledger_label".into(), "label".into(), true))
    );
    assert!(
        table
            .indexes
            .contains(&("ledger_stamp".into(), "stamp".into(), false))
    );
    assert!(plan.warnings.iter().any(|w| w.contains("collation")));
    assert!(
        !serde_json::to_string(&plan)
            .unwrap()
            .contains("ci-test-only")
    );
    let mut stale = plan.clone();
    stale.warnings.push("Stale review".into());
    assert!(migrate(source, &stale, &out).is_err());
    assert!(!out.exists());
    let report = migrate(source, &plan, &out).expect("transfer supported fixture");
    assert_eq!((report.tables, report.rows, report.indexes), (2, 2, 2));
    let db = Database::open_existing(&out).unwrap();
    assert!(db.is_paged());
    let rows = db
        .execute("SELECT id,label,cost,memo,stamp,ratio FROM ledger ORDER BY id")
        .unwrap()
        .rows;
    assert_eq!(
        rows[0],
        vec![
            Value::Int(1),
            Value::Text("Köln".into()),
            Value::Text("123456789012345678901.2300".into()),
            Value::Null,
            Value::Text("2024-02-29".into()),
            Value::Real(0.125.into())
        ]
    );
    assert_eq!(rows[1][0], Value::Int(i64::MAX));
    assert_eq!(rows[1][3], Value::Text(String::new()));
    assert_eq!(rows[1][4], Value::Null);
    assert_eq!(rows[1][5], Value::Null);
    assert!(
        db.execute("INSERT INTO ledger (id,label,cost) VALUES(1,'third','1')")
            .is_err()
    );
    assert!(
        db.execute("INSERT INTO ledger (id,label,cost) VALUES(3,'Köln','1')")
            .is_err()
    );
    assert!(db.execute("SELECT * FROM blank").unwrap().rows.is_empty());
}

#[test]
#[ignore = "Requires dedicated empty MySQL 8.4 and PostgreSQL 17 CI services"]
fn disposable_sources_to_paged() {
    guard();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    macro_rules! exercise {
        ($source:expr,$conn:expr,$check:literal,$create:literal,$empty:literal,$unique:literal,$index:literal,$insert:literal,$unsupported:literal) => {{
            guard();
            let mut conn = rt.block_on($conn).expect("connect to disposable fixture");
            rt.block_on(async {
                let row = sqlx::raw_sql($check).fetch_one(&mut conn).await.unwrap();
                assert!(
                    row.try_get_unchecked::<&str, _>(0).unwrap() == "oxigin_fixture"
                        && row.try_get_unchecked::<&str, _>(1).unwrap() == "tester"
                        && row.try_get_unchecked::<&str, _>(2).unwrap() == "0",
                    "Expected an empty, dedicated fixture owned by the CI account."
                );
                for statement in [$create, $empty, $unique, $index, $insert] {
                    sqlx::raw_sql(statement)
                        .execute(&mut conn)
                        .await
                        .expect("seed disposable fixture");
                }
            });
            check($source);
            rt.block_on(async {
                sqlx::raw_sql($unsupported)
                    .execute(&mut conn)
                    .await
                    .unwrap();
                conn.close().await.unwrap();
            });
            let failure = preview($source).unwrap_err();
            assert!(failure.contains("ledger_pair") && !failure.contains("ci-test-only"));
        }};
    }

    exercise!(
        Source::MySql,
        MySqlConnection::connect_with(&MYSQL.parse::<MySqlConnectOptions>().unwrap()),
        "SELECT DATABASE(), SUBSTRING_INDEX(CURRENT_USER(),'@',1), (SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE())",
        "CREATE TABLE ledger (id BIGINT PRIMARY KEY, label VARCHAR(100) NOT NULL, cost DECIMAL(25,4) NOT NULL, memo TEXT, stamp DATE, ratio DOUBLE) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
        "CREATE TABLE blank (id INTEGER PRIMARY KEY) ENGINE=InnoDB",
        "CREATE UNIQUE INDEX ledger_label ON ledger (label)",
        "CREATE INDEX ledger_stamp ON ledger (stamp)",
        "INSERT INTO ledger VALUES (1,'Köln',123456789012345678901.2300,NULL,'2024-02-29',0.125),(9223372036854775807,'second',0,'',NULL,NULL)",
        "CREATE INDEX ledger_pair ON ledger (id,label)"
    );
    exercise!(
        Source::Postgres,
        PgConnection::connect_with(&POSTGRES.parse::<PgConnectOptions>().unwrap()),
        "SELECT current_database(), current_user, (SELECT COUNT(*) FROM information_schema.tables WHERE table_schema='public')",
        "CREATE TABLE public.ledger (id BIGINT PRIMARY KEY, label VARCHAR(100) NOT NULL, cost NUMERIC(25,4) NOT NULL, memo TEXT, stamp DATE, ratio DOUBLE PRECISION)",
        "CREATE TABLE public.blank (id INTEGER PRIMARY KEY)",
        "CREATE UNIQUE INDEX ledger_label ON public.ledger (label)",
        "CREATE INDEX ledger_stamp ON public.ledger (stamp)",
        "INSERT INTO public.ledger VALUES (1,'Köln',123456789012345678901.2300,NULL,'2024-02-29',0.125),(9223372036854775807,'second',0,'',NULL,NULL)",
        "CREATE INDEX ledger_pair ON public.ledger (id,label)"
    );
}
