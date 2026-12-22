//! Catalog queries deliberately return the same small text records on each
//! source. Include unsupported objects so a preview cannot silently omit them.
use super::{Result, Source, identifier};

pub struct Queries {
    pub begin: &'static [&'static str],
    pub verify: &'static str,
    pub tables: &'static str,
    pub columns: &'static str,
    pub indexes: &'static str,
}

const MYSQL:Queries=Queries{
    begin:&["SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ","START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY"],
    verify:"SELECT DATABASE(), VERSION(), @@character_set_client, @@character_set_results, @@session.time_zone, @@session.transaction_isolation",
    tables:"SELECT t.TABLE_NAME,
      CASE
        WHEN t.TABLE_TYPE <> 'BASE TABLE' THEN 'view'
        WHEN t.ENGINE IS NULL OR t.ENGINE <> 'InnoDB' THEN 'engine'
        WHEN EXISTS (SELECT 1 FROM information_schema.PARTITIONS p
          WHERE p.TABLE_SCHEMA=t.TABLE_SCHEMA AND p.TABLE_NAME=t.TABLE_NAME AND p.PARTITION_NAME IS NOT NULL) THEN 'partition'
        WHEN EXISTS (SELECT 1 FROM information_schema.TABLE_CONSTRAINTS c
          WHERE c.TABLE_SCHEMA=t.TABLE_SCHEMA AND c.TABLE_NAME=t.TABLE_NAME AND c.CONSTRAINT_TYPE NOT IN ('PRIMARY KEY','UNIQUE')) THEN 'constraint'
        WHEN EXISTS (SELECT 1 FROM information_schema.TRIGGERS g
          WHERE g.EVENT_OBJECT_SCHEMA=t.TABLE_SCHEMA AND g.EVENT_OBJECT_TABLE=t.TABLE_NAME) THEN 'trigger'
        ELSE 'ok' END
      FROM information_schema.TABLES t
      WHERE CAST(t.TABLE_SCHEMA AS BINARY)=CAST(DATABASE() AS BINARY)
      ORDER BY t.TABLE_NAME",
    columns:"SELECT c.TABLE_NAME, c.COLUMN_NAME,
        CASE WHEN c.DATA_TYPE='bigint' AND c.COLUMN_TYPE LIKE '%unsigned%' THEN 'bigint unsigned' ELSE c.DATA_TYPE END,
        CASE WHEN c.IS_NULLABLE='YES' THEN '1' ELSE '0' END,
        CASE WHEN COALESCE(c.GENERATION_EXPRESSION,'')<>'' OR c.EXTRA LIKE '%INVISIBLE%' OR c.EXTRA LIKE '%on update%' THEN 'generated'
             WHEN c.COLUMN_DEFAULT IS NOT NULL OR c.EXTRA LIKE '%auto_increment%' THEN 'default' ELSE 'plain' END,
        COALESCE(c.COLLATION_NAME,'')
      FROM information_schema.COLUMNS c
      WHERE CAST(c.TABLE_SCHEMA AS BINARY)=CAST(DATABASE() AS BINARY)
      ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION",
    indexes:"SELECT s.TABLE_NAME, s.INDEX_NAME, COALESCE(s.COLUMN_NAME,''),
        CASE WHEN s.INDEX_TYPE<>'BTREE' OR s.SEQ_IN_INDEX<>1 OR s.SUB_PART IS NOT NULL
             OR COALESCE(s.COLLATION,'')<>'A' OR s.COLUMN_NAME IS NULL OR s.IS_VISIBLE<>'YES' THEN 'unsupported'
             WHEN s.INDEX_NAME='PRIMARY' THEN 'primary'
             WHEN s.NON_UNIQUE=0 THEN 'unique' ELSE 'index' END
      FROM information_schema.STATISTICS s
      WHERE CAST(s.TABLE_SCHEMA AS BINARY)=CAST(DATABASE() AS BINARY)
      ORDER BY s.TABLE_NAME, s.INDEX_NAME, s.SEQ_IN_INDEX",
};

const PG:Queries=Queries{
    begin:&["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY","SET LOCAL search_path = pg_catalog","SET LOCAL row_security = off"],
    verify:"SELECT current_database(), current_setting('server_version_num'), current_setting('client_encoding'),
        current_setting('transaction_read_only'), current_setting('TimeZone'), current_setting('transaction_isolation')",
    tables:"SELECT t.relname,
      CASE WHEN t.relkind IN ('v','m') THEN 'view'
        WHEN t.relkind='f' THEN 'foreign'
        WHEN t.relkind='p' OR t.relispartition OR EXISTS
            (SELECT 1 FROM pg_inherits h WHERE h.inhparent=t.oid OR h.inhrelid=t.oid) THEN 'partition'
        WHEN t.relrowsecurity OR t.relforcerowsecurity THEN 'rls'
        WHEN NOT has_table_privilege(t.oid,'SELECT') THEN 'privilege'
        WHEN EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conrelid=t.oid AND c.contype NOT IN ('p','u','n')) THEN 'constraint'
        WHEN EXISTS (SELECT 1 FROM pg_trigger g WHERE g.tgrelid=t.oid AND NOT g.tgisinternal) THEN 'trigger'
        WHEN t.relhasrules THEN 'rule'
        ELSE 'ok' END
      FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
      WHERE n.nspname='public' AND t.relkind IN ('r','p','v','m','f')
      ORDER BY t.relname",
    columns:"SELECT t.relname, c.attname,
        CASE WHEN tn.nspname='pg_catalog' THEN typ.typname::text ELSE 'custom' END,
        CASE WHEN c.attnotnull THEN '0' ELSE '1' END,
        CASE WHEN c.attgenerated<>'' THEN 'generated'
             WHEN c.atthasdef OR c.attidentity<>'' THEN 'default' ELSE 'plain' END,
        COALESCE(coll.collname::text,'')
      FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
      JOIN pg_attribute c ON c.attrelid=t.oid
      JOIN pg_type typ ON typ.oid=c.atttypid JOIN pg_namespace tn ON tn.oid=typ.typnamespace
      LEFT JOIN pg_collation coll ON coll.oid=c.attcollation
      WHERE n.nspname='public' AND t.relkind='r' AND c.attnum>0 AND NOT c.attisdropped
      ORDER BY t.relname,c.attnum",
    indexes:"SELECT t.relname, x.relname, COALESCE(a.attname::text,''),
        CASE WHEN i.indnatts=1 AND i.indnkeyatts=1 AND a.attnum>0 AND am.amname='btree'
              AND i.indisvalid AND i.indisready AND i.indislive AND i.indimmediate
              AND NOT i.indisexclusion AND i.indpred IS NULL AND i.indexprs IS NULL
              AND i.indoption[0]=0 AND i.indcollation[0]=a.attcollation AND op.opcdefault
              AND COALESCE(to_jsonb(i)->>'indnullsnotdistinct','false')='false'
            THEN CASE WHEN i.indisprimary THEN 'primary' WHEN i.indisunique THEN 'unique' ELSE 'index' END
            ELSE 'unsupported' END
      FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
      JOIN pg_index i ON i.indrelid=t.oid JOIN pg_class x ON x.oid=i.indexrelid
      LEFT JOIN pg_am am ON am.oid=x.relam
      LEFT JOIN pg_opclass op ON op.oid=i.indclass[0]
      LEFT JOIN pg_attribute a ON a.attrelid=t.oid AND a.attnum=i.indkey[0]
      WHERE n.nspname='public' AND t.relkind='r'
      ORDER BY t.relname,x.relname",
};

pub fn queries(source: Source) -> Result<&'static Queries> {
    match source {
        Source::MySql => Ok(&MYSQL),
        Source::Postgres => Ok(&PG),
        Source::Bundle => Err("Select a SQL migration source.".into()),
    }
}

pub fn verify(source: Source, info: &[String], database: &str) -> Result<()> {
    let [db, version, encoding, other, zone, isolation] = info else {
        return Err("Unexpected source session metadata.".into());
    };
    if db != database {
        return Err("The selected source database does not match the URL.".into());
    }
    let ok = match source {
        Source::MySql => {
            let mut numbers = version.split('.').map(|s| {
                s.split_once('-')
                    .map_or(s, |p| p.0)
                    .parse::<u32>()
                    .unwrap_or(0)
            });
            let semver = (
                numbers.next().unwrap_or(0),
                numbers.next().unwrap_or(0),
                numbers.next().unwrap_or(0),
            );
            if semver < (8, 0, 16) || version.to_ascii_lowercase().contains("mariadb") {
                return Err("Use Oracle MySQL 8.0.16 or later with InnoDB.".into());
            }
            encoding == "utf8mb4"
                && other == "utf8mb4"
                && zone == "+00:00"
                && isolation == "REPEATABLE-READ"
        }
        Source::Postgres => {
            if version.parse::<u32>().unwrap_or(0) < 120000 {
                return Err("PostgreSQL 12 or later is required.".into());
            }
            encoding == "UTF8" && other == "on" && zone == "UTC" && isolation == "repeatable read"
        }
        _ => false,
    };
    if !ok {
        return Err(
            "Cannot verify source snapshot isolation, UTC time zone and UTF-8 session settings."
                .into(),
        );
    }
    Ok(())
}

pub fn quote(source: Source, name: &str) -> Result<String> {
    identifier(name)?;
    let mark = if source == Source::MySql { '`' } else { '"' };
    Ok(format!(
        "{mark}{}{mark}",
        name.replace(mark, &format!("{mark}{mark}"))
    ))
}

pub fn table(source: Source, name: &str) -> Result<String> {
    let quoted = quote(source, name)?;
    if source == Source::Postgres {
        Ok(format!("public.{quoted}"))
    } else {
        Ok(quoted)
    }
}
