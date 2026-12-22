//! An immutable, page-aligned OxiginDB header followed by the redb store.
//! All data I/O and interprocess byte-range locks go through the same file.
use super::*;
use redb::{BackendError, StorageBackend, backends::FileBackend};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::ops::Bound;

const MAGIC: &[u8; 12] = b"OXIGINDB\x02\0\0\0";
const PAGE: u64 = 4096;
type Io<T> = Result<T, BackendError>;

#[derive(Debug)]
struct Pages(FileBackend, bool);
fn offset(n: u64) -> Io<u64> {
    n.checked_add(PAGE)
        .ok_or_else(|| BackendError::Io(std::io::Error::other("File offset out of range")))
}
// Header locks cover actual file bytes on Windows. Shift data ranges
// along with their pages. Protocol tokens in the high address space and
// whole-file locks must remain at their backend-defined locations.
fn lock_bounds(a: Bound<u64>, b: Bound<u64>) -> (Bound<u64>, Bound<u64>) {
    if matches!(b,Bound::Included(n)|Bound::Excluded(n) if n < 1<<62) {
        (a.map(|n| n + PAGE), b.map(|n| n + PAGE))
    } else {
        (a, b)
    }
}
impl StorageBackend for Pages {
    fn len(&self) -> Io<u64> {
        // create_with_backend permits an empty store. Only the handle that
        // created the outer header may initialize one, even across a race
        // with external truncation between detection and redb's open lock.
        self.0
            .len()?
            .checked_sub(PAGE)
            .filter(|&n| self.1 || n >= PAGE)
            .ok_or_else(|| BackendError::Io(std::io::Error::other("Truncated database")))
    }
    fn read(&self, pos: u64, out: &mut [u8]) -> Io<()> {
        self.0.read(offset(pos)?, out)
    }
    fn write(&self, pos: u64, data: &[u8]) -> Io<()> {
        self.0.write(offset(pos)?, data)
    }
    fn set_len(&self, len: u64) -> Io<()> {
        self.0.set_len(offset(len)?)
    }
    fn sync_data(&self) -> Io<()> {
        self.0.sync_data()
    }
    fn close(&self) -> Io<()> {
        self.0.close()
    }
    fn try_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<bool> {
        let (a, b) = lock_bounds(a, b);
        self.0.try_lock_range(a, b)
    }
    fn try_lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<bool> {
        let (a, b) = lock_bounds(a, b);
        self.0.try_lock_shared_range(a, b)
    }
    fn lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<()> {
        let (a, b) = lock_bounds(a, b);
        self.0.lock_range(a, b)
    }
    fn lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<()> {
        let (a, b) = lock_bounds(a, b);
        self.0.lock_shared_range(a, b)
    }
    fn unlock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<()> {
        let (a, b) = lock_bounds(a, b);
        self.0.unlock_range(a, b)
    }
    fn query_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Io<bool> {
        let (a, b) = lock_bounds(a, b);
        self.0.query_lock_range(a, b)
    }
}

pub(super) fn check(n: usize) -> Db<usize> {
    if !(1_048_576..=1_073_741_824).contains(&n) {
        return Err("Use a page cache between 1 and 1024 MiB.".into());
    }
    Ok(n)
}
fn config(mut f: &File) -> Db<Option<usize>> {
    let mut bytes = [0u8; 24];
    f.rewind().map_err(err)?;
    if f.metadata().map_err(err)?.len() < 12 {
        return Ok(None);
    }
    f.read_exact(&mut bytes[..12]).map_err(err)?;
    if &bytes[..12] != MAGIC {
        return Ok(None);
    }
    f.read_exact(&mut bytes[12..]).map_err(err)?;
    let len = f.metadata().map_err(err)?.len();
    if crc32fast::hash(&bytes[..20]).to_le_bytes() != bytes[20..]
        || len < 2 * PAGE
        || !len.is_multiple_of(PAGE)
    {
        return Err("Invalid or truncated OxiginDB Paged header.".into());
    }
    let n = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
    check(usize::try_from(n).map_err(err)?).map(Some)
}
pub(crate) fn is_paged_file(file: &File) -> Db<bool> {
    Ok(config(file)?.is_some())
}
pub(crate) fn verify_file(file: File) -> Db<()> {
    // Unlike a normal writer open, the offline check must never repair
    // allocator state or fall back to an older transaction.
    let db = redb::Database::builder()
        .set_cache_size(8 * 1024 * 1024)
        .set_check_integrity_on_open(true)
        .open_read_only_with_backend(Pages(FileBackend::new(file), false))
        .map_err(err)?;
    let r = db.begin_read().map_err(err)?;
    Tx::new(Map::Reader(r.open_table(DATA).map_err(err)?))?.verify()
}
pub(crate) fn detect(path: &Path) -> Db<bool> {
    match File::open(path) {
        Ok(f) => Ok(config(&f)?.is_some()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(err(e)),
    }
}
pub(crate) fn validate_locked(mut file: &File) -> Db<bool> {
    if config(file)?.is_none() {
        return Ok(false);
    }
    // The caller already holds a whole-file lock. Do not acquire another
    // redb lock or attempt repair during a reversible move to Trash.
    file.seek(std::io::SeekFrom::Start(PAGE)).map_err(err)?;
    let mut sig = [0; 9];
    file.read_exact(&mut sig).map_err(err)?;
    if &sig != b"redb\x1a\n\xa9\r\n" {
        return Err("Invalid Paged store signature.".into());
    }
    Ok(true)
}
fn make(file: File, cache: usize, init: bool) -> Db<Database> {
    // Unix whole-file locks used by Trash are independent of redb's
    // transaction-range locks. Keep a shared lock for this handle too.
    #[cfg(unix)]
    file.try_lock_shared().map_err(err)?;
    let metadata = file.try_clone().map_err(err)?;
    let mut builder = redb::Database::builder();
    builder
        .set_concurrency_mode(redb::ConcurrencyMode::MultiWriter)
        .set_check_integrity_on_open(!init)
        .set_cache_size(check(cache)?);
    let db = builder
        .create_with_backend(Pages(FileBackend::new(file), init))
        .map_err(err)?;
    if init {
        let w = db.begin_write().map_err(err)?;
        {
            let mut t = w.open_table(DATA).map_err(err)?;
            let catalog = serde_json::to_vec(&Catalog::default()).map_err(err)?;
            t.insert(CATALOG, catalog.as_slice()).map_err(err)?;
        }
        w.commit().map_err(err)?;
    }
    let disk = Disk {
        db,
        cache,
        metadata,
        writers: Default::default(),
        catalogs: Default::default(),
        readers: Default::default(),
    };
    disk.read(|tx| tx.compiled().map(|_| ()))?;
    Ok(Database {
        disk: Some(disk),
        ..Database::memory()
    })
}
pub(crate) fn open(path: &Path, cache: Option<usize>) -> Db<Database> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(err)?;
    let default = config(&file)?.ok_or("Expected an existing OxiginDB Paged database.")?;
    make(file, cache.unwrap_or(default), false)
}
pub(super) fn initialize(mut file: File, cache: usize) -> Db<Database> {
    if file.metadata().map_err(err)?.len() != 0 {
        return Err("Expected a new empty file.".into());
    }
    let mut header = [0u8; PAGE as usize];
    header[..12].copy_from_slice(MAGIC);
    header[12..20].copy_from_slice(&(check(cache)? as u64).to_le_bytes());
    let crc = crc32fast::hash(&header[..20]);
    header[20..24].copy_from_slice(&crc.to_le_bytes());
    file.write_all(&header).map_err(err)?;
    file.sync_all().map_err(err)?;
    make(file, cache, true)
}

impl Database {
    /// Reserve a new Paged database. Existing files are never overwritten.
    pub fn create_paged(path: impl AsRef<Path>, cache_bytes: usize) -> Db<Self> {
        check(cache_bytes)?;
        let path = path.as_ref();
        let file = crate::private_file::create_new(path).map_err(err)?;
        let db = initialize(file, cache_bytes)?;
        #[cfg(unix)]
        {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(parent).and_then(|d| d.sync_all()).map_err(|e| {
                format!("Paged database created, but syncing its directory failed ({e}).")
            })?;
        }
        Ok(db)
    }
    /// Override this handle's page cache without changing the saved default.
    pub fn open_paged(path: impl AsRef<Path>, cache_bytes: usize) -> Db<Self> {
        open(path.as_ref(), Some(check(cache_bytes)?))
    }
    pub fn is_paged(&self) -> bool {
        self.disk.is_some()
    }
    pub fn cache_bytes(&self) -> Option<usize> {
        self.disk.as_ref().map(|d| d.cache)
    }
}
