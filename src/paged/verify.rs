//! Cheap catalog invariants at every decode and an explicit, streaming
//! logical check of one immutable read snapshot.
use super::*;
use redb::ReadableTableMetadata;
use std::collections::BTreeSet;

impl Catalog {
    pub(super) fn decode(bytes: &[u8]) -> Db<Self> {
        let catalog: Self = serde_json::from_slice(bytes).map_err(err)?;
        let mut roots = BTreeSet::new();
        let mut reserve = |root| {
            if root == 0 || root > catalog.last || !roots.insert(root) {
                return Err("Invalid or overlapping Paged tree identifiers.");
            }
            Ok(())
        };
        for r in catalog.tables.values() {
            reserve(r.root)?;
            let count = i64::try_from(r.count).map_err(err)?;
            if r.columns.is_empty() || r.count as u64 > r.next || r.columns.len() != r.totals.len()
            {
                return Err("Invalid Paged table counters.".into());
            }
            let mut primary = None;
            for (i, (c, &(n, sum))) in r.columns.iter().zip(&r.totals).enumerate() {
                if c.primary && (c.nullable || primary.replace(i).is_some()) {
                    return Err("Invalid Paged primary key.".into());
                }
                if !(0..=count).contains(&n)
                    || (!c.nullable && n != count)
                    || (c.ty != DataType::Int && sum != 0)
                    || sum < i128::from(n) * i128::from(i64::MIN)
                    || sum > i128::from(n) * i128::from(i64::MAX)
                {
                    return Err("Invalid Paged column totals.".into());
                }
            }
            for idx in &r.indexes {
                reserve(idx.root)?;
                if idx.col >= r.columns.len()
                    || (idx.name.is_none() && (!idx.unique || primary.take() != Some(idx.col)))
                {
                    return Err("Invalid Paged index definition.".into());
                }
            }
            if primary.is_some() {
                return Err("Missing Paged primary index.".into());
            }
        }
        if let Some(peer) = &catalog.peer {
            peer.validate()?;
        }
        Ok(catalog)
    }
}

impl Disk {
    pub(crate) fn verify(&self) -> Db<()> {
        self.read(|tx| tx.verify())
    }
}

impl Tx<'_> {
    pub(super) fn verify(&self) -> Db<()> {
        self.compiled()?;
        let mut expected = 1u128; // catalog
        for (name, r) in &self.catalog.tables {
            let mut totals = vec![(0i64, 0i128); r.columns.len()];
            let mut count = 0usize;
            for item in self.data.range(&Bounds::rows(r.root))? {
                let (key, value) = item.map_err(err)?;
                let id = row_id(key.value())?;
                if key.value().len() != 17 || id >= r.next || count >= r.count {
                    return Err(format!("Invalid Paged row key or count on '{name}'."));
                }
                let row = decode(value.value(), r)?;
                for (v, (n, sum)) in row.iter().zip(&mut totals) {
                    if *v != Value::Null {
                        *n += 1;
                    }
                    if let Value::Int(i) = v {
                        *sum += i128::from(*i);
                    }
                }
                count += 1;
            }
            if count != r.count || totals != r.totals {
                return Err(format!(
                    "Paged row count or column totals mismatch on '{name}'."
                ));
            }
            for idx in &r.indexes {
                self.verify_index(name, idx.col, idx.name.as_deref())?;
            }
            expected += count as u128 * (1 + r.indexes.len() as u128);
        }
        expected += self.verify_history()?;
        let actual = match &self.data {
            Map::Reader(table) => table.len(),
            Map::Writer(table) => table.len(),
        }
        .map_err(err)?;
        if expected != u128::from(actual) {
            return Err("Missing or orphaned Paged records.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Generate valid redb checksums over deliberately inconsistent logical
    // records. The engine check must detect what page checksums cannot.
    #[test]
    fn inconsistent_records_are_not_published_as_clean_snapshots() -> Db<()> {
        let dir = tempfile::tempdir().map_err(err)?;
        for defect in [
            "posting", "total", "root", "column", "counter", "orphan", "log",
        ] {
            let path = dir.path().join(defect);
            let db = Database::create_paged(&path, 1 << 20)?;
            db.execute(
                "CREATE TABLE t(id INT PRIMARY KEY, n INT);
                INSERT INTO t VALUES (1, 2), (3, 4); DELETE FROM t WHERE id = 1",
            )?;
            db.enable_replication()?;
            db.execute("UPDATE t SET n = 5 WHERE id = 3")?;
            db.verify_integrity()?;
            db.disk.as_ref().unwrap().transaction(|tx| {
                let r = tx.catalog.tables.get_mut("t").unwrap();
                match defect {
                    "posting" => tx
                        .data
                        .remove(&posting(r.indexes[0].root, &Value::Int(3), 1))?,
                    "total" => r.totals[1].1 += 1,
                    "root" => r.indexes[0].root = r.root,
                    "column" => r.indexes[0].col = 99,
                    "counter" => r.next = 1,
                    "orphan" => tx.data.insert(&[5], &[])?,
                    "log" => {
                        let mut key = [0; 13];
                        key[0] = 2;
                        key[8] = 1;
                        key[12] = 1;
                        tx.data.remove(&key)?;
                    }
                    _ => unreachable!(),
                }
                Ok(())
            })?;
            assert!(db.verify_integrity().is_err(), "{defect}");
            let copy = path.with_extension("copy");
            assert!(db.snapshot(&copy).is_err());
            assert!(!copy.exists());
            if defect == "counter" {
                assert!(db.execute("INSERT INTO t VALUES (8, 9)").is_err());
                assert_eq!(db.execute("SELECT id FROM t")?.rows, [vec![Value::Int(3)]]);
            }
            drop(db);
            assert!(Database::verify_file(&path).is_err(), "{defect}");
        }
        Ok(())
    }

    #[test]
    fn logical_check_accepts_pruned_logs_and_followers() -> Db<()> {
        let dir = tempfile::tempdir().map_err(err)?;
        let primary = Database::create_paged(dir.path().join("primary"), 1 << 20)?;
        let follower = Database::create_paged(dir.path().join("follower"), 1 << 20)?;
        primary.enable_replication()?;
        primary.execute("CREATE TABLE t(n INT); INSERT INTO t VALUES (1), (NULL)")?;
        let mut baseline = vec![];
        let cursor = primary.send_replica(None, &mut baseline)?;
        follower.apply_replica(&baseline[..])?;
        follower.verify_integrity()?;
        primary.prune_replication(&cursor)?;
        primary.verify_integrity()?;
        primary.execute("INSERT INTO t VALUES (4)")?;
        primary.verify_integrity()
    }
}
