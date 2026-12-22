use super::*;
use tempfile::NamedTempFile;

impl Database {
    /// Copy a consistent view to a new Paged file. Publication never replaces
    /// an existing destination, even if a concurrent creator wins the race.
    pub fn copy_to_paged(&self, path: impl AsRef<Path>, cache_bytes: usize) -> Db<()> {
        file::check(cache_bytes)?;
        let path = path.as_ref();
        if path.symlink_metadata().is_ok() {
            return Err("Destination already exists.".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temp = NamedTempFile::new_in(parent).map_err(err)?;
        let copy = file::initialize(temp.reopen().map_err(err)?, cache_bytes)?;
        let target = copy.disk.as_ref().unwrap();
        if let Some(source) = &self.disk {
            source.read(|tx| {
                // Copy through a single read snapshot. Keys, page positions and
                // the saved cache setting are independent of the source file.
                let layout = tx.layout()?;
                for (name, t) in &layout.tables {
                    let mut sink = Sink::new(target, name, t)?;
                    tx.visit(name, None, false, |_, row| {
                        sink.row(row)?;
                        Ok(true)
                    })?;
                    sink.flush()?;
                }
                Ok(())
            })?;
        } else {
            let inner = self.inner.read().map_err(|_| LOCK_ERR)?;
            for (name, t) in &inner.state.tables {
                let mut sink = Sink::new(target, name, t)?;
                for row in t.rows.values() {
                    sink.row(row)?
                }
                sink.flush()?;
            }
        }
        let disk = copy.disk.unwrap();
        disk.db.close().map_err(err)?;
        drop(disk.metadata);
        let reopened = Self::open_paged(temp.path(), cache_bytes)?;
        reopened.schema()?;
        drop(reopened);
        temp.persist_noclobber(path).map_err(err)?;
        #[cfg(unix)]
        File::open(parent).and_then(|d| d.sync_all()).map_err(err)?;
        Ok(())
    }
}
struct Sink<'a> {
    disk: &'a Disk,
    name: &'a str,
    rows: Vec<Row>,
    bytes: usize,
}
impl<'a> Sink<'a> {
    fn new(disk: &'a Disk, name: &'a str, t: &Table) -> Db<Self> {
        let mut batch = vec![Statement::CreateTable {
            table: name.into(),
            columns: t.columns.clone(),
            if_not_exists: false,
        }];
        for (index, i) in &t.indexes {
            batch.push(Statement::CreateIndex {
                name: index.clone(),
                table: name.into(),
                column: t.columns[i.col].name.clone(),
                unique: i.unique,
                if_not_exists: false,
            })
        }
        disk.run(&batch, false)?;
        Ok(Self {
            disk,
            name,
            rows: vec![],
            bytes: 0,
        })
    }
    fn row(&mut self, row: &Row) -> Db<()> {
        self.bytes += row.len() * size_of::<Value>()
            + row
                .iter()
                .map(|v| match v {
                    Value::Text(s) => s.len(),
                    _ => 0,
                })
                .sum::<usize>();
        self.rows.push(row.clone());
        if self.rows.len() >= 1024 || self.bytes >= 1024 * 1024 {
            self.flush()?
        }
        Ok(())
    }
    fn flush(&mut self) -> Db<()> {
        if !self.rows.is_empty() {
            self.disk.write(|t| t.insert(self.name, &[], &self.rows))?;
            self.rows.clear();
            self.bytes = 0;
        }
        Ok(())
    }
}
