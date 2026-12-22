//! One frame per committed transaction. The header checksum covers the frame
//! offset as well as both length and payload checksum. Check it *before* using
//! the length to decide whether a short final write can be discarded.

use crate::model::{Expr, Operand, Statement, Value};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 12] = b"OXIGINDB\x01\0\0\0";
const TAG: &[u8; 4] = b"TXN1";
const HEADER: usize = 16;
const MAX_PAYLOAD: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenMode {
    OpenOrCreate,
    CreateNew,
    Existing,
}

/// Counts successful commit frames and durability barriers since open.
/// File creation, repair and snapshot I/O are excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct CommitStats {
    pub transactions: u64,
    pub syncs: u64,
    pub grouped_syncs: u64,
    pub largest_group: usize,
}

#[derive(Debug)]
pub struct Wal {
    pub(crate) stats: CommitStats,
    file: File,
    bytes: u64,
    poisoned: bool,
    recovered_tail: Option<PathBuf>,
}

fn io_error(error: io::Error) -> String {
    format!("Could not access the transaction log ({error})")
}

// On systems with advisory locks another program can still truncate or
// extend the file. A stale cursor could overwrite data or create a hole.
fn check_size(file: &File, expected: u64) -> Result<(), String> {
    let actual = file.metadata().map_err(io_error)?.len();
    if actual != expected {
        return Err(format!(
            "Transaction log size changed unexpectedly (expected {expected} bytes, found {actual}). Reopen the database."
        ));
    }
    Ok(())
}

// A partial last frame and some types of external truncation look identical.
// Retain the exact suffix, including its partial header, before discarding it.
// Both files are private, and publication is no-clobber even across retries.
fn preserve_tail(file: &mut File, path: &Path, end: u64, size: u64) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = crate::private_file::tempfile_in(parent).map_err(io_error)?;
    let mut name = path
        .file_name()
        .ok_or("Missing database name.")?
        .to_os_string();
    name.push(format!(".tail-{end}-"));
    name.push(
        temp.path()
            .file_name()
            .ok_or("Missing recovery file name.")?,
    );
    let dest = parent.join(name);
    file.seek(SeekFrom::Start(end)).map_err(io_error)?;
    let n = io::copy(&mut file.take(size - end), &mut temp).map_err(io_error)?;
    if n != size - end {
        return Err("The incomplete transaction changed during recovery.".into());
    }
    temp.as_file().sync_all().map_err(io_error)?;
    temp.persist_noclobber(&dest)
        .map_err(|e| io_error(e.error))?;
    #[cfg(unix)]
    File::open(parent)
        .and_then(|f| f.sync_all())
        .map_err(io_error)?;
    check_size(file, size)?;
    Ok(dest)
}

fn header_checksum(offset: u64, header: &[u8]) -> [u8; 4] {
    let mut hash = crc32fast::Hasher::new();
    hash.update(&offset.to_le_bytes());
    hash.update(&header[..12]);
    hash.finalize().to_le_bytes()
}

// serde_json represents nonfinite floats as null and limits nesting on read.
// Enforce these invariants even for ASTs constructed outside the SQL parser.
fn finite(value: &Value) -> bool {
    !matches!(value, Value::Real(x) if !x.is_finite())
}

fn valid_expr(expr: &Expr, depth: usize) -> bool {
    if depth > 55 {
        return false;
    }
    let valid = |operand: &Operand| !matches!(operand, Operand::Literal(v) if !finite(v));
    match expr {
        Expr::Compare(a, _, b) => valid(a) && valid(b),
        Expr::IsNull(a, _) => valid(a),
        Expr::And(a, b) | Expr::Or(a, b) => valid_expr(a, depth + 1) && valid_expr(b, depth + 1),
        Expr::Not(a) => valid_expr(a, depth + 1),
    }
}

pub(crate) fn valid_mutation(stmt: &Statement) -> bool {
    match stmt {
        Statement::Insert { rows, .. } => rows.iter().flatten().all(finite),
        Statement::Update {
            assignments,
            filter,
            ..
        } => {
            assignments.iter().all(|(_, v)| finite(v))
                && filter.as_ref().is_none_or(|e| valid_expr(e, 0))
        }
        Statement::Delete { filter, .. } => filter.as_ref().is_none_or(|e| valid_expr(e, 0)),
        Statement::CreateTable { .. }
        | Statement::DropTable { .. }
        | Statement::CreateIndex { .. }
        | Statement::DropIndex { .. } => true,
        _ => false,
    }
}

impl Wal {
    #[cfg(test)]
    pub(crate) fn inject_stale_offset(&mut self) {
        // Simulate an unexpected length mismatch without changing user data.
        self.bytes += 1;
    }

    /// Locks the file for the lifetime of this handle. If replay fails, the
    /// caller must discard its partially reconstructed in-memory state.
    pub fn open(
        path: &Path,
        replay: impl FnMut(Vec<Statement>) -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::open_with(path, OpenMode::OpenOrCreate, replay)
    }

    pub(crate) fn open_with(
        path: &Path,
        mode: OpenMode,
        replay: impl FnMut(Vec<Statement>) -> Result<(), String>,
    ) -> Result<Self, String> {
        // The OS arbitrates creation. Keep that same handle for locking,
        // initialization, recovery and all later appends.
        let existing = || OpenOptions::new().read(true).write(true).open(path);
        let (file, actual) = match mode {
            OpenMode::Existing => existing().map(|file| (file, OpenMode::Existing)),
            _ => match crate::private_file::create_new(path) {
                Err(e)
                    if mode == OpenMode::OpenOrCreate
                        && e.kind() == io::ErrorKind::AlreadyExists =>
                {
                    existing().map(|file| (file, OpenMode::Existing))
                }
                result => result.map(|file| (file, OpenMode::CreateNew)),
            },
        }
        .map_err(|e| match (mode, e.kind()) {
            (OpenMode::CreateNew, io::ErrorKind::AlreadyExists) => {
                format!(
                    "'{}' already exists. Choose a new file name.",
                    path.display()
                )
            }
            (OpenMode::Existing, io::ErrorKind::NotFound) => {
                format!("Database '{}' does not exist.", path.display())
            }
            _ => format!("Could not open '{}' ({e})", path.display()),
        })?;
        Self::from_file(file, path, actual, replay)
    }

    pub(crate) fn snapshot_writer(file: File, path: &Path) -> Result<Self, String> {
        Self::from_file(file, path, OpenMode::CreateNew, |_| {
            Err("Unexpected data in the temporary file.".into())
        })
    }

    fn from_file(
        mut file: File,
        path: &Path,
        mode: OpenMode,
        replay: impl FnMut(Vec<Statement>) -> Result<(), String>,
    ) -> Result<Self, String> {
        file.try_lock().map_err(|e| {
            format!(
                "'{}' is already open or cannot be locked ({e})",
                path.display()
            )
        })?;
        let size = file.metadata().map_err(io_error)?.len();
        if mode == OpenMode::Existing && size == 0 {
            return Err(format!(
                "'{}' is empty and has no OxiginDB header.",
                path.display()
            ));
        }
        if mode == OpenMode::CreateNew && size != 0 {
            return Err(format!(
                "'{}' was modified during creation.",
                path.display()
            ));
        }
        let mut recovered_tail = None;
        let bytes = if size == 0 {
            file.write_all(MAGIC)
                .and_then(|_| file.sync_all())
                .map_err(io_error)?;
            #[cfg(unix)]
            {
                let dir = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                File::open(dir)
                    .and_then(|f| f.sync_all())
                    .map_err(io_error)?;
            }
            MAGIC.len() as u64
        } else {
            let end = recover(&file, size, replay)?;
            check_size(&file, size)?;
            if end < size {
                recovered_tail = Some(preserve_tail(&mut file, path, end, size)
                    .map_err(|e| format!("Cannot preserve the incomplete transaction. The database was not truncated. {e}"))?);
                file.set_len(end)
                    .and_then(|_| file.sync_all())
                    .map_err(io_error)?;
            }
            file.seek(SeekFrom::Start(end)).map_err(io_error)?;
            end
        };
        Ok(Self {
            file,
            bytes,
            poisoned: false,
            recovered_tail,
            stats: CommitStats::default(),
        })
    }

    /// Recheck the new log on the locked handle before publishing a backup.
    /// A snapshot must be complete, so never repair a short final frame here.
    pub(crate) fn verify_snapshot(mut self) -> Result<(), String> {
        check_size(&self.file, self.bytes)?;
        self.file.rewind().map_err(io_error)?;
        if recover(&self.file, self.bytes, |_| Ok(()))? != self.bytes {
            return Err("Snapshot contains an incomplete transaction.".into());
        }
        check_size(&self.file, self.bytes)
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    fn verify(&mut self, live: &crate::State) -> Result<(), String> {
        if self.poisoned {
            return Err("Cannot verify a log after an I/O failure. Reopen the database.".into());
        }
        // The WAL uses one cursor. A failed check must never leave it pointing
        // inside an existing frame for the next append.
        self.poisoned = true;
        check_size(&self.file, self.bytes)?;
        let replayed = replay_exact(&self.file)?;
        if &replayed != live {
            return Err("Replayed database differs from live state. Writes disabled.".into());
        }
        self.file
            .seek(SeekFrom::Start(self.bytes))
            .map_err(io_error)?;
        self.poisoned = false;
        Ok(())
    }

    pub fn append(&mut self, statements: &[Statement]) -> Result<(), String> {
        self.append_group(&[statements])
    }

    /// Keep a distinct v1 frame and offset-bound checksum per transaction.
    /// No bytes are published until every payload is serializable and valid.
    pub(crate) fn append_group(&mut self, batches: &[&[Statement]]) -> Result<(), String> {
        if self.poisoned {
            return Err("Writes disabled after an I/O error. Reopen the database.".into());
        }
        let mut frame = Vec::new();
        let mut count = 0;
        for &statements in batches {
            if statements.is_empty() {
                continue;
            }
            if !statements.iter().all(valid_mutation) {
                return Err(
                    "The transaction contains statements or values that cannot be stored.".into(),
                );
            }
            let start = frame.len();
            frame.resize(start + HEADER, 0);
            serde_json::to_writer(&mut frame, statements)
                .map_err(|e| format!("Could not serialize the transaction ({e})"))?;
            let current = &mut frame[start..];
            let len = current.len() - HEADER;
            if len > MAX_PAYLOAD {
                return Err("The transaction exceeds the 128 MiB log entry limit.".into());
            }
            let crc = crc32fast::hash(&current[HEADER..]);
            current[..4].copy_from_slice(TAG);
            current[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            current[8..12].copy_from_slice(&crc.to_le_bytes());
            let check = header_checksum(self.bytes + start as u64, current);
            current[12..HEADER].copy_from_slice(&check);
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }

        self.poisoned = true;
        check_size(&self.file, self.bytes)?;
        let expected = self
            .bytes
            .checked_add(frame.len() as u64)
            .ok_or("Transaction log length overflow.")?;
        if let Err(write) = self
            .file
            .write_all(&frame)
            .and_then(|_| self.file.sync_all())
        {
            // Never append beyond a torn write. A failed sync can leave an
            // entire, replayable transaction on disk until truncation is durable.
            if !self
                .file
                .metadata()
                .is_ok_and(|m| (self.bytes..=expected).contains(&m.len()))
            {
                return Err(format!(
                    "Write failed ({write}). Unexpected log length. Transaction outcome unknown. No truncation attempted. Reopen the database."
                ));
            }
            if let Err(repair) = self
                .file
                .set_len(self.bytes)
                .and_then(|_| self.file.sync_all())
                .and_then(|_| self.file.seek(SeekFrom::Start(self.bytes)))
            {
                return Err(format!(
                    "Write failed ({write}). The status of the pending transactions is unknown ({repair}). Reopen the database."
                ));
            }
            return Err(format!(
                "{}. Writes disabled until the database is reopened.",
                io_error(write)
            ));
        }
        check_size(&self.file, expected)
            .map_err(|e| format!("{e} Transaction outcome unknown."))?;
        self.bytes = expected;
        self.stats.transactions += count as u64;
        self.stats.syncs += 1;
        self.stats.grouped_syncs += u64::from(count > 1);
        self.stats.largest_group = self.stats.largest_group.max(count);
        self.poisoned = false;
        Ok(())
    }
}

fn replay_exact(mut file: &File) -> Result<crate::State, String> {
    let size = file.metadata().map_err(io_error)?.len();
    file.rewind().map_err(io_error)?;
    let mut state = crate::State::default();
    let end = recover(file, size, |batch| {
        for stmt in batch {
            state.replay(stmt)?;
        }
        Ok(())
    })?;
    if end != size {
        return Err(format!(
            "Incomplete Classic transaction at byte {end}. No repair attempted."
        ));
    }
    check_size(file, size)?;
    Ok(state)
}

impl crate::Database {
    /// Path of the exact incomplete suffix preserved during this Classic open.
    pub fn recovered_tail(&self) -> Result<Option<PathBuf>, String> {
        let inner = self.inner.read().map_err(|_| crate::LOCK_ERR)?;
        Ok(inner.wal.as_ref().and_then(|w| w.recovered_tail.clone()))
    }

    /// Verify a closed database in read-only mode. No creation, truncation,
    /// recovery or repair. An unclean shutdown can require recovery first.
    pub fn verify_file(path: impl AsRef<Path>) -> Result<(), String> {
        let file = File::open(path.as_ref()).map_err(io_error)?;
        if crate::paged::is_paged_file(&file)? {
            return crate::paged::verify_file(file);
        }
        file.try_lock_shared()
            .map_err(|e| format!("Cannot lock database for verification ({e})"))?;
        replay_exact(&file).map(|_| ())
    }

    /// Compare a Classic replay against the active state, or stream the rows,
    /// totals, indexes and replication log of one Paged read snapshot.
    /// Use verify_file for a physical check of a closed Paged database.
    pub fn verify_integrity(&self) -> Result<(), String> {
        if let Some(disk) = &self.disk {
            return disk.verify();
        }
        let mut inner = self.inner.write().map_err(|_| crate::LOCK_ERR)?;
        let crate::Inner { state, wal } = &mut *inner;
        wal.as_mut()
            .ok_or("In-memory databases have no persistent file to check.")?
            .verify(state)
    }
}

/// Validate framing and checksums from the start of an exclusively locked
/// file. Leaves incomplete trailing records untouched and refuses the move.
pub fn validate_locked(mut file: &File) -> Result<(), String> {
    std::io::Seek::rewind(&mut file).map_err(io_error)?;
    if crate::paged::validate_locked(file)? {
        return Ok(());
    }
    file.rewind().map_err(io_error)?;
    let size = file.metadata().map_err(io_error)?.len();
    if recover(file, size, |_| Ok(()))? != size {
        return Err("Incomplete database file. Recover and back up the database first.".into());
    }
    check_size(file, size)
}

fn recover(
    file: impl Read,
    size: u64,
    mut replay: impl FnMut(Vec<Statement>) -> Result<(), String>,
) -> Result<u64, String> {
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut magic = [0; MAGIC.len()];
    if size < MAGIC.len() as u64 || {
        reader.read_exact(&mut magic).map_err(io_error)?;
        &magic != MAGIC
    } {
        return Err("Invalid OxiginDB file or unsupported file version.".into());
    }
    let mut offset = MAGIC.len() as u64;
    let mut payload = Vec::new();
    while offset < size {
        let remaining = size - offset;
        let n = remaining.min(HEADER as u64) as usize;
        let mut header = [0; HEADER];
        reader.read_exact(&mut header[..n]).map_err(io_error)?;
        let prefix = n.min(TAG.len());
        if header[..prefix] != TAG[..prefix]
            || (n > 12 && header[12..n] != header_checksum(offset, &header)[..n - 12])
        {
            return Err(format!("Corrupt transaction header at byte {offset}."));
        }
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        // A short final header is recoverable only when every complete
        // field is plausible. The length is present after eight bytes.
        if n >= 8 && !(1..=MAX_PAYLOAD).contains(&len) {
            return Err(format!("Invalid transaction length at byte {offset}."));
        }
        if n < HEADER {
            break;
        }
        let total = (HEADER + len) as u64;
        if total > remaining {
            // Every v1 batch begins with an array of tagged mutation objects.
            // Keep the original file if even that prefix is inconsistent.
            payload.resize(remaining as usize - HEADER, 0);
            reader.read_exact(&mut payload).map_err(io_error)?;
            if !b"[{\"".starts_with(&payload[..payload.len().min(3)])
                || !matches!(serde_json::from_slice::<Vec<Statement>>(&payload), Err(e) if e.is_eof())
            {
                return Err(format!("Corrupt partial transaction at byte {offset}."));
            }
            break;
        }
        payload.resize(len, 0);
        reader.read_exact(&mut payload).map_err(io_error)?;
        if crc32fast::hash(&payload).to_le_bytes() != header[8..12] {
            return Err(format!("Checksum mismatch at byte {offset}."));
        }
        let batch: Vec<Statement> = serde_json::from_slice(&payload)
            .map_err(|e| format!("Invalid transaction at byte {offset} ({e})"))?;
        if batch.is_empty() || !batch.iter().all(valid_mutation) {
            return Err(format!("Invalid transaction at byte {offset}."));
        }
        replay(batch)
            .map_err(|e| format!("Could not replay transaction at byte {offset} ({e})"))?;
        offset += total;
    }
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn open(path: &Path) -> Wal {
        Wal::open(path, |_| Ok(())).unwrap()
    }

    fn insert(x: f64) -> Statement {
        Statement::Insert {
            table: "umsatz".into(),
            columns: vec![],
            rows: vec![vec![Value::Text("€".into()), Value::Real(x.into())]],
        }
    }

    #[test]
    fn exclusive_until_drop_and_replay_per_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut wal = open(&path);
        assert!(Wal::open(&path, |_| Ok(())).is_err());
        let batches = vec![
            vec![insert(0.1), insert(f64::from_bits(1))],
            vec![insert(f64::MAX)],
        ];
        for batch in &batches {
            wal.append(batch).unwrap();
        }
        let bytes = wal.bytes();
        drop(wal);
        let mut seen = Vec::new();
        let wal = Wal::open(&path, |batch| {
            seen.push(batch);
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, batches);
        assert_eq!(wal.bytes(), bytes);
        assert_eq!(fs::metadata(path).unwrap().len(), bytes);
    }

    #[test]
    fn torn_tail_recovers_last_whole_batch_then_accepts_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut wal = open(&path);
        wal.append(&[insert(1.0)]).unwrap();
        let end = wal.bytes() as usize;
        wal.append(&[insert(2.0), insert(3.0)]).unwrap();
        drop(wal);
        let source = fs::read(&path).unwrap();
        for n in [1, 4, 8, 12, 15, 16, 17, 18, 19, 23, source.len() - end - 1] {
            fs::write(&path, &source[..end + n]).unwrap();
            let mut rows = Vec::new();
            let mut wal = Wal::open(&path, |batch| {
                rows.extend(batch);
                Ok(())
            })
            .unwrap();
            assert_eq!(rows, vec![insert(1.0)]);
            assert_eq!(wal.bytes() as usize, end);
            assert_eq!(fs::metadata(&path).unwrap().len() as usize, end);
            wal.append(&[insert(2.0), insert(3.0)]).unwrap();
            drop(wal);
            assert_eq!(fs::read(&path).unwrap(), source);
        }
    }

    #[test]
    fn impossible_partial_frames_preserve_the_entire_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut wal = open(&path);
        wal.append(&[insert(1.0)]).unwrap();
        let end = wal.bytes() as usize;
        wal.append(&[insert(2.0)]).unwrap();
        drop(wal);
        let source = fs::read(&path).unwrap();
        for length in [0, (MAX_PAYLOAD + 1) as u32] {
            let mut damaged = source[..end + 8].to_vec();
            damaged[end + 4..].copy_from_slice(&length.to_le_bytes());
            fs::write(&path, &damaged).unwrap();
            assert!(Wal::open(&path, |_| Ok(())).is_err());
            assert_eq!(fs::read(&path).unwrap(), damaged);
        }
        let mut damaged = source[..end + HEADER + 3].to_vec();
        damaged[end + HEADER] = b'!';
        fs::write(&path, &damaged).unwrap();
        assert!(Wal::open(&path, |_| Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), damaged);
    }

    #[test]
    fn stale_append_offset_never_overwrites_or_fills_a_gap() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["shortened", "extended"] {
            let path = dir.path().join(name);
            let mut wal = open(&path);
            wal.append(&[insert(1.0)]).unwrap();
            let size = if name == "shortened" {
                wal.bytes() - 2
            } else {
                wal.bytes() + 10
            };
            wal.file.set_len(size).unwrap();
            assert!(wal.append(&[insert(2.0)]).is_err());
            assert!(wal.poisoned);
            assert_eq!(wal.file.metadata().unwrap().len(), size);
        }
    }

    #[test]
    fn snapshot_verification_rejects_changed_length_and_damaged_payload() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["shortened", "corrupt"] {
            let path = dir.path().join(name);
            let mut wal = open(&path);
            wal.append(&[insert(1.0)]).unwrap();
            if name == "shortened" {
                wal.file.set_len(wal.bytes() - 1).unwrap();
            } else {
                wal.file.seek(SeekFrom::End(-1)).unwrap();
                wal.file.write_all(b"!").unwrap();
            }
            assert!(wal.verify_snapshot().is_err());
        }
    }

    #[test]
    fn damaged_data_and_replay_failures_never_truncate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        open(&path).append(&[insert(1.0)]).unwrap();
        let source = fs::read(&path).unwrap();
        assert!(Wal::open(&path, |_| Err("Schema error".into())).is_err());
        assert_eq!(fs::read(&path).unwrap(), source);
        let base = MAGIC.len();
        for i in [0, 8, base, base + 6, base + 8, base + 15, source.len() - 1] {
            let mut damaged = source.clone();
            damaged[i] ^= 1;
            fs::write(&path, &damaged).unwrap();
            assert!(Wal::open(&path, |_| panic!("corrupt frame replayed")).is_err());
            assert_eq!(fs::read(&path).unwrap(), damaged);
        }
    }

    #[test]
    fn invalid_input_does_not_poison_a_healthy_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut wal = open(&path);
        wal.append(&[]).unwrap();
        assert!(wal.append(&[Statement::Begin]).is_err());
        assert!(wal.append(&[insert(f64::NAN)]).is_err());
        assert_eq!(wal.bytes(), MAGIC.len() as u64);
        wal.append(&[insert(1.0)]).unwrap();
        drop(wal);
        assert!(open(&path).bytes() > MAGIC.len() as u64);
    }

    #[test]
    fn maximum_accepted_filter_depth_can_be_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let predicate = Expr::Compare(
            Operand::Column("id".into()),
            crate::model::Op::Eq,
            Operand::Literal(Value::Int(1)),
        );
        let filter = (0..55).fold(predicate.clone(), |acc, _| {
            Expr::Or(Box::new(acc), Box::new(predicate.clone()))
        });
        let statement = Statement::Delete {
            table: "test".into(),
            filter: Some(filter),
        };
        open(&path)
            .append(std::slice::from_ref(&statement))
            .unwrap();
        Wal::open(&path, |batch| {
            assert_eq!(batch, std::slice::from_ref(&statement));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn grouped_commits_recover_every_complete_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("group.oxdb");
        let mut wal = open(&path);
        let a = [insert(1.)];
        let b = [insert(2.), insert(3.)];
        let c = [insert(4.)];
        assert!(wal.append_group(&[&a, &[Statement::Begin], &b]).is_err());
        assert_eq!(wal.bytes(), MAGIC.len() as u64);
        wal.append_group(&[&a, &b, &c]).unwrap();
        assert_eq!(
            wal.stats,
            CommitStats {
                transactions: 3,
                syncs: 1,
                grouped_syncs: 1,
                largest_group: 3
            }
        );
        drop(wal);
        let bytes = fs::read(&path).unwrap();
        let batches = [a.to_vec(), b.to_vec(), c.to_vec()];
        let mut ends = vec![MAGIC.len()];
        for batch in &batches {
            ends.push(ends.last().unwrap() + HEADER + serde_json::to_vec(batch).unwrap().len());
        }
        assert_eq!(*ends.last().unwrap(), bytes.len());
        for stop in MAGIC.len()..=bytes.len() {
            let mut cursor = std::io::Cursor::new(&bytes[..stop]);
            let mut recovered = Vec::new();
            let end = recover(&mut cursor, stop as u64, |batch| {
                recovered.push(batch);
                Ok(())
            })
            .unwrap();
            let n = ends.partition_point(|&v| v <= stop) - 1;
            assert_eq!(end as usize, ends[n]);
            assert_eq!(&recovered, &batches[..n]);
        }
    }

    #[test]
    fn failed_online_verification_never_appends_at_the_read_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failed-check");
        let mut wal = open(&path);
        wal.append(&[insert(1.)]).unwrap();
        let end = wal.bytes;
        // The WAL contains a typed INSERT but no corresponding table.
        assert!(wal.verify(&crate::State::default()).is_err());
        assert!(wal.append(&[insert(2.)]).is_err());
        assert_eq!(wal.file.metadata().unwrap().len(), end);
        drop(wal);
        assert!(crate::Database::verify_file(&path).is_err());
    }

    #[test]
    fn failed_truncation_disallows_further_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        drop(open(&path));
        let mut wal = Wal {
            file: File::open(&path).unwrap(), // read-only to force both I/O failures
            bytes: MAGIC.len() as u64,
            recovered_tail: None,
            poisoned: false,
            stats: CommitStats::default(),
        };
        assert!(wal.append(&[insert(0.0)]).is_err());
        assert!(wal.poisoned);
        assert!(
            wal.append(&[insert(1.0)])
                .unwrap_err()
                .contains("Writes disabled")
        );
    }
}
