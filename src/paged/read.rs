//! Readers pin a redb snapshot. The only cross-reader cache is a catalog
//! decoded from exactly the same bytes. Failure to acquire its lock is a
//! cache miss, never a reason for a read to queue behind another reader.
use super::*;
use std::marker::PhantomData;
use std::sync::Mutex;
type Window = Arc<OnceLock<Db<Tx<'static>>>>;
#[derive(Default)]
pub(super) struct Readers {
    pending: Mutex<Option<Window>>,
    opening: Mutex<()>,
}
use std::ops::{Deref, DerefMut};

pub(super) struct CatalogRef(pub(super) Arc<Catalog>);
impl Deref for CatalogRef {
    type Target = Catalog;
    fn deref(&self) -> &Catalog {
        &self.0
    }
}
impl DerefMut for CatalogRef {
    fn deref_mut(&mut self) -> &mut Catalog {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Default)]
pub(super) struct CatalogCache(RwLock<Option<Entry>>);
struct Entry {
    bytes: Box<[u8]>,
    catalog: Arc<Catalog>,
}

impl CatalogCache {
    fn find(&self, bytes: &[u8]) -> Option<Arc<Catalog>> {
        let slot = self.0.try_read().ok()?;
        let e = slot.as_ref()?;
        (e.bytes.as_ref() == bytes).then(|| e.catalog.clone())
    }
    fn save(&self, bytes: &[u8], catalog: &Arc<Catalog>) {
        if bytes.len() <= 256 * 1024
            && let Ok(mut slot) = self.0.try_write()
        {
            *slot = Some(Entry {
                bytes: bytes.into(),
                catalog: catalog.clone(),
            })
        }
    }
}

impl Disk {
    pub(super) fn acquire(&self) -> Db<Tx<'static>> {
        let r = self.db.begin_read().map_err(err)?;
        let data = Map::Reader(r.open_table(DATA).map_err(err)?);
        let catalog = {
            let guard = data.lookup(CATALOG)?.ok_or("Missing OxiginDB catalog.")?;
            let bytes = guard.value();
            if let Some(c) = self.catalogs.find(bytes) {
                c
            } else {
                let c = Arc::new(serde_json::from_slice(bytes).map_err(err)?);
                self.catalogs.save(bytes, &c);
                c
            }
        };
        Ok(Tx {
            data,
            catalog: CatalogRef(catalog),
            recorded: 0,
        })
    }

    // Only overlap the work of acquiring the next snapshot. An arrival
    // after the window is detached cannot use this snapshot. No SQL runs
    // under either lock. A descheduled leader cannot stall other readers.
    pub(super) fn shared<T>(&self, f: impl FnOnce(&Tx<'_>) -> Db<T>) -> Db<T> {
        let r = &self.readers;
        let (window, lead) = {
            let mut slot = r.pending.lock().map_err(|_| LOCK_ERR)?;
            let lead = slot.is_none();
            (slot.get_or_insert_with(Default::default).clone(), lead)
        };
        if lead {
            let mut gate = r.opening.try_lock().ok();
            for i in 0..2048 {
                if gate.is_some() {
                    break;
                }
                if i >= 512 && i % 128 == 0 {
                    std::thread::yield_now()
                } else {
                    std::hint::spin_loop()
                }
                gate = r.opening.try_lock().ok();
            }
            r.pending.lock().map_err(|_| LOCK_ERR)?.take();
            let _ = window.set(self.acquire());
            drop(gate);
        } else {
            for i in 0..4096 {
                if window.get().is_some() {
                    break;
                }
                if i >= 1024 && i % 128 == 0 {
                    std::thread::yield_now()
                } else {
                    std::hint::spin_loop()
                }
            }
        }
        match window.get() {
            Some(Ok(tx)) => f(tx),
            Some(Err(e)) => Err(e.clone()),
            None => f(&self.acquire()?),
        }
    }

    pub(crate) fn prepared(
        &self,
        q: &Select,
        explain: bool,
        positions: &[usize],
        params: &[Value],
    ) -> Db<QueryResult> {
        self.shared(|tx| query::disk::select(tx, tx.compiled()?, q, explain, positions, params))
    }
}
impl Tx<'_> {
    pub(super) fn compiled(&self) -> Db<&State> {
        self.catalog
            .compiled
            .get_or_init(|| self.layout().map(Arc::new))
            .as_ref()
            .map(Arc::as_ref)
            .map_err(Clone::clone)
    }
    pub(super) fn read_result(&self, stmt: &Statement) -> Db<QueryResult> {
        match stmt {
            Statement::Select(q) | Statement::Explain(q) => query::disk::select(
                self,
                self.compiled()?,
                q,
                matches!(stmt, Statement::Explain(_)),
                &[],
                &[],
            ),
            Statement::ShowTables => {
                let mut result = crate::read(self.compiled()?, stmt)?;
                for (row, t) in result.rows.iter_mut().zip(self.catalog.tables.values()) {
                    row[1] = Value::Int(t.count as i64)
                }
                Ok(result)
            }
            Statement::Describe(_) => crate::read(self.compiled()?, stmt),
            _ => Err("A read snapshot accepts only read-only statements.".into()),
        }
    }
}

/// A stable, shareable view of a Paged database. Release it promptly so old
/// pages can be reclaimed. New commits become visible on the next snapshot.
pub struct ReadSnapshot<'db> {
    tx: Tx<'static>,
    _owner: PhantomData<&'db Database>,
}

impl Database {
    /// Pin one committed view across queries, including across reader threads.
    pub fn read_snapshot(&self) -> Db<ReadSnapshot<'_>> {
        let disk = self
            .disk
            .as_ref()
            .ok_or("Read snapshots require Paged storage.")?;
        Ok(ReadSnapshot {
            tx: disk.acquire()?,
            _owner: PhantomData,
        })
    }
}
impl ReadSnapshot<'_> {
    pub fn execute(&self, sql: &str) -> Db<QueryResult> {
        self.execute_batch(&SqlBatch::parse(sql)?)
    }
    /// Run a previously parsed batch in this snapshot without parsing twice.
    pub fn execute_batch(&self, batch: &SqlBatch) -> Db<QueryResult> {
        if !batch.is_read_only() {
            return Err("A read snapshot cannot modify data.".into());
        }
        let mut result = QueryResult::default();
        for stmt in batch.statements() {
            result = self.tx.read_result(stmt)?;
        }
        Ok(result)
    }
    pub fn query(&self, statement: &Prepared, params: &[Value]) -> Db<QueryResult> {
        statement.validate(params)?;
        let stmt = statement.statement();
        match stmt {
            Statement::Select(q) | Statement::Explain(q) => query::disk::select(
                &self.tx,
                self.tx.compiled()?,
                q,
                matches!(stmt, Statement::Explain(_)),
                statement.parameter_positions(),
                params,
            ),
            _ => self.tx.read_result(stmt),
        }
    }
}
