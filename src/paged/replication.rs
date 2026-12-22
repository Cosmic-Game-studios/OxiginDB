//! Opt-in logical replication. The primary stores each typed mutation in
//! the transaction it describes. A follower publishes a complete verified
//! stream and its cursor together. Transport and peer authentication are
//! provided by the caller (for example SSH), never by a checksum.
use super::*;
use std::io::{Read, Write};

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Peer {
    id: [u8; 16],
    revision: u64,
    floor: u64,
    follower: bool,
}

const FULL: u64 = u64::MAX;
const MAGIC: &[u8; 8] = b"OXREPL01";
const MAX: usize = 32 * 1024 * 1024;
const STALE: &str = "Replica cursor mismatch. Check the source and the follower cursor.";
const GAP: &str = "Incomplete replication history. Start a new follower from a snapshot.";

impl Peer {
    pub(super) fn validate(&self) -> Db<()> {
        if self.revision == FULL || self.floor > self.revision || (self.follower && self.floor != 0)
        {
            return Err("Invalid Paged replication cursor.".into());
        }
        Ok(())
    }
    fn cursor(&self) -> String {
        format!("{:032x}:{}", u128::from_be_bytes(self.id), self.revision)
    }
    fn check(&self, text: &str) -> Db<u64> {
        let (id, seq) = text.split_once(':').ok_or(STALE)?;
        let n = seq.parse::<u64>().map_err(|_| STALE)?;
        if id != format!("{:032x}", u128::from_be_bytes(self.id))
            || n > self.revision
            || n.to_string() != seq
        {
            return Err(STALE.into());
        }
        if n < self.floor {
            return Err(GAP.into());
        }
        Ok(n)
    }
    fn next(&self) -> Db<u64> {
        self.revision
            .checked_add(1)
            .filter(|n| *n != FULL)
            .ok_or_else(|| "Replication sequence exhausted.".into())
    }
}

fn entry(seq: u64, n: u32) -> [u8; 13] {
    let mut key = [0; 13];
    key[0] = 2;
    key[1..9].copy_from_slice(&seq.to_be_bytes());
    key[9..].copy_from_slice(&n.to_be_bytes());
    key
}
fn serialize(stmt: &Statement) -> Db<Vec<u8>> {
    if !wal::valid_mutation(stmt) {
        return Err("Unsupported replication statement.".into());
    }
    let bytes = serde_json::to_vec(stmt).map_err(err)?;
    if bytes.len() > MAX {
        return Err("Replication frame exceeds 32 MiB. Use smaller batches.".into());
    }
    Ok(bytes)
}
impl Tx<'_> {
    pub(super) fn verify_history(&self) -> Db<u128> {
        let Some(p) = &self.catalog.peer else {
            return Ok(0);
        };
        if p.follower {
            return Ok(0);
        }
        let mut entries = u128::from(p.revision - p.floor);
        self.history(p.floor + 1, p.revision, |data| {
            if data.len() > MAX || !wal::valid_mutation(&serde_json::from_slice(data).map_err(err)?)
            {
                return Err("Invalid Paged replication history.".into());
            }
            entries += 1;
            Ok(())
        })?;
        Ok(entries)
    }
    fn peer(&self) -> Db<&Peer> {
        self.catalog
            .peer
            .as_ref()
            .ok_or_else(|| "Replication is disabled.".to_string())
    }
    pub(super) fn require_writable(&self) -> Db<()> {
        if self.catalog.peer.as_ref().is_some_and(|p| p.follower) {
            return Err("Read-only replica. Send writes to the primary.".into());
        }
        Ok(())
    }
    pub(super) fn record(&mut self, stmt: &Statement) -> Db<()> {
        let p = self.peer()?;
        if p.follower {
            return Ok(());
        }
        let seq = p.next()?;
        self.recorded = self
            .recorded
            .checked_add(1)
            .ok_or("Transaction too large.")?;
        self.data
            .insert(&entry(seq, self.recorded), &serialize(stmt)?)
    }
    pub(super) fn finish_log(&mut self) -> Db<()> {
        if self.recorded == 0 {
            return Ok(());
        }
        let seq = self.peer()?.next()?;
        self.data
            .insert(&entry(seq, 0), &self.recorded.to_be_bytes())?;
        self.catalog.peer.as_mut().unwrap().revision = seq;
        self.recorded = 0;
        Ok(())
    }
    fn history(&self, first: u64, last: u64, mut emit: impl FnMut(&[u8]) -> Db<()>) -> Db<()> {
        let bounds = Bounds(entry(first, 0).to_vec(), entry(last + 1, 0).to_vec());
        let mut iter = self.data.range(&bounds)?;
        for seq in first..=last {
            let (key, v) = iter.next().ok_or(GAP)?.map_err(err)?;
            if key.value() != entry(seq, 0) {
                return Err(GAP.into());
            }
            let count = u32::from_be_bytes(v.value().try_into().map_err(|_| GAP)?);
            if count == 0 {
                return Err(GAP.into());
            }
            for n in 1..=count {
                let (key, v) = iter.next().ok_or(GAP)?.map_err(err)?;
                if key.value() != entry(seq, n) {
                    return Err(GAP.into());
                }
                emit(v.value())?;
            }
        }
        if iter.next().is_some() {
            return Err(GAP.into());
        }
        Ok(())
    }
    fn baseline(&self, mut emit: impl FnMut(&[u8]) -> Db<()>) -> Db<()> {
        let state = self.layout()?;
        for (name, t) in &state.tables {
            emit(&serialize(&Statement::CreateTable {
                table: name.clone(),
                columns: t.columns.clone(),
                if_not_exists: false,
            })?)?;
            let mut rows = Vec::new();
            let mut bytes = 0;
            let mut flush = |rows: &mut Vec<Row>| -> Db<()> {
                if !rows.is_empty() {
                    emit(&serialize(&Statement::Insert {
                        table: name.clone(),
                        columns: vec![],
                        rows: std::mem::take(rows),
                    })?)?;
                }
                Ok(())
            };
            self.visit(name, None, false, |_, row| {
                bytes += row
                    .iter()
                    .map(|v| match v {
                        Value::Text(s) => 48 + 6 * s.len(),
                        _ => 48,
                    })
                    .sum::<usize>();
                if bytes > 1024 * 1024 || rows.len() >= 256 {
                    flush(&mut rows)?;
                    bytes = 0;
                }
                rows.push(row.clone());
                Ok(true)
            })?;
            flush(&mut rows)?;
            for (index, i) in &t.indexes {
                emit(&serialize(&Statement::CreateIndex {
                    name: index.clone(),
                    table: name.clone(),
                    column: t.columns[i.col].name.clone(),
                    unique: i.unique,
                    if_not_exists: false,
                })?)?;
            }
        }
        Ok(())
    }
}

impl Database {
    fn paged_disk(&self) -> Db<&Disk> {
        self.disk
            .as_ref()
            .ok_or_else(|| "Replication requires a Paged database.".into())
    }
    /// Begin retaining logical changes. History stays on disk until pruned.
    pub fn enable_replication(&self) -> Db<String> {
        self.paged_disk()?.transaction(|tx| {
            tx.require_writable()?;
            if tx.catalog.peer.is_none() {
                let mut id = [0; 16];
                getrandom::fill(&mut id).map_err(err)?;
                tx.catalog.peer = Some(Peer {
                    id,
                    revision: 0,
                    floor: 0,
                    follower: false,
                });
            }
            Ok(tx.peer()?.cursor())
        })
    }
    pub fn replication_cursor(&self) -> Db<String> {
        self.paged_disk()?.read(|tx| Ok(tx.peer()?.cursor()))
    }
    /// Emit one snapshot, or only changes since the supplied follower cursor.
    pub fn send_replica(&self, after: Option<&str>, mut writer: impl Write) -> Db<String> {
        self.paged_disk()?.read(|tx| {
            tx.require_writable()?;
            let p = tx.peer()?;
            let from = after.map(|s| p.check(s)).transpose()?.unwrap_or(FULL);
            let mut hash = crc32fast::Hasher::new();
            let mut write = |bytes: &[u8]| -> Db<()> {
                hash.update(bytes);
                writer.write_all(bytes).map_err(err)
            };
            write(MAGIC)?;
            write(&p.id)?;
            write(&from.to_be_bytes())?;
            write(&p.revision.to_be_bytes())?;
            let send = |data: &[u8]| -> Db<()> {
                write(&(data.len() as u32).to_be_bytes())?;
                write(data)
            };
            if from == FULL {
                tx.baseline(send)?
            } else {
                tx.history(from + 1, p.revision, send)?
            }
            write(&0u32.to_be_bytes())?;
            writer
                .write_all(&hash.finalize().to_be_bytes())
                .map_err(err)?;
            writer.flush().map_err(err)?;
            Ok(p.cursor())
        })
    }
    /// Only accept a stream from a trusted primary over authenticated transport.
    /// A snapshot requires a pristine destination. A delta requires exact lineage.
    pub fn apply_replica(&self, mut reader: impl Read) -> Db<String> {
        let mut hash = crc32fast::Hasher::new();
        fn read(reader: &mut impl Read, hash: &mut crc32fast::Hasher, buf: &mut [u8]) -> Db<()> {
            reader.read_exact(buf).map_err(err)?;
            hash.update(buf);
            Ok(())
        }
        let mut header = [0; 40];
        read(&mut reader, &mut hash, &mut header)?;
        if &header[..8] != MAGIC {
            return Err("Invalid replication stream.".into());
        }
        let id = header[8..24].try_into().unwrap();
        let from = u64::from_be_bytes(header[24..32].try_into().unwrap());
        let revision = u64::from_be_bytes(header[32..].try_into().unwrap());
        if revision == FULL || (from != FULL && from > revision) {
            return Err(STALE.into());
        }
        self.paged_disk()?.transaction(move |tx| {
            match &tx.catalog.peer {
                None if from == FULL && tx.catalog.last == 0 && tx.catalog.tables.is_empty() => (),
                Some(p) if p.follower && p.id == id && from == p.revision => (),
                _ => return Err(STALE.into()),
            }
            let mut buf = Vec::new();
            let mut changed = false;
            loop {
                let mut size = [0; 4];
                read(&mut reader, &mut hash, &mut size)?;
                let n = u32::from_be_bytes(size) as usize;
                if n == 0 {
                    break;
                }
                if n > MAX {
                    return Err("Oversized replication frame.".into());
                }
                buf.resize(n, 0);
                read(&mut reader, &mut hash, &mut buf)?;
                let stmt: Statement = serde_json::from_slice(&buf).map_err(err)?;
                if !wal::valid_mutation(&stmt) {
                    return Err("Invalid replication statement.".into());
                }
                tx.execute(&[stmt])?;
                changed = true;
            }
            if from != FULL && changed != (revision != from) {
                return Err(STALE.into());
            }
            let mut checksum = [0; 4];
            reader.read_exact(&mut checksum).map_err(err)?;
            if hash.finalize().to_be_bytes() != checksum || reader.read(&mut [0]).map_err(err)? != 0
            {
                return Err("Invalid replica checksum or trailing data.".into());
            }
            tx.catalog.peer = Some(Peer {
                id,
                revision,
                floor: 0,
                follower: true,
            });
            Ok(tx.peer()?.cursor())
        })
    }
    /// Discard history acknowledged by every follower. Older cursors expire.
    pub fn prune_replication(&self, cursor: &str) -> Db<()> {
        self.paged_disk()?.transaction(|tx| {
            tx.require_writable()?;
            let through = tx.peer()?.check(cursor)?;
            let Map::Writer(table) = &mut tx.data else {
                return Err("Read-only transaction.".into());
            };
            table
                .retain_in(
                    entry(0, 0).as_slice()..entry(through + 1, 0).as_slice(),
                    |_, _| false,
                )
                .map_err(err)?;
            tx.catalog.peer.as_mut().unwrap().floor = through;
            Ok(())
        })
    }
}
