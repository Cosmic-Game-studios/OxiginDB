//! Write a standalone .oxdb from the current relations, excluding old row
//! versions and dropped objects. Only publish once the entire log is durable.

use crate::*;
#[cfg(test)]
use tempfile::NamedTempFile;

impl Database {
    /// Readers may run concurrently. Writers wait until the last table and
    /// index have been copied. Existing destinations are never replaced.
    pub fn snapshot(&self, path: impl AsRef<Path>) -> Result<(), String> {
        if let Some(cache) = self.cache_bytes() {
            return self.copy_to_paged(path, cache);
        }
        let path = path.as_ref();
        let exists = || {
            format!(
                "'{}' already exists. Choose a new file name.",
                path.display()
            )
        };
        if path.symlink_metadata().is_ok() {
            return Err(exists());
        }
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temp = crate::private_file::tempfile_in(directory)
            .map_err(|e| format!("Could not create the temporary database ({e})"))?;
        let file = temp
            .reopen()
            .map_err(|e| format!("Could not reopen the temporary database ({e})"))?;
        let mut wal = Wal::snapshot_writer(file, temp.path())?;
        {
            let db = self.inner.read().map_err(|_| LOCK_ERR)?;
            for (name, table) in &db.state.tables {
                wal.append(&[Statement::CreateTable {
                    table: name.clone(),
                    columns: table.columns.clone(),
                    if_not_exists: false,
                }])?;
                copy_rows(&mut wal, name, table.rows.values())?;
                for (index, definition) in &table.indexes {
                    wal.append(&[Statement::CreateIndex {
                        name: index.clone(),
                        table: name.clone(),
                        column: table.columns[definition.col].name.clone(),
                        unique: definition.unique,
                        if_not_exists: false,
                    }])?;
                }
            }
        }
        // Release the source read lock before verifying the completed copy.
        wal.verify_snapshot()
            .map_err(|e| format!("Snapshot verification failed. {e}"))?;
        // The metadata check above is only a shortcut. This handles another
        // process creating the target while we were copying the source.
        temp.persist_noclobber(path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                exists()
            } else {
                format!("Could not save snapshot '{}' ({})", path.display(), e.error)
            }
        })?;
        #[cfg(unix)]
        std::fs::File::open(directory)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| {
                format!("Snapshot created, but the directory entry could not be synced ({e})")
            })?;
        Ok(())
    }
}

fn copy_rows<'a>(
    wal: &mut Wal,
    table: &str,
    rows: impl Iterator<Item = &'a Row>,
) -> Result<(), String> {
    // Conservative JSON budget including escaping, enum tags and separators.
    // A single large row gets its own frame, subject to the WAL's hard limit.
    const CHUNK: usize = 8 * 1024 * 1024;
    let overhead = 128 + 6 * table.len();
    let flush = |wal: &mut Wal, rows| {
        wal.append(&[Statement::Insert {
            table: table.into(),
            columns: vec![],
            rows,
        }])
    };
    let mut batch = Vec::new();
    let mut bytes = overhead;
    for row in rows {
        let bound = row.iter().fold(3, |n, cell| {
            n + 48
                + match cell {
                    Value::Text(s) => 6 * s.len(),
                    _ => 0,
                }
        });
        if !batch.is_empty() && bytes + bound > CHUNK {
            flush(wal, std::mem::take(&mut batch))?;
            bytes = overhead;
        }
        batch.push(row.clone());
        bytes += bound;
    }
    if !batch.is_empty() {
        flush(wal, batch)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn snapshot_preserves_order_types_and_indexes_without_history() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.oxdb");
        let target = dir.path().join("copy.oxdb");
        let db = Database::open(&original).unwrap();
        db.execute(
            "CREATE TABLE t(id INTEGER PRIMARY KEY, label TEXT, price REAL, active BOOLEAN);
             CREATE UNIQUE INDEX uq ON t(label);
             CREATE INDEX ix ON t(active);
             INSERT INTO t VALUES (9, 'obsolete', 1.0, FALSE), (7, 'deleted', 2, TRUE),
                                  (4, NULL, 0.12345678901234567, TRUE);
             UPDATE t SET label='Käse' WHERE id=9;
             DELETE FROM t WHERE id=7;",
        )
        .unwrap();
        let old_size = db.schema().unwrap().bytes;
        db.snapshot(&target).unwrap();
        assert_eq!(db.schema().unwrap().bytes, old_size);
        let bytes = fs::read(&target).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("obsolete") && !text.contains("deleted"));
        let copy = Database::open(&target).unwrap();
        for sql in [
            "SELECT * FROM t",
            "DESCRIBE t",
            "SELECT id FROM t WHERE active=TRUE",
        ] {
            assert_eq!(db.execute(sql).unwrap(), copy.execute(sql).unwrap());
        }
        assert!(
            copy.execute("INSERT INTO t VALUES (1, 'Käse', 7.5, TRUE)")
                .is_err()
        );
        copy.execute("INSERT INTO t VALUES (2, 'neu', 1, FALSE)")
            .unwrap();
        drop(copy);
        assert_eq!(
            Database::open(&target).unwrap().schema().unwrap().tables[0].rows,
            3
        );
        assert_eq!(db.schema().unwrap().tables[0].rows, 2);
    }

    #[test]
    fn snapshot_empty_database_and_empty_table() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.oxdb");
        let schema = dir.path().join("schema.oxdb");
        let db = Database::memory();
        db.snapshot(&empty).unwrap();
        assert!(
            Database::open(empty)
                .unwrap()
                .schema()
                .unwrap()
                .tables
                .is_empty()
        );
        db.execute("CREATE TABLE t(id INTEGER); CREATE INDEX ix ON t(id)")
            .unwrap();
        db.snapshot(&schema).unwrap();
        let copy = Database::open(schema).unwrap().schema().unwrap();
        assert_eq!(copy.tables[0].rows, 0);
        assert_eq!(copy.tables[0].indexes.len(), 1);
    }

    #[test]
    fn snapshot_writer_refuses_an_unexpected_nonempty_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let temp = NamedTempFile::new_in(dir.path()).unwrap();
        fs::write(temp.path(), b"unexpected contents").unwrap();
        let result = Wal::snapshot_writer(temp.reopen().unwrap(), temp.path());
        assert!(result.is_err());
        assert_eq!(fs::read(temp.path()).unwrap(), b"unexpected contents");
    }

    #[test]
    fn snapshot_never_overwrites_or_leaves_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.oxdb");
        let other = dir.path().join("other.oxdb");
        fs::write(&other, b"preserve me").unwrap();
        let db = Database::open(&source).unwrap();
        assert!(db.snapshot(source).is_err());
        assert!(db.snapshot(&other).is_err());
        assert_eq!(fs::read(other).unwrap(), b"preserve me");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn snapshot_concurrent_publish_has_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shared.oxdb");
        let start = std::sync::Barrier::new(4);
        let winners = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|id| {
                    let db = Database::memory();
                    db.execute(&format!(
                        "CREATE TABLE t(id INTEGER); INSERT INTO t VALUES ({id})"
                    ))
                    .unwrap();
                    let (start, target) = (&start, &target);
                    scope.spawn(move || {
                        start.wait();
                        db.snapshot(target).is_ok().then_some(id)
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(winners.len(), 1);
        let copy = Database::open(target).unwrap();
        assert_eq!(
            copy.execute("SELECT id FROM t").unwrap().rows,
            vec![vec![Value::Int(winners[0])]]
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn snapshot_splits_wide_rows_across_frames() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("chunks.oxdb");
        let db = Database::memory();
        db.execute("CREATE TABLE t(payload TEXT)").unwrap();
        let value = "x".repeat(800_000);
        db.execute(&format!("INSERT INTO t VALUES ('{value}'), ('{value}')"))
            .unwrap();
        db.snapshot(&target).unwrap();
        let mut frames = 0;
        Wal::open(&target, |batch| {
            if let [Statement::Insert { rows, .. }] = batch.as_slice() {
                frames += 1;
                assert_eq!(rows.len(), 1);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(frames, 2);
        assert_eq!(
            Database::open(target).unwrap().schema().unwrap().tables[0].rows,
            2
        );
    }
}
